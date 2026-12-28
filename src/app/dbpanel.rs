//! Saved connections, the tab's connection picker (connection, then
//! database for the network engines) and the Databases tree with its
//! metadata workers: one per connection, or per database of a connection
//! for engines with a database level (opened when that database is
//! expanded). The same workers load the autocompletion's metadata
//! (`completion`); a worker started for a load nobody asked for is quiet
//! (it may not ask anything) until an interactive request needs it, and a
//! worker only completion uses closes once no open tab is on its key.

use super::connect::FormSecrets;
use super::keys::Action;
use super::layout::Focus;
use super::tx::AfterTx;
use super::{App, PendingConnect};
use crate::config::connections::{display_order, group_names, ConnectionConfig, ConnectionParams};
use crate::db::types::DriverKind;
use crate::db::worker::{
    spawn_session, MetadataRequest, MetadataResponse, RunKind, SessionCommand, SessionEvent,
    SessionHandle, SessionId, SessionSpec,
};
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::metadata::{default_database, LoadState, MetaKey};
use crate::ui::db_tree::{DbTreeAction, NodeKey};
use crate::ui::modal::{ConnectionFormState, Modal, ModalAction};
use crate::ui::statusbar::MessageLevel;
use std::collections::HashSet;

/// A metadata worker and how it may connect.
#[derive(Debug)]
pub(super) struct MetaWorker {
    /// Commands to it.
    pub(super) handle: SessionHandle,
    /// Whether it may ask the user (the password dialog, SSH questions):
    /// started for an interactive request, or serving one once connected.
    /// A quiet worker connects with [`App::quiet_ctx`].
    pub(super) interactive: bool,
    /// Whether it reported `Connected`.
    pub(super) connected: bool,
}

/// Who waits for the answer to a metadata request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Asker {
    /// The Databases tree (a node loading).
    Tree,
    /// The picker's database step (the list of databases).
    Picker,
    /// The autocompletion (`completion`).
    Completion,
}

/// A request sent to a metadata worker and not answered yet.
#[derive(Debug, Clone)]
pub(super) struct Asked {
    /// The cache generation it was sent at.
    pub(super) generation: u64,
    /// The request.
    pub(super) request: MetadataRequest,
    /// Who waits for it.
    pub(super) by: Asker,
}

/// The tree's requests among `asked`.
fn tree_requests(asked: &[Asked]) -> Vec<MetadataRequest> {
    asked
        .iter()
        .filter(|a| a.by == Asker::Tree)
        .map(|a| a.request.clone())
        .collect()
}

impl App {
    /// Opens the connection picker; `run_after` runs (or explains) once one
    /// is chosen.
    pub(super) fn open_picker(&mut self, run_after: Option<RunKind>) {
        let current = self.tabs.active().connection_id.as_deref();
        let selected = current.and_then(|id| self.picker_position(id)).unwrap_or(0);
        self.run_after_pick = run_after;
        self.modal = Some(Modal::ConnectionPicker { selected });
    }

    /// The position of connection `id` in the picker (the display order).
    fn picker_position(&self, id: &str) -> Option<usize> {
        display_order(&self.store.connections)
            .into_iter()
            .position(|i| self.store.connections[i].id == id)
    }

    /// Step 1 of the picker chose connection `index`: SQLite is used at
    /// once; the network engines go on to the database step.
    pub(super) fn pick_connection(&mut self, index: usize) {
        let Some(cfg) = self.store.connections.get(index).cloned() else {
            return;
        };
        let tab = self.tabs.active();
        if tab.connection_id.as_deref() != Some(cfg.id.as_str()) && self.tab_in_tx(tab.id) {
            // Another connection ends the session: its transaction first.
            let id = tab.id;
            let _ = self.after_tx(id, AfterTx::SwitchConnection(cfg.id));
            return;
        }
        if cfg.kind == DriverKind::Sqlite {
            self.use_connection(&cfg.id, None);
        } else {
            self.open_database_picker(&cfg);
        }
    }

    /// Opens the picker's database step for `cfg`: the cached list of its
    /// databases or, while it loads in the background, "loading".
    pub(super) fn open_database_picker(&mut self, cfg: &ConnectionConfig) {
        let items = self.cache.databases(&cfg.id).map(<[String]>::to_vec);
        let selected = items
            .as_deref()
            .map_or(0, |list| self.preferred_database(cfg, list));
        let loading = items.is_none();
        self.modal = Some(Modal::DatabasePicker {
            conn_id: cfg.id.clone(),
            items,
            selected,
        });
        if loading {
            // Asked to the worker that answers for the whole connection.
            // Not tracked as the tree's: when the picker is gone before
            // the answer, nobody waits for it.
            let key = MetaKey::home(cfg);
            let started = !self.meta.contains_key(&key);
            if self.send_meta(&key, MetadataRequest::Databases, Asker::Picker, true) && started {
                self.picker_meta = Some(key);
            }
        }
    }

    /// Closes the metadata worker the picker started, when nothing else
    /// came to use it, once nothing waits for it: its list of databases
    /// came (it stays cached) or, with `failed`, will not, and the
    /// picker's database step is gone. While the step is shown it stays:
    /// picking the database it is on lets completion load through it.
    pub(super) fn release_picker_worker(&mut self, failed: bool) {
        let Some(key) = self.picker_meta.clone() else {
            return;
        };
        let listed = failed || self.cache.databases(&key.conn).is_some();
        let shown = matches!(
            &self.modal,
            Some(Modal::DatabasePicker { conn_id, .. }) if *conn_id == key.conn
        );
        if !listed || shown {
            return;
        }
        self.picker_meta = None;
        self.close_meta_workers(|k| *k == key);
    }

    /// Index in `list` to highlight first: the active tab's database when
    /// it already uses `cfg`, else the connection's own database.
    fn preferred_database(&self, cfg: &ConnectionConfig, list: &[String]) -> usize {
        let tab = self.tabs.active();
        let current = tab
            .database
            .clone()
            .filter(|_| tab.connection_id.as_deref() == Some(cfg.id.as_str()));
        current
            .or_else(|| configured_database(cfg))
            .or_else(|| default_database(cfg))
            .and_then(|db| list.iter().position(|d| *d == db))
            .unwrap_or(0)
    }

    /// The database step chose `database` (`None`: no list to choose from;
    /// the tab keeps its database on the same connection, otherwise the
    /// connection's default).
    pub(super) fn pick_database(&mut self, database: Option<String>) {
        let Some(Modal::DatabasePicker { conn_id, .. }) = self.modal.take() else {
            return;
        };
        let tab = self.tabs.active();
        let database = match database {
            Some(db) => Some(db),
            None if tab.connection_id.as_deref() == Some(conn_id.as_str()) => tab.database.clone(),
            None => None,
        };
        self.use_connection(&conn_id, database);
        // After the tab's completion load took the worker, if it is the
        // one it needs.
        self.release_picker_worker(false);
    }

    /// The database step's `Esc`: back to step 1, on its connection.
    pub(super) fn database_picker_back(&mut self) {
        let Some(Modal::DatabasePicker { conn_id, .. }) = self.modal.take() else {
            return;
        };
        self.release_picker_worker(false);
        let selected = self.picker_position(&conn_id).unwrap_or(0);
        self.modal = Some(Modal::ConnectionPicker { selected });
    }

    /// Uses connection `conn` and `database` for the active tab: a new
    /// connection closes its session; a new database closes it too
    /// (PostgreSQL, whose sessions are bound to one database) or is made
    /// current in it (MySQL/MariaDB `USE`, after which the tab follows the
    /// session). The database the session is already in changes nothing
    /// but the tab's label, but the session is told of it too where only it
    /// knows where it is ([`App::tells_database`]). A transaction in the way
    /// is asked about first ([`AfterTx`]). Then runs the tab when the picker
    /// was opened by `F5`.
    pub(super) fn use_connection(&mut self, conn: &str, database: Option<String>) {
        let Some(cfg) = self.store.get(conn).cloned() else {
            return;
        };
        // The tree shows the tab's connection: its group opens.
        self.tree.expand_group_of(conn);
        let tab = self.tabs.active();
        let same_conn = tab.connection_id.as_deref() == Some(conn);
        // The session may be in the database without the tab naming it.
        let session_there =
            tab.session.is_some() && database.is_some() && tab.session_database == database;
        let changes = !same_conn || (tab.database != database && !session_there);
        let tells = same_conn && self.tells_database(&cfg, database.as_deref());
        let active = tab.id;
        if changes && self.tab_in_tx(active) {
            let then = if same_conn {
                AfterTx::SwitchDatabase(database)
            } else {
                AfterTx::SwitchConnection(conn.to_string())
            };
            let _ = self.after_tx(active, then);
            return;
        }
        self.ai_database_chosen(active);
        if !same_conn {
            self.close_sessions(|t| t.id == active);
            let tab = self.tabs.active_mut();
            tab.connection_id = Some(conn.to_string());
            tab.database = database;
        } else if changes || tells {
            self.switch_database(&cfg, database);
        } else if session_there {
            self.tabs.active_mut().database = database;
        }
        let tab = self.tabs.active();
        let active = tab.id;
        if let Some(path) = tab.path.clone() {
            let database = tab.database.clone();
            self.remember_file_connection(&path, conn, database);
        }
        // A pick that runs the tab leaves the dialogs to the run: the
        // completion load stays quiet and completes once the tab's session
        // connected (with the password or tunnel the run got).
        if self.run_after_pick.is_some() {
            self.ensure_completion_metadata(active, super::completion::Trigger::Implicit);
        } else {
            self.completion_after_pick(active);
        }
        // The worker of the key the tab left, if only completion used it.
        self.release_completion_workers();
        if let Some(kind) = self.run_after_pick.take() {
            self.run_active(super::exec::RunConsent::default(), kind);
        }
    }

    /// Whether the session of the active tab, on its connection `cfg`, has to
    /// hear that `database` was chosen, even when the tab already shows that
    /// name. A MongoDB script that runs may have moved the session, which is
    /// known only once it stops: the session is always told, and does nothing
    /// when it is there. A SQL session moves by a statement of its own, and a
    /// `USE` would throw away the rows still unread: it is told only when it
    /// has yet to answer an earlier choice of another database.
    fn tells_database(&self, cfg: &ConnectionConfig, database: Option<&str>) -> bool {
        let tab = self.tabs.active();
        let waits_for_another = tab
            .use_pending()
            .is_some_and(|db| Some(db.as_str()) != database);
        tab.session.is_some()
            && database.is_some()
            && (cfg.kind == DriverKind::Mongodb || waits_for_another)
    }

    /// Makes `database` the active tab's on its connection `cfg`.
    fn switch_database(&mut self, cfg: &ConnectionConfig, database: Option<String>) {
        let active = self.tabs.active().id;
        let use_in_session = match (&self.tabs.active().session, &database) {
            (Some(s), Some(db)) if self.catalog_from_tab(&cfg.id) => Some((s.clone(), db.clone())),
            _ => None,
        };
        match use_in_session {
            // The tab follows once the session confirms (`TxDone`).
            Some((s, db)) => {
                s.send(SessionCommand::UseDatabase(db.clone()));
                self.tabs.active_mut().uses_pending.push_back(db);
            }
            // PostgreSQL opens the next session in the new database (as
            // does MySQL to go back to the connection's default, which
            // `USE` cannot do).
            None => {
                self.close_sessions(|t| t.id == active);
                self.tabs.active_mut().database = database;
            }
        }
    }

    /// Whether the picker's database step waits for the list that the
    /// metadata worker of `key` is loading.
    fn picker_waits_on(&self, key: &MetaKey) -> bool {
        let Some(Modal::DatabasePicker {
            conn_id,
            items: None,
            ..
        }) = &self.modal
        else {
            return false;
        };
        *conn_id == key.conn && self.store.get(conn_id).map(MetaKey::home).as_ref() == Some(key)
    }

    /// Gives the picker's database step waiting on `key` its list.
    fn fill_database_picker(&mut self, key: &MetaKey, list: Vec<String>) {
        if !self.picker_waits_on(key) {
            return;
        }
        let Some(cfg) = self.store.get(&key.conn).cloned() else {
            return;
        };
        let preferred = self.preferred_database(&cfg, &list);
        if let Some(Modal::DatabasePicker {
            items, selected, ..
        }) = &mut self.modal
        {
            *selected = preferred;
            *items = Some(list);
        }
    }

    /// The list the picker's database step waits for on `key` will not
    /// come: it shows an empty list (`Enter` takes the default) and the
    /// status shows why. Returns whether the picker was waiting.
    fn fail_database_picker(&mut self, key: &MetaKey, msg: &str) -> bool {
        if !self.picker_waits_on(key) {
            return false;
        }
        if let Some(Modal::DatabasePicker { items, .. }) = &mut self.modal {
            *items = Some(Vec::new());
        }
        self.set_status(msg.to_string(), MessageLevel::Error);
        true
    }

    /// A Databases action from the table (or the palette, which first
    /// shows and focuses the panel): acts on the selected node or its
    /// connection.
    pub(super) fn tree_command(&mut self, a: Action) {
        self.focus_side_panel(Focus::Databases);
        let conn = self.tree.selected_conn(&self.cache);
        let scope = self.tree.selected_meta_key(&self.cache);
        let action = match a {
            Action::DbToggle => self.tree.toggle_selected(&self.cache),
            Action::DbNewConnection => {
                DbTreeAction::NewConnection(self.tree.selected_group(&self.cache))
            }
            Action::DbEditConnection => conn.map_or(DbTreeAction::None, DbTreeAction::Edit),
            Action::DbDeleteConnection => conn.map_or(DbTreeAction::None, DbTreeAction::Delete),
            Action::DbReload => scope.map_or(DbTreeAction::None, DbTreeAction::Reload),
            Action::DbNewConsole => {
                self.open_console_on_selection();
                return;
            }
            _ => DbTreeAction::None,
        };
        self.tree_action(action);
    }

    /// Opens a console on the selected row's connection and focuses it,
    /// leaving the tab it was on as it was. The database is the row's (a
    /// MySQL/MariaDB schema or a MongoDB database, the tree's schema
    /// level); on the connection's own row, the one the picker offers
    /// first. A group row does nothing.
    pub(super) fn open_console_on_selection(&mut self) {
        let Some(meta) = self.tree.selected_meta_key(&self.cache) else {
            return;
        };
        let Some(cfg) = self.store.get(&meta.conn).cloned() else {
            return;
        };
        let database = if self.catalog_from_tab(&cfg.id) {
            self.tree.selected_schema(&self.cache)
        } else {
            meta.database
        }
        .or_else(|| configured_database(&cfg))
        .or_else(|| default_database(&cfg));
        self.tabs.open_console();
        self.focus = Focus::Editor;
        self.use_connection(&cfg.id, database);
    }

    /// Opens the new-connection form, in `group`.
    pub(super) fn open_new_connection(&mut self, group: Option<String>) {
        let form = ConnectionFormState::new_in(group, group_names(&self.store.connections));
        self.modal = Some(Modal::ConnectionForm(Box::new(form)));
    }

    /// Carries out what the Databases tree asked for.
    pub(super) fn tree_action(&mut self, action: DbTreeAction) {
        match action {
            DbTreeAction::None => {}
            DbTreeAction::Request { key, request } => self.request_metadata(&key, request),
            DbTreeAction::NewConnection(group) => self.open_new_connection(group),
            DbTreeAction::Edit(id) => {
                if let Some(c) = self.store.get(&id) {
                    let mut form = ConnectionFormState::edit(c);
                    form.groups = group_names(&self.store.connections);
                    self.modal = Some(Modal::ConnectionForm(Box::new(form)));
                }
            }
            DbTreeAction::Delete(id) => {
                if let Some(c) = self.store.get(&id) {
                    self.modal = Some(Modal::Confirm {
                        title: tr(Msg::DeleteTitle).to_string(),
                        message: trf(Msg::DeleteConnection, &[("name", &c.name)]),
                        on_yes: ModalAction::DeleteConnection(id),
                    });
                }
            }
            DbTreeAction::Reload(key) => self.reload_metadata(key),
        }
    }

    /// Drops the cached metadata of `key` and loads it again from a new
    /// worker: for a connection (`database: None`) every worker of it
    /// is closed, for a database only that database's. The tree collapses
    /// what it showed there and expands the reloaded node again. The
    /// active tab's completion metadata loads again too when it was
    /// dropped (an explicit load, with every schema completion had asked
    /// for); other tabs load theirs when activated.
    pub(super) fn reload_metadata(&mut self, key: MetaKey) {
        let scope = key.clone();
        let affected = move |k: &MetaKey| match &scope.database {
            None => k.conn == scope.conn,
            Some(_) => *k == scope,
        };
        let node = match &key.database {
            None => {
                self.close_meta_workers(|k| k.conn == key.conn);
                self.cache.clear_conn(&key.conn);
                self.tree.reset_conn(&key.conn);
                NodeKey::Conn(key.conn)
            }
            Some(db) => {
                self.close_meta_workers(|k| *k == key);
                self.cache.clear(&key);
                self.tree.reset_database(&key.conn, db);
                NodeKey::Database {
                    conn: key.conn.clone(),
                    database: db.clone(),
                }
            }
        };
        let active = self.tabs.active().id;
        let reloaded = self
            .completion_catalog(active)
            .map(|(k, _)| k)
            .filter(|k| affected(k))
            .map(|k| {
                let asked = self.completion_schemas(&k);
                (k, asked)
            });
        self.completion_loads.retain(|k, _| !affected(k));
        if let Some((key, request)) = self.tree.toggle(&node, &self.cache) {
            self.request_metadata(&key, request);
        }
        if let Some((key, asked)) = reloaded {
            self.completion_reloaded(active, &key, asked);
        }
    }

    /// Closes the metadata workers whose key matches; what they were
    /// still loading stops loading in the tree. Callers drop the cache of
    /// those keys (what completion waited for is asked again by its next
    /// load).
    pub(super) fn close_meta_workers(&mut self, matches: impl Fn(&MetaKey) -> bool) {
        let keys: Vec<MetaKey> = self.meta.keys().filter(|k| matches(k)).cloned().collect();
        for key in keys {
            if let Some(w) = self.meta.get(&key) {
                w.handle.send(SessionCommand::Close);
            }
            for r in tree_requests(&self.forget_meta_worker(&key)) {
                self.tree.abandon(&key, &r);
            }
        }
    }

    /// Closes the metadata workers only completion uses whose key no open
    /// tab is on any more (a tab closed, or moved to another connection
    /// or database): no request of the tree or the picker waits on them,
    /// no node of the tree they serve is expanded or loading, and the
    /// picker did not start them. Their tunnel leases go with them, so an
    /// idle tunnel can close. A worker the tree uses stays (as in M5); the
    /// tree opens a new one when it needs it again.
    pub(super) fn release_completion_workers(&mut self) {
        let in_tabs: HashSet<MetaKey> = self
            .tabs
            .iter()
            .filter_map(|t| self.completion_catalog(t.id).map(|(k, _)| k))
            .collect();
        let unused: Vec<MetaKey> = self
            .meta
            .keys()
            .filter(|k| {
                !in_tabs.contains(*k)
                    && self.picker_meta.as_ref() != Some(*k)
                    && !self.tree.uses(k, &self.cache)
                    && !self
                        .meta_unanswered
                        .get(*k)
                        .is_some_and(|asked| asked.iter().any(|a| a.by != Asker::Completion))
            })
            .cloned()
            .collect();
        for key in unused {
            self.close_meta_workers(|k| *k == key);
            self.completion_worker_released(&key);
        }
    }

    /// The metadata worker of `key`, started (on `key`'s database) if
    /// needed; `None` when its connection is gone. An `interactive`
    /// request never goes to a quiet worker still connecting (it may not
    /// ask for the password or the SSH tunnel it waits for): that worker
    /// is closed and an interactive one takes its place, with the requests
    /// it had not answered. A quiet worker already connected serves it,
    /// as an interactive one from then on.
    pub(super) fn meta_worker(
        &mut self,
        key: &MetaKey,
        interactive: bool,
    ) -> Option<SessionHandle> {
        match self.meta.get_mut(key) {
            Some(w) if w.interactive || !interactive => return Some(w.handle.clone()),
            Some(w) if w.connected => {
                w.interactive = true;
                return Some(w.handle.clone());
            }
            _ => {}
        }
        let cfg = self.store.get(&key.conn).cloned()?;
        let replaced = self.meta.remove(key);
        if let Some(old) = &replaced {
            old.handle.send(SessionCommand::Close);
        }
        let id = self.next_session_id();
        let ctx = if interactive {
            self.unattended_ctx()
        } else {
            self.quiet_ctx()
        };
        let spec = SessionSpec::metadata(cfg, key.database.clone(), ctx, self.connect_timeout);
        let handle = spawn_session(&self.rt, id, spec, self.session_tx.clone());
        if replaced.is_some() {
            for a in self.meta_unanswered.get(key).into_iter().flatten() {
                handle.send(SessionCommand::LoadMetadata {
                    generation: a.generation,
                    request: a.request.clone(),
                });
            }
        }
        self.meta.insert(
            key.clone(),
            MetaWorker {
                handle: handle.clone(),
                interactive,
                connected: false,
            },
        );
        Some(handle)
    }

    /// Sends `request` to the metadata worker of `key`, starting it (on
    /// `key`'s database) if needed; the tree waits for its answer.
    pub(super) fn request_metadata(&mut self, key: &MetaKey, request: MetadataRequest) {
        self.send_meta(key, request, Asker::Tree, true);
    }

    /// Sends `request` for `by` to the metadata worker of `key` (see
    /// [`App::meta_worker`]) at the cache's current generation, and tracks
    /// it until answered. The picker and completion do not ask what is
    /// already being loaded, by a request whose answer is still taken (it
    /// serves them all); the tree always asks, as it always did, except for
    /// a table completion already asked for (on MongoDB, a sample of the
    /// person's documents): it takes that request over. Returns whether a
    /// worker took it (or the request it joined).
    pub(super) fn send_meta(
        &mut self,
        key: &MetaKey,
        request: MetadataRequest,
        by: Asker,
        interactive: bool,
    ) -> bool {
        if by != Asker::Picker && self.picker_meta.as_ref() == Some(key) {
            // Something else uses it too now.
            self.picker_meta = None;
        }
        let Some(h) = self.meta_worker(key, interactive) else {
            return false;
        };
        let generation = self.cache.generation(key);
        let cache = &self.cache;
        let sent = self.meta_unanswered.entry(key.clone()).or_default();
        let asked = sent
            .iter_mut()
            .find(|a| a.request == request && cache.takes(key, a.generation, &request));
        if let Some(asked) = asked {
            let sample = matches!(asked.request, MetadataRequest::Table { .. });
            if by != Asker::Tree {
                return true;
            }
            if sample && asked.by == Asker::Completion {
                asked.by = by;
                return true;
            }
        }
        h.send(SessionCommand::LoadMetadata {
            generation,
            request: request.clone(),
        });
        sent.push(Asked {
            generation,
            request,
            by,
        });
        true
    }

    /// Stops tracking the metadata worker of `key` (it stopped, or is
    /// being closed); returns the requests it never answered.
    fn forget_meta_worker(&mut self, key: &MetaKey) -> Vec<Asked> {
        if self.picker_meta.as_ref() == Some(key) {
            self.picker_meta = None;
        }
        self.meta.remove(key);
        self.meta_unanswered.remove(key).unwrap_or_default()
    }

    /// Key of the metadata worker with this session id.
    pub(super) fn meta_key(&self, id: SessionId) -> Option<MetaKey> {
        self.meta
            .iter()
            .find(|(_, w)| w.handle.id == id)
            .map(|(k, _)| k.clone())
    }

    /// Session id of the metadata worker of `key`, if one is running.
    pub fn metadata_session(&self, key: &MetaKey) -> Option<SessionId> {
        self.meta.get(key).map(|w| w.handle.id)
    }

    /// An event of the metadata worker of `key`. A quiet worker that
    /// cannot connect leaves what completion waited for as
    /// [`LoadState::NeedsLogin`] (no password, or no tunnel open) or
    /// [`LoadState::Failed`], and never asks or reports anything else.
    pub(super) fn on_meta_event(&mut self, key: &MetaKey, ev: SessionEvent) {
        let quiet = self.meta.get(key).is_some_and(|w| !w.interactive);
        match ev {
            SessionEvent::Connected { .. } => {
                if let Some(w) = self.meta.get_mut(key) {
                    w.connected = true;
                }
                self.completion_worker_connected(key);
            }
            SessionEvent::Metadata {
                generation,
                request,
                result,
            } => {
                let mut by = None;
                if let Some(sent) = self.meta_unanswered.get_mut(key) {
                    let asked = |a: &Asked| a.generation == generation && a.request == request;
                    if let Some(i) = sent.iter().position(asked) {
                        by = Some(sent.remove(i).by);
                    }
                }
                // An answer to a request sent before the cache of `key`
                // was cleared or refreshed is dropped, unseen (of a single
                // table: see `MetadataCache::detail_generation`).
                let current = match &result {
                    Ok(resp) => self.cache.apply(key, generation, resp.clone()),
                    Err(_) => self.cache.takes(key, generation, &request),
                };
                if !current {
                    return;
                }
                if request == MetadataRequest::Databases {
                    match &result {
                        Ok(MetadataResponse::Databases(list)) => {
                            self.fill_database_picker(key, list.clone());
                        }
                        Ok(_) => {}
                        Err(e) => {
                            self.fail_database_picker(key, &e.localized());
                        }
                    }
                    if self.picker_meta.as_ref() == Some(key) {
                        self.release_picker_worker(result.is_err());
                    }
                }
                if by == Some(Asker::Tree) {
                    self.tree.on_metadata(key, &request, &result);
                }
                self.completion_answer(key, &request, &result);
            }
            // Nobody asked for this load: nothing is asked, nothing shown.
            SessionEvent::ConnectFailed(e) if quiet => {
                for r in tree_requests(&self.forget_meta_worker(key)) {
                    self.tree.abandon(key, &r);
                }
                let state = if super::completion::needs_login(&e) {
                    LoadState::NeedsLogin
                } else {
                    LoadState::Failed(e.localized())
                };
                self.completion_worker_failed(key, &state);
            }
            SessionEvent::ConnectFailed(e) if super::connect::needs_password(&e) => {
                let asked = self.forget_meta_worker(key);
                let unanswered = tree_requests(&asked);
                let completion = asked.iter().any(|a| a.by == Asker::Completion)
                    && self.completion_asks_password(key);
                self.completion_worker_failed(key, &LoadState::NeedsLogin);
                if self.database_picker_password(key, &e) {
                    // The dialog brings the picker back; the tree asks
                    // again when its nodes are expanded again.
                    for r in &unanswered {
                        self.tree.abandon(key, r);
                    }
                    return;
                }
                let name = self.store.get(&key.conn).map(|c| c.name.clone());
                if unanswered.is_empty() {
                    // An explicit completion load: the dialog loads it
                    // again, unless another action waits for a password
                    // (a run, say), which it never replaces: once that
                    // one connects, what needs a login loads. Otherwise
                    // asked by a picker that is gone.
                    let free = self.modal.is_none() && self.pending_connect.is_none();
                    if let (true, true, Some(name)) = (completion, free, name) {
                        let samples = asked.into_iter().filter_map(|a| match a.request {
                            MetadataRequest::Table { schema, table } => Some((schema, table)),
                            _ => None,
                        });
                        let action = PendingConnect::Completion {
                            key: key.clone(),
                            samples: samples.collect(),
                        };
                        // Asked once: `completion_worker_failed` reset the
                        // flag, until the next explicit load.
                        self.ask_password(&key.conn, &name, &e, action);
                    }
                    return;
                }
                let mut asked = false;
                if let (Some(name), Some(request)) = (name, unanswered.first()) {
                    let action = PendingConnect::Metadata {
                        conn: key.conn.clone(),
                        database: key.database.clone(),
                        request: request.clone(),
                    };
                    asked = self.ask_password(&key.conn, &name, &e, action);
                }
                if asked {
                    // Only the first request is done again; the others
                    // are asked for again by expanding their nodes.
                    for r in unanswered.iter().skip(1) {
                        self.tree.abandon(key, r);
                    }
                } else {
                    let msg = e.localized();
                    self.tree.set_meta_error(key, msg.clone());
                    self.set_status(msg, MessageLevel::Error);
                }
            }
            // Given up (an SSH question declined): no error; expanding
            // again starts a new worker, which asks again.
            SessionEvent::ConnectFailed(DbError::Cancelled) => {
                let unanswered = tree_requests(&self.forget_meta_worker(key));
                for r in &unanswered {
                    self.tree.abandon(key, r);
                }
                self.completion_worker_failed(key, &LoadState::NeedsLogin);
                let picker = self.fail_database_picker(key, tr(Msg::ConnectAborted));
                if picker || !unanswered.is_empty() {
                    self.set_status(tr(Msg::ConnectAborted), MessageLevel::Warning);
                }
            }
            // The worker stopped; expanding again starts a new one.
            SessionEvent::ConnectFailed(e) => {
                self.drop_unverified_password(&key.conn, &e);
                let unanswered = tree_requests(&self.forget_meta_worker(key));
                let msg = e.localized();
                if !unanswered.is_empty() {
                    // The tree reports it: not again in the Output.
                    self.completion_quiet_failure(key);
                }
                self.completion_worker_failed(key, &LoadState::Failed(msg.clone()));
                self.fail_database_picker(key, &msg);
                if !unanswered.is_empty() {
                    self.tree.set_meta_error(key, msg.clone());
                    self.set_status(msg, MessageLevel::Error);
                }
            }
            SessionEvent::Disconnected { error, .. } => {
                self.meta_worker_ended(key, error.localized(), quiet);
            }
            SessionEvent::WorkerDied { message } => {
                let msg = trf(Msg::WorkerDied, &[("message", &message)]);
                self.meta_worker_ended(key, msg, quiet);
            }
            _ => {}
        }
    }

    /// The metadata worker of `key` lost its connection or died. A quiet
    /// one served only completion, which notes the failure in the Output.
    fn meta_worker_ended(&mut self, key: &MetaKey, msg: String, quiet: bool) {
        let tree = !tree_requests(&self.forget_meta_worker(key)).is_empty();
        if tree && !quiet {
            // The tree reports it: not again in the Output.
            self.completion_quiet_failure(key);
        }
        self.completion_worker_failed(key, &LoadState::Failed(msg.clone()));
        self.fail_database_picker(key, &msg);
        if quiet {
            return;
        }
        self.tree.set_meta_error(key, msg.clone());
        self.set_status(msg, MessageLevel::Error);
    }

    /// The list for the picker's database step could not be loaded for
    /// want of a password: the picker gives way to the password dialog,
    /// which brings it back (`PendingConnect::Databases`). Returns whether
    /// the picker was waiting on `key`.
    fn database_picker_password(&mut self, key: &MetaKey, e: &DbError) -> bool {
        if !self.picker_waits_on(key) {
            return false;
        }
        let Some(name) = self.store.get(&key.conn).map(|c| c.name.clone()) else {
            return false;
        };
        let picker = self.modal.take();
        let tab = self.tabs.active().id;
        if self.ask_password(&key.conn, &name, e, PendingConnect::Databases { tab }) {
            return true;
        }
        self.modal = picker;
        self.fail_database_picker(key, &e.localized())
    }

    /// Stops every metadata worker of `conn` and forgets its cache and
    /// tree state, and disconnects tabs using it so they reconnect with
    /// fresh settings.
    fn drop_connection_state(&mut self, conn: &str) {
        self.close_meta_workers(|k| k.conn == conn);
        self.cache.clear_conn(conn);
        // The server it reaches may be another one now.
        self.server_versions.remove(conn);
        self.completion_loads.retain(|k, _| k.conn != conn);
        self.tree.reset_conn(conn);
        self.close_sessions(|t| t.connection_id.as_deref() == Some(conn));
        self.ai_close_sessions_of(conn);
    }

    pub(super) fn persist_connections(&mut self) -> bool {
        if self.store_readonly {
            self.set_status(tr(Msg::ConnectionsReadOnly), MessageLevel::Error);
            return false;
        }
        if let Err(e) = self.store.save() {
            let msg = trf(Msg::ConnectionsSaveFailed, &[("msg", &format!("{e:#}"))]);
            self.set_status(msg, MessageLevel::Error);
            return false;
        }
        true
    }

    /// Saves a new or edited connection with the secrets typed in its
    /// form (see [`App::update_saved_password`]); returns whether it is in
    /// the store.
    pub(super) fn save_connection(&mut self, mut c: ConnectionConfig, typed: FormSecrets) -> bool {
        if self.store_readonly {
            self.set_status(tr(Msg::ConnectionsReadOnly), MessageLevel::Error);
            return false;
        }
        let previous = self.store.get(&c.id).cloned();
        // The AI notice the user accepted stays accepted through an edit.
        c.ai_notice_accepted = previous.as_ref().is_some_and(|p| p.ai_notice_accepted);
        c.ai_notice_accepted_for = previous
            .as_ref()
            .map(|p| p.ai_notice_accepted_for.clone())
            .unwrap_or_default();
        let name = c.name.clone();
        let id = c.id.clone();
        self.store.upsert(c.clone());
        if previous.is_some() {
            self.drop_connection_state(&id);
        }
        self.tree.set_connections(&self.store.connections);
        self.tree.reveal_conn(&id);
        let persisted = self.persist_connections();
        if persisted {
            self.set_status(
                trf(Msg::ConnectionSaved, &[("name", &name)]),
                MessageLevel::Info,
            );
        }
        self.update_saved_password(previous.as_ref(), &c, typed, persisted);
        true
    }

    /// Deletes a saved connection; tabs using it lose their connection.
    pub(super) fn delete_connection(&mut self, id: &str) {
        if self.store_readonly {
            self.set_status(tr(Msg::ConnectionsReadOnly), MessageLevel::Error);
            return;
        }
        self.drop_connection_state(id);
        self.verify_then_store.remove(id);
        let deleted = self.store.get(id).cloned();
        for t in self.tabs.iter_mut() {
            if t.connection_id.as_deref() == Some(id) {
                t.connection_id = None;
                t.database = None;
            }
        }
        self.store.remove(id);
        self.tree.set_connections(&self.store.connections);
        // The secrets go only once the file no longer has the connection.
        if self.persist_connections() {
            if let Some(c) = deleted {
                self.forget_deleted_password(&c);
            }
        }
    }
}

/// The database saved with `cfg` (`None` for SQLite and when unset).
fn configured_database(cfg: &ConnectionConfig) -> Option<String> {
    match &cfg.params {
        ConnectionParams::Network { database, .. } => database.clone(),
        ConnectionParams::Sqlite { .. } => None,
    }
}
