//! The agent's session on a MongoDB connection: its transaction and its
//! questions.
//!
//! **The transaction.** Only what the worker reports ([`TxState`]) says
//! whether there is one. There is no savepoint: an error or a statement
//! that takes too long loses everything the user has not confirmed, so the
//! app rolls back after any of them, even when the session still reports
//! the transaction open. A declined question is no error: it leaves the
//! transaction as it was. Why a transaction ended may only be known when the
//! statement that was running fails, so a state reported meanwhile waits for
//! it ([`MongoTx::reported`]).
//!
//! **The questions.** An operation that would run outside the transaction,
//! or that production asks about, waits in the worker for a yes
//! ([`Modal::AiConfirm`](crate::ui::modal::Modal::AiConfirm)). The time it
//! waits does not count in the statement's limit. The answer is a no when
//! the AI tab is closed, and when the transaction is about to end; a stopped
//! question and a dropped conversation cancel the statement, which is one
//! too.

use std::time::{Duration, Instant};

use super::{AgentSession, PendingCall, PendingKind, SqlRun};
use crate::ai::conversation::{CallNote, TX_MAYBE_SAVED, TX_ROLLED_BACK, TX_SAVED};
use crate::app::App;
use crate::db::mongo::barrier::OpClass;
use crate::db::mongo::session::AGENT_STANDALONE;
use crate::db::types::{ExecSummary, StatementKind, TxState};
use crate::db::worker::{SessionCommand, SessionEvent};
use crate::db::DbError;
use crate::i18n::{text, tr, Locale, Msg};
use crate::ui::modal::{AgentOp, AiConfirmKind, OpNotes, OpWait};
use crate::ui::statusbar::MessageLevel;

/// What only the agent's session on a MongoDB connection keeps.
#[derive(Debug, Default)]
pub(super) struct MongoTx {
    /// The statement the worker started, until it says how it ended. Not one
    /// only sent: what the one before did to the transaction may be reported
    /// after that.
    pub(super) running: Option<u64>,
    /// The state reported while it runs, other than open: what it means, the
    /// end of the statement says.
    reported: Option<TxState>,
    /// Why the state reported next is what it is, for the model; the status
    /// bar already says it.
    why: Option<String>,
    /// The user already asked for the end of the transaction, which waits for
    /// the statement.
    pub(super) user_ends: bool,
}

/// An operation of the agent's script that waits for the user's yes. The
/// answer goes to the worker: here are only the data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AskedOp {
    /// The question.
    id: u64,
    /// The operation as it will be sent.
    detail: String,
    /// What it does.
    class: OpClass,
    /// It runs outside the transaction.
    leaves_tx: bool,
    /// It commits what the transaction holds before it runs.
    saves_earlier: bool,
    /// Its collection is capped.
    capped: bool,
    /// When it was asked.
    at: Instant,
}

/// How an agent's transaction ended without the user's commit or rollback.
pub(super) enum TxLoss {
    /// The server undid it, or its session is gone.
    Server,
    /// As the status bar already says; for the model, why.
    Said(String),
    /// As this message says.
    Because(Msg),
}

impl TxLoss {
    /// What the model is told of it.
    pub(super) fn for_model(&self) -> String {
        match self {
            TxLoss::Because(Msg::MongoCommitUnknown) => TX_MAYBE_SAVED.to_string(),
            TxLoss::Said(why) => format!("{TX_ROLLED_BACK} {why}"),
            TxLoss::Because(msg @ Msg::MongoTxExpired) => {
                format!("{TX_ROLLED_BACK} {}", text(Locale::En, *msg))
            }
            TxLoss::Server | TxLoss::Because(_) => TX_ROLLED_BACK.to_string(),
        }
    }
}

impl SqlRun {
    /// How long, until `now`, it waited for answers of the user.
    pub(super) fn waited_until(&self, now: Instant) -> Duration {
        let open = self.question.as_ref();
        self.waited + open.map_or(Duration::ZERO, |q| now.saturating_duration_since(q.at))
    }
}

/// Whether statements of this kind write.
fn writes(kind: StatementKind) -> bool {
    matches!(
        kind,
        StatementKind::Insert | StatementKind::Update | StatementKind::Delete | StatementKind::Ddl
    )
}

impl App {
    /// What a [`SessionEvent::ConnectFailed`] of the agent's session of a
    /// MongoDB connection is called: the Free mode does not exist on a
    /// standalone server, which the status bar says too.
    pub(super) fn ai_connect_failed(&mut self, e: &DbError) -> CallNote {
        match e {
            DbError::Unsupported(why) if *why == AGENT_STANDALONE => {
                self.set_status(tr(Msg::AiMongoStandalone), MessageLevel::Warning);
                CallNote::Standalone
            }
            e => CallNote::Db(e.localized()),
        }
    }

    /// Before event `ev` of tab `tab_id`'s agent session is applied: what
    /// was kept for the event right after another goes when it is not that
    /// one.
    pub(super) fn ai_mongo_event(&mut self, tab_id: u64, ev: &SessionEvent) {
        let Some(s) = self.ai_session_mut(tab_id) else {
            return;
        };
        let Some(m) = &mut s.mongo else {
            return;
        };
        match ev {
            SessionEvent::TxState { .. } => {}
            SessionEvent::TxNotice(msg) => m.why = Some(text(Locale::En, *msg).to_string()),
            _ => {
                m.why = None;
                // A statement the user let commit ended well, and so did what
                // it said of the transaction.
                if m.running.is_none() {
                    s.implicit_commit = false;
                }
                if let SessionEvent::Started { run_id, .. } = ev {
                    m.running = Some(*run_id);
                }
            }
        }
    }

    /// The transaction of tab `tab_id`'s agent session is now `state`.
    pub(super) fn ai_mongo_tx_state(&mut self, tab_id: u64, state: TxState) {
        let Some(s) = self.ai_session_mut(tab_id) else {
            return;
        };
        let Some(m) = &mut s.mongo else {
            return;
        };
        let why = m.why.take();
        if state == TxState::Open {
            m.reported = None;
            s.tx = state;
            s.writes = s.writes.max(1);
            return;
        }
        if m.running.is_some() && why.is_none() {
            m.reported = Some(state);
            return;
        }
        let lost = match state {
            TxState::Idle => s.held_tx() && !s.implicit_commit,
            TxState::Failed => true,
            TxState::Open | TxState::Unknown => false,
        };
        s.tx = state;
        if state == TxState::Idle {
            s.writes = 0;
        }
        if state == TxState::Failed {
            s.discard();
        }
        if lost {
            self.ai_tx_lost(tab_id, why.map_or(TxLoss::Server, TxLoss::Said));
        }
    }

    /// The Commit of tab `tab_id`'s agent transaction failed with `e`, as the
    /// status bar says: the state reported next is about that.
    pub(super) fn ai_mongo_commit_failed(&mut self, tab_id: u64, e: &DbError) {
        if let Some(m) = self.ai_session_mut(tab_id).and_then(|s| s.mongo.as_mut()) {
            m.why = Some(e.localized());
        }
    }

    /// Statement `run_id` of tab `tab_id`'s agent session ended well.
    pub(super) fn ai_mongo_done(&mut self, tab_id: u64, run_id: u64, summary: &ExecSummary) {
        let Some(s) = self.ai_session_mut(tab_id) else {
            return;
        };
        let Some(m) = s.mongo.as_mut().filter(|m| m.running == Some(run_id)) else {
            return;
        };
        m.running = None;
        m.reported = None;
        let saved = s.implicit_commit;
        if saved {
            // What came before is saved. Another one may be open since: then
            // no state follows.
            s.writes = 0;
        }
        if s.tx != TxState::Idle && writes(summary.kind) {
            s.writes += 1;
        }
        if saved {
            self.ai_note_tx(tab_id, TX_SAVED);
        }
    }

    /// Statement `run_id` of tab `tab_id`'s agent session failed with
    /// `error`, before the model is told: what became of the transaction.
    pub(super) fn ai_mongo_failed(&mut self, tab_id: u64, run_id: u64, error: &DbError) {
        let run = self.ai_run_mut(tab_id, run_id);
        let waits = run.is_some();
        let kept = run.is_some_and(|r| r.kept.is_some());
        let Some(s) = self.ai_session_mut(tab_id) else {
            return;
        };
        let held = s.held_tx();
        // One that was cancelled before it started is an error too.
        let its = |m: &&mut MongoTx| waits || m.running == Some(run_id);
        let Some(m) = s.mongo.as_mut().filter(its) else {
            return;
        };
        m.running = None;
        let state = m.reported.take().unwrap_or(s.tx);
        let user_ends = m.user_ends;
        let saved = std::mem::take(&mut s.implicit_commit);
        s.tx = state;
        // The server ended it, and nothing in it was saved.
        let expired = error.localized().contains(tr(Msg::MongoTxExpired));
        match state {
            TxState::Open => {
                s.writes = s.writes.max(1);
                // Declined, or stopped by the user: not an error. And a
                // Commit on its way is the user's word.
                let declined = matches!(error, DbError::OpDeclined { .. });
                if !(declined || !waits || user_ends) {
                    s.discard();
                    self.ai_tx_lost(tab_id, TxLoss::Because(Msg::AiTxDiscarded));
                }
                // Even after a yes: had the commit been made, the session
                // would have undone what the statement opened after it.
            }
            TxState::Failed => {
                // A Commit or Rollback on its way undoes it as well.
                if !user_ends {
                    s.discard();
                }
                // After a yes, what failed is the commit. But if something
                // stays, it was made, and what came after it failed.
                let why = if expired {
                    Msg::MongoTxExpired
                } else if saved && kept {
                    Msg::MongoCommitUnknown
                } else {
                    Msg::AiTxDiscarded
                };
                self.ai_tx_lost(tab_id, TxLoss::Because(why));
            }
            TxState::Unknown => {
                if !user_ends {
                    s.discard();
                }
                self.ai_tx_lost(tab_id, TxLoss::Because(Msg::MongoCommitUnknown));
            }
            TxState::Idle => {
                s.writes = 0;
                if held && expired {
                    self.ai_tx_lost(tab_id, TxLoss::Because(Msg::MongoTxExpired));
                } else if saved {
                    self.ai_note_tx(tab_id, TX_SAVED);
                } else if held {
                    self.ai_tx_lost(tab_id, TxLoss::Server);
                }
            }
        }
    }

    /// The script `run_id` of tab `tab_id`'s agent asks whether an operation
    /// may run. A statement nobody waits for any more gets a no.
    pub(super) fn ai_op_asked(&mut self, tab_id: u64, ev: SessionEvent) {
        let SessionEvent::ConfirmOp {
            run_id,
            question,
            class,
            detail,
            leaves_tx,
            saves_earlier,
            capped,
            ..
        } = ev
        else {
            return;
        };
        let run = self.ai_run_mut(tab_id, run_id);
        if let Some(run) = run.filter(|r| !r.timed_out) {
            run.question = Some(AskedOp {
                id: question,
                detail,
                class,
                leaves_tx,
                saves_earlier,
                capped,
                at: Instant::now(),
            });
            if tab_id != self.tabs.active().id || !self.ai_focused() {
                // The status bar says that it waits (`App::status_main`),
                // which an older message would hide.
                self.status = None;
            }
        } else if let Some(s) = self.ai_session_mut(tab_id) {
            s.handle.send(SessionCommand::ConfirmOpAnswer {
                run_id,
                question,
                allow: false,
            });
        }
    }

    /// Answers the open question of tab `tab_id`'s agent, if there is one
    /// (and it is `only`, when given).
    pub(in crate::app) fn ai_answer_op(&mut self, tab_id: u64, only: Option<u64>, allow: bool) {
        let Some(s) = self.ai_session_mut(tab_id) else {
            return;
        };
        let Some(PendingCall {
            kind: PendingKind::Sql(run),
            ..
        }) = &mut s.pending
        else {
            return;
        };
        let asked = run.question.take_if(|q| only.is_none_or(|id| q.id == id));
        let Some(q) = asked else {
            return;
        };
        run.waited += q.at.elapsed();
        s.handle.send(SessionCommand::ConfirmOpAnswer {
            run_id: run.run_id,
            question: q.id,
            allow,
        });
        if allow && q.saves_earlier {
            s.implicit_commit = true;
        }
    }

    /// The open question of tab `tab_id`'s agent.
    fn ai_op(&self, tab_id: u64) -> Option<&AskedOp> {
        match &self.ai.convs.get(&tab_id)?.session.as_ref()?.pending {
            Some(PendingCall {
                kind: PendingKind::Sql(run),
                ..
            }) => run.question.as_ref(),
            _ => None,
        }
    }

    /// The question of tab `tab_id`'s agent, if one is open.
    pub(in crate::app) fn ai_op_question(&self, tab_id: u64) -> Option<u64> {
        self.ai_op(tab_id).map(|q| q.id)
    }

    /// What the dialog about the open question of tab `tab_id`'s agent
    /// shows: what it is, its text and what is left to say of it.
    pub(super) fn ai_op_dialog(
        &self,
        tab_id: u64,
        production: bool,
    ) -> Option<(AiConfirmKind, String, AgentOp)> {
        let q = self.ai_op(tab_id)?;
        let kind = AiConfirmKind::MongoOp {
            class: q.class,
            leaves_tx: q.leaves_tx,
        };
        let op = AgentOp {
            question: q.id,
            notes: OpNotes {
                no_tx: false,
                capped: q.capped,
                production,
                leaves_tx: q.leaves_tx,
                saves_earlier: q.saves_earlier,
            },
            wait: OpWait::default(),
        };
        Some((kind, q.detail.clone(), op))
    }

    /// The title of the tab whose agent waits for an answer that the user
    /// cannot see it asks for: the active one while its AI tab has no focus,
    /// else any other.
    pub(in crate::app) fn ai_question_elsewhere(&self) -> Option<&str> {
        let active = self.tabs.active().id;
        let mut tabs = self.tabs.iter();
        let waits =
            tabs.find(|t| self.ai_op(t.id).is_some() && (t.id != active || !self.ai_focused()));
        waits.map(|t| t.title.as_str())
    }

    /// After every event: closing the panel of the AI tab answers no to the
    /// question of the active tab's agent.
    pub(super) fn ai_op_closed_with_panel(&mut self) {
        let shown = self.vis.bottom == Some(crate::app::layout::BottomTab::Ai);
        let was = std::mem::replace(&mut self.ai.shown, shown);
        if was && self.vis.bottom.is_none() {
            self.ai_answer_op(self.tabs.active().id, None, false);
        }
    }

    /// The tab of agent session `id`, when its connection is a MongoDB one.
    pub(in crate::app) fn ai_mongo_tab(&self, id: crate::db::worker::SessionId) -> Option<u64> {
        let mut convs = self.ai.convs.iter();
        let found = convs.find(|(_, c)| {
            let s = c.session.as_ref();
            s.is_some_and(|s| s.handle.id == id && s.mongo.is_some())
        });
        found.map(|(tab, _)| *tab)
    }
}

impl AgentSession {
    /// Rolls back a transaction that cannot, or must not, be confirmed: its
    /// `TxDone` says nothing more.
    fn discard(&mut self) {
        self.handle.send(SessionCommand::Rollback);
        self.discarding = true;
    }
}
