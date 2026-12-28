//! The Free mode (design §5.3, §5.4): the agent's session runs in a manual
//! transaction that only the user ends (`F7`/`F8` with the AI tab focused,
//! or the [`Modal::TxClose`] of an action that would end it), and the
//! statements the guard holds back wait for the user's consent
//! ([`Modal::AiConfirm`]).
//!
//! A yes is for the database that its dialog names. The session is asked where
//! it is before the question opens, after everything sent to it before, and
//! the statement goes out for that database only: the worker compares again
//! just before it starts ([`SessionCommand::ExecuteIn`]). Whatever moved the
//! session meanwhile (the tab, a choice that failed, the end of a transaction),
//! nothing runs and the question comes back with the name that is true. While
//! the server does not say where a `USE` left the session no SQL runs, asked
//! about or not; the second time in a row that it does not say, the model hears
//! that instead of the user ([`CallNote::DatabaseUnknown`]).
//!
//! The mode always starts as Read-only (a new conversation, a restarted
//! app) and is never saved. Switching modes closes the agent's session, so
//! the next statement opens one for the new mode (SQLite reopens the file
//! read-write); going back to Read-only with a transaction open asks about
//! it first ([`AfterTx::AiReadOnly`]).

use std::time::Instant;

use super::{
    AgentSession, AiConv, Answer, Approved, Called, Confirm, PendingCall, PendingKind, Unasked,
};
use crate::ai::conversation::{CallNote, TX_ROLLED_BACK};
use crate::ai::guard::AgentMode;
use crate::app::keys::Action;
use crate::app::tx::{AfterTx, TxTarget};
use crate::app::{App, Control};
use crate::db::types::TxState;
use crate::db::worker::{Place, SessionCommand, SessionHandle, SessionId, TxOp};
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::lang::Language;
use crate::ui::ai_panel::AiBlocker;
use crate::ui::modal::{AiBack, AiConfirmKind, Modal};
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

    /// What the call that waits for it is behind, if it did not start: the
    /// session itself, before the user is asked about a statement, or what was
    /// sent to it before.
    pub(super) fn before_call(&self) -> Option<Msg> {
        let p = self.pending.as_ref()?;
        let locates = matches!(&p.kind, PendingKind::Locate(_));
        let waits = p.behind > 0 || !self.connected || locates;
        waits.then_some(match self.connected {
            true => Msg::AiStatusWaitingTurn,
            false => Msg::AiStatusConnecting,
        })
    }

    /// Tells it to commit its transaction, or to undo it. The calls sent from
    /// now on wait for that.
    pub(super) fn end_tx(&mut self, commit: bool) {
        self.ending += 1;
        self.handle.send(match commit {
            true => SessionCommand::Commit,
            false => SessionCommand::Rollback,
        });
    }

    /// It answered an [`AgentSession::end_tx`]: the time of the call behind it
    /// starts, once no other was sent before that call.
    fn tx_answered(&mut self) {
        self.ending = self.ending.saturating_sub(1);
        if let Some(p) = self.pending.as_mut().filter(|p| p.behind > 0) {
            p.behind -= 1;
            if p.behind == 0 {
                p.since = Instant::now();
            }
        }
    }

    /// Whether it stays where it is, although the user chose `database` for
    /// the tab ([`App::ai_session`]).
    pub(super) fn stays(&self, database: Option<&String>) -> bool {
        self.tx_open() && (self.mongo.is_none() || database.is_none())
    }
}

impl AiConv {
    /// Whether the next statement goes to `chosen`, which the user chose for
    /// the tab since the session last went there.
    pub(super) fn follows(&self, chosen: Option<&String>) -> bool {
        let stays = self.session.as_ref().is_some_and(|s| s.stays(chosen));
        self.followed.as_ref().map(Option::as_ref) != Some(chosen) && !stays
    }

    /// Its session `s` closes: the next one opens where it was, or in the
    /// tab's database when nobody knows where that is.
    pub(super) fn left(&mut self, s: &AgentSession) {
        self.left_in.clone_from(&s.database);
        if s.unknown {
            self.followed = None;
        }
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
    /// commit its transaction, and did.
    pub(in crate::app) fn ai_commit_agreed(&self, id: SessionId) -> bool {
        let mut sessions = self.ai.convs.values().filter_map(|c| c.session.as_ref());
        // On MongoDB the yes may be to a commit that fails.
        sessions.any(|s| s.handle.id == id && (s.implicit_commit || s.mongo_all_saved()))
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
        match self.ai_tx_open(tab_id) {
            true => self.ai_user_ends_tx(tab_id, commit),
            false => self.set_status(tr(Msg::NoTransaction), MessageLevel::Warning),
        }
    }

    /// The user's Commit or Rollback goes to tab `tab_id`'s agent session:
    /// it runs once the statement that may be running ends, so an operation of
    /// that statement that waits for a yes gets a no before.
    pub(in crate::app) fn ai_user_ends_tx(&mut self, tab_id: u64, commit: bool) {
        self.ai_answer_op(tab_id, None, false);
        if let Some(s) = self.ai_session_mut(tab_id) {
            if let Some(m) = s.mongo.as_mut() {
                m.user_ends = Some(if commit { TxOp::Commit } else { TxOp::Rollback });
            }
            s.end_tx(commit);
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
        if let (TxOp::Commit | TxOp::Rollback, Some(s)) = (op, self.ai_session_mut(tab_id)) {
            s.tx_answered();
        }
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
                m.user_ends = None;
                nothing_open = !held;
                if held {
                    self.ai_mongo_user_ended(tab_id, op, result);
                }
            }
        }
        match (op, result) {
            (TxOp::Commit | TxOp::Rollback, Ok(())) if nothing_open => {
                // It waited for a statement that opened none, or lost it.
                let (msg, level) = self.nothing_to_end();
                self.set_status(msg, level);
            }
            (_, Err(e)) => self.set_status(e.localized(), MessageLevel::Error),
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
        // A script that failed meanwhile waited to say how this went.
        self.ai_failed_told(tab_id);
        self.tx_done(tab_id, TxTarget::Agent, op, result)
    }

    /// Tab `tab_id`'s agent transaction ended without the user's commit
    /// or rollback (its session was lost, or the server rolled it back): the
    /// status says so, the header no longer shows it, and the model hears of
    /// it with the next tool result or question. Not on MongoDB, which tells
    /// what became of each write ([`App::ai_mongo_gone`] and the others).
    pub(super) fn ai_tx_lost(&mut self, tab_id: u64) {
        self.ai_tx_ended(tab_id);
        if let Some(c) = self.ai.convs.get_mut(&tab_id) {
            c.tx_note = Some(TX_ROLLED_BACK.to_string());
        }
        self.set_status(tr(Msg::TxLost), MessageLevel::Error);
        self.asked_agent_tx_lost(tab_id, true);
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
        if let Some(mut s) = old {
            c.left(&s);
            // A statement that the user stopped may not have ended yet.
            self.ai_mongo_gone(tab_id, &mut s);
            self.ai_close_session(&conn_id, s);
        }
    }

    /// `run_sql`'s statement needs the user's consent, which is for one
    /// database: the session goes where the statement would run, and says
    /// where that is once it did everything sent before
    /// ([`App::ai_located`]). `back`: what its dialog says of the database;
    /// `unread`: the server did not say it the last time.
    pub(super) fn ai_confirm_ask(
        &mut self,
        tab_id: u64,
        call: Called,
        kind: AiConfirmKind,
        sql: String,
        back: Option<AiBack>,
        unread: bool,
    ) {
        let Some(cfg) = self.ai_connection(tab_id) else {
            return call.answer(self, tab_id, Answer::failed(CallNote::NoConnection));
        };
        let Some(handle) = self.ai_session(tab_id, &cfg) else {
            return call.answer(self, tab_id, Answer::failed(CallNote::NoSession));
        };
        self.next_run += 1;
        let id = self.next_run;
        handle.send(SessionCommand::Locate { id });
        let unasked = Unasked {
            id,
            kind,
            sql,
            back,
            unread,
        };
        self.ai_set_pending(tab_id, call.pending(PendingKind::Locate(Box::new(unasked))));
    }

    /// Tab `tab_id`'s agent session said that it is at `place`: the
    /// statement `id` waits for the [`Modal::AiConfirm`] that names it (opened
    /// once no other dialog is).
    pub(super) fn ai_located(&mut self, tab_id: u64, id: u64, place: Place) {
        let session = self.ai_session_mut(tab_id);
        let asked = session.and_then(|s| {
            s.pending
                .take_if(|p| matches!(&p.kind, PendingKind::Locate(u) if u.id == id))
        });
        let Some((PendingKind::Locate(u), call)) = asked.map(PendingCall::split) else {
            return;
        };
        let (database, back, unread) = match place {
            Place::In(database) => (database, u.back, false),
            Place::Unknown(e) if u.unread => {
                let note = CallNote::DatabaseUnknown(e.localized());
                return call.answer(self, tab_id, Answer::failed(note));
            }
            Place::Unknown(_) => (None, Some(AiBack::Unread), true),
        };
        if let Some(c) = self.ai.convs.get_mut(&tab_id) {
            c.conv.locate_call(call.item, database.clone());
            c.confirm = Some(Confirm {
                call,
                kind: u.kind,
                sql: u.sql,
                database,
                back,
                unread,
            });
        }
    }

    /// Statement `run_id` of tab `tab_id`'s agent did not run, because the
    /// session is at `place`. When the user approved it for another database
    /// they are asked again, unless the server keeps not saying where that is:
    /// then the model hears it, as of a statement that nobody was asked about.
    pub(super) fn ai_elsewhere(&mut self, tab_id: u64, run_id: u64, place: Place) {
        let session = self.ai_session_mut(tab_id);
        let sent = session.and_then(|s| {
            s.pending
                .take_if(|p| matches!(&p.kind, PendingKind::Sql(r) if r.run_id == run_id))
        });
        let Some((PendingKind::Sql(run), call)) = sent.map(PendingCall::split) else {
            return;
        };
        if let Some(s) = self.ai_session_mut(tab_id) {
            s.implicit_commit = false;
        }
        let (back, unread) = match (&place, &run.approved) {
            (Place::Unknown(e), None | Some(Approved { unread: true, .. })) => {
                let note = CallNote::DatabaseUnknown(e.localized());
                return call.answer(self, tab_id, Answer::failed(note));
            }
            (Place::Unknown(_), _) => (AiBack::Unread, true),
            // It names now the one that nobody knew.
            (Place::In(_), Some(Approved { unread: true, .. })) => (AiBack::Unread, false),
            (Place::In(_), _) => (AiBack::Moved, false),
        };
        if let Some(a) = run.approved {
            self.ai_confirm_ask(tab_id, call, a.kind, run.sql, Some(back), unread);
        }
    }

    /// The statement that waits for the user's yes would run in another
    /// database now (they chose one before the dialog could open): the
    /// session goes there first.
    fn ai_locate_again(&mut self, tab_id: u64) {
        let now = self.ai_database(tab_id);
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return;
        };
        // One without a name has nothing to compare.
        let left = |w: &mut Confirm| w.database.is_some() && now.is_some() && w.database != now;
        if let Some(w) = c.confirm.take_if(left) {
            self.ai_confirm_ask(tab_id, w.call, w.kind, w.sql, w.back, w.unread);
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
        self.ai_locate_again(self.tabs.active().id);
        let tab = self.tabs.active();
        let Some(c) = self.ai.convs.get(&tab.id) else {
            return;
        };
        let cfg = self.store.get(&c.connection_id);
        let production = cfg.is_some_and(|cfg| cfg.production);
        // An operation runs where its script is, which nothing else moves
        // until it ends.
        let here = c.session.as_ref().and_then(|s| s.database.clone());
        let back = c.confirm.as_ref().and_then(|w| w.back);
        let (kind, sql, op, database) = match (&c.confirm, self.ai_op_dialog(tab.id, production)) {
            (Some(w), _) => (w.kind, w.sql.clone(), None, w.database.clone()),
            (None, Some((kind, detail, op))) => (kind, detail, Some(op), here),
            (None, None) => return,
        };
        let name = cfg.map_or(c.connection_id.as_str(), |cfg| cfg.name.as_str());
        let connection = match database {
            Some(db) => format!("{name}/{db}"),
            None => name.to_string(),
        };
        self.modal = Some(Modal::AiConfirm {
            conv: c.id,
            kind,
            connection,
            back,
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
        let Some((tab_id, mut w)) = found else {
            return;
        };
        if approve {
            // The time the user took is not the statement's.
            w.call.since = Instant::now();
            let approved = Approved {
                kind: w.kind,
                database: w.database,
                unread: w.unread,
            };
            self.ai_exec_sql(tab_id, w.call, w.sql, Some(approved));
        } else {
            w.call
                .answer(self, tab_id, Answer::refused(CallNote::Declined));
        }
    }
}
