//! Per-tab session worker.
//!
//! The UI thread never touches the database. Each editor tab owns one worker:
//! a tokio task that owns one [`Session`] (one physical connection), receives
//! [`SessionCommand`]s through a [`SessionHandle`] and reports
//! [`SessionEvent`]s on a `std::sync::mpsc` channel that the UI drains without
//! blocking.
//!
//! # Event protocol
//!
//! On start the worker connects and emits [`SessionEvent::Connected`] or
//! [`SessionEvent::ConnectFailed`] (after which it stops).
//!
//! For each statement of an [`SessionCommand::Execute`], in order:
//!
//! 1. `Started { index, sql }`.
//! 2. `Columns` when the statement produces a result set (queries, and DML with
//!    `RETURNING`). Statements without a result set (plain DML, DDL, ...) emit
//!    neither `Columns` nor `Rows`.
//! 3. `Rows { complete: false }` as row batches arrive, until [`PAGE_SIZE`]
//!    rows of the current page were delivered. The worker then stops reading
//!    the session's [`RowSink`](super::types::RowSink) (applying backpressure to the driver) until a
//!    [`SessionCommand::FetchMore`] opens another page.
//! 4. When the result set ends, a final `Rows { complete: true }` (its `rows`
//!    may be empty). It is only sent when `Columns` was sent.
//! 5. `Done` with `rows_fetched` = rows delivered to the UI, or `Failed`, which
//!    also skips the remaining statements of the run.
//!
//! A result whose size is an exact multiple of [`PAGE_SIZE`] completes without
//! an extra `FetchMore` when the driver has already finished.
//!
//! Only the **last** statement of a run waits for `FetchMore`, so a paged
//! result never stalls the statements after it. A statement followed by
//! others delivers at most its first page and ignores `FetchMore`; once a
//! row beyond that page shows up (proving the result has more):
//!
//! - a query (`SELECT`) stops there: its results are abandoned and it reports
//!   `Done` with `rows_fetched` = [`PAGE_SIZE`], without a final
//!   `Rows { complete: true }` (the result is partial);
//! - any other statement (e.g. `UPDATE ... RETURNING`) runs to completion,
//!   since stopping it would undo the write; rows beyond the first page are
//!   dropped, then `Rows { complete: true }` and `Done` follow as usual.
//!
//! # Interruptions
//!
//! [`SessionCommand::Cancel`] interrupts the running statement (re-sending the
//! interrupt every [`Session::cancel_retry`] until the driver returns, for
//! engines like SQLite where an interrupt sent before the engine starts the
//! statement is lost) and ends the run, skipping
//! the remaining statements. A command already queued when a statement is about
//! to start prevents it from starting at all. The interrupted statement reports
//! what actually happened:
//!
//! - `Done` if the driver returned success before the abort took effect and
//!   the statement was not a query (a write, DDL, ...).
//! - `Failed` with the real error if one raced the cancel.
//! - `Failed { error: Cancelled }` otherwise, including a query that finished
//!   but whose remaining rows are dropped.
//!
//! A write whose rows were still being delivered when the abort came (e.g.
//! `INSERT ... RETURNING` on a pending page) has already made its changes when
//! the session says so ([`Session::writes_done_before_rows`], SQLite), so
//! it is not interrupted: the receiver is dropped, the driver stops
//! delivering and lets the write end, and the statement is reported as `Done`
//! with the `rows_affected` the driver knows. A write interrupted before it
//! produced rows that the interrupt rolled back is `Failed { error: Cancelled }`.
//! `Cancelled` always means the user's cancel took effect; a consumer that
//! merely went away is not one.
//!
//! A new `Execute` while a statement is running cancels the old run the same
//! way (it gets its `Done`/`Failed`), then starts the new run. Only a pending
//! paginated result (columns sent, page full, waiting for `FetchMore`) is
//! discarded quietly: no further events are emitted for the old `run_id`.
//! `Close` (or dropping every handle) interrupts and stops the worker without
//! reporting.
//!
//! `LoadMetadata` is only served between runs; requests that arrive during a
//! run are queued and answered, in order, once the run ends or is discarded.

use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::{self as tmpsc, UnboundedReceiver, UnboundedSender};
use tokio::time::MissedTickBehavior;

use super::types::{
    Column, ExecSummary, ForeignKey, SchemaInfo, ServerVersion, SinkMsg, StatementKind,
    TableDetail, TableInfo, Value,
};
use super::{open_session, CancelHandle, DbError, Session};
use crate::config::connections::ConnectionConfig;
use crate::secrets::Secrets;
use crate::sql::{classify, Dialect};

/// Rows delivered per page before the worker waits for [`SessionCommand::FetchMore`].
pub const PAGE_SIZE: usize = 500;

/// Identifies a session worker; echoed with every event it sends.
pub type SessionId = u64;

/// A metadata lookup answered with [`SessionEvent::Metadata`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataRequest {
    /// List databases.
    Databases,
    /// List schemas.
    Schemas,
    /// List tables and views of a schema.
    Tables {
        /// Schema to list.
        schema: String,
    },
    /// Describe one table.
    Table {
        /// Owning schema.
        schema: String,
        /// Table name.
        table: String,
    },
    /// List all foreign keys of a schema.
    ForeignKeys {
        /// Schema to inspect.
        schema: String,
    },
}

/// The answer to a [`MetadataRequest`].
#[derive(Debug, Clone, PartialEq)]
pub enum MetadataResponse {
    /// Answer to [`MetadataRequest::Databases`].
    Databases(Vec<String>),
    /// Answer to [`MetadataRequest::Schemas`].
    Schemas(Vec<SchemaInfo>),
    /// Answer to [`MetadataRequest::Tables`].
    Tables {
        /// The requested schema.
        schema: String,
        /// Its tables and views.
        tables: Vec<TableInfo>,
    },
    /// Answer to [`MetadataRequest::Table`].
    Table(TableDetail),
    /// Answer to [`MetadataRequest::ForeignKeys`].
    ForeignKeys {
        /// The requested schema.
        schema: String,
        /// Its foreign keys.
        fks: Vec<ForeignKey>,
    },
}

/// A command for a session worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCommand {
    /// Runs `statements` in order, one [`Session::execute`] call each.
    /// Cancels a running statement, or quietly discards a pending page, of the
    /// previous run first.
    Execute {
        /// Caller-chosen id echoed in the run's events.
        run_id: u64,
        /// Statements, already split.
        statements: Vec<String>,
    },
    /// Delivers one more page of up to [`PAGE_SIZE`] rows. Ignored unless the
    /// current page is full and the statement is the last of its run.
    FetchMore,
    /// Cancels the running statement and ends the run (see the module docs for
    /// the reported outcome).
    Cancel,
    /// Loads metadata; queued while a run is in progress.
    LoadMetadata(MetadataRequest),
    /// Stops the worker and closes the connection (also implied by dropping
    /// every [`SessionHandle`]).
    Close,
}

/// An event reported by a session worker.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// The connection is open.
    Connected {
        /// Server product and version.
        version: ServerVersion,
        /// Whether the engine has a database level above schemas.
        has_database_level: bool,
    },
    /// The connection could not be opened; the worker has stopped.
    ConnectFailed(DbError),
    /// A statement started.
    Started {
        /// Run the statement belongs to.
        run_id: u64,
        /// Position of the statement in the run.
        index: usize,
        /// Statement text.
        sql: String,
    },
    /// Result columns of the current statement; sent once, before its rows.
    Columns {
        /// Run the statement belongs to.
        run_id: u64,
        /// Result columns.
        columns: Vec<Column>,
    },
    /// A batch of rows of the current statement.
    Rows {
        /// Run the statement belongs to.
        run_id: u64,
        /// Rows, possibly empty when `complete` is true.
        rows: Vec<Vec<Value>>,
        /// True on the last batch of the result set.
        complete: bool,
    },
    /// A statement finished successfully.
    Done {
        /// Run the statement belongs to.
        run_id: u64,
        /// Position of the statement in the run.
        index: usize,
        /// Statement outcome.
        summary: ExecSummary,
        /// Execution time, excluding time spent waiting for `FetchMore`.
        elapsed: Duration,
        /// Rows delivered in `Rows` events.
        rows_fetched: u64,
    },
    /// A statement failed or was cancelled; the rest of the run is skipped.
    Failed {
        /// Run the statement belongs to.
        run_id: u64,
        /// Position of the statement in the run.
        index: usize,
        /// What went wrong.
        error: DbError,
        /// Execution time, excluding time spent waiting for `FetchMore`.
        elapsed: Duration,
    },
    /// The answer to a [`SessionCommand::LoadMetadata`].
    Metadata {
        /// The request being answered.
        request: MetadataRequest,
        /// Its outcome.
        result: Result<MetadataResponse, DbError>,
    },
}

/// Sends commands to a session worker. Cheap to clone; the worker stops once
/// every handle is dropped.
#[derive(Debug, Clone)]
pub struct SessionHandle {
    /// The worker's id, as echoed in its events.
    pub id: SessionId,
    tx: UnboundedSender<SessionCommand>,
}

impl SessionHandle {
    /// Queues a command. Never blocks; ignored if the worker has stopped.
    pub fn send(&self, cmd: SessionCommand) {
        let _ = self.tx.send(cmd);
    }
}

/// Spawns a worker on `rt` that connects with `cfg` (through
/// [`open_session`], with passwords from `secrets` and the connect
/// `timeout`) and reports to `events`.
pub fn spawn_session(
    rt: &tokio::runtime::Handle,
    id: SessionId,
    cfg: ConnectionConfig,
    secrets: Secrets,
    timeout: Duration,
    events: Sender<(SessionId, SessionEvent)>,
) -> SessionHandle {
    let (tx, rx) = tmpsc::unbounded_channel();
    rt.spawn(run_worker(id, cfg, secrets, timeout, events, rx));
    SessionHandle { id, tx }
}

/// Event sink of one worker; a vanished receiver (UI gone) is ignored.
struct Emitter {
    id: SessionId,
    tx: Sender<(SessionId, SessionEvent)>,
}

impl Emitter {
    fn emit(&self, ev: SessionEvent) {
        let _ = self.tx.send((self.id, ev));
    }
}

/// How a run ended.
enum RunEnd {
    /// All statements ran, or one failed.
    Finished,
    /// A new `Execute` arrived; run it next.
    Superseded {
        run_id: u64,
        statements: Vec<String>,
    },
    /// `Close` arrived or every handle was dropped.
    Close,
}

/// How one statement ended.
enum StmtEnd {
    /// Go on with the next statement of the run.
    Next,
    /// The run is over.
    Stop(RunEnd),
}

async fn run_worker(
    id: SessionId,
    cfg: ConnectionConfig,
    secrets: Secrets,
    timeout: Duration,
    events: Sender<(SessionId, SessionEvent)>,
    cmds: UnboundedReceiver<SessionCommand>,
) {
    let out = Emitter { id, tx: events };
    let connected = open_session(&cfg, None, &secrets, timeout).await;
    let mut session = match connected {
        Ok(s) => s,
        Err(e) => {
            out.emit(SessionEvent::ConnectFailed(e));
            return;
        }
    };
    out.emit(SessionEvent::Connected {
        version: session.server_version().clone(),
        has_database_level: session.has_database_level(),
    });
    serve(session.as_mut(), Dialect::for_kind(cfg.kind), &out, cmds).await;
}

/// Command loop of a connected worker; returns when the worker should stop.
async fn serve(
    session: &mut dyn Session,
    dialect: Dialect,
    out: &Emitter,
    mut cmds: UnboundedReceiver<SessionCommand>,
) {
    let mut queued_meta: VecDeque<MetadataRequest> = VecDeque::new();
    while let Some(cmd) = cmds.recv().await {
        let mut next = match cmd {
            SessionCommand::Execute { run_id, statements } => Some((run_id, statements)),
            SessionCommand::LoadMetadata(req) => {
                answer_metadata(&mut *session, req, out).await;
                None
            }
            SessionCommand::FetchMore | SessionCommand::Cancel => None,
            SessionCommand::Close => return,
        };
        while let Some((run_id, statements)) = next.take() {
            let end = run(
                &mut *session,
                dialect,
                run_id,
                statements,
                &mut cmds,
                &mut queued_meta,
                out,
            )
            .await;
            match end {
                RunEnd::Finished => {}
                RunEnd::Superseded { run_id, statements } => next = Some((run_id, statements)),
                RunEnd::Close => return,
            }
            // Between runs: answer what was queued meanwhile, in order.
            while let Some(req) = queued_meta.pop_front() {
                answer_metadata(&mut *session, req, out).await;
            }
        }
    }
}

async fn answer_metadata(session: &mut dyn Session, req: MetadataRequest, out: &Emitter) {
    let request = req.clone();
    let res = match req {
        MetadataRequest::Databases => session
            .list_databases()
            .await
            .map(MetadataResponse::Databases),
        MetadataRequest::Schemas => session.list_schemas().await.map(MetadataResponse::Schemas),
        MetadataRequest::Tables { schema } => session
            .list_tables(&schema)
            .await
            .map(|tables| MetadataResponse::Tables { schema, tables }),
        MetadataRequest::Table { schema, table } => session
            .describe_table(&schema, &table)
            .await
            .map(MetadataResponse::Table),
        MetadataRequest::ForeignKeys { schema } => session
            .foreign_keys(&schema)
            .await
            .map(|fks| MetadataResponse::ForeignKeys { schema, fks }),
    };
    out.emit(SessionEvent::Metadata {
        request,
        result: res,
    });
}

async fn run(
    session: &mut dyn Session,
    dialect: Dialect,
    run_id: u64,
    statements: Vec<String>,
    cmds: &mut UnboundedReceiver<SessionCommand>,
    queued_meta: &mut VecDeque<MetadataRequest>,
    out: &Emitter,
) -> RunEnd {
    let last = statements.len().saturating_sub(1);
    for (index, sql) in statements.into_iter().enumerate() {
        out.emit(SessionEvent::Started {
            run_id,
            index,
            sql: sql.clone(),
        });
        let paging = if index < last {
            Paging::FirstPage(classify(&sql, dialect))
        } else {
            Paging::OnDemand
        };
        let stmt = Statement {
            run_id,
            index,
            out,
            cancel: session.cancel_handle(),
            retry: session.cancel_retry(),
            paging,
            kind: classify(&sql, dialect),
            writes_done_before_rows: session.writes_done_before_rows(),
        };
        match stmt.run(session, &sql, cmds, queued_meta).await {
            StmtEnd::Next => {}
            StmtEnd::Stop(end) => return end,
        }
    }
    RunEnd::Finished
}

/// Why the worker stopped consuming a statement's results early.
enum Abort {
    /// The user cancelled: report the outcome and end the run.
    Cancel,
    /// A new run replaces this one: report the outcome (unless it was a
    /// pending page), then start the new run.
    Supersede {
        run_id: u64,
        statements: Vec<String>,
    },
    /// The worker is closing: end without reporting.
    Close,
}

/// What a command received while a statement runs asks for.
enum MidCommand {
    /// Open another page.
    FetchMore,
    /// Stop this statement.
    Abort(Abort),
    /// Nothing for the statement (ignored, or metadata now queued).
    None,
}

/// Classifies a command received mid-statement, queueing metadata requests.
/// `None` (every handle dropped) means `Close`.
fn mid_command(
    cmd: Option<SessionCommand>,
    queued_meta: &mut VecDeque<MetadataRequest>,
) -> MidCommand {
    match cmd {
        Some(SessionCommand::FetchMore) => MidCommand::FetchMore,
        Some(SessionCommand::LoadMetadata(req)) => {
            queued_meta.push_back(req);
            MidCommand::None
        }
        Some(SessionCommand::Execute { run_id, statements }) => {
            MidCommand::Abort(Abort::Supersede { run_id, statements })
        }
        Some(SessionCommand::Cancel) => MidCommand::Abort(Abort::Cancel),
        Some(SessionCommand::Close) | None => MidCommand::Abort(Abort::Close),
    }
}

/// How a statement's result set is paged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Paging {
    /// The last statement of a run: pages open on [`SessionCommand::FetchMore`].
    OnDemand,
    /// Other statements follow: only the first page is delivered (see the
    /// module docs). Holds the statement's classification.
    FirstPage(StatementKind),
}

/// One statement being executed and paged.
struct Statement<'a> {
    run_id: u64,
    index: usize,
    out: &'a Emitter,
    cancel: CancelHandle,
    /// [`Session::cancel_retry`] of the session.
    retry: Option<Duration>,
    paging: Paging,
    /// Classification of the statement.
    kind: StatementKind,
    /// [`Session::writes_done_before_rows`] of the session.
    writes_done_before_rows: bool,
}

/// Receives from the sink, or never resolves once it is gone.
async fn recv_sink(rx: &mut Option<tmpsc::Receiver<SinkMsg>>) -> Option<SinkMsg> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Waits for the next retry tick, or forever without retries.
async fn retry_tick(retry: &mut Option<tokio::time::Interval>) {
    match retry {
        Some(i) => {
            i.tick().await;
        }
        None => std::future::pending().await,
    }
}

impl Statement<'_> {
    /// Starts a cancellation without waiting for it: the request runs on
    /// its own task while the statement goes on being polled.
    fn fire_cancel(&self) {
        drop(tokio::spawn(self.cancel.start()));
    }

    async fn run(
        &self,
        session: &mut dyn Session,
        sql: &str,
        cmds: &mut UnboundedReceiver<SessionCommand>,
        queued_meta: &mut VecDeque<MetadataRequest>,
    ) -> StmtEnd {
        let started = Instant::now();

        // A Cancel/Execute/Close already waiting: do not start the statement.
        // (Interrupting a statement the engine has not started yet is a no-op.)
        let mut queued: Option<Abort> = None;
        loop {
            let cmd = match cmds.try_recv() {
                Ok(cmd) => Some(cmd),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => None,
            };
            let disconnected = cmd.is_none();
            if let MidCommand::Abort(next) = mid_command(cmd, queued_meta) {
                queued = Some(merge_abort(queued.take(), next));
            }
            if disconnected {
                break;
            }
        }
        if let Some(abort) = queued {
            return self.aborted(
                abort,
                false,
                Err(DbError::Cancelled),
                started,
                Duration::ZERO,
                0,
            );
        }

        let mut paused_for = Duration::ZERO;
        let mut paused_at: Option<Instant> = None;

        // Capacity 1: once a page is full the driver can buffer at most one
        // more batch before `sink.send` blocks it.
        let (sink, rx) = tmpsc::channel(1);
        let mut rx = Some(rx);
        let mut exec = session.execute(sql, sink);
        let mut result: Option<Result<ExecSummary, DbError>> = None;

        // Rows received but not yet delivered (beyond the current page).
        let mut carry: VecDeque<Vec<Value>> = VecDeque::new();
        let mut budget = PAGE_SIZE;
        let mut columns_sent = false;
        let mut rows_fetched: u64 = 0;
        let mut abort: Option<Abort> = None;
        // Whether the first abort was a new Execute hitting a pending page.
        let mut quiet = false;
        let mut retry = self.retry.map(|period| {
            let mut i = tokio::time::interval(period);
            i.set_missed_tick_behavior(MissedTickBehavior::Delay);
            i
        });

        loop {
            if let Some(res) = result.take() {
                // The driver has finished: everything it produced is in `carry`.
                if let Some(abort) = abort.take() {
                    return self.aborted(abort, quiet, res, started, paused_for, rows_fetched);
                }
                if let Err(error) = res {
                    self.out.emit(SessionEvent::Failed {
                        run_id: self.run_id,
                        index: self.index,
                        error,
                        elapsed: started.elapsed().saturating_sub(paused_for),
                    });
                    return StmtEnd::Stop(RunEnd::Finished);
                }
                result = Some(res);
            }

            // Deliver carried rows into the current page. A finished result
            // with nothing left completes even when the page is full.
            let finished = result.is_some() && rx.is_none();
            if budget > 0 || (finished && carry.is_empty()) {
                let n = budget.min(carry.len());
                let complete = finished && n == carry.len();
                if n > 0 || (complete && columns_sent) {
                    let rows: Vec<_> = carry.drain(..n).collect();
                    budget -= n;
                    rows_fetched += n as u64;
                    self.out.emit(SessionEvent::Rows {
                        run_id: self.run_id,
                        rows,
                        complete,
                    });
                }
                if complete {
                    if let Some(Ok(summary)) = result.take() {
                        self.out.emit(SessionEvent::Done {
                            run_id: self.run_id,
                            index: self.index,
                            summary,
                            elapsed: started.elapsed().saturating_sub(paused_for),
                            rows_fetched,
                        });
                    }
                    return StmtEnd::Next;
                }
                if budget == 0 && paused_at.is_none() {
                    paused_at = Some(Instant::now());
                }
            }

            if let Paging::FirstPage(kind) = self.paging {
                if budget == 0 && !carry.is_empty() && abort.is_none() {
                    // The first page is out and more rows exist.
                    if kind == StatementKind::Select {
                        // Abandon the rest: dropping the receiver and the
                        // future stops the driver; the session stays usable.
                        drop(rx);
                        drop(exec);
                        self.out.emit(SessionEvent::Done {
                            run_id: self.run_id,
                            index: self.index,
                            summary: ExecSummary {
                                kind,
                                rows_affected: None,
                            },
                            elapsed: started.elapsed().saturating_sub(paused_for),
                            rows_fetched,
                        });
                        return StmtEnd::Next;
                    }
                    // A write must finish: drop what does not fit the page
                    // and go on reading.
                    carry.clear();
                    continue;
                }
            }

            let closing = matches!(abort, Some(Abort::Close));
            // A write that already produced rows has made its changes (only
            // the output is left): dropping the receiver ends it without
            // undoing them, so it is not interrupted.
            let write_applied = columns_sent
                && self.writes_done_before_rows
                && matches!(
                    self.kind,
                    StatementKind::Insert | StatementKind::Update | StatementKind::Delete
                );
            let interrupting = abort.is_some() && result.is_none() && !write_applied;
            tokio::select! {
                biased;
                // Disabled once closing: a closed channel would be ready forever.
                cmd = cmds.recv(), if !closing => match mid_command(cmd, queued_meta) {
                    // Only the last statement pages on demand (R16): a
                    // statement followed by others never opens a page.
                    MidCommand::FetchMore => {
                        if budget == 0 && abort.is_none() && self.paging == Paging::OnDemand {
                            budget = PAGE_SIZE;
                            if let Some(at) = paused_at.take() {
                                paused_for += at.elapsed();
                            }
                        }
                    }
                    MidCommand::None => {}
                    MidCommand::Abort(next) => {
                        if abort.is_none() {
                            // Page full and nothing abandoned yet: the result
                            // is waiting for FetchMore.
                            let pending_page =
                                columns_sent && budget == 0 && self.paging == Paging::OnDemand;
                            quiet = pending_page
                                && self.kind == StatementKind::Select
                                && matches!(next, Abort::Supersede { .. });
                        }
                        abort = Some(merge_abort(abort.take(), next));
                        if result.is_none() && !write_applied {
                            self.fire_cancel();
                        }
                        // Dropping the receiver unblocks a driver waiting on
                        // `sink.send`; nothing more is delivered.
                        rx = None;
                        carry.clear();
                        budget = 0;
                    }
                },
                res = &mut exec, if result.is_none() => {
                    // `sink` was dropped with the finished future: move what
                    // is still buffered into `carry`.
                    if let Some(r) = rx.as_mut() {
                        while let Ok(msg) = r.try_recv() {
                            self.accept(msg, &mut carry, &mut columns_sent);
                        }
                    }
                    rx = None;
                    result = Some(res);
                }
                // An interrupt sent before the engine started the statement is
                // lost: repeat it until the driver returns.
                _ = retry_tick(&mut retry), if interrupting => self.fire_cancel(),
                // With a full first page, keep reading to learn whether more
                // rows exist (and to drain a write that must finish).
                msg = recv_sink(&mut rx), if carry.is_empty()
                    && (budget > 0 || (abort.is_none() && self.paging != Paging::OnDemand)) => match msg {
                    Some(msg) => self.accept(msg, &mut carry, &mut columns_sent),
                    // The driver dropped the sink; its result follows.
                    None => rx = None,
                },
            }
        }
    }

    /// Takes one sink message: columns go out at once, rows wait in `carry`.
    fn accept(&self, msg: SinkMsg, carry: &mut VecDeque<Vec<Value>>, columns_sent: &mut bool) {
        match msg {
            SinkMsg::Columns(columns) => {
                *columns_sent = true;
                self.out.emit(SessionEvent::Columns {
                    run_id: self.run_id,
                    columns,
                });
            }
            SinkMsg::Rows(rows) => carry.extend(rows),
        }
    }

    /// Ends a statement whose results were abandoned, reporting its outcome
    /// unless it is closing or was a quietly discarded pending page.
    fn aborted(
        &self,
        abort: Abort,
        quiet: bool,
        res: Result<ExecSummary, DbError>,
        started: Instant,
        paused_for: Duration,
        rows_fetched: u64,
    ) -> StmtEnd {
        let next = match abort {
            Abort::Close => return StmtEnd::Stop(RunEnd::Close),
            Abort::Cancel => RunEnd::Finished,
            Abort::Supersede { run_id, statements } => RunEnd::Superseded { run_id, statements },
        };
        if quiet {
            return StmtEnd::Stop(next);
        }
        let elapsed = started.elapsed().saturating_sub(paused_for);
        match res {
            // It completed anyway and had effects (write, DDL, ...): say so.
            Ok(summary) if summary.kind != StatementKind::Select => {
                self.out.emit(SessionEvent::Done {
                    run_id: self.run_id,
                    index: self.index,
                    summary,
                    elapsed,
                    rows_fetched,
                });
            }
            // A genuine error that raced the cancel.
            Err(error) if error != DbError::Cancelled => {
                self.out.emit(SessionEvent::Failed {
                    run_id: self.run_id,
                    index: self.index,
                    error,
                    elapsed,
                });
            }
            // Interrupted, or a query whose remaining rows are dropped.
            _ => {
                self.out.emit(SessionEvent::Failed {
                    run_id: self.run_id,
                    index: self.index,
                    error: DbError::Cancelled,
                    elapsed,
                });
            }
        }
        StmtEnd::Stop(next)
    }
}

/// Combines a new abort reason with an earlier one: `Close` beats everything,
/// a newer `Execute` beats an older one and a `Cancel`, and a `Cancel` never
/// downgrades a pending `Execute`.
fn merge_abort(prev: Option<Abort>, next: Abort) -> Abort {
    match (prev, next) {
        (Some(Abort::Close), _) => Abort::Close,
        (Some(prev @ Abort::Supersede { .. }), Abort::Cancel) => prev,
        (_, next) => next,
    }
}

#[cfg(test)]
mod tests {
    //! Deterministic tests with a fake session that loses an interrupt sent
    //! before its statement is running (like `sqlite3_interrupt`). The fake is
    //! driven by events, never by timing: `execute` reports when it has been
    //! entered, and every `cancel()` call wakes it.

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
    use std::sync::Arc;

    use async_trait::async_trait;
    use tokio::sync::Notify;

    use super::*;
    use crate::db::types::{RowSink, TxMode, TxState};

    const TIMEOUT: Duration = Duration::from_secs(2);
    const QUIET: Duration = Duration::from_millis(300);

    struct Fake {
        running: Arc<AtomicBool>,
        interrupted: Arc<AtomicBool>,
        /// Woken by every `cancel()` call, whether it interrupted or was lost.
        cancel_called: Arc<Notify>,
        /// Signalled when `execute` has been entered.
        entered: mpsc::Sender<()>,
        /// Lets `"select page"` deliver the row beyond its first page.
        proceed: Arc<Notify>,
        /// What [`Session::writes_done_before_rows`] answers.
        writes_done: bool,
    }

    #[async_trait]
    impl Session for Fake {
        async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
            let _ = self.entered.send(());
            match sql {
                // Exactly one page, then (once allowed) one more row.
                "select page" => {
                    let col = Column {
                        name: "x".into(),
                        type_name: String::new(),
                    };
                    let page = (0..PAGE_SIZE as i64).map(|i| vec![Value::Int(i)]);
                    let _ = sink.send(SinkMsg::Columns(vec![col])).await;
                    let _ = sink.send(SinkMsg::Rows(page.collect())).await;
                    self.proceed.notified().await;
                    let _ = sink.send(SinkMsg::Rows(vec![vec![Value::Int(-1)]])).await;
                    return Ok(ExecSummary {
                        kind: StatementKind::Select,
                        rows_affected: None,
                    });
                }
                // A write with one result row, then it waits to be
                // interrupted (rolled back) or to see its sink closed.
                "insert returning x" => {
                    let col = Column {
                        name: "x".into(),
                        type_name: String::new(),
                    };
                    let _ = sink.send(SinkMsg::Columns(vec![col])).await;
                    let _ = sink.send(SinkMsg::Rows(vec![vec![Value::Int(1)]])).await;
                    self.running.store(true, Ordering::SeqCst);
                    loop {
                        tokio::select! {
                            _ = self.cancel_called.notified() => {}
                            _ = sink.closed() => {}
                        }
                        if self.interrupted.swap(false, Ordering::SeqCst) {
                            self.running.store(false, Ordering::SeqCst);
                            return Err(DbError::Cancelled);
                        }
                        if sink.is_closed() {
                            return Ok(ExecSummary {
                                kind: StatementKind::Insert,
                                rows_affected: Some(1),
                            });
                        }
                    }
                }
                "quick" => {
                    return Ok(ExecSummary {
                        kind: StatementKind::Other,
                        rows_affected: None,
                    })
                }
                _ => {}
            }
            // Not running yet: the first interrupt is lost.
            self.cancel_called.notified().await;
            match sql {
                // Commits once the (ignored) interrupt has arrived.
                "dml" => Ok(ExecSummary {
                    kind: StatementKind::Insert,
                    rows_affected: Some(1),
                }),
                // Runs until a later interrupt reaches it.
                _ => {
                    self.running.store(true, Ordering::SeqCst);
                    loop {
                        self.cancel_called.notified().await;
                        if self.interrupted.swap(false, Ordering::SeqCst) {
                            self.running.store(false, Ordering::SeqCst);
                            return Err(DbError::Cancelled);
                        }
                    }
                }
            }
        }
        fn cancel_handle(&self) -> CancelHandle {
            let running = self.running.clone();
            let interrupted = self.interrupted.clone();
            let called = self.cancel_called.clone();
            CancelHandle::new(move || {
                if running.load(Ordering::SeqCst) {
                    interrupted.store(true, Ordering::SeqCst);
                }
                called.notify_one();
                Box::pin(std::future::ready(Ok(())))
            })
        }
        /// Like SQLite, an early interrupt is lost: it must be repeated.
        fn cancel_retry(&self) -> Option<Duration> {
            Some(Duration::from_millis(50))
        }
        fn writes_done_before_rows(&self) -> bool {
            self.writes_done
        }
        fn tx_state(&self) -> TxState {
            TxState::Idle
        }
        async fn set_tx_mode(&mut self, _: TxMode) -> Result<(), DbError> {
            Ok(())
        }
        async fn commit(&mut self) -> Result<(), DbError> {
            Ok(())
        }
        async fn rollback(&mut self) -> Result<(), DbError> {
            Ok(())
        }
        fn server_version(&self) -> &ServerVersion {
            unimplemented!()
        }
        fn has_database_level(&self) -> bool {
            false
        }
        async fn list_databases(&mut self) -> Result<Vec<String>, DbError> {
            Err(DbError::Unsupported("fake"))
        }
        async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
            Err(DbError::Unsupported("fake"))
        }
        async fn list_tables(&mut self, _: &str) -> Result<Vec<TableInfo>, DbError> {
            Err(DbError::Unsupported("fake"))
        }
        async fn describe_table(&mut self, _: &str, _: &str) -> Result<TableDetail, DbError> {
            Err(DbError::Unsupported("fake"))
        }
        async fn foreign_keys(&mut self, _: &str) -> Result<Vec<ForeignKey>, DbError> {
            Err(DbError::Unsupported("fake"))
        }
    }

    type Events = Receiver<(SessionId, SessionEvent)>;

    struct Harness {
        _rt: tokio::runtime::Runtime,
        handle: SessionHandle,
        events: Events,
        entered: Receiver<()>,
        proceed: Arc<Notify>,
    }

    fn spawn_fake() -> Harness {
        spawn_fake_with(Vec::new())
    }

    fn spawn_fake_writes_done(writes_done: bool) -> Harness {
        spawn_fake_cfg(Vec::new(), writes_done)
    }

    /// Spawns the worker with `queued` already in its command channel.
    fn spawn_fake_with(queued: Vec<SessionCommand>) -> Harness {
        spawn_fake_cfg(queued, false)
    }

    fn spawn_fake_cfg(queued: Vec<SessionCommand>, writes_done: bool) -> Harness {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (etx, events) = mpsc::channel();
        let (ctx, crx) = tmpsc::unbounded_channel();
        for cmd in queued {
            ctx.send(cmd).unwrap();
        }
        let (entered_tx, entered) = mpsc::channel();
        let proceed = Arc::new(Notify::new());
        let fake_proceed = proceed.clone();
        rt.spawn(async move {
            let mut fake = Fake {
                running: Arc::default(),
                interrupted: Arc::default(),
                cancel_called: Arc::default(),
                entered: entered_tx,
                proceed: fake_proceed,
                writes_done,
            };
            serve(
                &mut fake,
                Dialect::Generic,
                &Emitter { id: 1, tx: etx },
                crx,
            )
            .await;
        });
        Harness {
            _rt: rt,
            handle: SessionHandle { id: 1, tx: ctx },
            events,
            entered,
            proceed,
        }
    }

    impl Harness {
        fn next(&self) -> SessionEvent {
            self.events.recv_timeout(TIMEOUT).expect("event").1
        }

        /// Runs `sql` (then a statement that must never start) and returns
        /// once the fake is inside `execute`, past the worker's pre-start
        /// check of queued commands.
        fn execute_and_wait_entered(&self, sql: &str) {
            self.handle.send(SessionCommand::Execute {
                run_id: 1,
                statements: vec![sql.into(), "never".into()],
            });
            assert!(matches!(
                self.next(),
                SessionEvent::Started { index: 0, .. }
            ));
            self.entered.recv_timeout(TIMEOUT).expect("execute entered");
        }

        fn assert_quiet(&self) {
            assert!(matches!(
                self.events.recv_timeout(QUIET),
                Err(RecvTimeoutError::Timeout)
            ));
            assert!(self.entered.try_recv().is_err(), "next statement started");
        }
    }

    #[test]
    fn cancel_before_engine_starts_is_retried() {
        let h = spawn_fake();
        h.execute_and_wait_entered("slow");
        // The first interrupt is lost by construction; only a retry ends it.
        h.handle.send(SessionCommand::Cancel);
        assert!(matches!(
            h.next(),
            SessionEvent::Failed {
                index: 0,
                error: DbError::Cancelled,
                ..
            }
        ));
        h.assert_quiet();
    }

    #[test]
    fn close_before_engine_starts_stops_worker() {
        let h = spawn_fake();
        h.execute_and_wait_entered("slow");
        h.handle.send(SessionCommand::Close);
        assert!(matches!(
            h.events.recv_timeout(TIMEOUT),
            Err(RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn cancelled_write_that_committed_is_done() {
        let h = spawn_fake();
        h.execute_and_wait_entered("dml");
        // The fake commits only after this cancel reached it.
        h.handle.send(SessionCommand::Cancel);
        match h.next() {
            SessionEvent::Done {
                index: 0, summary, ..
            } => {
                assert_eq!(summary.rows_affected, Some(1));
            }
            other => panic!("{other:?}"),
        }
        // The run still ends: the next statement never starts.
        h.assert_quiet();
    }

    /// Cancels `insert returning x` after its first row.
    fn cancel_after_first_row(writes_done: bool) -> SessionEvent {
        let h = spawn_fake_writes_done(writes_done);
        h.execute_and_wait_entered("insert returning x");
        loop {
            if matches!(h.next(), SessionEvent::Rows { .. }) {
                break;
            }
        }
        h.handle.send(SessionCommand::Cancel);
        h.next()
    }

    #[test]
    fn cancel_of_applied_write_is_not_interrupted_when_the_session_says_so() {
        assert!(matches!(
            cancel_after_first_row(true),
            SessionEvent::Done { .. }
        ));
    }

    #[test]
    fn cancel_after_first_row_of_a_write_interrupts_by_default() {
        assert!(matches!(
            cancel_after_first_row(false),
            SessionEvent::Failed {
                error: DbError::Cancelled,
                ..
            }
        ));
    }

    #[test]
    fn command_queued_before_start_skips_statement() {
        // Both commands are queued before the worker task exists, so the
        // pre-start check sees the Cancel and execute is never entered.
        let h = spawn_fake_with(vec![
            SessionCommand::Execute {
                run_id: 1,
                statements: vec!["slow".into()],
            },
            SessionCommand::Cancel,
        ]);
        assert!(matches!(h.next(), SessionEvent::Started { index: 0, .. }));
        assert!(matches!(
            h.next(),
            SessionEvent::Failed {
                index: 0,
                error: DbError::Cancelled,
                ..
            }
        ));
        h.assert_quiet();
    }

    #[test]
    fn fetch_more_never_opens_a_page_of_a_non_last_statement() {
        let h = spawn_fake();
        h.handle.send(SessionCommand::Execute {
            run_id: 1,
            statements: vec!["select page".into(), "quick".into()],
        });
        assert!(matches!(h.next(), SessionEvent::Started { index: 0, .. }));
        assert!(matches!(h.next(), SessionEvent::Columns { .. }));
        match h.next() {
            SessionEvent::Rows { rows, complete, .. } => {
                assert_eq!(rows.len(), PAGE_SIZE);
                assert!(!complete);
            }
            other => panic!("{other:?}"),
        }
        // The worker is now reading on to learn whether more rows exist. The
        // FetchMore is queued before the fake may produce row 501, and the
        // worker polls commands first, so it sees the FetchMore first.
        h.handle.send(SessionCommand::FetchMore);
        h.proceed.notify_one();
        match h.next() {
            SessionEvent::Done {
                index: 0,
                rows_fetched,
                ..
            } => assert_eq!(rows_fetched, PAGE_SIZE as u64),
            other => panic!("{other:?}"),
        }
        assert!(matches!(h.next(), SessionEvent::Started { index: 1, .. }));
        assert!(matches!(h.next(), SessionEvent::Done { index: 1, .. }));
    }
}
