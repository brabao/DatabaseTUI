//! The agent's own database session: opening it, `run_sql`, its events
//! and its time limits.

use std::time::{Duration, Instant};

use jiff::Timestamp;

use super::mongo::MongoTx;
use super::{
    chosen_database, AgentSession, Answer, Approved, Called, PendingCall, PendingKind, RunEnd,
    SqlRun,
};
use crate::ai::agent::ToolReply;
use crate::ai::conversation::CallNote;
use crate::ai::guard::{self, AgentMode, Verdict};
use crate::ai::tools::{self, Limits};
use crate::app::App;
use crate::app::Control;
use crate::config::connections::ConnectionConfig;
use crate::db::types::{DriverKind, ExecSummary, StatementKind, TxState, Value};
use crate::db::worker::{
    spawn_session, SessionCommand, SessionEvent, SessionHandle, SessionId, SessionSpec, Wanted,
    PAGE_SIZE,
};
use crate::db::{ConnectContext, DbError};
use crate::i18n::tr;
use crate::lang::{classify, language_for, Language};
use crate::output::{NewEntry, RunSource, RunStatus};
use crate::ui::modal::AiConfirmKind;
use crate::ui::statusbar::MessageLevel;

/// How long after cancelling a timed-out statement the agent waits for the
/// database to give it up before dropping the session.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// What the agent's session for `read_only` mode is opened with: the tab's
/// connection and database ([`SessionSpec::agent`]).
fn agent_spec(
    config: ConnectionConfig,
    database: Option<String>,
    read_only: bool,
    ctx: ConnectContext,
    timeout: Duration,
) -> SessionSpec {
    SessionSpec::agent(config, database, read_only, ctx, timeout)
}

impl PendingCall {
    /// How long it took until now, without the time it waited for the user.
    fn elapsed(&self) -> Duration {
        let now = Instant::now();
        let waited = match &self.kind {
            PendingKind::Sql(run) => run.waited_until(now),
            PendingKind::Metadata(_) | PendingKind::Locate(_) => Duration::ZERO,
        };
        now.saturating_duration_since(self.since)
            .saturating_sub(waited)
    }
}

/// How a statement that failed is told.
struct Failure {
    /// In the history.
    said: String,
    /// To the model.
    answer: Answer,
}

impl Failure {
    /// Its end for the history, after `duration`.
    fn end(&self, duration: Duration) -> RunEnd {
        RunEnd {
            status: RunStatus::Error,
            kind: StatementKind::Other,
            rows: None,
            partial: false,
            duration,
            error: Some(self.said.clone()),
        }
    }
}

impl App {
    /// The database that the next statement of tab `tab_id`'s agent runs in,
    /// when it is known: where its session is, or the tab's when the user
    /// chose it since (the last to choose wins). Never the tab's because the
    /// session's is not known ([`App::ai_database_unknown`]).
    pub(super) fn ai_database(&self, tab_id: u64) -> Option<String> {
        let tab = self.tabs.get(tab_id)?;
        let chosen = chosen_database(tab);
        if let Some(c) = self.ai.convs.get(&tab_id) {
            let here = c.session.as_ref().map_or(&c.left_in, |s| &s.database);
            let unknown = c.session.as_ref().is_some_and(|s| s.unknown);
            if (here.is_some() || unknown) && !c.follows(chosen) {
                return here.clone();
            }
        }
        chosen.or(tab.session_database.as_ref()).cloned()
    }

    /// Whether nobody knows the database that the next statement of tab
    /// `tab_id`'s agent would run in: the server did not say where the last
    /// `USE` left its session, and the user chose no other one since.
    pub(super) fn ai_database_unknown(&self, tab_id: u64) -> bool {
        let Some(tab) = self.tabs.get(tab_id) else {
            return false;
        };
        let conv = self.ai.convs.get(&tab_id);
        conv.is_some_and(|c| {
            let unknown = c.session.as_ref().is_some_and(|s| s.unknown);
            unknown && !c.follows(chosen_database(tab))
        })
    }

    /// The user chose the database of tab `tab_id`: its agent goes there
    /// before its next statement, also when the tab was there already.
    pub(in crate::app) fn ai_database_chosen(&mut self, tab_id: u64) {
        if let Some(c) = self.ai.convs.get_mut(&tab_id) {
            c.followed = None;
        }
    }

    /// The agent session of tab `tab_id`'s conversation for its mode, in the
    /// database of [`App::ai_database`]: opened (or reopened, after the mode
    /// or the database changed) if needed. A MongoDB session moves as it is,
    /// with its transaction and its variables. Another one with a transaction
    /// open is kept where it is, and moves once that ends: reopening would
    /// lose it, and a `USE` may fail, with the statement right behind it.
    pub(super) fn ai_session(
        &mut self,
        tab_id: u64,
        cfg: &ConnectionConfig,
    ) -> Option<SessionHandle> {
        let chosen = chosen_database(self.tabs.get(tab_id)?).cloned();
        let c = self.ai.convs.get_mut(&tab_id)?;
        let read_only = c.conv.mode == AgentMode::ReadOnly;
        let follows = c.followed.as_ref() != Some(&chosen);
        if let Some(s) = c.session.as_mut().filter(|s| s.read_only == read_only) {
            if !follows || s.stays(chosen.as_ref()) {
                return Some(s.handle.clone());
            }
            if let (Some(_), Some(db)) = (&s.mongo, &chosen) {
                // Sent also when it is there: a script that was stopped may
                // still move it.
                s.handle.send(SessionCommand::UseDatabase(db.clone()));
                s.database = Some(db.clone());
                c.followed = Some(chosen);
                return Some(s.handle.clone());
            }
            if chosen.is_some() && s.database == chosen {
                c.followed = Some(chosen);
                return Some(s.handle.clone());
            }
        }
        let old = c.session.take();
        let unknown = old.as_ref().is_some_and(|s| s.unknown);
        let left = old.as_ref().and_then(|s| s.database.clone());
        let left = left.or_else(|| c.left_in.take());
        let database = match follows || unknown {
            true => chosen.clone(),
            false => left,
        };
        c.followed = Some(chosen);
        let conn_id = c.connection_id.clone();
        if let Some(mut old) = old {
            self.ai_mongo_gone(tab_id, &mut old);
            self.ai_close_session(&conn_id, old);
        }
        let id = self.next_session_id();
        let spec = agent_spec(
            cfg.clone(),
            database.clone(),
            read_only,
            self.unattended_ctx(),
            self.connect_timeout,
        );
        let handle = spawn_session(&self.rt, id, spec, self.session_tx.clone());
        let c = self.ai.convs.get_mut(&tab_id)?;
        c.session = Some(AgentSession {
            handle: handle.clone(),
            read_only,
            connected: false,
            database,
            unknown: false,
            ending: 0,
            pending: None,
            tx: TxState::Idle,
            writes: 0,
            implicit_commit: false,
            discarding: false,
            last_run: None,
            mongo: (cfg.kind == DriverKind::Mongodb).then(MongoTx::default),
        });
        Some(handle)
    }

    /// Closes an agent session of connection `conn_id`; a statement it was
    /// running is recorded as cancelled.
    pub(super) fn ai_close_session(&mut self, conn_id: &str, mut s: AgentSession) {
        s.handle.send(SessionCommand::Close);
        let pending = s.pending.take();
        let duration = pending.as_ref().map(PendingCall::elapsed);
        if let Some(PendingCall {
            kind: PendingKind::Sql(run),
            ..
        }) = pending
        {
            let end = RunEnd {
                status: RunStatus::Cancelled,
                kind: StatementKind::Other,
                rows: None,
                partial: false,
                duration: duration.unwrap_or_default(),
                error: None,
            };
            let entry = self.ai_entry(conn_id, &run, end);
            self.record(entry);
        }
    }

    /// Closes the agent sessions of connection `conn` (it was edited or
    /// deleted): the call waiting for one fails, and the next one opens a
    /// session with the connection as it is now. Their transactions were
    /// asked about first ([`AfterTx`](crate::app::tx::AfterTx)).
    pub(in crate::app) fn ai_close_sessions_of(&mut self, conn: &str) {
        let tabs: Vec<u64> = self
            .ai
            .convs
            .iter()
            .filter(|(_, c)| c.connection_id == conn && c.session.is_some())
            .map(|(t, _)| *t)
            .collect();
        for tab_id in tabs {
            self.ai_session_lost(tab_id, CallNote::ConnectionChanged);
        }
    }

    /// Stops waiting for a call the user cancelled: its statement is
    /// cancelled and recorded as such.
    pub(super) fn ai_abandon(&mut self, tab_id: u64, p: PendingCall) {
        let PendingKind::Sql(run) = &p.kind else {
            return;
        };
        let Some(c) = self.ai.convs.get(&tab_id) else {
            return;
        };
        let Some(s) = &c.session else {
            return;
        };
        if let Some((error, elapsed)) = &run.failed {
            // It was over: only the user's commit goes on.
            let end = self.ai_failure(run, error).end(*elapsed);
            let entry = self.ai_entry(&c.connection_id, run, end);
            self.record(entry);
            return;
        }
        s.handle.send(SessionCommand::Cancel);
        let end = RunEnd {
            status: RunStatus::Cancelled,
            kind: StatementKind::Other,
            rows: None,
            partial: false,
            duration: p.elapsed(),
            error: None,
        };
        let entry = self.ai_entry(&c.connection_id, run, end);
        self.record(entry);
    }

    /// The history entry of a statement the agent ran.
    fn ai_entry(&self, conn_id: &str, run: &SqlRun, end: RunEnd) -> NewEntry {
        let cfg = self.store.get(conn_id);
        let kind = match end.kind {
            StatementKind::Other => cfg.map_or(StatementKind::Other, |c| {
                classify(&run.sql, language_for(Some(c)))
            }),
            k => k,
        };
        NewEntry {
            at: run.at,
            connection_id: conn_id.to_string(),
            connection_name: cfg.map_or_else(|| conn_id.to_string(), |c| c.name.clone()),
            sql: run.sql.clone(),
            kind,
            status: end.status,
            rows: end.rows,
            partial: end.partial,
            duration_ms: u64::try_from(end.duration.as_millis()).unwrap_or(u64::MAX),
            error: end.error,
            tab_key: None,
            stmt_offset: None,
            error_pos: None,
            database: run.database.clone(),
            source: RunSource::Agent,
        }
    }

    /// Makes `p` the call tab `tab_id`'s agent session waits for.
    pub(super) fn ai_set_pending(&mut self, tab_id: u64, mut p: PendingCall) {
        if let Some(s) = self
            .ai
            .convs
            .get_mut(&tab_id)
            .and_then(|c| c.session.as_mut())
        {
            p.behind = s.ending;
            s.pending = Some(p);
        }
    }

    /// `run_sql`: checks the statement against the mode, then runs it on
    /// the agent's session.
    pub(super) fn ai_run_sql(
        &mut self,
        tab_id: u64,
        item: usize,
        call_id: String,
        reply: ToolReply,
        sql: String,
    ) {
        let since = Instant::now();
        let call = Called {
            item,
            call_id,
            reply,
            since,
        };
        let mode = self.ai.convs.get(&tab_id).map(|c| c.conv.mode);
        let (Some(cfg), Some(mode)) = (self.ai_connection(tab_id), mode) else {
            return call.answer(self, tab_id, Answer::failed(CallNote::NoConnection));
        };
        let dialect = match language_for(Some(&cfg)) {
            Language::Sql(d) => d,
            // What a script does is not known from its text: the session's
            // barrier lets each operation through, asks or refuses.
            lang @ Language::MongoShell => {
                return match guard::check_script(&sql) {
                    Ok(()) => self.ai_exec_sql(tab_id, call, sql, None),
                    Err(r) => {
                        let note = CallNote::Rejected(r, lang);
                        call.answer(self, tab_id, Answer::refused(note));
                    }
                };
            }
        };
        let kind = match guard::check(&sql, dialect, mode, cfg.production) {
            Err(r) => {
                let note = CallNote::Rejected(r, Language::Sql(dialect));
                return call.answer(self, tab_id, Answer::refused(note));
            }
            Ok(Verdict::Run) => return self.ai_exec_sql(tab_id, call, sql, None),
            Ok(Verdict::ConfirmImplicitCommit) => AiConfirmKind::ImplicitCommit,
            Ok(Verdict::ConfirmDestructive(reason)) => AiConfirmKind::Destructive(reason),
        };
        self.ai_confirm_ask(tab_id, call, kind, sql, None, false);
    }

    /// Runs `run_sql`'s statement (accepted by the guard, or by the user)
    /// on the agent's session.
    /// `approved`: what the user was asked and the database that they read,
    /// where it runs or not at all ([`App::ai_elsewhere`]). When it was about
    /// a statement that commits the transaction, its end is then no loss. SQL
    /// that nobody was asked about does not run either while the session does
    /// not know its database.
    pub(super) fn ai_exec_sql(
        &mut self,
        tab_id: u64,
        call: Called,
        sql: String,
        approved: Option<Approved>,
    ) {
        let Some(cfg) = self.ai_connection(tab_id) else {
            return call.answer(self, tab_id, Answer::failed(CallNote::NoConnection));
        };
        let Some(handle) = self.ai_session(tab_id, &cfg) else {
            return call.answer(self, tab_id, Answer::failed(CallNote::NoSession));
        };
        self.next_run += 1;
        let run_id = self.next_run;
        let mut here = None;
        if let Some(s) = self.ai_session_mut(tab_id) {
            here.clone_from(&s.database);
            let kind = approved.as_ref().map(|a| a.kind);
            s.implicit_commit = kind == Some(AiConfirmKind::ImplicitCommit);
        }
        let wanted = match &approved {
            Some(a) => Wanted::Exactly(a.database.clone()),
            None => Wanted::Known,
        };
        handle.send(SessionCommand::ExecuteIn {
            run_id,
            statement: sql.clone(),
            wanted,
        });
        let run = SqlRun {
            run_id,
            sql,
            approved,
            database: here,
            at: Timestamp::now(),
            has_result: false,
            columns: Vec::new(),
            rows: Vec::new(),
            page: 0,
            timed_out: false,
            question: None,
            log: String::new(),
            waited: Duration::ZERO,
            failed: None,
            enough: false,
        };
        self.ai_set_pending(tab_id, call.pending(PendingKind::Sql(Box::new(run))));
    }

    /// The connection of the conversation whose agent session is `id`.
    pub(in crate::app) fn ai_session_connection(&self, id: SessionId) -> Option<String> {
        self.ai
            .convs
            .values()
            .find(|c| c.session.as_ref().is_some_and(|s| s.handle.id == id))
            .map(|c| c.connection_id.clone())
    }

    /// An event of agent session `id` (see [`App::ai_session_connection`]).
    /// The answer to a Commit/Rollback asked by a [`Modal::TxClose`]
    /// may end the app (a quit that waited for it).
    ///
    /// [`Modal::TxClose`]: crate::ui::modal::Modal::TxClose
    pub(in crate::app) fn on_ai_session(&mut self, id: SessionId, ev: SessionEvent) -> Control {
        let Some(tab_id) = self
            .ai
            .convs
            .iter()
            .find(|(_, c)| c.session.as_ref().is_some_and(|s| s.handle.id == id))
            .map(|(t, _)| *t)
        else {
            return Control::Continue;
        };
        self.ai_mongo_event(tab_id, &ev);
        match ev {
            SessionEvent::Connected { database, .. } => {
                if let Some(s) = self.ai_session_mut(tab_id) {
                    s.connected = true;
                }
                if let (Some(c), true) = (self.ai.convs.get_mut(&tab_id), database.is_some()) {
                    // A prompt that said "unknown" is not corrected: only a
                    // move after this is told.
                    if !c.told_unknown {
                        c.prompt_db = c.prompt_db.take().or_else(|| database.clone());
                    }
                    if let Some(s) = &mut c.session {
                        s.database = database;
                    }
                }
            }
            SessionEvent::DatabaseChanged { database } => {
                let Some(c) = self.ai.convs.get_mut(&tab_id) else {
                    return Control::Continue;
                };
                let Some(s) = &mut c.session else {
                    return Control::Continue;
                };
                s.unknown = database.is_none();
                s.database = database;
                // The end of a statement may be known before where it left the
                // session: calls that did not run came between the two.
                let after = s.last_run.map_or(c.conv.items.len(), |i| i + 1);
                for item in after..c.conv.items.len() {
                    self.ai_locate_call(tab_id, item);
                }
            }
            SessionEvent::ConnectFailed(e) => {
                let note = self.ai_connect_failed(&e);
                self.ai_session_lost(tab_id, note)
            }
            SessionEvent::Disconnected { error, tx_lost } => {
                self.ai_session_lost_with(tab_id, CallNote::Db(error.localized()), tx_lost);
            }
            SessionEvent::WorkerDied { message } => {
                self.ai_session_lost(tab_id, CallNote::Db(message))
            }
            SessionEvent::Columns { run_id, columns } => {
                if let Some(run) = self.ai_run_mut(tab_id, run_id) {
                    run.has_result = true;
                    run.columns = columns;
                }
            }
            SessionEvent::Log { run_id, text } => {
                let max = self.ai_limits().max_bytes;
                if let Some(run) = self.ai_run_mut(tab_id, run_id) {
                    // More than the model gets is not kept.
                    if run.log.len() <= max {
                        run.log.push_str(&text);
                        run.log.push('\n');
                    }
                }
            }
            // The agent's writes are told from their log
            // (`App::ai_mongo_event`).
            SessionEvent::Wrote { .. } => {}
            // Never of this session, whose user is asked before.
            SessionEvent::TxSavedBy { .. } => {}
            SessionEvent::MoreColumns { run_id, columns } => {
                if let Some(run) = self.ai_run_mut(tab_id, run_id) {
                    // Rows kept so far have no value for the new columns.
                    let total = run.columns.len() + columns.len();
                    for row in &mut run.rows {
                        row.resize(total, Value::Missing);
                    }
                    run.columns.extend(columns);
                }
            }
            SessionEvent::Rows {
                run_id,
                rows,
                complete,
            } => self.ai_rows(tab_id, run_id, rows, complete),
            SessionEvent::Done {
                run_id,
                summary,
                elapsed,
                ..
            } => {
                // Counted even when the agent no longer waits for it (a
                // cancelled call whose write went through).
                if let Some(s) = self.ai_session_mut(tab_id) {
                    if s.mongo.is_none()
                        && !s.read_only
                        && (summary.rows_affected.is_some() || summary.kind == StatementKind::Ddl)
                    {
                        s.writes += 1;
                    }
                }
                self.ai_mongo_done(tab_id, run_id);
                self.ai_done(tab_id, run_id, &summary, elapsed);
            }
            SessionEvent::Failed {
                run_id,
                error,
                elapsed,
                ..
            } => self.ai_failed(tab_id, run_id, error, elapsed),
            SessionEvent::Metadata {
                generation,
                request,
                result,
            } => self.ai_metadata(tab_id, generation, request, result),
            SessionEvent::Located { id, place } => self.ai_located(tab_id, id, place),
            SessionEvent::Elsewhere { run_id, place } => self.ai_elsewhere(tab_id, run_id, place),
            SessionEvent::CancelFailed { error } => {
                let timed_out = self
                    .ai_session_mut(tab_id)
                    .and_then(|s| s.pending.as_ref())
                    .is_some_and(|p| matches!(&p.kind, PendingKind::Sql(r) if r.timed_out));
                if timed_out {
                    let note = self.ai_timeout(Some(error.localized()));
                    self.ai_session_lost(tab_id, note);
                }
            }
            SessionEvent::TxState { state, .. }
                if self
                    .ai_session_mut(tab_id)
                    .is_some_and(|s| s.mongo.is_some()) =>
            {
                self.ai_mongo_tx_state(tab_id, state);
            }
            SessionEvent::TxState { state, .. } => {
                let mut lost = false;
                if let Some(s) = self.ai_session_mut(tab_id) {
                    // Ended without the user's Commit/Rollback (whose
                    // `TxDone` already marked it ended) and not by a
                    // statement the user let commit it: the server rolled
                    // it back (a cancelled SQLite write, a MySQL deadlock).
                    lost = state == TxState::Idle && s.held_tx() && !s.implicit_commit;
                    s.tx = state;
                    if state == TxState::Idle {
                        s.writes = 0;
                    }
                    // Aborted on the server (PostgreSQL): nothing in it
                    // can be committed any more, and every later statement
                    // would fail. The per-statement savepoint keeps errors
                    // from getting here; should one still, it is a loss
                    // like any other, and the app rolls it back.
                    if state == TxState::Failed && !s.read_only {
                        s.end_tx(false);
                        s.discarding = true;
                        lost = true;
                    }
                }
                if lost {
                    self.ai_tx_lost(tab_id);
                }
            }
            SessionEvent::TxDone { op, result } => return self.ai_tx_done(tab_id, op, &result),
            SessionEvent::TxNotice(msg) => self.set_status(tr(msg), MessageLevel::Warning),
            ev @ SessionEvent::ConfirmOp { .. } => self.ai_op_asked(tab_id, ev),
            // Kept for the end of the statement (`App::ai_mongo_event`).
            SessionEvent::Writes { .. } => {}
            SessionEvent::Started { run_id, .. } => self.ai_started(tab_id, run_id),
            SessionEvent::Connecting { .. }
            | SessionEvent::Plan { .. }
            | SessionEvent::Draining { .. } => {}
        }
        Control::Continue
    }

    pub(super) fn ai_session_mut(&mut self, tab_id: u64) -> Option<&mut AgentSession> {
        self.ai.convs.get_mut(&tab_id)?.session.as_mut()
    }

    /// Statement `run_id` of tab `tab_id`'s agent starts where its session is.
    fn ai_started(&mut self, tab_id: u64, run_id: u64) {
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return;
        };
        let Some(s) = &mut c.session else {
            return;
        };
        let Some(p) = &mut s.pending else {
            return;
        };
        if let PendingKind::Sql(run) = &mut p.kind {
            if run.run_id == run_id {
                run.database.clone_from(&s.database);
                s.last_run = Some(p.item);
                c.conv.locate_call(p.item, s.database.clone());
            }
        }
    }

    /// The statement `run_id` the agent's session of tab `tab_id` runs,
    /// if the agent still waits for it.
    pub(super) fn ai_run_mut(&mut self, tab_id: u64, run_id: u64) -> Option<&mut SqlRun> {
        match &mut self.ai_session_mut(tab_id)?.pending.as_mut()?.kind {
            PendingKind::Sql(run) if run.run_id == run_id => Some(run),
            _ => None,
        }
    }

    /// What a statement that ran past `query_timeout` answers; `detail`:
    /// what failed after it, if anything.
    fn ai_timeout(&self, detail: Option<String>) -> CallNote {
        CallNote::Timeout {
            secs: self.ai.settings.agent.query_timeout.as_secs(),
            detail,
        }
    }

    /// The agent's session of tab `tab_id` is gone (`msg` says why): the
    /// call waiting for it fails, and the next one opens another.
    pub(super) fn ai_session_lost(&mut self, tab_id: u64, note: CallNote) {
        self.ai_session_lost_with(tab_id, note, false);
    }

    /// [`App::ai_session_lost`], when the worker may have said a
    /// transaction was open (`worker_tx_lost`). A Free-mode transaction
    /// that goes with the session is never lost silently: the status says
    /// so and the model is told ([`App::ai_tx_lost`]).
    fn ai_session_lost_with(&mut self, tab_id: u64, note: CallNote, worker_tx_lost: bool) {
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return;
        };
        let Some(mut s) = c.session.take() else {
            return;
        };
        c.left(&s);
        let conn_id = c.connection_id.clone();
        s.handle.send(SessionCommand::Close);
        if s.mongo.is_some() {
            self.ai_mongo_gone(tab_id, &mut s);
        } else if s.held_tx() || (worker_tx_lost && !s.read_only) {
            self.ai_tx_lost(tab_id);
        }
        let Some(mut p) = s.pending.take() else {
            return;
        };
        if let PendingKind::Sql(run) = &mut p.kind {
            // It had failed already, and only waited for the user's commit.
            if let Some((error, elapsed)) = run.failed.take() {
                let failure = self.ai_failure(run, &error);
                let entry = self.ai_entry(&conn_id, run, failure.end(elapsed));
                self.record(entry);
                return self.ai_reply_pending(tab_id, p, failure.answer);
            }
        }
        if let PendingKind::Sql(run) = &p.kind {
            let end = RunEnd {
                status: RunStatus::Error,
                kind: StatementKind::Other,
                rows: None,
                partial: false,
                duration: p.elapsed(),
                error: Some(note.text(crate::i18n::locale())),
            };
            let entry = self.ai_entry(&conn_id, run, end);
            self.record(entry);
        }
        self.ai_reply_pending(tab_id, p, Answer::failed(note));
    }

    /// Takes the call tab `tab_id`'s agent session waits for, with the
    /// session.
    pub(super) fn ai_take_pending(&mut self, tab_id: u64) -> Option<PendingCall> {
        self.ai_session_mut(tab_id)?.pending.take()
    }

    /// Rows of statement `run_id`: kept up to `max_rows` + 1; past that
    /// the agent gets `max_rows` of them and is told more exist, and the
    /// statement is stopped.
    fn ai_rows(&mut self, tab_id: u64, run_id: u64, rows: Vec<Vec<Value>>, complete: bool) {
        let max_rows = self.ai.settings.agent.max_rows;
        let cfg = self
            .ai
            .convs
            .get(&tab_id)
            .and_then(|c| self.store.get(&c.connection_id));
        let lang = language_for(cfg);
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return;
        };
        let Some(s) = c.session.as_mut() else {
            return;
        };
        let Some(PendingCall {
            kind: PendingKind::Sql(run),
            ..
        }) = s.pending.as_mut()
        else {
            return;
        };
        if run.run_id != run_id {
            return;
        }
        if run.enough {
            return;
        }
        run.page += rows.len();
        let room = (max_rows + 1).saturating_sub(run.rows.len());
        run.rows.extend(rows.into_iter().take(room));
        if run.rows.len() <= max_rows {
            if !complete && run.page >= PAGE_SIZE {
                run.page = 0;
                s.handle.send(SessionCommand::FetchMore);
            }
            return;
        }
        // Enough: the rest is not read. A query is cancelled; a write
        // with `RETURNING` (Free mode) is left to finish, since cancelling
        // would undo it (its savepoint, or the transaction): the worker
        // reads the rest before the next command.
        // On MongoDB a cancel could undo what the script wrote before it
        // read, and the transaction with it: the reading stops without one,
        // which may have to wait for the documents on their way. The call
        // waits too, with its time limit, until the session says how the
        // script left the transaction (`App::ai_done`).
        if s.mongo.is_some() && !s.read_only {
            run.enough = true;
            s.handle.send(SessionCommand::StopReading { run_id });
            return;
        }
        if s.read_only || classify(&run.sql, lang) == StatementKind::Select {
            s.handle.send(SessionCommand::Cancel);
        }
        let Some(p) = s.pending.take() else {
            return;
        };
        let elapsed = p.elapsed();
        let PendingKind::Sql(mut run) = p.kind else {
            return;
        };
        run.rows.truncate(max_rows);
        let text = self.ai_rows_text(&run, true);
        let n = u64::try_from(run.rows.len()).ok();
        let end = RunEnd {
            status: RunStatus::Ok,
            // A write with `RETURNING` (Free mode) gets here too: the
            // history classifies the statement.
            kind: StatementKind::Other,
            rows: n,
            partial: true,
            duration: elapsed,
            error: None,
        };
        self.ai_record_run(tab_id, &run, end);
        self.ai_reply(
            tab_id,
            p.item,
            p.call_id,
            &p.reply,
            Answer::ok(text, n, elapsed),
        );
    }

    /// The limits of what the model gets of a result.
    fn ai_limits(&self) -> Limits {
        Limits::from_settings(&self.ai.settings.agent)
    }

    /// The rows of `run` for the model, after what it printed.
    fn ai_rows_text(&self, run: &SqlRun, more: bool) -> String {
        let limits = self.ai_limits();
        let room = limits.beside(&run.log);
        let text = tools::format_rows(&run.columns, &run.rows, more, &room);
        tools::with_printed(&run.log, text, &limits)
    }

    /// Statement `run_id` ended well.
    fn ai_done(&mut self, tab_id: u64, run_id: u64, summary: &ExecSummary, elapsed: Duration) {
        if self.ai_run_mut(tab_id, run_id).is_none() {
            return;
        }
        let Some(mut p) = self.ai_take_pending(tab_id) else {
            return;
        };
        let PendingKind::Sql(run) = &mut p.kind else {
            return;
        };
        let partial = run.enough;
        run.rows.truncate(self.ai.settings.agent.max_rows);
        let (text, rows) = if run.has_result {
            let text = self.ai_rows_text(run, partial);
            (text, u64::try_from(run.rows.len()).ok())
        } else {
            let text = tools::format_write(summary);
            let text = tools::with_printed(&run.log, text, &self.ai_limits());
            (text, summary.rows_affected)
        };
        let end = RunEnd {
            status: RunStatus::Ok,
            kind: summary.kind,
            rows,
            partial,
            duration: elapsed,
            error: None,
        };
        self.ai_record_run(tab_id, run, end);
        self.ai_reply_pending(tab_id, p, Answer::ok(text, rows, elapsed));
    }

    /// Statement `run_id` failed (or was cancelled after its timeout).
    fn ai_failed(&mut self, tab_id: u64, run_id: u64, error: DbError, elapsed: Duration) {
        let lost = matches!(error, DbError::ConnectionLost(_));
        let user_ends = !lost && self.ai_mongo_failed(tab_id, run_id, &error);
        let Some(run) = self.ai_run_mut(tab_id, run_id) else {
            return;
        };
        if user_ends {
            run.failed = Some((error, elapsed));
            return;
        }
        if lost {
            // The worker stops: the next call opens another session.
            return self.ai_session_lost(tab_id, CallNote::Db(error.localized()));
        }
        self.ai_tell_failed(tab_id, &error, elapsed);
    }

    /// The end of the transaction that the user asked for was answered: the
    /// model hears of the script that had failed meanwhile, if one had.
    pub(super) fn ai_failed_told(&mut self, tab_id: u64) {
        let pending = self.ai_session_mut(tab_id).and_then(|s| s.pending.as_mut());
        let failed = pending.and_then(|p| match &mut p.kind {
            PendingKind::Sql(run) => run.failed.take(),
            PendingKind::Metadata(_) | PendingKind::Locate(_) => None,
        });
        if let Some((error, elapsed)) = failed {
            self.ai_tell_failed(tab_id, &error, elapsed);
        }
    }

    /// Answers the call that waits for tab `tab_id`'s session: its statement
    /// failed with `error`.
    fn ai_tell_failed(&mut self, tab_id: u64, error: &DbError, elapsed: Duration) {
        let Some(p) = self.ai_take_pending(tab_id) else {
            return;
        };
        let PendingKind::Sql(run) = &p.kind else {
            return;
        };
        let failure = self.ai_failure(run, error);
        self.ai_record_run(tab_id, run, failure.end(elapsed));
        self.ai_reply_pending(tab_id, p, failure.answer);
    }

    /// What the model and the history get of `run`, which failed with
    /// `error`; not what became of its writes, which is told apart.
    fn ai_failure(&self, run: &SqlRun, error: &DbError) -> Failure {
        let timed_out = run.timed_out && error.is_cancelled();
        let note = match error {
            _ if timed_out => self.ai_timeout(None),
            DbError::OpDeclined { op } => CallNote::OpDeclined { op: op.clone() },
            _ => CallNote::Db(error.localized()),
        };
        let said = note.text(crate::i18n::locale());
        let mut answer = if matches!(error, DbError::OpDeclined { .. }) {
            Answer::refused(note)
        } else {
            Answer::failed(note)
        };
        let limits = self.ai_limits();
        answer.content = tools::with_printed(&run.log, answer.content, &limits);
        Failure { said, answer }
    }

    /// Records statement `run` of tab `tab_id`'s agent session.
    fn ai_record_run(&mut self, tab_id: u64, run: &SqlRun, end: RunEnd) {
        let Some(c) = self.ai.convs.get(&tab_id) else {
            return;
        };
        let entry = self.ai_entry(&c.connection_id, run, end);
        self.record(entry);
    }

    /// When [`App::ai_poll_timers`] next has something to do: the end of
    /// the time limit of a call some agent session waits for (or of the
    /// grace after cancelling it).
    pub(in crate::app) fn ai_next_wakeup(&self) -> Option<Instant> {
        let timeout = self.ai.settings.agent.query_timeout;
        self.ai
            .convs
            .values()
            .filter_map(|c| c.session.as_ref())
            .filter_map(|s| Some((s.pending.as_ref()?, s.connected)))
            // It did not start.
            .filter(|(p, _)| p.behind == 0)
            .filter_map(|(p, connected)| match &p.kind {
                // It waits for the user, who takes the time it takes.
                PendingKind::Sql(run) if run.question.is_some() => None,
                // It is over: the user's commit takes the time it takes.
                PendingKind::Sql(run) if run.failed.is_some() => None,
                PendingKind::Sql(run) if run.timed_out => {
                    Some(p.since + run.waited + timeout + CANCEL_GRACE)
                }
                PendingKind::Sql(run) => Some(p.since + run.waited + timeout),
                // Behind what was sent before, as the user's commit.
                PendingKind::Locate(_) if connected => None,
                PendingKind::Metadata(_) | PendingKind::Locate(_) => Some(p.since + timeout),
            })
            .min()
    }

    /// With every tick: a statement of the agent past `query_timeout` is
    /// cancelled (and the agent told once the database gave it up, or
    /// [`CANCEL_GRACE`] later, dropping the session); a metadata load past
    /// it fails, dropping the session. So does a statement not asked about yet
    /// whose session did not open; once it is open, that statement waits as
    /// long as what was sent before takes. And whatever was sent behind the end
    /// of a transaction has its time only from then on.
    pub(in crate::app) fn ai_poll_timers(&mut self, now: Instant) {
        let timeout = self.ai.settings.agent.query_timeout;
        let mut give_up = Vec::new();
        let secs = timeout.as_secs();
        for (tab_id, c) in &mut self.ai.convs {
            let Some(s) = c.session.as_mut() else {
                continue;
            };
            let Some(p) = s.pending.as_mut().filter(|p| p.behind == 0) else {
                continue;
            };
            let waited = match &p.kind {
                PendingKind::Sql(run) => run.waited_until(now),
                PendingKind::Metadata(_) | PendingKind::Locate(_) => Duration::ZERO,
            };
            let ran = now.saturating_duration_since(p.since);
            let ran = ran.saturating_sub(waited);
            if ran < timeout {
                continue;
            }
            match &mut p.kind {
                PendingKind::Sql(run) if run.question.is_some() || run.failed.is_some() => {}
                PendingKind::Sql(run) if !run.timed_out => {
                    run.timed_out = true;
                    s.handle.send(SessionCommand::Cancel);
                }
                PendingKind::Sql(_) => {
                    if ran >= timeout + CANCEL_GRACE {
                        let note = CallNote::Timeout { secs, detail: None };
                        give_up.push((*tab_id, note));
                    }
                }
                PendingKind::Metadata(_) => {
                    give_up.push((*tab_id, CallNote::StructureTimeout { secs }));
                }
                PendingKind::Locate(_) if s.connected => {}
                PendingKind::Locate(_) => {
                    give_up.push((*tab_id, CallNote::ConnectTimeout { secs }));
                }
            }
        }
        for (tab_id, note) in give_up {
            self.ai_session_lost(tab_id, note);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc::{self, Receiver};
    use std::sync::Arc;

    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{ConnectOptions, Connection, Row};
    use tokio::runtime::Runtime;

    use super::*;
    use crate::config::connections::{ConnectionParams, TxDefault};
    use crate::db::types::{DriverKind, TxMode};

    const WAIT: Duration = Duration::from_secs(10);

    /// Passwords in memory only; tunnels that are never used.
    fn ctx() -> ConnectContext {
        let secrets =
            crate::secrets::Secrets::new(Arc::new(crate::secrets::MemorySecretStore::new()));
        let env = crate::ssh::SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
        ConnectContext::headless(secrets, crate::ssh::Tunnels::new(env))
    }

    fn sqlite_scalar(rt: &Runtime, path: &Path, sql: &str) -> i64 {
        rt.block_on(async {
            let mut c = SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
                .connect()
                .await
                .unwrap();
            let v: i64 = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
                .fetch_one(&mut c)
                .await
                .unwrap()
                .get(0);
            c.close().await.unwrap();
            v
        })
    }

    /// The next event of run `run_id` that ends it.
    fn run_end(rx: &Receiver<(SessionId, SessionEvent)>, run_id: u64) -> SessionEvent {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left).expect("the run's end") {
                (_, ev @ SessionEvent::Done { run_id: r, .. })
                | (_, ev @ SessionEvent::Failed { run_id: r, .. })
                    if r == run_id =>
                {
                    return ev
                }
                (_, SessionEvent::ConnectFailed(e)) => panic!("{e:?}"),
                _ => {}
            }
        }
    }

    /// The database refuses a write sent straight to the agent's
    /// Read-only session, past the guard (design §5.2, second layer).
    #[test]
    fn read_only_holds_even_past_the_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let rt = Runtime::new().unwrap();
        let before = sqlite_scalar(
            &rt,
            &path,
            "CREATE TABLE pedidos(id INTEGER); INSERT INTO pedidos VALUES (1), (2); \
             SELECT count(*) FROM pedidos",
        );
        assert_eq!(before, 2);
        let cfg = ConnectionConfig {
            id: "t".into(),
            name: "t".into(),
            group: None,
            kind: DriverKind::Sqlite,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Sqlite { path: path.clone() },
        };
        // Free mode: read-write, in a manual transaction.
        let free = agent_spec(cfg.clone(), None, false, ctx(), WAIT);
        assert!(!free.read_only);
        assert!(free.agent);
        assert_eq!(free.mode, TxMode::Manual);
        let spec = agent_spec(cfg, None, true, ctx(), WAIT);
        assert!(spec.read_only);
        assert!(spec.agent);
        assert_eq!(spec.mode, TxMode::Auto);
        let (tx, rx) = mpsc::channel();
        let handle = spawn_session(rt.handle(), 1, spec, tx);
        for (run_id, sql) in [
            (1, "insert into pedidos values (3)"),
            (2, "delete from pedidos"),
            (3, "create table outra(x integer)"),
        ] {
            handle.send(SessionCommand::Execute {
                run_id,
                statements: vec![sql.into()],
            });
            match run_end(&rx, run_id) {
                SessionEvent::Failed { error, .. } => {
                    assert_ne!(error, DbError::Cancelled, "{sql}");
                }
                other => panic!("{sql} ran: {other:?}"),
            }
        }
        // It still reads.
        handle.send(SessionCommand::Execute {
            run_id: 4,
            statements: vec!["select count(*) from pedidos".into()],
        });
        assert!(matches!(run_end(&rx, 4), SessionEvent::Done { .. }));
        handle.send(SessionCommand::Close);
        assert_eq!(sqlite_scalar(&rt, &path, "select count(*) from pedidos"), 2);
        assert_eq!(
            sqlite_scalar(
                &rt,
                &path,
                "select count(*) from sqlite_master where name = 'outra'"
            ),
            0
        );
    }
}
