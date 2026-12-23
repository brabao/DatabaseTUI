//! The agent's session on a MongoDB connection: its transaction and its
//! questions.
//!
//! **The transaction.** Only what the worker reports says what became of it:
//! its state ([`TxState`]) and, for a script, which may end one transaction
//! and open another, each step ([`TxStep`], kept in [`StmtTx`]). The answer
//! to a question, and whether a transaction was open before the script, say
//! nothing about that. The model and the person hear of each part: what a
//! commit saved, what was lost after it, and what nobody knows.
//!
//! There is no savepoint: an error or a statement
//! that takes too long loses everything the user has not confirmed, so the
//! app rolls back after any of them, even when the session still reports
//! the transaction open. A declined question is no error: it leaves the
//! transaction as it was. Why a transaction ended may only be known when the
//! statement that was running fails, so a state reported meanwhile waits for
//! it ([`MongoTx::reported`]).
//!
//! When the user already asked for the end of the transaction, what a failed
//! script wrote may still be committed: the model gets its error once that
//! was answered, with how it went ([`SqlRun::failed`]).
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
use crate::ai::conversation::{
    tx_saved, AfterSaved, CallNote, TX_COMMIT_NOT_SENT, TX_COMMIT_REFUSED, TX_MAYBE_SAVED,
    TX_PART_EXPIRED, TX_ROLLED_BACK, TX_USER_COMMITTED, TX_USER_ROLLED_BACK,
};
use crate::app::keys::Action;
use crate::app::App;
use crate::db::mongo::barrier::OpClass;
use crate::db::mongo::session::AGENT_STANDALONE;
use crate::db::mongo::tx::{commit_failure, CommitFailure};
use crate::db::types::{ExecSummary, StatementKind, TxState, TxStep};
use crate::db::worker::{SessionCommand, SessionEvent, TxOp};
use crate::db::DbError;
use crate::i18n::{text, tr, trf, Locale, Msg};
use crate::ui::modal::{AgentOp, AiConfirmKind, OpNotes, OpWait};
use crate::ui::statusbar::MessageLevel;

/// What only the agent's session on a MongoDB connection keeps.
#[derive(Debug, Default)]
pub(super) struct MongoTx {
    /// The statement the worker started, until it says how it ended. Not one
    /// only sent: what the one before did to the transaction may be reported
    /// after that.
    running: Option<u64>,
    /// The state reported while it runs, other than open: what it means, the
    /// end of the statement says.
    reported: Option<TxState>,
    /// What the running statement, or the last one, did to the transaction.
    stmt: StmtTx,
    /// Why the state reported next is what it is, as the status bar says.
    noticed: Option<Msg>,
    /// The state reported next is that of a commit of the user which failed,
    /// and everybody knows how.
    told: bool,
    /// The user already asked for the end of the transaction (a Commit or a
    /// Rollback), and the worker did not answer yet.
    pub(super) user_ends: Option<TxOp>,
}

/// What a statement did to the transaction, from the steps its session
/// reported.
#[derive(Debug, Default)]
struct StmtTx {
    /// One was open when it started.
    held: bool,
    /// One is open now, or was until something in it failed.
    open: bool,
    /// The operations whose way each commit made, in order.
    saved: Vec<String>,
    /// The one of the commit that was sent and has no answer.
    committing: Option<String>,
    /// The server had ended the transaction that was open.
    expired: bool,
}

impl StmtTx {
    /// A statement that finds a transaction open, or none.
    fn starts(held: bool) -> StmtTx {
        StmtTx {
            held,
            open: held,
            ..StmtTx::default()
        }
    }

    fn step(&mut self, step: TxStep) {
        match step {
            TxStep::Opened => {
                self.open = true;
                self.expired = false;
            }
            TxStep::Committing { before } => self.committing = Some(before),
            TxStep::Committed => {
                self.saved.extend(self.committing.take());
                self.open = false;
            }
            TxStep::Refused => self.committing = None,
            // As one that never says anything more.
            TxStep::Unanswered => {}
            TxStep::Expired => self.expired = true,
        }
    }

    /// Whether everything it, and the ones before it, wrote in a transaction
    /// was committed.
    fn all_saved(&self) -> bool {
        !self.saved.is_empty() && !self.open
    }

    /// Whether it opened the one that is open now.
    fn opened(&self) -> bool {
        self.open && (!self.held || !self.saved.is_empty())
    }

    /// What the model is told of what its commits saved, if there were any,
    /// and of what came `after`.
    fn saved_note(&self, after: AfterSaved) -> Option<String> {
        let method = self.saved.last()?;
        Some(tx_saved(method, self.saved.len() > 1, after))
    }

    /// The end of what was open last, which was not saved, or nobody knows
    /// (`unknown`): `whole` when there was no commit before.
    fn lost(&self, unknown: bool, whole: Msg) -> TxLoss {
        match self.saved.last() {
            Some(method) => TxLoss::Part {
                method: method.clone(),
                again: self.saved.len() > 1,
                unknown,
                expired: self.expired,
            },
            None if unknown => TxLoss::Because(Msg::MongoCommitUnknown),
            None if self.expired => TxLoss::Because(Msg::MongoTxExpired),
            None => TxLoss::Because(whole),
        }
    }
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
    /// As this message, which the status bar already shows, says.
    Noticed(Msg),
    /// As this message says.
    Because(Msg),
    /// A script committed what came before a call of `method`, the last of
    /// several when `again`, and what it wrote after that was lost, or nobody
    /// knows whether it was saved (`unknown`).
    Part {
        method: String,
        again: bool,
        unknown: bool,
        expired: bool,
    },
}

/// What became of the transactions of a MongoDB session that is gone.
pub(super) enum SessionTx {
    /// The last one was lost, or nobody knows.
    Lost(TxLoss),
    /// All were committed: what the model is told.
    Saved(String),
}

impl TxLoss {
    /// What the model is told of it, in the app's words alone: it may be read
    /// as an instruction, so nothing that a server said is in it.
    pub(super) fn for_model(&self) -> String {
        let expired = || text(Locale::En, Msg::MongoTxExpired);
        match self {
            TxLoss::Because(Msg::MongoCommitUnknown) => TX_MAYBE_SAVED.to_string(),
            TxLoss::Because(Msg::MongoTxExpired) => format!("{TX_ROLLED_BACK} {}", expired()),
            TxLoss::Noticed(msg) => format!("{TX_ROLLED_BACK} {}", text(Locale::En, *msg)),
            TxLoss::Server | TxLoss::Because(_) => TX_ROLLED_BACK.to_string(),
            TxLoss::Part {
                method,
                again,
                unknown: true,
                ..
            } => tx_saved(method, *again, AfterSaved::Unknown),
            TxLoss::Part {
                method,
                again,
                expired,
                ..
            } => {
                let said = tx_saved(method, *again, AfterSaved::RolledBack);
                if *expired {
                    format!("{said} {TX_PART_EXPIRED}")
                } else {
                    said
                }
            }
        }
    }

    /// What the status bar says of it, unless it already does.
    pub(super) fn for_status(&self) -> Option<String> {
        Some(match self {
            TxLoss::Server => tr(Msg::TxLost).to_string(),
            TxLoss::Noticed(_) => return None,
            TxLoss::Because(msg) => tr(*msg).to_string(),
            TxLoss::Part {
                method, unknown, ..
            } => {
                let msg = if *unknown {
                    Msg::AiTxPartUnknown
                } else {
                    Msg::AiTxPartLost
                };
                trf(msg, &[("op", method)])
            }
        })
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
            SessionEvent::TxNotice(msg) => m.noticed = Some(*msg),
            _ => {
                m.noticed = None;
                m.told = false;
                match ev {
                    SessionEvent::Started { run_id, .. } => {
                        m.running = Some(*run_id);
                        m.reported = None;
                        m.stmt = StmtTx::starts(s.tx != TxState::Idle);
                    }
                    SessionEvent::TxStep { step, .. } => m.stmt.step(step.clone()),
                    _ => {}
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
        let noticed = m.noticed.take();
        let told = std::mem::take(&mut m.told);
        if state == TxState::Open {
            m.reported = None;
            s.tx = state;
            s.writes = s.writes.max(1);
            return;
        }
        if m.running.is_some() && noticed.is_none() {
            m.reported = Some(state);
            return;
        }
        // The end of a statement already said what its commits saved
        // (`App::ai_mongo_done`), and then nothing is held.
        let lost = match state {
            TxState::Idle => s.held_tx(),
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
        if lost && told {
            self.ai_tx_ended(tab_id);
            self.asked_agent_tx_lost(tab_id, false);
        } else if lost {
            self.ai_tx_lost(tab_id, noticed.map_or(TxLoss::Server, TxLoss::Noticed));
        }
    }

    /// The Commit or Rollback `op` that the user asked for ended the
    /// transaction of tab `tab_id`'s agent, or did not: the model hears how
    /// it went. The status bar says it with the text of the server, which is
    /// not for the model.
    pub(super) fn ai_mongo_user_ended(
        &mut self,
        tab_id: u64,
        op: TxOp,
        result: &Result<(), DbError>,
    ) {
        let Some(s) = self.ai_session_mut(tab_id) else {
            return;
        };
        let unknown = s.tx == TxState::Unknown;
        let Some(m) = &mut s.mongo else {
            return;
        };
        m.told = result.is_err();
        let said = match (op, result) {
            (TxOp::Commit, Ok(())) => TX_USER_COMMITTED.to_string(),
            // It heard that nobody knows, and this does not tell.
            (TxOp::Rollback, _) if unknown => return,
            // One that failed is over all the same.
            (TxOp::Rollback, _) => TX_USER_ROLLED_BACK.to_string(),
            (TxOp::Commit, Err(e)) => match commit_failure(e) {
                CommitFailure::NotSent => TX_COMMIT_NOT_SENT.to_string(),
                CommitFailure::Unknown => TX_MAYBE_SAVED.to_string(),
                CommitFailure::Expired => {
                    let why = text(Locale::En, Msg::MongoTxExpired);
                    format!("{TX_COMMIT_REFUSED} {why}")
                }
                CommitFailure::Refused => TX_COMMIT_REFUSED.to_string(),
            },
            (TxOp::SetMode | TxOp::UseDatabase, _) => return,
        };
        self.ai_note_tx(tab_id, &said);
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
        let stmt = &m.stmt;
        if !stmt.saved.is_empty() {
            // What came before is saved. Another one may be open since.
            s.writes = 0;
            s.tx = TxState::Idle;
        }
        if stmt.opened() {
            // Its first write, whether the state came before this or comes
            // later.
            s.tx = TxState::Open;
            s.writes = 1;
        } else if s.tx != TxState::Idle && writes(summary.kind) {
            s.writes += 1;
        }
        let after = if stmt.open {
            AfterSaved::Open
        } else {
            AfterSaved::Nothing
        };
        if let Some(said) = stmt.saved_note(after) {
            self.ai_note_tx(tab_id, &said);
        }
    }

    /// Statement `run_id` of tab `tab_id`'s agent session failed with
    /// `error`, before the model is told: what became of the transaction.
    /// Whether that is still to come, because the user asked for its end.
    pub(super) fn ai_mongo_failed(&mut self, tab_id: u64, run_id: u64, error: &DbError) -> bool {
        let waits = self.ai_run_mut(tab_id, run_id).is_some();
        let Some(s) = self.ai_session_mut(tab_id) else {
            return false;
        };
        let held = s.tx != TxState::Idle;
        let Some(m) = s.mongo.as_mut() else {
            return false;
        };
        let started = m.running == Some(run_id);
        if !(waits || started) {
            return false;
        }
        m.running = None;
        // One that was cancelled before it started is an error too.
        let stmt = if started {
            std::mem::take(&mut m.stmt)
        } else {
            StmtTx::starts(held)
        };
        let state = m.reported.take().unwrap_or(s.tx);
        let user_ends = m.user_ends.is_some();
        s.tx = state;
        if state == TxState::Idle || !stmt.saved.is_empty() {
            s.writes = 0;
        }
        // Declined, or stopped by the user: not an error. And a Commit or a
        // Rollback on its way is the user's word.
        let declined = matches!(error, DbError::OpDeclined { .. });
        if state == TxState::Open {
            s.writes = s.writes.max(1);
        }
        if state == TxState::Open && (declined || !waits || user_ends) {
            if let Some(said) = stmt.saved_note(AfterSaved::Open) {
                self.ai_note_tx(tab_id, &said);
            }
            return waits && user_ends;
        }
        if state != TxState::Idle && !user_ends {
            s.discard();
        }
        let unknown = state == TxState::Unknown || stmt.committing.is_some();
        if state == TxState::Idle && !stmt.open {
            // Nothing was open, or all of it was saved.
            if let Some(said) = stmt.saved_note(AfterSaved::Nothing) {
                self.ai_note_tx(tab_id, &said);
            }
            return false;
        }
        let loss = stmt.lost(unknown, Msg::AiTxDiscarded);
        // Only its own work, which it had not even finished.
        let own = !stmt.held && stmt.saved.is_empty() && !unknown;
        if own && declined {
            // The answer to the call says it.
            self.ai_tx_ended(tab_id);
        } else {
            self.ai_tx_lost(tab_id, loss);
        }
        false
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
    /// cannot see it asks for (the active one while its AI tab has no focus,
    /// else any other), and the keys that show the question.
    pub(in crate::app) fn ai_question_elsewhere(&self) -> Option<(&str, String)> {
        let active = self.tabs.active().id;
        let focused = self.ai_focused();
        let mut tabs = self.tabs.iter();
        let waits = tabs.find(|t| self.ai_op(t.id).is_some() && (t.id != active || !focused))?;
        let mut keys = Vec::new();
        if waits.id != active {
            keys.push(self.bindings.key_hint(Action::NextTab));
        }
        if !focused {
            keys.push(self.bindings.key_hint(Action::ToggleAi));
        }
        Some((&waits.title, keys.join(", ")))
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
    /// Whether the last thing its statement did was to commit everything in
    /// the transaction, as the session reported. On MongoDB only.
    pub(super) fn mongo_all_saved(&self) -> bool {
        self.mongo.as_ref().is_some_and(|m| m.stmt.all_saved())
    }

    /// What was lost with a MongoDB session that is gone, if anything: by a
    /// statement that never ended, or after the last one. `worker_tx_lost`
    /// is what the worker says of its transaction.
    pub(super) fn mongo_lost_with_session(&self, worker_tx_lost: bool) -> Option<SessionTx> {
        let m = self.mongo.as_ref()?;
        if m.running.is_some() {
            let unknown = m.stmt.committing.is_some();
            return if unknown || m.stmt.open {
                Some(SessionTx::Lost(m.stmt.lost(unknown, Msg::TxLost)))
            } else {
                let said = m.stmt.saved_note(AfterSaved::Nothing);
                said.map(SessionTx::Saved)
            };
        }
        let open = self.held_tx() || (worker_tx_lost && !self.read_only && !self.discarding);
        // The user's commit was sent, and nobody says how it went.
        let loss = if m.user_ends == Some(TxOp::Commit) {
            TxLoss::Because(Msg::MongoCommitUnknown)
        } else {
            TxLoss::Server
        };
        open.then_some(SessionTx::Lost(loss))
    }

    /// Rolls back a transaction that cannot, or must not, be confirmed: its
    /// `TxDone` says nothing more.
    fn discard(&mut self) {
        self.handle.send(SessionCommand::Rollback);
        self.discarding = true;
    }
}
