//! Saved connections, the tab's connection picker (connection, then
//! database for the network engines) and the Databases tree with its
//! metadata workers: one per connection, or per database of a connection
//! for engines with a database level (opened when that database is
//! expanded).

use super::connect::FormSecrets;
use super::keys::Action;
use super::layout::Focus;
use super::tx::AfterTx;
use super::{App, PendingConnect};
use crate::config::connections::{ConnectionConfig, ConnectionParams};
use crate::db::types::{DriverKind, TxMode};
use crate::db::worker::{
    spawn_session, MetadataRequest, MetadataResponse, SessionCommand, SessionEvent, SessionHandle,
    SessionId, SessionSpec,
};
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::metadata::{default_database, MetaKey};
use crate::ui::db_tree::{DbTreeAction, NodeKey};
use crate::ui::modal::{ConnectionFormState, Modal, ModalAction};
use crate::ui::statusbar::MessageLevel;

impl App {
    /// Opens the connection picker; `run_after` executes once one is chosen.
    pub(super) fn open_picker(&mut self, run_after: bool) {
        let current = self.tabs.active().connection_id.as_deref();
        let selected = current
            .and_then(|id| self.store.connections.iter().position(|c| c.id == id))
            .unwrap_or(0);
        self.run_after_pick = run_after;
        self.modal = Some(Modal::ConnectionPicker { selected });
    }

    /// Step 1 of the picker chose connection `index`: SQLite is used at
    /// once; the network engines go on to the database step.
    pub(super) fn pick_connection(&mut self, index: usize) {
        let Some(cfg) = self.store.connections.get(index).cloned() else {
            return;
        };
        let tab = self.tabs.active();
        if tab.connection_id.as_deref() != Some(cfg.id.as_str()) && tab.has_open_tx() {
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
            if let Some(h) = self.meta_worker(&key) {
                h.send(SessionCommand::LoadMetadata {
                    generation: self.cache.generation(&key),
                    request: MetadataRequest::Databases,
                });
                if started {
                    self.picker_meta = Some(key);
                }
            }
        }
    }

    /// Closes the metadata worker the picker started, when nothing else
    /// came to use it, once nothing waits for it: its list of databases
    /// came (it stays cached) or, with `failed`, will not, and the
    /// picker's database step does not wait for it.
    fn release_picker_worker(&mut self, failed: bool) {
        let Some(key) = self.picker_meta.clone() else {
            return;
        };
        let listed = failed || self.cache.databases(&key.conn).is_some();
        if !listed || self.picker_waits_on(&key) {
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
        let configured = match &cfg.params {
            ConnectionParams::Network { database, .. } => database.clone(),
            ConnectionParams::Sqlite { .. } => None,
        };
        current
            .or(configured)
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
        self.release_picker_worker(false);
        let tab = self.tabs.active();
        let database = match database {
            Some(db) => Some(db),
            None if tab.connection_id.as_deref() == Some(conn_id.as_str()) => tab.database.clone(),
            None => None,
        };
        self.use_connection(&conn_id, database);
    }

    /// The database step's `Esc`: back to step 1, on its connection.
    pub(super) fn database_picker_back(&mut self) {
        let Some(Modal::DatabasePicker { conn_id, .. }) = self.modal.take() else {
            return;
        };
        self.release_picker_worker(false);
        let selected = self
            .store
            .connections
            .iter()
            .position(|c| c.id == conn_id)
            .unwrap_or(0);
        self.modal = Some(Modal::ConnectionPicker { selected });
    }

    /// Uses connection `conn` and `database` for the active tab: a new
    /// connection closes its session; a new database closes it too
    /// (PostgreSQL, whose sessions are bound to one database) or is made
    /// current in it (MySQL/MariaDB `USE`, after which the tab follows the
    /// session). The database the session is already in changes nothing
    /// but the tab's label. A transaction in the way is asked about first
    /// ([`AfterTx`]). Then runs the tab when the picker was opened by `F5`.
    pub(super) fn use_connection(&mut self, conn: &str, database: Option<String>) {
        let Some(cfg) = self.store.get(conn).cloned() else {
            return;
        };
        let tab = self.tabs.active();
        let same_conn = tab.connection_id.as_deref() == Some(conn);
        // The session may be in the database without the tab naming it.
        let session_there =
            tab.session.is_some() && database.is_some() && tab.session_database == database;
        let changes = !same_conn || (tab.database != database && !session_there);
        let active = tab.id;
        if changes && tab.has_open_tx() {
            let then = if same_conn {
                AfterTx::SwitchDatabase(database)
            } else {
                AfterTx::SwitchConnection(conn.to_string())
            };
            let _ = self.after_tx(active, then);
            return;
        }
        if !same_conn {
            self.close_sessions(|t| t.id == active);
            let tab = self.tabs.active_mut();
            tab.connection_id = Some(conn.to_string());
            tab.database = database;
        } else if changes {
            self.switch_database(&cfg, database);
        } else if session_there {
            self.tabs.active_mut().database = database;
        }
        let tab = self.tabs.active();
        if let Some(path) = tab.path.clone() {
            let database = tab.database.clone();
            self.remember_file_connection(&path, conn, database);
        }
        if std::mem::take(&mut self.run_after_pick) {
            self.execute();
        }
    }

    /// Makes `database` the active tab's on its connection `cfg`.
    fn switch_database(&mut self, cfg: &ConnectionConfig, database: Option<String>) {
        let active = self.tabs.active().id;
        let use_in_session = match (&self.tabs.active().session, &database) {
            (Some(s), Some(db)) if matches!(cfg.kind, DriverKind::Mysql | DriverKind::Mariadb) => {
                Some((s.clone(), db.clone()))
            }
            _ => None,
        };
        match use_in_session {
            // The tab follows once the session confirms (`TxDone`).
            Some((s, db)) => {
                s.send(SessionCommand::UseDatabase(db.clone()));
                self.tabs.active_mut().use_pending = Some(db);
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
            Action::DbNewConnection => DbTreeAction::NewConnection,
            Action::DbEditConnection => conn.map_or(DbTreeAction::None, DbTreeAction::Edit),
            Action::DbDeleteConnection => conn.map_or(DbTreeAction::None, DbTreeAction::Delete),
            Action::DbReload => scope.map_or(DbTreeAction::None, DbTreeAction::Reload),
            _ => DbTreeAction::None,
        };
        self.tree_action(action);
    }

    /// Carries out what the Databases tree asked for.
    pub(super) fn tree_action(&mut self, action: DbTreeAction) {
        match action {
            DbTreeAction::None => {}
            DbTreeAction::Request { key, request } => self.request_metadata(&key, request),
            DbTreeAction::NewConnection => {
                self.modal = Some(Modal::ConnectionForm(Box::default()));
            }
            DbTreeAction::Edit(id) => {
                if let Some(c) = self.store.get(&id) {
                    self.modal = Some(Modal::ConnectionForm(Box::new(ConnectionFormState::edit(
                        c,
                    ))));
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
    /// is closed, for a database only that database's.
    fn reload_metadata(&mut self, key: MetaKey) {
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
        if let Some((key, request)) = self.tree.toggle(&node, &self.cache) {
            self.request_metadata(&key, request);
        }
    }

    /// Closes the metadata workers whose key matches; what they were
    /// still loading stops loading in the tree.
    fn close_meta_workers(&mut self, matches: impl Fn(&MetaKey) -> bool) {
        let keys: Vec<MetaKey> = self.meta.keys().filter(|k| matches(k)).cloned().collect();
        for key in keys {
            if let Some(h) = self.meta.get(&key) {
                h.send(SessionCommand::Close);
            }
            for r in self.forget_meta_worker(&key) {
                self.tree.abandon(&key, &r);
            }
        }
    }

    /// The metadata worker of `key`, started (on `key`'s database) if
    /// needed; `None` when its connection is gone.
    fn meta_worker(&mut self, key: &MetaKey) -> Option<SessionHandle> {
        if !self.meta.contains_key(key) {
            let cfg = self.store.get(&key.conn).cloned()?;
            let id = self.next_session_id();
            // Metadata never runs in a transaction of its own.
            let spec = SessionSpec {
                config: cfg,
                database: key.database.clone(),
                ctx: self.connect_ctx(),
                timeout: self.connect_timeout,
                mode: TxMode::Auto,
            };
            let handle = spawn_session(&self.rt, id, spec, self.session_tx.clone());
            self.meta.insert(key.clone(), handle);
        }
        self.meta.get(key).cloned()
    }

    /// Sends `request` to the metadata worker of `key`, starting it (on
    /// `key`'s database) if needed; the tree waits for its answer.
    pub(super) fn request_metadata(&mut self, key: &MetaKey, request: MetadataRequest) {
        if self.picker_meta.as_ref() == Some(key) {
            // The tree uses it too now.
            self.picker_meta = None;
        }
        if let Some(h) = self.meta_worker(key) {
            let generation = self.cache.generation(key);
            h.send(SessionCommand::LoadMetadata {
                generation,
                request: request.clone(),
            });
            self.meta_unanswered
                .entry(key.clone())
                .or_default()
                .push((generation, request));
        }
    }

    /// Stops tracking the metadata worker of `key` (it stopped, or is
    /// being closed); returns the requests it never answered.
    fn forget_meta_worker(&mut self, key: &MetaKey) -> Vec<MetadataRequest> {
        if self.picker_meta.as_ref() == Some(key) {
            self.picker_meta = None;
        }
        self.meta.remove(key);
        let sent = self.meta_unanswered.remove(key).unwrap_or_default();
        sent.into_iter().map(|(_, request)| request).collect()
    }

    /// Key of the metadata worker with this session id.
    pub(super) fn meta_key(&self, id: SessionId) -> Option<MetaKey> {
        self.meta
            .iter()
            .find(|(_, h)| h.id == id)
            .map(|(k, _)| k.clone())
    }

    /// Session id of the metadata worker of `key`, if one is running.
    pub fn metadata_session(&self, key: &MetaKey) -> Option<SessionId> {
        self.meta.get(key).map(|h| h.id)
    }

    pub(super) fn on_meta_event(&mut self, key: &MetaKey, ev: SessionEvent) {
        match ev {
            SessionEvent::Metadata {
                generation,
                request,
                result,
            } => {
                // Answers nobody tracked were asked by the picker.
                let mut tracked = false;
                if let Some(sent) = self.meta_unanswered.get_mut(key) {
                    let asked = |(g, r): &(u64, MetadataRequest)| *g == generation && *r == request;
                    if let Some(i) = sent.iter().position(asked) {
                        sent.remove(i);
                        tracked = true;
                    }
                }
                // An answer to a request sent before the cache of `key`
                // was cleared or refreshed is dropped, unseen.
                let current = match &result {
                    Ok(resp) => self.cache.apply(key, generation, resp.clone()),
                    Err(_) => generation >= self.cache.generation(key),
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
                if tracked {
                    self.tree.on_metadata(key, &request, &result);
                }
            }
            SessionEvent::ConnectFailed(e) if super::connect::needs_password(&e) => {
                let unanswered = self.forget_meta_worker(key);
                if self.database_picker_password(key, &e) {
                    // The dialog brings the picker back; the tree asks
                    // again when its nodes are expanded again.
                    for r in &unanswered {
                        self.tree.abandon(key, r);
                    }
                    return;
                }
                if unanswered.is_empty() {
                    return; // asked by a picker that is gone
                }
                let name = self.store.get(&key.conn).map(|c| c.name.clone());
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
                let unanswered = self.forget_meta_worker(key);
                for r in &unanswered {
                    self.tree.abandon(key, r);
                }
                let picker = self.fail_database_picker(key, tr(Msg::ConnectAborted));
                if picker || !unanswered.is_empty() {
                    self.set_status(tr(Msg::ConnectAborted), MessageLevel::Warning);
                }
            }
            // The worker stopped; expanding again starts a new one.
            SessionEvent::ConnectFailed(e) => {
                self.drop_unverified_password(&key.conn, &e);
                let unanswered = self.forget_meta_worker(key);
                let msg = e.localized();
                self.fail_database_picker(key, &msg);
                if !unanswered.is_empty() {
                    self.tree.set_meta_error(key, msg.clone());
                    self.set_status(msg, MessageLevel::Error);
                }
            }
            SessionEvent::Disconnected { error, .. } => {
                self.meta_worker_ended(key, error.localized());
            }
            SessionEvent::WorkerDied { message } => {
                self.meta_worker_ended(key, trf(Msg::WorkerDied, &[("message", &message)]));
            }
            _ => {}
        }
    }

    /// The metadata worker of `key` lost its connection or died.
    fn meta_worker_ended(&mut self, key: &MetaKey, msg: String) {
        self.forget_meta_worker(key);
        self.fail_database_picker(key, &msg);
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
        self.tree.reset_conn(conn);
        self.close_sessions(|t| t.connection_id.as_deref() == Some(conn));
    }

    fn persist_connections(&mut self) -> bool {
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
    pub(super) fn save_connection(&mut self, c: ConnectionConfig, typed: FormSecrets) -> bool {
        if self.store_readonly {
            self.set_status(tr(Msg::ConnectionsReadOnly), MessageLevel::Error);
            return false;
        }
        let previous = self.store.get(&c.id).cloned();
        let name = c.name.clone();
        let id = c.id.clone();
        self.store.upsert(c.clone());
        if previous.is_some() {
            self.drop_connection_state(&id);
        }
        self.tree.set_connections(&self.store.connections);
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
