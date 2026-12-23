//! The Free mode (design §5.3, §5.4): the agent's session runs in a manual
//! transaction that only the user ends (`F7`/`F8` with the AI tab focused,
//! or the [`Modal::TxClose`] of an action that would end it), and the
//! statements the guard holds back wait for the user's consent
//! ([`Modal::AiConfirm`]).
//!
//! The mode always starts as Read-only (a new conversation, a restarted
//! app) and is never saved. Switching modes closes the agent's session, so
//! the next statement opens one for the new mode (SQLite reopens the file
//! read-write); going back to Read-only with a transaction open asks about
//! it first ([`AfterTx::AiReadOnly`]).

use super::mongo::TxLoss;
use super::{AgentSession, AiConv, Answer, Called, Confirm, PendingCall, PendingKind};
use crate::ai::conversation::CallNote;
use crate::ai::guard::AgentMode;
use crate::app::keys::Action;
use crate::app::tx::{AfterTx, TxTarget};
use crate::app::{App, Control};
use crate::config::connections::ConnectionParams;
use crate::db::types::TxState;
use crate::db::worker::{SessionCommand, SessionHandle, SessionId, TxOp};
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::lang::Language;
use crate::ui::ai_panel::AiBlocker;
use crate::ui::modal::{AiConfirmKind, Modal};
use crate::ui::statusbar::MessageLevel;

impl AgentSession {
    /// Whether it holds a transaction it reported: open (or failed,
    /// unknown), or with writes not yet ended (Free mode only).
    pub(super) fn held_tx(&self) -> bool {
        !self.read_only && (self.tx != TxState::Idle || self.writes > 0)
    }

    /// Whether its transaction is (or may be) open: reported open, with
    /// writes not yet ended, or a Free-mode statement still running whose
    /// `BEGIN` the worker reports only once it ends (as
    /// `EditorTab::has_open_tx` does for the editor).
    pub(super) fn tx_open(&self) -> bool {
        !self.read_only
            && (self.tx != TxState::Idle
                || self.writes > 0
                || matches!(
                    self.pending,
                    Some(PendingCall {
                        kind: PendingKind::Sql(_),
                        ..
                    })
                ))
    }
}

impl App {
    /// Whether the agent of tab `tab_id` has a transaction open (or may
    /// have).
    pub(in crate::app) fn ai_tx_open(&self, tab_id: u64) -> bool {
        self.ai
            .convs
            .get(&tab_id)
            .and_then(|c| c.session.as_ref())
            .is_some_and(AgentSession::tx_open)
    }

    /// The state of tab `tab_id`'s agent transaction, if it has a session:
    /// open too when a statement wrote and the worker has not reported yet.
    pub(in crate::app) fn ai_tx_state(&self, tab_id: u64) -> Option<TxState> {
        let s = self.ai.convs.get(&tab_id)?.session.as_ref()?;
        Some(match s.tx {
            TxState::Idle if s.held_tx() => TxState::Open,
            tx => tx,
        })
    }

    /// Whether the last statement of agent session `id` was one the user let
    /// commit its transaction.
    pub(in crate::app) fn ai_commit_agreed(&self, id: SessionId) -> bool {
        let mut sessions = self.ai.convs.values().filter_map(|c| c.session.as_ref());
        sessions.any(|s| {
            // On MongoDB the yes may be to a commit that fails: it counts
            // once the statement ended well.
            let ended = s.mongo.as_ref().is_none_or(|m| m.running.is_none());
            s.handle.id == id && s.implicit_commit && ended
        })
    }

    /// The active tab's agent transaction: how many statements wrote in
    /// it, when one is open (tests).
    #[doc(hidden)]
    pub fn ai_transaction(&self) -> Option<usize> {
        self.ai
            .convs
            .get(&self.tabs.active().id)
            .and_then(|c| c.session.as_ref())
            // On MongoDB a running statement is not one yet: only what the
            // worker reported is.
            .filter(|s| match s.mongo {
                Some(_) => s.held_tx(),
                None => s.tx_open(),
            })
            .map(|s| s.writes)
    }

    /// The worker of tab `tab_id`'s agent session, if one is open.
    pub(in crate::app) fn ai_session_handle(&self, tab_id: u64) -> Option<SessionHandle> {
        self.ai
            .convs
            .get(&tab_id)
            .and_then(|c| c.session.as_ref())
            .map(|s| s.handle.clone())
    }

    /// `F7` / `F8` with the AI tab focused: commits or rolls back the
    /// active tab's agent transaction.
    pub(in crate::app) fn ai_tx_command(&mut self, commit: bool) {
        let tab_id = self.tabs.active().id;
        let handle = self
            .ai
            .convs
            .get(&tab_id)
            .and_then(|c| c.session.as_ref())
            .filter(|s| s.tx_open())
            .map(|s| s.handle.clone());
        match handle {
            Some(h) => {
                self.ai_user_ends_tx(tab_id);
                h.send(if commit {
                    SessionCommand::Commit
                } else {
                    SessionCommand::Rollback
                });
            }
            None => self.set_status(tr(Msg::NoTransaction), MessageLevel::Warning),
        }
    }

    /// Before the user's Commit or Rollback goes to tab `tab_id`'s agent
    /// session: it runs once the statement that may be running ends, so an
    /// operation of that statement that waits for a yes gets a no.
    pub(in crate::app) fn ai_user_ends_tx(&mut self, tab_id: u64) {
        self.ai_answer_op(tab_id, None, false);
        if let Some(m) = self.ai_session_mut(tab_id).and_then(|s| s.mongo.as_mut()) {
            m.user_ends = true;
        }
    }

    /// The agent session of tab `tab_id` answered a transaction command:
    /// a Commit or Rollback that worked ends its transaction, the status
    /// says how it went, and an action waiting for it goes on. The rollback
    /// the app sent by itself for a failed transaction answers nobody: it
    /// only leaves the session without one.
    pub(super) fn ai_tx_done(
        &mut self,
        tab_id: u64,
        op: TxOp,
        result: &Result<(), DbError>,
    ) -> Control {
        let discarded = op == TxOp::Rollback
            && self
                .ai_session_mut(tab_id)
                .is_some_and(|s| std::mem::take(&mut s.discarding));
        if discarded {
            // How the transaction ended was reported already.
            match result {
                Ok(()) => self.ai_tx_ended(tab_id),
                Err(e) => self.set_status(e.localized(), MessageLevel::Error),
            }
            return Control::Continue;
        }
        let mut nothing_open = false;
        if let (TxOp::Commit | TxOp::Rollback, Some(s)) = (op, self.ai_session_mut(tab_id)) {
            let held = s.held_tx();
            if let Some(m) = &mut s.mongo {
                m.user_ends = false;
                nothing_open = !held;
            }
        }
        match (op, result) {
            (TxOp::Commit | TxOp::Rollback, Ok(())) if nothing_open => {
                // It waited for a statement that opened none, or lost it.
                let (msg, level) = self.nothing_to_end();
                self.set_status(msg, level);
            }
            (_, Err(e)) => {
                self.set_status(e.localized(), MessageLevel::Error);
                if op == TxOp::Commit {
                    self.ai_mongo_commit_failed(tab_id, e);
                }
            }
            (TxOp::Commit, Ok(())) => {
                self.ai_tx_ended(tab_id);
                self.set_status(tr(Msg::TxCommitted), MessageLevel::Info);
            }
            (TxOp::Rollback, Ok(())) => {
                self.ai_tx_ended(tab_id);
                self.set_status(tr(Msg::TxRolledBack), MessageLevel::Info);
            }
            (TxOp::SetMode | TxOp::UseDatabase, Ok(())) => {}
        }
        self.tx_done(tab_id, TxTarget::Agent, op, result)
    }

    /// Tab `tab_id`'s agent transaction ended without the user's commit
    /// or rollback (its session was lost, or the server rolled it back; on
    /// MongoDB also as `loss` says): the status says so, the header no
    /// longer shows it, and the model hears of it with the next tool result
    /// or question.
    pub(super) fn ai_tx_lost(&mut self, tab_id: u64, loss: TxLoss) {
        self.ai_tx_ended(tab_id);
        self.ai_note_tx(tab_id, &loss.for_model());
        match loss {
            TxLoss::Server => self.set_status(tr(Msg::TxLost), MessageLevel::Error),
            TxLoss::Because(msg) => self.set_status(tr(msg), MessageLevel::Error),
            // The transactions asked about heard it with the event that said
            // it.
            TxLoss::Said(_) => return self.asked_agent_tx_lost(tab_id, false),
        }
        self.asked_agent_tx_lost(tab_id, true);
    }

    /// Keeps `said`, about tab `tab_id`'s agent transaction, for the model.
    pub(super) fn ai_note_tx(&mut self, tab_id: u64, said: &str) {
        if let Some(c) = self.ai.convs.get_mut(&tab_id) {
            c.tx_note = Some(match c.tx_note.take() {
                None => said.to_string(),
                Some(n) if n.contains(said) => n,
                Some(n) => format!("{n}\n{said}"),
            });
        }
    }

    /// Tab `tab_id`'s agent transaction ended: nothing is pending in it
    /// (the worker's `TxState` follows).
    pub(in crate::app) fn ai_tx_ended(&mut self, tab_id: u64) {
        if let Some(s) = self.ai_session_mut(tab_id) {
            s.tx = TxState::Idle;
            s.writes = 0;
        }
    }

    /// Starts tab `tab_id`'s conversation over (its question stops, its
    /// session closes).
    pub(in crate::app) fn ai_drop_conversation(&mut self, tab_id: u64) {
        if let Some(c) = self.ai.convs.remove(&tab_id) {
            self.ai_drop_conv(c);
        }
    }

    /// Switches the active tab's agent between Read-only and Free mode
    /// (the conversation starts here if needed). Refused while a question
    /// runs; going back to Read-only with a transaction open asks about it
    /// first.
    pub(in crate::app) fn ai_toggle_mode(&mut self) {
        self.focus_ai();
        let tab = self.tabs.active();
        let tab_id = tab.id;
        let Some(conn_id) = tab
            .connection_id
            .clone()
            .filter(|id| self.store.get(id).is_some())
        else {
            let key = self.bindings.key_hint(Action::ChooseConnection);
            let msg = AiBlocker::NoConnection { key }.message(crate::i18n::locale());
            self.set_status(msg, MessageLevel::Warning);
            return;
        };
        let mongo = self.language_of(tab_id) == Language::MongoShell;
        let standalone = mongo && tab.manual_tx == Some(false);
        let c = self
            .ai
            .convs
            .entry(tab_id)
            .or_insert_with(|| AiConv::new(0, conn_id));
        let (busy, mode) = (c.task.is_some(), c.conv.mode);
        if busy {
            let key = self.bindings.key_hint(Action::Cancel);
            self.set_status(trf(Msg::AiBusy, &[("key", &key)]), MessageLevel::Warning);
            return;
        }
        match mode {
            // Its own session would find out, and refuse to open.
            AgentMode::ReadOnly if standalone => {
                self.set_status(tr(Msg::AiMongoStandalone), MessageLevel::Warning);
            }
            AgentMode::ReadOnly => self.ai_set_mode(tab_id, AgentMode::Free),
            AgentMode::Free if self.ai_tx_open(tab_id) => {
                let _ = self.after_tx(tab_id, AfterTx::AiReadOnly);
            }
            AgentMode::Free => self.ai_set_mode(tab_id, AgentMode::ReadOnly),
        }
    }

    /// Puts tab `tab_id`'s agent back in Read-only mode (its transaction
    /// already ended). Not while a question runs: closing its session
    /// would leave the call it waits for unanswered.
    pub(in crate::app) fn ai_read_only(&mut self, tab_id: u64) {
        if self.ai.convs.get(&tab_id).is_some_and(|c| c.task.is_some()) {
            let key = self.bindings.key_hint(Action::Cancel);
            self.set_status(trf(Msg::AiBusy, &[("key", &key)]), MessageLevel::Warning);
            return;
        }
        self.ai_set_mode(tab_id, AgentMode::ReadOnly);
    }

    /// Whether the end of tab `tab_id`'s agent transaction is awaited for
    /// a new conversation or Read-only mode (a question must not start
    /// meanwhile).
    pub(super) fn ai_tx_ending(&self, tab_id: u64) -> bool {
        let ai_action =
            |then: &AfterTx| matches!(then, AfterTx::AiReadOnly | AfterTx::AiNewConversation);
        self.tx_waits_on(tab_id, TxTarget::Agent)
            || matches!(&self.tx_resume, Some((t, then)) if *t == tab_id && ai_action(then))
    }

    /// Puts tab `tab_id`'s agent in `mode` (the model hears of it with the
    /// next question) and closes its session: the next statement opens one
    /// for the new mode.
    fn ai_set_mode(&mut self, tab_id: u64, mode: AgentMode) {
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return;
        };
        if c.conv.mode != mode {
            c.conv.toggle_mode();
        }
        let old = c.session.take();
        let conn_id = c.connection_id.clone();
        if let Some(s) = old {
            self.ai_close_session(&conn_id, s);
        }
    }

    /// `run_sql`'s statement needs the user's consent: the call waits for
    /// the [`Modal::AiConfirm`] (opened once no other dialog is).
    pub(super) fn ai_confirm_ask(
        &mut self,
        tab_id: u64,
        call: Called,
        kind: AiConfirmKind,
        sql: String,
    ) {
        if let Some(c) = self.ai.convs.get_mut(&tab_id) {
            c.confirm = Some(Confirm { call, kind, sql });
        }
    }

    /// After every event: shows the [`Modal::AiConfirm`] of the active
    /// tab's call that waits for one, once its AI tab is focused and no
    /// dialog is open (a key meant for the editor never answers it; until
    /// then the AI tab says the call waits), and closes one whose call no
    /// longer waits (its conversation is gone). The same for an operation of
    /// a MongoDB script that waits for a yes.
    pub(in crate::app) fn ai_show_confirm(&mut self) {
        self.ai_op_closed_with_panel();
        if let Some(Modal::AiConfirm { conv, op, .. }) = &self.modal {
            let mut convs = self.ai.convs.iter();
            let waits = convs.any(|(tab, c)| {
                c.id == *conv
                    && match op {
                        Some(op) => self.ai_op_question(*tab) == Some(op.question),
                        None => c.confirm.is_some(),
                    }
            });
            if !waits {
                self.modal = None;
            }
        }
        if self.modal.is_some() || !self.ai_focused() {
            return;
        }
        let tab = self.tabs.active();
        let Some(c) = self.ai.convs.get(&tab.id) else {
            return;
        };
        let cfg = self.store.get(&c.connection_id);
        let production = cfg.is_some_and(|cfg| cfg.production);
        let (kind, sql, op) = match (&c.confirm, self.ai_op_dialog(tab.id, production)) {
            (Some(w), _) => (w.kind, w.sql.clone(), None),
            (None, Some((kind, detail, op))) => (kind, detail, Some(op)),
            (None, None) => return,
        };
        let name = cfg.map_or(c.connection_id.as_str(), |cfg| cfg.name.as_str());
        // The database the session reported, else the one it opens: the
        // tab's, else the connection's default.
        let database = c
            .session
            .as_ref()
            .and_then(|s| s.connected_db.clone())
            .or_else(|| tab.database.clone())
            .or_else(|| match cfg.map(|cfg| &cfg.params) {
                Some(ConnectionParams::Network { database, .. }) => database.clone(),
                _ => None,
            });
        let connection = match database {
            Some(db) => format!("{name}/{db}"),
            None => name.to_string(),
        };
        self.modal = Some(Modal::AiConfirm {
            conv: c.id,
            kind,
            connection,
            sql,
            op,
        });
    }

    /// The user answered the [`Modal::AiConfirm`]: the statement runs
    /// (`approve`) or the agent is told the user declined it. A MongoDB
    /// script goes on, or stops.
    pub(in crate::app) fn ai_confirm_answered(&mut self, approve: bool) {
        let Some(Modal::AiConfirm { conv, op, .. }) = self.modal.take() else {
            return;
        };
        if let Some(op) = op {
            let mut convs = self.ai.convs.iter();
            if let Some((&tab, _)) = convs.find(|(_, c)| c.id == conv) {
                self.ai_answer_op(tab, Some(op.question), approve);
            }
            return;
        }
        let found = self
            .ai
            .convs
            .iter_mut()
            .find(|(_, c)| c.id == conv)
            .and_then(|(tab, c)| Some((*tab, c.confirm.take()?)));
        let Some((tab_id, w)) = found else {
            return;
        };
        if approve {
            let implicit = w.kind == AiConfirmKind::ImplicitCommit;
            self.ai_exec_sql(tab_id, w.call, w.sql, implicit);
        } else {
            w.call
                .answer(self, tab_id, Answer::refused(CallNote::Declined));
        }
    }
}
