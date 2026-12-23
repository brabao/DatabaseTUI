//! The agent's session on a MongoDB connection: its transaction and its
//! questions.
//!
//! **The transaction.** The session keeps a log of what each statement
//! wrote and of what became of its transactions ([`WriteJournal`]), and only
//! that says what was saved: not the answer to a question, nor whether a
//! transaction was open before. With what waits from earlier statements
//! ([`Waiting`]) and how it all ended it makes a [`Story`], from which
//! [`fates`] tells the model and the person. Whatever ends a statement or a
//! transaction (its own end, an error, `F9`, the time limit, the server, a
//! lost session, the user's Commit or Rollback) only adds a story, or the end
//! of one that the model has not heard yet.
//!
//! There is no savepoint: an error or a statement
//! that takes too long loses everything the user has not confirmed, so the
//! app rolls back after any of them, even when the session still reports
//! the transaction open. A declined question is no error: the app keeps a
//! transaction that earlier statements opened, with what this one wrote in
//! it. One that the declined statement opened, the session has undone.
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
use crate::ai::conversation::CallNote;
use crate::ai::fates::{fates, Cause, End, Fates, Waiting};
use crate::app::keys::Action;
use crate::app::App;
use crate::db::journal::{StatementWrites, TxFate, WriteJournal};
use crate::db::mongo::barrier::OpClass;
use crate::db::mongo::session::AGENT_STANDALONE;
use crate::db::mongo::tx::{commit_failure, CommitFailure};
use crate::db::types::TxState;
use crate::db::worker::{SessionCommand, SessionEvent, TxOp};
use crate::db::DbError;
use crate::i18n::{locale, tr, Msg};
use crate::ui::modal::{AgentOp, AiConfirmKind, OpNotes, OpWait};
use crate::ui::statusbar::MessageLevel;

/// What only the agent's session on a MongoDB connection keeps.
#[derive(Debug, Default)]
pub(super) struct MongoTx {
    /// The statement the worker started, until it says how it ended. Not one
    /// only sent: what the one before did to the transaction may be reported
    /// after that.
    running: Option<u64>,
    /// The state reported while it runs, for its end.
    reported: Option<TxState>,
    /// The log of the running statement, or of the last one.
    log: WriteJournal,
    /// What the statements that ended wrote in the transaction that is open.
    waiting: Waiting,
    /// Why the state reported next is what it is, as the status bar says.
    noticed: Option<Msg>,
    /// The user already asked for the end of the transaction (a Commit or a
    /// Rollback), and the worker did not answer yet.
    pub(super) user_ends: Option<TxOp>,
}

/// What became of the writes of a statement, or of the ones that waited after
/// it, until the model hears of it.
#[derive(Debug)]
pub(super) struct Story {
    /// The log of the statement; of none, when only the transaction ended.
    log: StatementWrites,
    /// What waited before it.
    before: Waiting,
    /// How the transaction that the log leaves open ended, so far.
    end: End,
    /// Why, when that came later.
    cause: Option<Cause>,
    /// The statement of the log; `None` without one.
    run: Option<u64>,
    /// It only says what the prompt says of any write that worked: told only
    /// next to another one ([`tell`]).
    quiet: bool,
    /// Where the transcript shows it, if it does.
    item: Option<usize>,
}

impl Story {
    fn new(log: StatementWrites, before: Waiting, end: End) -> Story {
        Story {
            log,
            before,
            end,
            cause: None,
            run: None,
            quiet: false,
            item: None,
        }
    }

    fn fates(&self) -> Fates {
        fates(&self.log, &self.before, self.end, self.cause)
    }

    /// Whether what it tells still depends on the transaction that is open.
    fn is_open(&self) -> bool {
        self.end == End::Open && self.log.open_tx().is_some()
    }
}

/// What the model hears of `stories` with the result of statement `run` or,
/// without one, with anything else. A story that is not of this statement says
/// that it was before, and then what became of this one is told too, also when
/// it is what the prompt says of any write.
pub(super) fn tell(stories: Vec<Story>, run: Option<u64>) -> Vec<String> {
    let own = |s: &Story| run.is_some() && s.run == run;
    let others = stories.iter().any(|s| !own(s));
    let told = stories.iter().filter(|s| others || !s.quiet);
    told.map(|s| match run {
        Some(_) if !own(s) => s.fates().before_statement(),
        Some(_) if others => s.fates().of_this_statement(),
        _ => s.fates().for_model(),
    })
    .collect()
}

/// Where the user reads of a [`Story`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// Nowhere: nothing is lost, or it is what they asked for.
    No,
    /// In the transcript: the status bar says something else about it.
    List,
    /// In the transcript, and the status bar counts the writes.
    Count,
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

impl SqlRun {
    /// How long, until `now`, it waited for answers of the user.
    pub(super) fn waited_until(&self, now: Instant) -> Duration {
        let open = self.question.as_ref();
        self.waited + open.map_or(Duration::ZERO, |q| now.saturating_duration_since(q.at))
    }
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
        m.noticed = match ev {
            SessionEvent::TxState { .. } => return,
            SessionEvent::TxNotice(msg) => Some(*msg),
            _ => None,
        };
        match ev {
            SessionEvent::Started { run_id, .. } => {
                m.running = Some(*run_id);
                m.reported = None;
                // Until its own comes: it may end before that.
                let found = (!m.waiting.is_empty()).then_some(TxFate::Open);
                m.log = WriteJournal::begin(found);
            }
            SessionEvent::Writes { log, .. } => m.log = log.clone(),
            _ => {}
        }
    }

    /// The transaction of tab `tab_id`'s agent session is now `state`.
    pub(super) fn ai_mongo_tx_state(&mut self, tab_id: u64, state: TxState) {
        let Some(s) = self.ai_session_mut(tab_id) else {
            return;
        };
        let held = s.held_tx();
        let Some(m) = &mut s.mongo else {
            return;
        };
        let noticed = m.noticed.take();
        if m.running.is_some() {
            m.reported = Some(state);
            return;
        }
        s.tx = state;
        match state {
            TxState::Open | TxState::Unknown => return,
            TxState::Idle => s.writes = 0,
            TxState::Failed => s.discard(),
        }
        // The end of a statement, or of the user's commit, already told what
        // became of it, and then nothing waits.
        let waiting = s.mongo.as_mut().map(|m| std::mem::take(&mut m.waiting));
        let waiting = waiting.unwrap_or_default();
        let (cause, shown) = match noticed {
            Some(Msg::MongoTxExpired) => (Cause::Expired, Shown::List),
            Some(_) => (Cause::Failed, Shown::List),
            None => (Cause::Failed, Shown::Count),
        };
        let told = self.ai_writes_ended(tab_id, waiting, End::Undone, cause, shown);
        if held {
            self.ai_tx_ended(tab_id);
            // What the status bar says already, the transactions asked about
            // heard with the event that said it.
            self.asked_agent_tx_lost(tab_id, told && shown == Shown::Count);
        }
    }

    /// The Commit or Rollback `op` that the user asked for ended the
    /// transaction of tab `tab_id`'s agent, or did not. The status bar says
    /// it with the text of the server, which is not for the model.
    pub(super) fn ai_mongo_user_ended(
        &mut self,
        tab_id: u64,
        op: TxOp,
        result: &Result<(), DbError>,
    ) {
        let (end, cause, shown) = match (op, result) {
            (TxOp::Commit, Ok(())) => (End::Confirmed, Cause::UserCommitted, Shown::No),
            // One that failed is over all the same.
            (TxOp::Rollback, _) => (End::Undone, Cause::UserRolledBack, Shown::No),
            (TxOp::Commit, Err(e)) => match commit_failure(e) {
                CommitFailure::NotSent => (End::Open, Cause::CommitNotSent, Shown::No),
                CommitFailure::Unknown => (End::Unknown, Cause::CommitUnanswered, Shown::List),
                CommitFailure::Expired => (End::Undone, Cause::Expired, Shown::List),
                CommitFailure::Refused => (End::Undone, Cause::CommitRefused, Shown::List),
            },
            (TxOp::SetMode | TxOp::UseDatabase, _) => return,
        };
        let Some(m) = self.ai_session_mut(tab_id).and_then(|s| s.mongo.as_mut()) else {
            return;
        };
        let waiting = if end == End::Open {
            m.waiting.clone()
        } else {
            std::mem::take(&mut m.waiting)
        };
        self.ai_writes_ended(tab_id, waiting, end, cause, shown);
    }

    /// Statement `run_id` of tab `tab_id`'s agent session ended well.
    pub(super) fn ai_mongo_done(&mut self, tab_id: u64, run_id: u64) {
        let Some(s) = self.ai_session_mut(tab_id) else {
            return;
        };
        let Some(m) = s.mongo.as_mut().filter(|m| m.running == Some(run_id)) else {
            return;
        };
        m.running = None;
        m.reported = None;
        let log = m.log.read();
        let before = m.waiting.clone();
        m.waiting = before.clone().after(&log);
        let statements = m.waiting.statements;
        s.waits(statements);
        let mut story = Story::new(log, before, End::Open);
        story.run = Some(run_id);
        let told = story.fates();
        story.quiet = told.only_waiting();
        // A read says nothing, and nobody hears of a call that was dropped.
        let heard = !story.log.writes.is_empty() && self.ai_run_mut(tab_id, run_id).is_some();
        if !story.quiet || heard {
            let shown = if told.any_unknown() {
                Shown::Count
            } else {
                Shown::No
            };
            self.ai_tell_writes(tab_id, story, shown);
        }
    }

    /// Statement `run_id` of tab `tab_id`'s agent session failed with
    /// `error`, before the model is told: what became of its writes.
    /// Whether that is still to come, because the user asked for the end of
    /// the transaction.
    pub(super) fn ai_mongo_failed(&mut self, tab_id: u64, run_id: u64, error: &DbError) -> bool {
        let waits = self.ai_run_mut(tab_id, run_id).is_some();
        let Some(s) = self.ai_session_mut(tab_id) else {
            return false;
        };
        let Some(m) = s.mongo.as_mut() else {
            return false;
        };
        let started = m.running == Some(run_id);
        if !(waits || started) {
            return false;
        }
        m.running = None;
        let before = std::mem::take(&mut m.waiting);
        let log = if started {
            m.log.read()
        } else {
            // Cancelled before it started, which is an error too.
            StatementWrites::begin((!before.is_empty()).then_some(TxFate::Open))
        };
        let state = m.reported.take().unwrap_or(s.tx);
        let user_ends = m.user_ends.is_some();
        // Declined, or stopped by the user: not an error. And a Commit or a
        // Rollback on its way is the user's word.
        let declined = matches!(error, DbError::OpDeclined { .. });
        let open = log.open_tx().is_some();
        let stays = open && (declined || !waits || user_ends);
        if stays {
            m.waiting = before.clone().after(&log);
        }
        let statements = m.waiting.statements;
        s.waits(statements);
        if !stays && !user_ends && (open || state != TxState::Idle) {
            s.discard();
        }
        let end = if stays { End::Open } else { End::Undone };
        let ended = !stays && !log.txs.is_empty() && !log.all_committed();
        let mut story = Story::new(log, before, end);
        story.run = Some(run_id);
        let told = story.fates();
        let shown = if told.only_waiting() {
            Shown::No
        } else {
            Shown::Count
        };
        if !told.is_empty() {
            self.ai_tell_writes(tab_id, story, shown);
        }
        if ended {
            self.asked_agent_tx_lost(tab_id, shown == Shown::Count);
        }
        waits && user_ends && stays
    }

    /// Session `s` of tab `tab_id`'s agent, already taken from it, is gone:
    /// what became of what its statements wrote. The one that is running
    /// says it in its log, as far as anybody knows.
    pub(super) fn ai_mongo_gone(&mut self, tab_id: u64, s: &mut AgentSession) {
        let Some(m) = s.mongo.as_mut().filter(|_| !s.read_only) else {
            return;
        };
        let waiting = std::mem::take(&mut m.waiting);
        let running = m.running.take();
        let told = if running.is_some() {
            let mut story = Story::new(m.log.read(), waiting, End::Undone);
            story.run = running;
            let told = !story.fates().is_empty();
            if told {
                self.ai_tell_writes(tab_id, story, Shown::Count);
            }
            told
        } else {
            // The user's commit was sent, and nobody says how it went.
            let (end, cause) = if m.user_ends == Some(TxOp::Commit) {
                (End::Unknown, Cause::CommitUnanswered)
            } else {
                (End::Undone, Cause::SessionGone)
            };
            self.ai_writes_ended(tab_id, waiting, end, cause, Shown::Count)
        };
        if told {
            self.asked_agent_tx_lost(tab_id, true);
        }
    }

    /// The transaction of tab `tab_id`'s agent, where the writes `waiting`
    /// were, ended as `end` because of `cause`, or did not ([`End::Open`]):
    /// whether there was anything to tell. A story that the model has not
    /// heard yet ends so; else the writes have one of their own.
    fn ai_writes_ended(
        &mut self,
        tab_id: u64,
        waiting: Waiting,
        end: End,
        cause: Cause,
        shown: Shown,
    ) -> bool {
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return false;
        };
        if waiting.is_empty() {
            return false;
        }
        let last = c.stories.iter().rposition(Story::is_open);
        let mut story = match last {
            Some(i) => c.stories.remove(i),
            None => {
                let nothing = StatementWrites::begin(Some(TxFate::Open));
                Story::new(nothing, waiting, end)
            }
        };
        story.end = end;
        story.cause = Some(cause);
        self.ai_tell_writes(tab_id, story, shown);
        true
    }

    /// Keeps `story` for the model of tab `tab_id`, and shows it to the user.
    fn ai_tell_writes(&mut self, tab_id: u64, mut story: Story, shown: Shown) {
        let told = story.fates();
        let key = self.bindings.key_hint(Action::ToggleAi);
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return;
        };
        // What an earlier one said of the same transaction, which the model
        // did not hear yet, ends with it.
        let found = story.log.txs.first().filter(|_| story.log.held);
        let end = match found {
            Some(TxFate::Open) | None => story.end,
            Some(TxFate::Committed) => End::Confirmed,
            Some(TxFate::Undone) => End::Undone,
            Some(TxFate::Unknown) => End::Unknown,
        };
        if found.is_some() {
            for earlier in c.stories.iter_mut().filter(|s| s.is_open()) {
                earlier.end = end;
                if earlier.item.is_some() {
                    c.conv.show_writes(earlier.item, earlier.fates());
                }
            }
        }
        if shown != Shown::No || story.item.is_some() {
            story.item = Some(c.conv.show_writes(story.item, told.clone()));
        }
        c.stories.push(story);
        if shown == Shown::Count {
            let said = told.for_status(locale(), &key);
            self.set_status(said, MessageLevel::Error);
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
    /// the transaction, as its log says. On MongoDB only.
    pub(super) fn mongo_all_saved(&self) -> bool {
        let m = self.mongo.as_ref();
        m.is_some_and(|m| m.log.all_committed())
    }

    /// This many statements wrote in the transaction that is open; without
    /// any, none is.
    fn waits(&mut self, statements: u64) {
        self.tx = if statements > 0 {
            TxState::Open
        } else {
            TxState::Idle
        };
        self.writes = usize::try_from(statements).unwrap_or(usize::MAX);
    }

    /// Rolls back a transaction that cannot, or must not, be confirmed: its
    /// `TxDone` says nothing more.
    fn discard(&mut self) {
        self.handle.send(SessionCommand::Rollback);
        self.discarding = true;
    }
}
