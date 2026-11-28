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
//!    the session's [`RowSink`] (applying backpressure to the driver) until a
//!    [`SessionCommand::FetchMore`] opens another page.
//! 4. When the result set ends, a final `Rows { complete: true }` (its `rows`
//!    may be empty). It is only sent when `Columns` was sent.
//! 5. `Done` with `rows_fetched` = rows delivered to the UI, or `Failed`, which
//!    also skips the remaining statements of the run.
//!
//! A result whose size is an exact multiple of [`PAGE_SIZE`] completes without
//! an extra `FetchMore` when the driver has already finished.
//!
//! [`SessionCommand::Cancel`] interrupts the running statement and the run
//! ends with `Failed { error: Cancelled }`. A new `Execute` while a run is in
//! progress (running, or holding a pending page) discards it quietly: no
//! further events are emitted for the old `run_id`. `LoadMetadata` is only
//! served between runs; requests that arrive during a run are queued and
//! answered, in order, once the run ends or is discarded.

use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{self as tmpsc, UnboundedReceiver, UnboundedSender};

use super::types::{
    Column, ExecSummary, ForeignKey, SchemaInfo, ServerVersion, SinkMsg, TableDetail, TableInfo,
    Value,
};
use super::{driver_for, CancelHandle, DbError, Session};
use crate::config::connections::ConnectionConfig;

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
    /// Discards any run still in progress.
    Execute {
        /// Caller-chosen id echoed in the run's events.
        run_id: u64,
        /// Statements, already split.
        statements: Vec<String>,
    },
    /// Delivers one more page of up to [`PAGE_SIZE`] rows. Ignored unless the
    /// current page is full.
    FetchMore,
    /// Cancels the running statement; the run ends with `Failed { Cancelled }`.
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
    Metadata(Result<MetadataResponse, DbError>),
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

/// Spawns a worker on `rt` that connects with `cfg` and reports to `events`.
pub fn spawn_session(
    rt: &tokio::runtime::Handle,
    id: SessionId,
    cfg: ConnectionConfig,
    events: Sender<(SessionId, SessionEvent)>,
) -> SessionHandle {
    let (tx, rx) = tmpsc::unbounded_channel();
    rt.spawn(run_worker(id, cfg, events, rx));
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
    Done,
    Failed,
    Run(RunEnd),
}

async fn run_worker(
    id: SessionId,
    cfg: ConnectionConfig,
    events: Sender<(SessionId, SessionEvent)>,
    mut cmds: UnboundedReceiver<SessionCommand>,
) {
    let out = Emitter { id, tx: events };
    let connected = match driver_for(cfg.kind) {
        Ok(driver) => driver.connect(&cfg).await,
        Err(e) => Err(e),
    };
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

    let mut queued_meta: VecDeque<MetadataRequest> = VecDeque::new();
    while let Some(cmd) = cmds.recv().await {
        let mut next = match cmd {
            SessionCommand::Execute { run_id, statements } => Some((run_id, statements)),
            SessionCommand::LoadMetadata(req) => {
                answer_metadata(session.as_mut(), req, &out).await;
                None
            }
            SessionCommand::FetchMore | SessionCommand::Cancel => None,
            SessionCommand::Close => return,
        };
        while let Some((run_id, statements)) = next.take() {
            let end = run(
                session.as_mut(),
                run_id,
                statements,
                &mut cmds,
                &mut queued_meta,
                &out,
            )
            .await;
            match end {
                RunEnd::Finished => {}
                RunEnd::Superseded { run_id, statements } => next = Some((run_id, statements)),
                RunEnd::Close => return,
            }
            // Between runs: answer what was queued meanwhile, in order.
            while let Some(req) = queued_meta.pop_front() {
                answer_metadata(session.as_mut(), req, &out).await;
            }
        }
    }
}

async fn answer_metadata(session: &mut dyn Session, req: MetadataRequest, out: &Emitter) {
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
    out.emit(SessionEvent::Metadata(res));
}

async fn run(
    session: &mut dyn Session,
    run_id: u64,
    statements: Vec<String>,
    cmds: &mut UnboundedReceiver<SessionCommand>,
    queued_meta: &mut VecDeque<MetadataRequest>,
    out: &Emitter,
) -> RunEnd {
    for (index, sql) in statements.into_iter().enumerate() {
        out.emit(SessionEvent::Started {
            run_id,
            index,
            sql: sql.clone(),
        });
        let stmt = Statement {
            run_id,
            index,
            out,
            cancel: session.cancel_handle(),
        };
        match stmt.run(session, &sql, cmds, queued_meta).await {
            StmtEnd::Done => {}
            StmtEnd::Failed => return RunEnd::Finished,
            StmtEnd::Run(end) => return end,
        }
    }
    RunEnd::Finished
}

/// Why the worker stopped consuming a statement's results early.
enum Abort {
    /// The user cancelled: report `Failed { Cancelled }`.
    Cancel,
    /// A new run replaces this one: end quietly.
    Supersede {
        run_id: u64,
        statements: Vec<String>,
    },
    /// The worker is closing: end quietly.
    Close,
}

/// One statement being executed and paged.
struct Statement<'a> {
    run_id: u64,
    index: usize,
    out: &'a Emitter,
    cancel: CancelHandle,
}

/// Receives from the sink, or never resolves once it is gone.
async fn recv_sink(rx: &mut Option<tmpsc::Receiver<SinkMsg>>) -> Option<SinkMsg> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

impl Statement<'_> {
    async fn run(
        &self,
        session: &mut dyn Session,
        sql: &str,
        cmds: &mut UnboundedReceiver<SessionCommand>,
        queued_meta: &mut VecDeque<MetadataRequest>,
    ) -> StmtEnd {
        let started = Instant::now();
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

        loop {
            if let Some(res) = result.take() {
                // The driver has finished: everything it produced is in `carry`.
                if let Some(abort) = abort.take() {
                    return self.aborted(abort, res, started, paused_for);
                }
                if let Err(error) = res {
                    self.out.emit(SessionEvent::Failed {
                        run_id: self.run_id,
                        index: self.index,
                        error,
                        elapsed: started.elapsed().saturating_sub(paused_for),
                    });
                    return StmtEnd::Failed;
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
                    return StmtEnd::Done;
                }
                if budget == 0 && paused_at.is_none() {
                    paused_at = Some(Instant::now());
                }
            }

            let closing = matches!(abort, Some(Abort::Close));
            tokio::select! {
                biased;
                // Disabled once closing: a closed channel would be ready forever.
                cmd = cmds.recv(), if !closing => {
                    let next = match cmd {
                        Some(SessionCommand::FetchMore) => {
                            if budget == 0 && abort.is_none() {
                                budget = PAGE_SIZE;
                                if let Some(at) = paused_at.take() {
                                    paused_for += at.elapsed();
                                }
                            }
                            None
                        }
                        Some(SessionCommand::LoadMetadata(req)) => {
                            queued_meta.push_back(req);
                            None
                        }
                        Some(SessionCommand::Execute { run_id, statements }) => {
                            Some(Abort::Supersede { run_id, statements })
                        }
                        Some(SessionCommand::Cancel) => Some(Abort::Cancel),
                        Some(SessionCommand::Close) | None => Some(Abort::Close),
                    };
                    if let Some(next) = next {
                        abort = Some(merge_abort(abort.take(), next));
                        if result.is_none() {
                            self.cancel.cancel();
                        }
                        // Dropping the receiver unblocks a driver waiting on
                        // `sink.send`; nothing more is delivered.
                        rx = None;
                        carry.clear();
                        budget = 0;
                    }
                }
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
                msg = recv_sink(&mut rx), if budget > 0 && carry.is_empty() => match msg {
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

    /// Ends a statement whose results were abandoned.
    fn aborted(
        &self,
        abort: Abort,
        res: Result<ExecSummary, DbError>,
        started: Instant,
        paused_for: Duration,
    ) -> StmtEnd {
        match abort {
            Abort::Cancel => {
                // Report a genuine error that raced the cancel; otherwise the
                // run was cancelled, even if the driver had already finished.
                let error = match res {
                    Err(e) if e != DbError::Cancelled => e,
                    _ => DbError::Cancelled,
                };
                self.out.emit(SessionEvent::Failed {
                    run_id: self.run_id,
                    index: self.index,
                    error,
                    elapsed: started.elapsed().saturating_sub(paused_for),
                });
                StmtEnd::Failed
            }
            Abort::Supersede { run_id, statements } => {
                StmtEnd::Run(RunEnd::Superseded { run_id, statements })
            }
            Abort::Close => StmtEnd::Run(RunEnd::Close),
        }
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
