//! Transactions in the UI: `F7` Commit, `F8` Rollback, the palette's
//! autocommit/manual toggle, the mode a tab's next session starts in, and
//! closing with a transaction open (plan decision 8).
//!
//! Nothing ends a transaction without asking (design §4, "Perder
//! trabalho"): closing a tab (`Ctrl+W`, `:q`, `:wq`), quitting, switching
//! the tab's connection or database, editing or deleting a connection in
//! use, and going back to autocommit first open a [`Modal::TxClose`] for
//! each tab with a transaction (in tab order). Its Commit or Rollback runs
//! in the tab's worker; the action goes on only once the worker answers
//! `TxDone` with success, within [`TX_WAIT`]. Only `:q!` rolls back
//! without asking (vim's "discard").
//!
//! A tab has two transactions to resolve ([`TxTarget`]): its editor's and,
//! in the AI tab's Free mode, its agent's (design §5.3), asked about in
//! that order. Starting a new conversation and going back to Read-only
//! mode involve only the agent's.

use std::time::{Duration, Instant};

use super::{App, Control};
use crate::config::connections::ConnectionConfig;
use crate::db::types::{TxMode, TxState};
use crate::db::worker::{SessionCommand, SessionHandle, TxOp};
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::lang::Language;
use crate::ui::modal::Modal;
use crate::ui::statusbar::MessageLevel;

use super::tabs::EditorTab;

/// How long the dialog's Commit or Rollback may take before the action
/// that waits for it is given up.
pub const TX_WAIT: Duration = Duration::from_secs(10);

/// Whose transaction, of an editor tab, a [`Modal::TxClose`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxTarget {
    /// The editor tab's own session.
    Editor,
    /// The session of the tab's AI agent (Free mode).
    Agent,
}

/// A Commit or Rollback sent by the [`Modal::TxClose`], waiting for its
/// `TxDone`.
#[derive(Debug)]
pub(super) struct TxWait {
    /// The tab whose worker got it.
    pub(super) tab: u64,
    /// Which of the tab's sessions got it.
    pub(super) target: TxTarget,
    /// [`TxOp::Commit`] or [`TxOp::Rollback`]: only its `TxDone` answers.
    pub(super) op: TxOp,
    /// What goes on once it succeeded.
    pub(super) then: AfterTx,
    /// When it was sent (given up after [`TX_WAIT`]).
    pub(super) since: Instant,
}

/// What waits for a tab's transaction to end (plan decision 8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterTx {
    /// Close the tab.
    CloseTab,
    /// Quit the app (every tab with a transaction asks, in order).
    Quit,
    /// Use the saved connection with this id for the tab.
    SwitchConnection(String),
    /// Use this database of the tab's connection (`None`: its default).
    SwitchDatabase(Option<String>),
    /// Save this edited connection (tabs using it reconnect).
    EditConnection(Box<ConnectionConfig>),
    /// Delete the saved connection with this id.
    DeleteConnection(String),
    /// Switch the tab from manual transactions to autocommit.
    ToggleMode,
    /// Start the tab's AI conversation over.
    AiNewConversation,
    /// Switch the tab's AI agent back to Read-only mode.
    AiReadOnly,
}

impl AfterTx {
    /// Whether the `target` transaction of tab `t` must end before this
    /// action, which was asked from tab `origin`.
    fn involves(&self, t: &EditorTab, target: TxTarget, origin: u64) -> bool {
        match self {
            AfterTx::ToggleMode => target == TxTarget::Editor && t.id == origin,
            AfterTx::AiNewConversation | AfterTx::AiReadOnly => {
                target == TxTarget::Agent && t.id == origin
            }
            AfterTx::CloseTab | AfterTx::SwitchConnection(_) | AfterTx::SwitchDatabase(_) => {
                t.id == origin
            }
            AfterTx::Quit => true,
            AfterTx::EditConnection(c) => t.connection_id.as_deref() == Some(c.id.as_str()),
            AfterTx::DeleteConnection(id) => t.connection_id.as_deref() == Some(id.as_str()),
        }
    }
}

impl App {
    /// On a MongoDB tab, which has no transactions yet, says so and returns
    /// true: the mode, commit and rollback do nothing there.
    fn refuse_mongo_tx(&mut self) -> bool {
        let mongo = self.language_of(self.tabs.active().id) == Language::MongoShell;
        if mongo {
            self.set_status(tr(Msg::MongoNoTransactions), MessageLevel::Info);
        }
        mongo
    }

    /// `F7` / `F8`: commits or rolls back the active tab's transaction (its
    /// agent's when the AI tab has the focus). The worker answers `TxDone`
    /// (and the new `TxState`).
    pub(super) fn tx_command(&mut self, commit: bool) {
        if self.ai_focused() {
            return self.ai_tx_command(commit);
        }
        if self.refuse_mongo_tx() {
            return;
        }
        let tab = self.tabs.active();
        // Conservative (see `EditorTab::has_open_tx`): during a manual
        // session's statement the worker has not reported its BEGIN yet.
        match &tab.session {
            Some(s) if tab.has_open_tx() => s.send(if commit {
                SessionCommand::Commit
            } else {
                SessionCommand::Rollback
            }),
            _ => self.set_status(tr(Msg::NoTransaction), MessageLevel::Warning),
        }
    }

    /// The mode tab `tab`'s next session starts in: the one the user chose
    /// for its connection, else the connection's initial mode (manual on
    /// production by default), else autocommit.
    pub(super) fn next_session_mode(&self, tab: &EditorTab) -> TxMode {
        let Some(conn) = tab.connection_id.as_deref() else {
            return TxMode::Auto;
        };
        match &tab.chosen_mode {
            Some((c, m)) if c == conn => *m,
            _ => self
                .store
                .get(conn)
                .map_or(TxMode::Auto, ConnectionConfig::initial_tx_mode),
        }
    }

    /// Shows, on tabs without a session, the mode their next session
    /// starts in (the `MANUAL` indicator), and forgets a mode chosen for a
    /// connection the tab no longer uses (coming back to it starts in its
    /// initial mode again). Run after every event.
    pub(super) fn sync_idle_tx_modes(&mut self) {
        for t in self.tabs.iter_mut() {
            if t.chosen_mode
                .as_ref()
                .is_some_and(|(c, _)| t.connection_id.as_deref() != Some(c.as_str()))
            {
                t.chosen_mode = None;
            }
        }
        let modes: Vec<(u64, TxMode)> = self
            .tabs
            .iter()
            .filter(|t| t.session.is_none())
            .map(|t| (t.id, self.next_session_mode(t)))
            .collect();
        for (id, mode) in modes {
            if let Some(t) = self.tabs.get_mut(id) {
                t.tx_mode = mode;
            }
        }
    }

    /// The palette's "Toggle autocommit/manual" on the active tab. Going
    /// back to autocommit with a transaction open asks first.
    pub(super) fn toggle_tx_mode(&mut self) {
        if self.refuse_mongo_tx() {
            return;
        }
        let tab = self.tabs.active();
        if tab.tx_mode == TxMode::Manual && tab.has_open_tx() {
            let id = tab.id;
            let _ = self.after_tx(id, AfterTx::ToggleMode);
            return;
        }
        self.toggle_tx_mode_now();
    }

    /// Switches the active tab's mode: in its session, or for the next one
    /// on its connection.
    fn toggle_tx_mode_now(&mut self) {
        let tab = self.tabs.active_mut();
        let next = match tab.tx_mode {
            TxMode::Auto => TxMode::Manual,
            TxMode::Manual => TxMode::Auto,
        };
        match &tab.session {
            // The tab follows the session's `TxState`.
            Some(s) => s.send(SessionCommand::SetTxMode(next)),
            None => {
                let Some(conn) = tab.connection_id.clone() else {
                    // Nothing to remember it for: the picker comes first.
                    self.open_picker(None);
                    return;
                };
                tab.chosen_mode = Some((conn, next));
                tab.tx_mode = next;
            }
        }
        let name = match next {
            TxMode::Auto => Msg::TxModeAutoName,
            TxMode::Manual => Msg::TxModeManualName,
        };
        self.set_status(
            trf(Msg::TxModeNow, &[("name", &tr(name))]),
            MessageLevel::Info,
        );
    }

    /// Whether the `target` transaction of tab `t` is (or may be) open.
    fn tx_open(&self, t: &EditorTab, target: TxTarget) -> bool {
        match target {
            TxTarget::Editor => t.has_open_tx(),
            TxTarget::Agent => self.ai_tx_open(t.id),
        }
    }

    /// Whether tab `id` has a transaction open, its editor's or its
    /// agent's.
    pub(super) fn tab_in_tx(&self, id: u64) -> bool {
        self.tabs
            .get(id)
            .is_some_and(|t| self.tx_open(t, TxTarget::Editor) || self.tx_open(t, TxTarget::Agent))
    }

    /// Does `then` (asked from tab `origin`) once no transaction it
    /// involves is open: the first one (in tab order, a tab's editor
    /// before its agent) opens the [`Modal::TxClose`]. While another
    /// Commit/Rollback is awaited (or its action is deferred), an action
    /// that needs to ask is refused instead.
    pub(super) fn after_tx(&mut self, origin: u64, then: AfterTx) -> Control {
        let asking = self.tabs.iter().find_map(|t| {
            [TxTarget::Editor, TxTarget::Agent]
                .into_iter()
                .find(|&target| then.involves(t, target, origin) && self.tx_open(t, target))
                .map(|target| (t.id, target, t.title.clone()))
        });
        if asking.is_some() && self.tx_busy() {
            self.refuse_while_busy();
            self.tx_given_up();
            return Control::Continue;
        }
        if let Some((tab, target, tab_title)) = asking {
            self.modal = Some(Modal::TxClose {
                tab,
                tab_title,
                target,
                then,
            });
            return Control::Continue;
        }
        self.finish_after_tx(origin, then)
    }

    /// The session of tab `tab` that holds its `target` transaction.
    fn tx_session(&self, tab: u64, target: TxTarget) -> Option<SessionHandle> {
        match target {
            TxTarget::Editor => self.tabs.get(tab).and_then(|t| t.session.clone()),
            TxTarget::Agent => self.ai_session_handle(tab),
        }
    }

    /// The [`Modal::TxClose`] chose Commit (or Rollback): sends it to the
    /// session that holds the transaction and waits for its `TxDone`.
    pub(super) fn tx_close_chosen(&mut self, commit: bool) -> Control {
        let Some(Modal::TxClose {
            tab, target, then, ..
        }) = self.modal.take()
        else {
            return Control::Continue;
        };
        let Some(s) = self.tx_session(tab, target) else {
            // The session is gone, and its transaction with it.
            return self.after_tx(tab, then);
        };
        s.send(if commit {
            SessionCommand::Commit
        } else {
            SessionCommand::Rollback
        });
        let op = if commit { TxOp::Commit } else { TxOp::Rollback };
        self.tx_wait = Some(TxWait {
            tab,
            target,
            op,
            then,
            since: Instant::now(),
        });
        self.set_status(tr(Msg::TxBusy), MessageLevel::Info);
        Control::Continue
    }

    /// `Esc` on the [`Modal::TxClose`]: the action is given up.
    pub(super) fn tx_close_cancelled(&mut self) {
        if let Some(Modal::TxClose { .. }) = self.modal.take() {
            self.tx_given_up();
        }
    }

    /// Whether a Commit/Rollback of the [`Modal::TxClose`] is awaited, or
    /// the action after it waits for a modal to close.
    pub(super) fn tx_busy(&self) -> bool {
        self.tx_wait.is_some() || self.tx_resume.is_some()
    }

    /// Whether the `target` session of tab `id` waits for the dialog's
    /// Commit/Rollback (it must not run anything meanwhile).
    pub(super) fn tx_waits_on(&self, id: u64, target: TxTarget) -> bool {
        self.tx_wait
            .as_ref()
            .is_some_and(|w| w.tab == id && w.target == target)
    }

    /// Says an action was not done because a Commit/Rollback is awaited.
    pub(super) fn refuse_while_busy(&mut self) {
        self.set_status(tr(Msg::TxBusyRefused), MessageLevel::Warning);
    }

    /// After every event: gives up a Commit/Rollback that took too long
    /// (or whose tab or session is gone), goes on with an action deferred
    /// while a modal was open, and brings back the connection form of an
    /// edit that was given up. May end the app (a deferred quit).
    pub(super) fn tx_after_event(&mut self) -> Control {
        self.check_tx_wait();
        if self.modal.is_some() || self.tx_wait.is_some() {
            return Control::Continue;
        }
        if let Some((origin, then)) = self.tx_resume.take() {
            return self.after_tx(origin, then);
        }
        // An edit's form still held when nothing waits: the save was given
        // up; the form comes back as it was typed.
        if let Some(f) = self.tx_form.take() {
            self.modal = Some(Modal::ConnectionForm(Box::new(f)));
        }
        Control::Continue
    }

    /// The `target` session of tab `tab_id` answered a transaction command:
    /// the action waiting for it goes on (success) or is given up (the
    /// status shows the error). A `UseDatabase` that worked names the tab's
    /// database.
    pub(super) fn tx_done(
        &mut self,
        tab_id: u64,
        target: TxTarget,
        op: TxOp,
        result: &Result<(), DbError>,
    ) -> Control {
        if op == TxOp::UseDatabase && target == TxTarget::Editor {
            let Some(tab) = self.tabs.get_mut(tab_id) else {
                return Control::Continue;
            };
            let db = tab.use_pending.take();
            if result.is_ok() && db.is_some() {
                tab.database = db.clone();
                if let (Some(path), Some(conn)) = (tab.path.clone(), tab.connection_id.clone()) {
                    self.remember_file_connection(&path, &conn, db);
                }
            }
            return Control::Continue;
        }
        let waited = self
            .tx_wait
            .as_ref()
            .is_some_and(|w| w.tab == tab_id && w.target == target && w.op == op);
        if !waited {
            return Control::Continue;
        }
        let Some(TxWait { then, .. }) = self.tx_wait.take() else {
            return Control::Continue;
        };
        if result.is_err() {
            self.tx_given_up();
            return Control::Continue;
        }
        // The worker's `TxState` (Idle) follows; the next question must
        // not find this transaction again.
        match target {
            TxTarget::Editor => {
                if let Some(tab) = self.tabs.get_mut(tab_id) {
                    tab.tx = TxState::Idle;
                }
            }
            TxTarget::Agent => self.ai_tx_ended(tab_id),
        }
        if self.modal.is_some() {
            // Opened by the user while waiting: never replaced. The action
            // goes on once it closes.
            self.tx_resume = Some((tab_id, then));
            return Control::Continue;
        }
        self.after_tx(tab_id, then)
    }

    /// Gives up the action waiting for a Commit/Rollback that took longer
    /// than [`TX_WAIT`], or whose tab or session is gone.
    fn check_tx_wait(&mut self) {
        let Some(w) = &self.tx_wait else {
            return;
        };
        let gone = self.tx_session(w.tab, w.target).is_none();
        let late = w.since.elapsed() >= TX_WAIT;
        if !gone && !late {
            return;
        }
        self.tx_wait = None;
        if late && !gone {
            self.set_status(tr(Msg::TxWaitTimeout), MessageLevel::Error);
        }
        self.tx_given_up();
    }

    /// `:q!`: rolls back tab `id`'s transactions (its editor's and its
    /// agent's) without asking. The workers are closed right after, so a
    /// rollback that fails changes nothing: the connection ends and the
    /// server undoes the transaction.
    pub(super) fn rollback_quietly(&mut self, id: u64) {
        let Some(t) = self.tabs.get(id) else {
            return;
        };
        for target in [TxTarget::Editor, TxTarget::Agent] {
            if self.tx_open(t, target) {
                if let Some(s) = self.tx_session(id, target) {
                    s.send(SessionCommand::Rollback);
                }
            }
        }
    }

    /// The action waiting for a transaction will not happen. An edited
    /// connection's form stays in `tx_form` and comes back as it was typed
    /// once no modal is open ([`App::tx_after_event`]).
    fn tx_given_up(&mut self) {
        self.run_after_pick = None;
    }

    /// Does `then`, asked from tab `origin`, now that no transaction is in
    /// the way.
    fn finish_after_tx(&mut self, origin: u64, then: AfterTx) -> Control {
        match then {
            AfterTx::CloseTab => self.close_tab_asking(origin),
            AfterTx::Quit => return self.quit_asking(),
            AfterTx::SwitchConnection(id) => {
                let index = self.store.connections.iter().position(|c| c.id == id);
                match index {
                    Some(i) if self.activate(origin) => self.pick_connection(i),
                    _ => self.run_after_pick = None,
                }
            }
            AfterTx::SwitchDatabase(db) => {
                if self.activate(origin) {
                    if let Some(conn) = self.tabs.active().connection_id.clone() {
                        self.use_connection(&conn, db);
                    }
                }
            }
            AfterTx::EditConnection(c) => {
                let typed = self
                    .tx_form
                    .take()
                    .as_ref()
                    .map(super::connect::FormSecrets::of)
                    .unwrap_or_default();
                self.save_edited_connection(*c, typed);
            }
            AfterTx::DeleteConnection(id) => self.delete_connection(&id),
            AfterTx::ToggleMode => {
                if self.activate(origin) {
                    self.toggle_tx_mode_now();
                }
            }
            AfterTx::AiNewConversation => self.ai_drop_conversation(origin),
            AfterTx::AiReadOnly => self.ai_read_only(origin),
        }
        Control::Continue
    }

    /// Makes tab `id` the active one; false when it is gone.
    fn activate(&mut self, id: u64) -> bool {
        let index = self.tabs.iter().position(|t| t.id == id);
        match index {
            Some(i) => {
                self.tabs.set_active(i);
                true
            }
            None => {
                self.run_after_pick = None;
                false
            }
        }
    }
}
