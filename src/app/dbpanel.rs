//! Saved connections, the connection picker and the Databases tree with its
//! per-connection metadata workers.

use super::keys::Action;
use super::layout::Focus;
use super::{App, PendingConnect};
use crate::config::connections::ConnectionConfig;
use crate::db::types::TxMode;
use crate::db::worker::{
    spawn_session, MetadataRequest, SessionCommand, SessionEvent, SessionId, SessionSpec,
};
use crate::i18n::{tr, trf, Msg};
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
        let action = match a {
            Action::DbToggle => self.tree.toggle_selected(&self.cache),
            Action::DbNewConnection => DbTreeAction::NewConnection,
            Action::DbEditConnection => conn.map_or(DbTreeAction::None, DbTreeAction::Edit),
            Action::DbDeleteConnection => conn.map_or(DbTreeAction::None, DbTreeAction::Delete),
            Action::DbReload => conn.map_or(DbTreeAction::None, DbTreeAction::Reload),
            _ => DbTreeAction::None,
        };
        self.tree_action(action);
    }

    /// Carries out what the Databases tree asked for.
    pub(super) fn tree_action(&mut self, action: DbTreeAction) {
        match action {
            DbTreeAction::None => {}
            DbTreeAction::Request { conn, request } => self.request_metadata(&conn, request),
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
            DbTreeAction::Reload(id) => {
                self.cache.clear(&id);
                self.tree.reset_conn(&id);
                if let Some((conn, request)) = self.tree.toggle(&NodeKey::Conn(id), &self.cache) {
                    self.request_metadata(&conn, request);
                }
            }
        }
    }

    /// Sends `request` to the metadata worker of `conn`, starting it if needed.
    pub(super) fn request_metadata(&mut self, conn: &str, request: MetadataRequest) {
        if !self.meta.contains_key(conn) {
            let Some(cfg) = self.store.get(conn).cloned() else {
                return;
            };
            let id = self.next_session_id();
            // Metadata never runs in a transaction of its own.
            let spec = SessionSpec {
                config: cfg,
                database: None,
                secrets: self.secrets.clone(),
                timeout: self.connect_timeout,
                mode: TxMode::Auto,
            };
            let handle = spawn_session(&self.rt, id, spec, self.session_tx.clone());
            self.meta.insert(conn.to_string(), handle);
        }
        if let Some(h) = self.meta.get(conn) {
            h.send(SessionCommand::LoadMetadata(request.clone()));
            self.meta_unanswered
                .entry(conn.to_string())
                .or_default()
                .push(request);
        }
    }

    /// Stops tracking the metadata worker of `conn` (it stopped, or is
    /// being closed); returns the requests it never answered.
    fn forget_meta_worker(&mut self, conn: &str) -> Vec<MetadataRequest> {
        self.meta.remove(conn);
        self.meta_unanswered.remove(conn).unwrap_or_default()
    }

    /// Connection id of the metadata worker with this session id.
    pub(super) fn meta_conn(&self, id: SessionId) -> Option<String> {
        self.meta
            .iter()
            .find(|(_, h)| h.id == id)
            .map(|(c, _)| c.clone())
    }

    pub(super) fn on_meta_event(&mut self, conn: &str, ev: SessionEvent) {
        match ev {
            SessionEvent::Metadata { request, result } => {
                if let Some(sent) = self.meta_unanswered.get_mut(conn) {
                    if let Some(i) = sent.iter().position(|r| *r == request) {
                        sent.remove(i);
                    }
                }
                if let Ok(resp) = &result {
                    self.cache.apply(conn, resp.clone());
                }
                self.tree.on_metadata(conn, &request, &result);
            }
            SessionEvent::ConnectFailed(e) if super::connect::needs_password(&e) => {
                let unanswered = self.forget_meta_worker(conn);
                let name = self.store.get(conn).map(|c| c.name.clone());
                let mut asked = false;
                if let (Some(name), Some(request)) = (name, unanswered.first()) {
                    let action = PendingConnect::Metadata {
                        conn: conn.to_string(),
                        database: None,
                        request: request.clone(),
                    };
                    asked = self.ask_password(conn, &name, &e, action);
                }
                if asked {
                    // Only the first request is done again; the others
                    // are asked for again by expanding their nodes.
                    for r in unanswered.iter().skip(1) {
                        self.tree.abandon(conn, r);
                    }
                } else {
                    let msg = e.localized();
                    self.tree.set_conn_error(conn, msg.clone());
                    self.set_status(msg, MessageLevel::Error);
                }
            }
            SessionEvent::ConnectFailed(e) | SessionEvent::Disconnected { error: e, .. } => {
                // The worker stopped; expanding again starts a new one.
                self.forget_meta_worker(conn);
                let msg = e.localized();
                self.tree.set_conn_error(conn, msg.clone());
                self.set_status(msg, MessageLevel::Error);
            }
            SessionEvent::WorkerDied { message: msg } => {
                self.forget_meta_worker(conn);
                self.tree.set_conn_error(conn, msg.clone());
                self.set_status(msg, MessageLevel::Error);
            }
            _ => {}
        }
    }

    /// Stops the metadata worker of `conn` and forgets its tree state, and
    /// disconnects tabs using it so they reconnect with fresh settings.
    fn drop_connection_state(&mut self, conn: &str) {
        if let Some(h) = self.meta.get(conn) {
            h.send(SessionCommand::Close);
        }
        self.forget_meta_worker(conn);
        self.cache.clear(conn);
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
