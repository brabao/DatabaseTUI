//! Saved connections, the connection picker and the Databases tree with its
//! metadata workers: one per connection, or per database of a connection
//! for engines with a database level (opened when that database is
//! expanded).

use super::keys::Action;
use super::layout::Focus;
use super::{App, PendingConnect};
use crate::config::connections::ConnectionConfig;
use crate::db::types::TxMode;
use crate::db::worker::{
    spawn_session, MetadataRequest, SessionCommand, SessionEvent, SessionId, SessionSpec,
};
use crate::i18n::{tr, trf, Msg};
use crate::metadata::MetaKey;
use crate::secrets::Secret;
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

    /// Uses connection `index` for the active tab (reconnecting on change).
    pub(super) fn pick_connection(&mut self, index: usize) {
        let Some(id) = self.store.connections.get(index).map(|c| c.id.clone()) else {
            return;
        };
        let active = self.tabs.active().id;
        if self.tabs.active().connection_id.as_deref() != Some(id.as_str()) {
            self.close_sessions(|t| t.id == active);
            self.tabs.active_mut().connection_id = Some(id.clone());
        }
        if let Some(path) = self.tabs.active().path.clone() {
            self.remember_file_connection(&path, &id);
        }
        if std::mem::take(&mut self.run_after_pick) {
            self.execute();
        }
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
                self.modal = Some(Modal::ConnectionForm(ConnectionFormState::default()));
            }
            DbTreeAction::Edit(id) => {
                if let Some(c) = self.store.get(&id) {
                    self.modal = Some(Modal::ConnectionForm(ConnectionFormState::edit(c)));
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

    /// Sends `request` to the metadata worker of `key`, starting it (on
    /// `key`'s database) if needed.
    pub(super) fn request_metadata(&mut self, key: &MetaKey, request: MetadataRequest) {
        if !self.meta.contains_key(key) {
            let Some(cfg) = self.store.get(&key.conn).cloned() else {
                return;
            };
            let id = self.next_session_id();
            // Metadata never runs in a transaction of its own.
            let spec = SessionSpec {
                config: cfg,
                database: key.database.clone(),
                secrets: self.secrets.clone(),
                timeout: self.connect_timeout,
                mode: TxMode::Auto,
            };
            let handle = spawn_session(&self.rt, id, spec, self.session_tx.clone());
            self.meta.insert(key.clone(), handle);
        }
        if let Some(h) = self.meta.get(key) {
            h.send(SessionCommand::LoadMetadata(request.clone()));
            self.meta_unanswered
                .entry(key.clone())
                .or_default()
                .push(request);
        }
    }

    /// Stops tracking the metadata worker of `key` (it stopped, or is
    /// being closed); returns the requests it never answered.
    fn forget_meta_worker(&mut self, key: &MetaKey) -> Vec<MetadataRequest> {
        self.meta.remove(key);
        self.meta_unanswered.remove(key).unwrap_or_default()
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
            SessionEvent::Metadata { request, result } => {
                if let Some(sent) = self.meta_unanswered.get_mut(key) {
                    if let Some(i) = sent.iter().position(|r| *r == request) {
                        sent.remove(i);
                    }
                }
                if let Ok(resp) = &result {
                    self.cache.apply(key, resp.clone());
                }
                self.tree.on_metadata(key, &request, &result);
            }
            SessionEvent::ConnectFailed(e) if super::connect::needs_password(&e) => {
                let unanswered = self.forget_meta_worker(key);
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
            SessionEvent::ConnectFailed(e) | SessionEvent::Disconnected { error: e, .. } => {
                // The worker stopped; expanding again starts a new one.
                self.forget_meta_worker(key);
                let msg = e.localized();
                self.tree.set_meta_error(key, msg.clone());
                self.set_status(msg, MessageLevel::Error);
            }
            SessionEvent::WorkerDied { message: msg } => {
                self.forget_meta_worker(key);
                self.tree.set_meta_error(key, msg.clone());
                self.set_status(msg, MessageLevel::Error);
            }
            _ => {}
        }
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

    /// Saves a new or edited connection with the password typed in its
    /// form (see [`App::update_saved_password`]); returns whether it is in
    /// the store.
    pub(super) fn save_connection(
        &mut self,
        c: ConnectionConfig,
        password: Option<Secret>,
    ) -> bool {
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
        self.update_saved_password(previous.as_ref(), &c, password, persisted);
        true
    }

    /// Deletes a saved connection; tabs using it lose their connection.
    pub(super) fn delete_connection(&mut self, id: &str) {
        if self.store_readonly {
            self.set_status(tr(Msg::ConnectionsReadOnly), MessageLevel::Error);
            return;
        }
        self.drop_connection_state(id);
        if let Some(c) = self.store.get(id).cloned() {
            self.forget_deleted_password(&c);
        }
        for t in self.tabs.iter_mut() {
            if t.connection_id.as_deref() == Some(id) {
                t.connection_id = None;
            }
        }
        self.store.remove(id);
        self.tree.set_connections(&self.store.connections);
        self.persist_connections();
    }
}
