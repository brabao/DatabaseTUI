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
//! On start the worker connects, applies the tab's [`TxMode`], and emits
//! [`SessionEvent::Connected`] followed by one [`SessionEvent::TxState`], or
//! [`SessionEvent::ConnectFailed`] (after which it stops). A connection
//! through an SSH tunnel first reports its stages
//! ([`SessionEvent::Connecting`]: each hop's login, then the database).
//!
//! `Connected` says whether the session has the manual mode
//! ([`Session::manual_tx`]; a standalone MongoDB server has none). A tab
//! that asked for it where there is none opens in autocommit, as its
//! `TxState` says. The AI agent's session never does: what it writes waits
//! for a person to commit it, so it is a `ConnectFailed` with the reason.
//!
//! The question has the connect timeout, after which it failed. A session
//! that asked for autocommit does not need the answer, and opens anyway
//! (`manual_tx: None`, which is not a no): `SetTxMode(Manual)` asks again,
//! for as long, and its `TxDone` has the error of a question that fails.
//! One that asked for manual is a `ConnectFailed`. A lost connection is one
//! for both.
//!
//! Connecting can be given up: a `Cancel` or `Close` received meanwhile (or
//! every handle dropped) abandons the attempt at once and reports
//! `ConnectFailed(Cancelled)`. The other commands received meanwhile wait
//! for the session and are then served in the order they came, as if they
//! had just arrived, except that only the latest run (`Execute` or
//! `Explain`) is kept (the earlier runs report nothing) and `FetchMore`,
//! `ConfirmAbortTx` and `ConfirmOpAnswer`, which have nothing to act on yet,
//! are dropped.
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
//!    also skips the remaining statements of the run. A statement the session
//!    refuses to run ([`DbError::Refused`]) is a `Failed` like any other.
//! 6. `TxState` when the transaction state or mode changed, then
//!    `DatabaseChanged` when the current database changed. When the session
//!    asks for it ([`Session::sync_after`]), the worker first asks the server
//!    ([`Session::sync_state`]), and a reported autocommit flag becomes the
//!    tab's mode.
//!
//! A script of MongoDB that moved to another database says so as soon as it may
//! wait for a person ([`SinkMsg::Database`]): `DatabaseChanged` then comes before
//! its question or its `Columns`, and step 6 only says what changed after that.
//!
//! A `Failed` waits for step 6: it comes after the `TxState` and
//! `DatabaseChanged` the failure caused, so whoever acts on it at once (the
//! agent answers the model) already knows the transaction it left. A `Done`
//! keeps its place before them, unless the reading was stopped
//! ([`SessionCommand::StopReading`]).
//!
//! A result whose size is an exact multiple of [`PAGE_SIZE`] completes without
//! an extra `FetchMore` when the driver has already finished.
//!
//! Only the **last** statement of a run waits for `FetchMore`, so a paged
//! result never stalls the statements after it. A statement followed by
//! others delivers at most its first page and ignores `FetchMore`; once a
//! row beyond that page shows up (proving the result has more):
//!
//! - a query (`SELECT`) stops there: the session is released (see below) and
//!   the statement reports `Done` with `rows_fetched` = [`PAGE_SIZE`], without
//!   a final `Rows { complete: true }` (the result is partial);
//! - any other statement (e.g. `UPDATE ... RETURNING`) runs to completion,
//!   since stopping it would undo the write; rows beyond the first page are
//!   dropped, then `Rows { complete: true }` and `Done` follow as usual.
//!
//! # Questions
//!
//! A statement may stop at an operation that a person has to confirm first
//! ([`SinkMsg::Confirm`]: a destructive or administrative operation of a
//! MongoDB script, on a production connection, or one of the AI agent's that
//! would run outside its transaction). The worker keeps the question and
//! emits [`SessionEvent::ConfirmOp`]; the statement goes on once
//! [`SessionCommand::ConfirmOpAnswer`] answers it, with a yes or a no. A
//! statement asks one question at a time, and any number of them. The time
//! it waits is not in its `elapsed`.
//!
//! Only a yes to that very question lets the operation run:
//!
//! - an answer that names another run or another question (a second answer to
//!   the one before, say), or that comes when nothing is asked, between runs
//!   or while connecting, is ignored;
//! - whatever stops the statement (`Cancel`, a new run, `Close`, every handle
//!   dropped) cancels it first and only then drops the question, asked or
//!   still in the sink. So it ends as cancelled, not as declined;
//! - a statement that ends takes its question with it: the UI forgets the
//!   question of a run at its `Done` or `Failed`, or when the session is gone.
//!
//! A session asks only before the first `Columns` of the statement (MongoDB
//! sends rows once the script has ended), so no question ever waits behind a
//! full page.
//!
//! # EXPLAIN runs
//!
//! For each statement of an [`SessionCommand::Explain`], in order:
//!
//! 1. `Started { index, sql }`.
//! 2. One [`Session::explain`] call. Its plan is converted on the worker
//!    ([`plan::parse`], which never fails) and sent as `Plan`, followed by
//!    `Done` with `summary` [`StatementKind::Explain`] (no
//!    `rows_affected`, no extra results) and `rows_fetched` 0. A failure is
//!    a `Failed` (with the error position the driver made relative to
//!    `sql`), which skips the remaining statements.
//! 3. `TxState` and `DatabaseChanged` as for a query.
//!
//! An EXPLAIN has no result set and asks nothing: no `Columns` or `Rows`,
//! and `FetchMore`, `ConfirmAbortTx` and `ConfirmOpAnswer` are ignored. It is
//! a run like any other: it replaces the previous run (an `Execute` or
//! `Explain`) and is replaced, cancelled and closed as below, and the
//! commands served between runs wait for it.
//!
//! **The driver's call is never abandoned midway**: [`Session::explain`]
//! undoes its wrapper (the transaction or savepoint it ran in) only when it
//! runs to the end. A `Cancel`, a new run or `Close` cancels the call
//! through the session's [`CancelHandle`] and keeps waiting for it. Then the
//! statement reports, like an interrupted query, `Failed { error:
//! Cancelled }`, even when the plan arrived anyway (an EXPLAIN has no
//! lasting effects, and ANALYZE is always undone), or the real error that
//! raced the cancel; nothing when closing. No `Plan` is sent, and the run
//! ends. Only a cancellation that does not complete within
//! [`CANCEL_TIMEOUT`] gives up on the call, as for a query: `Failed { error:
//! Cancelled }` (nothing when closing), then `Disconnected { error:
//! CancelTimeout, .. }`, and the worker stops and drops the session,
//! closing the connection so that the server undoes the wrapper.
//!
//! # Interruptions
//!
//! [`SessionCommand::Cancel`] interrupts the running statement and ends the
//! run, skipping the remaining statements. Engines that lose a cancel sent
//! before the statement starts (SQLite) get it again every
//! [`Session::cancel_retry`] until the driver returns; the others get one
//! cancellation per request (a later `Cancel` sends another once the first
//! completed). A cancellation that fails is reported as
//! [`SessionEvent::CancelFailed`]; the statement goes on.
//!
//! **A cancel never reaches the next statement.** After a statement, the
//! worker waits for every cancellation it sent to complete before it starts
//! anything else on the session. A cancellation that has not completed
//! [`CANCEL_TIMEOUT`] after it was sent closes the connection instead:
//! the statement still running reports `Failed { error: Cancelled }`, then
//! `Disconnected { error: CancelTimeout, tx_lost }` follows and the worker
//! stops.
//!
//! A command already queued when a statement is about to start prevents it
//! from starting at all. The interrupted statement reports what actually
//! happened:
//!
//! - `Done` if the driver returned success before the abort took effect and
//!   the statement was not a query or an EXPLAIN (a write, DDL, ...).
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
//! merely went away is not one. A session whose writes are not undone
//! (MongoDB) says [`DbError::CancelledAfterWrites`] instead when the statement
//! had written; everything said here of `Cancelled` holds for it, and the
//! event carries it as the session returned it.
//!
//! A new `Execute` or `Explain` while a statement is running cancels the
//! old run the same way (it gets its `Done`/`Failed`), then starts the new
//! run. Only a pending paginated result (columns sent, page full, waiting
//! for `FetchMore`) is discarded quietly: no further events are emitted for
//! the old `run_id`. Not on MongoDB, where the statement may have written
//! before its rows: it reports its outcome like a running one.
//! A `Cancel` that arrives while the old run is still being stopped (or its
//! pending result drained) for a new run cancels the new run instead:
//! it never starts and reports `Failed { index: 0, error: Cancelled }` at
//! once, without a `Started`; the old run then reports its outcome as if
//! the `Cancel` had come alone.
//! `Close` (or dropping every handle) interrupts and stops the worker without
//! reporting.
//!
//! # Releasing a session with a pending result
//!
//! A pending result is released (its remaining rows read and dropped by the
//! driver) by a new run, a `Cancel`, a transaction command (`Commit`,
//! `Rollback`, `SetTxMode`, `UseDatabase`) and the first-page cut above. How
//! depends on [`Session::release_handle`], asked at that moment:
//!
//! - [`Release::CancelThenDrain`], or a `Rollback` (but not one sent after the
//!   new run that releases the result): the statement is cancelled
//!   (and the cancel awaited, as above), then drained;
//! - [`Release::DrainOnly`] (cancelling would abort the open transaction, on
//!   PostgreSQL and MongoDB): the worker emits `Draining { run_id }` and
//!   drains without cancelling. A MongoDB session does not read to the end:
//!   it stops once it sees that nobody takes the rows, after at most the 100
//!   documents it was reading, which the server may send over several
//!   `getMore`. A `Cancel` while draining cancels nothing: the worker emits
//!   `Draining` again and cancels only on
//!   [`SessionCommand::ConfirmAbortTx`]. If the drain completes before any
//!   confirmation, the run still ends as the user asked: the statement
//!   reports `Failed { error: Cancelled }` (its remaining rows were dropped)
//!   while the transaction stays open.
//!
//! A query released for a transaction command (or cut at its first page)
//! reports `Done` with the rows delivered (and what the statement wrote, when
//! it says so); one released by a `Cancel` reports
//! `Failed { error: Cancelled }`.
//!
//! # A statement approved for one database
//!
//! A person who says yes to a statement read the name of a database.
//! [`SessionCommand::Locate`] asks for that name before the question: it is
//! served between runs, after everything sent before it, so its `Located`
//! comes after the `DatabaseChanged` of the statement before. And
//! [`SessionCommand::ExecuteIn`] runs the statement only there: just before it
//! starts, with the commands sent before it served, the worker compares the
//! name with where the session is, as it last reported it. If they differ
//! nothing starts and the run ends with `Elsewhere`, with neither a `Started`
//! nor a `Failed`. A session that does not know where it is, because the server
//! did not say after a `USE`, asks the server again for both; as long as it
//! does not know, the statement does not start, and both say why
//! ([`Place::Unknown`]). [`Wanted::Known`] asks only that it knows, for a
//! statement nobody was asked about.
//!
//! # Stopping a result that is enough
//!
//! [`SessionCommand::StopReading`] releases the session in the same way, but
//! at once, with a page that is not full or a batch still on its way too: with
//! a transaction open that batch is waited for, never cancelled, and without
//! one it is. The run ends there: the statement reports `Done` with the rows
//! delivered. That `Done` comes, like a `Failed`, after the `TxState` and
//! `DatabaseChanged` it caused: whoever waits for it then knows the
//! transaction the statement left. Until then the statement is running, and a
//! `Cancel` really cancels it, with no `ConfirmAbortTx`: who sent the one
//! command sends the other knowing what it costs. A `Rollback` does too.
//!
//! # A transaction a statement saves
//!
//! Some operations of a MongoDB script commit what the open transaction held
//! ([`Session::saved_by`]). The UI is told as soon as the statement can save
//! nothing more: before its `Columns`, or once it ended. It gets `TxSavedBy`,
//! then the `TxState` the statement left, changed or not.
//!
//! # Commands between runs
//!
//! `LoadMetadata`, `Locate`, `Commit`, `Rollback`, `SetTxMode` and `UseDatabase` are
//! served between runs; when they arrive during a run they are queued and
//! served, in order, once the run ends or is released. The order is the one
//! they were sent in, runs included: behind a new run that still waits for
//! the old one to stop, they wait for the new one too, so a `Commit` is of
//! everything sent before it. (When a `Cancel` drops that new run, or a later
//! run replaces it, they do not wait for it.) A transaction command
//! does not wait for `FetchMore`: queued behind a pending result, it releases
//! the session at once. Each transaction command answers
//! `TxDone { op, result }`, then `TxState` and `DatabaseChanged` as they
//! changed. A `Commit` of a failed transaction ([`TxState::Failed`]) rolls it
//! back instead. PostgreSQL's succeeds: its `TxDone { result: Ok }` is
//! followed by `TxNotice(Msg::TxFailedRolledBack)` before the `TxState`
//! (`Idle`). MongoDB's is a `TxDone` with the error that ended the
//! transaction, and no notice.
//!
//! `LoadMetadata` never changes the transaction state: sessions answer
//! metadata lookups without disturbing an open transaction (a failing
//! lookup does not abort it).
//!
//! # A transaction the server ends
//!
//! MongoDB ends a transaction by itself some time after it opened (`Connected`
//! has the limit), and tells nobody. So, when no command waits, the worker
//! asks at the time the session says ([`Session::tx_check_at`],
//! [`Session::check_tx`]), and a pending result puts that off. When the
//! transaction is over, the session has undone it:
//!
//! 1. `TxNotice(Msg::MongoTxExpired)`, or `TxNotice(Msg::MongoTxCheckFailed)`
//!    for any other reason, which is left out when the undoing failed.
//! 2. `TxState`: `Idle`, or `Failed` when the undoing failed.
//!
//! The commands that arrive during a check wait for it, two seconds at most.
//! A `Commit` then answers with the reason too, not with a success.
//!
//! A check without an answer by then is given up and changes nothing, but
//! the server may still run it, and what comes next in the transaction waits
//! for its end. A statement waits until a `Cancel`, which leaves the check
//! alone; when an operation of the transaction was what waited, it counts as
//! interrupted, and that ends the transaction. A `Commit` waits two seconds
//! more, and then it was not sent: its `TxDone` has the error of
//! [`Msg::MongoTxCommitNotSent`], the transaction stays `Open`, and another
//! `Commit` tries again. A `Rollback` and a `Close` do not wait for the
//! check.
//!
//! # Losing the session
//!
//! Any session call failing with [`DbError::ConnectionLost`] reports its own
//! outcome (`Failed`, `Metadata` or `TxDone`; a check has none) and then
//! `Disconnected { error, tx_lost }`, where `tx_lost` says a transaction was
//! open (or might have been); the worker stops. If the worker panics, a
//! watcher task reports [`SessionEvent::WorkerDied`]. In both cases runs not
//! started yet are dropped silently, and nothing follows.

use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::{self as tmpsc, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;

use super::journal::WriteJournal;
use super::mongo::barrier::OpClass;
use super::types::{
    Column, ExecSummary, ForeignKey, OpQuestion, Product, SchemaInfo, ServerVersion, SinkMsg,
    StatementKind, TableColumns, TableDetail, TableInfo, TxMode, TxState, Value,
};
use super::{
    open_agent_session, open_session, side_session_reads_only, CancelHandle, ConnectContext,
    DbError, Release, ReleaseHandle, SavedHandle, Session, TxSaved,
};
use crate::config::connections::ConnectionConfig;
use crate::i18n::Msg;
use crate::lang::{classify, Language};
use crate::plan::{self, Plan};
use crate::sql::Dialect;
use crate::ssh::ConnectStage;

/// Rows delivered per page before the worker waits for [`SessionCommand::FetchMore`].
pub const PAGE_SIZE: usize = 500;

/// How long a cancellation may take before the worker closes the
/// connection rather than risk it reaching the next statement.
pub const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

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
    /// The schemas unqualified names resolve against.
    SearchPath,
    /// The columns of every table and view of a schema.
    Columns {
        /// Schema to read.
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
    /// Answer to [`MetadataRequest::SearchPath`].
    SearchPath(Vec<String>),
    /// Answer to [`MetadataRequest::Columns`].
    Columns {
        /// The requested schema.
        schema: String,
        /// The columns of its tables and views, by table name.
        columns: Vec<TableColumns>,
    },
}

/// Where a session is, when it is asked.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// In this database, or in none.
    In(Option<String>),
    /// Nobody knows: after a `USE`, this is what the server said instead.
    Unknown(DbError),
}

/// Where the statement of a [`SessionCommand::ExecuteIn`] may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    /// Only in this database (or in none), the one that a person read when
    /// they approved it, as a [`Place`] named it.
    Exactly(Option<String>),
    /// In any database, as long as the session knows which one it is.
    Known,
}

impl Wanted {
    /// Whether a session at `place` may run it.
    fn is(&self, place: &Place) -> bool {
        match (self, place) {
            (_, Place::Unknown(_)) => false,
            (Wanted::Known, Place::In(_)) => true,
            (Wanted::Exactly(wanted), Place::In(here)) => wanted == here,
        }
    }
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
    /// Runs `statement` like an [`SessionCommand::Execute`] of it, only if the
    /// session is where `wanted` says when its turn comes. Otherwise nothing
    /// runs, and the answer is a [`SessionEvent::Elsewhere`].
    ExecuteIn {
        /// Caller-chosen id echoed in the run's events.
        run_id: u64,
        /// The statement.
        statement: String,
        /// Where it may run.
        wanted: Wanted,
    },
    /// Explains `statements` in order, one [`Session::explain`] call each,
    /// reporting each plan as [`SessionEvent::Plan`]. A run like
    /// [`SessionCommand::Execute`]: it replaces the previous run the same
    /// way, and is replaced and cancelled like one.
    Explain {
        /// Caller-chosen id echoed in the run's events.
        run_id: u64,
        /// Statements, already split.
        statements: Vec<String>,
        /// Runs each statement (`EXPLAIN ANALYZE`), undone before the
        /// session moves on.
        analyze: bool,
    },
    /// Delivers one more page of up to [`PAGE_SIZE`] rows. Ignored unless the
    /// current page is full and the statement is the last of its run.
    FetchMore,
    /// Cancels the running statement and ends the run (see the module docs for
    /// the reported outcome). While a pending result is drained without
    /// cancelling, it only asks for [`SessionCommand::ConfirmAbortTx`].
    Cancel,
    /// Stops reading the result of run `run_id`, whose rows so far are
    /// enough, and keeps the open transaction (see the module docs). Ignored
    /// unless that run's rows are being delivered.
    StopReading {
        /// The run whose result it is.
        run_id: u64,
    },
    /// Confirms cancelling a result being drained, which aborts the open
    /// transaction. Ignored otherwise.
    ConfirmAbortTx,
    /// Answers the question of a [`SessionEvent::ConfirmOp`]. Ignored unless
    /// that question is the one waiting for an answer.
    ConfirmOpAnswer {
        /// The run that asked, from the event.
        run_id: u64,
        /// The question, from the event.
        question: u64,
        /// Whether the operation may run; without it the statement ends.
        allow: bool,
    },
    /// Loads metadata; queued while a run is in progress.
    LoadMetadata {
        /// Caller-chosen cache generation, echoed in the answer so that
        /// answers to requests sent before a reload can be told apart.
        generation: u64,
        /// What to load.
        request: MetadataRequest,
    },
    /// Asks which database the session is in, once everything sent before was
    /// done; answered by [`SessionEvent::Located`]. Like a transaction command
    /// it releases a pending result.
    Locate {
        /// Caller-chosen id echoed in the answer.
        id: u64,
    },
    /// Commits the open transaction; queued while a run is in progress.
    Commit,
    /// Rolls back the open transaction; queued while a run is in progress.
    Rollback,
    /// Switches between autocommit and manual transactions; queued while a
    /// run is in progress.
    SetTxMode(TxMode),
    /// Makes this database current in the session (MySQL `USE`); queued
    /// while a run is in progress.
    UseDatabase(String),
    /// Stops the worker and closes the connection (also implied by dropping
    /// every [`SessionHandle`]).
    Close,
}

/// What a run does with its statements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunKind {
    /// Runs them ([`SessionCommand::Execute`]).
    Query,
    /// Explains them ([`SessionCommand::Explain`]).
    Explain {
        /// Runs each statement (`EXPLAIN ANALYZE`), undone afterwards.
        analyze: bool,
    },
}

/// A transaction command, as reported by [`SessionEvent::TxDone`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxOp {
    /// [`SessionCommand::Commit`].
    Commit,
    /// [`SessionCommand::Rollback`].
    Rollback,
    /// [`SessionCommand::SetTxMode`].
    SetMode,
    /// [`SessionCommand::UseDatabase`].
    UseDatabase,
}

/// An event reported by a session worker.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// Opening the connection reached `stage` (connections through an SSH
    /// tunnel only: a hop's login, then the database).
    Connecting {
        /// What the connection attempt is doing now.
        stage: ConnectStage,
    },
    /// The connection is open.
    Connected {
        /// Server product and version.
        version: ServerVersion,
        /// Whether the engine has a database level above schemas.
        has_database_level: bool,
        /// The database the session is in, for engines that report one.
        database: Option<String>,
        /// Whether the session has the manual mode ([`Session::manual_tx`]). `None` when
        /// nobody knows: the question failed or took too long, in a session that opened in
        /// autocommit and did not need the answer. [`SessionCommand::SetTxMode`] asks again.
        manual_tx: Option<bool>,
        /// How long the server lets a transaction stay open, if it ends one by itself
        /// ([`Session::tx_limit`]).
        tx_limit: Option<Duration>,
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
    /// Columns of the current statement that appeared after some of its
    /// rows (document databases); they go after the existing ones, and the
    /// rows delivered before have no value for them.
    MoreColumns {
        /// Run the statement belongs to.
        run_id: u64,
        /// The new columns.
        columns: Vec<Column>,
    },
    /// Text the current statement printed, one entry per print call; sent
    /// before its `Columns`.
    Log {
        /// Run the statement belongs to.
        run_id: u64,
        /// The text.
        text: String,
    },
    /// The current statement is about to fail, and what it wrote stays, or
    /// may ([`SinkMsg::Wrote`]).
    Wrote {
        /// Run the statement belongs to.
        run_id: u64,
        /// The strongest kind of its writes.
        kind: StatementKind,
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
    /// The plan of the current statement of an [`SessionCommand::Explain`]
    /// run, converted by the worker; sent once, before its `Done`.
    Plan {
        /// Run the statement belongs to.
        run_id: u64,
        /// Position of the statement in the run.
        index: usize,
        /// The converted plan.
        plan: Box<Plan>,
    },
    /// A statement finished successfully.
    Done {
        /// Run the statement belongs to.
        run_id: u64,
        /// Position of the statement in the run.
        index: usize,
        /// Statement outcome.
        summary: ExecSummary,
        /// Execution time, excluding time spent waiting for `FetchMore` or
        /// for the answer to a question.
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
        /// Execution time, excluding time spent waiting for `FetchMore` or
        /// for the answer to a question.
        elapsed: Duration,
    },
    /// Run `run_id`, a [`SessionCommand::ExecuteIn`], did not start: the
    /// session is not where it was for. The end of the run.
    Elsewhere {
        /// The run.
        run_id: u64,
        /// Where the session is.
        place: Place,
    },
    /// The answer to a [`SessionCommand::Locate`].
    Located {
        /// The id of the command.
        id: u64,
        /// Where the session is.
        place: Place,
    },
    /// The answer to a [`SessionCommand::LoadMetadata`].
    Metadata {
        /// The generation the request was sent with.
        generation: u64,
        /// The request being answered.
        request: MetadataRequest,
        /// Its outcome.
        result: Result<MetadataResponse, DbError>,
    },
    /// The transaction state or mode changed; also sent once after
    /// `Connected`.
    TxState {
        /// Transaction state.
        state: TxState,
        /// Transaction mode.
        mode: TxMode,
    },
    /// The answer to a transaction command.
    TxDone {
        /// The command.
        op: TxOp,
        /// Its outcome.
        result: Result<(), DbError>,
    },
    /// A warning about the transaction command just answered by `TxDone`,
    /// for the status bar: a `Commit` of a failed transaction rolled it back
    /// ([`Msg::TxFailedRolledBack`]).
    TxNotice(Msg),
    /// Operation `op` of the running statement committed what the open
    /// transaction held ([`Session::saved_by`]). Sent before the `Columns` of
    /// the statement, when it has any (what comes after only reads), else once
    /// it ended, however it did, also before the `Disconnected` of a
    /// connection that it lost. The `TxState` it left always follows.
    TxSavedBy {
        /// Run the statement belongs to.
        run_id: u64,
        /// The operation, e.g. `db.c.createIndex`.
        op: String,
    },
    /// The pending result of `run_id` is being read to its end and dropped,
    /// without cancelling it (which would abort the open transaction). Sent
    /// again when a `Cancel` arrives meanwhile: the UI asks, and
    /// [`SessionCommand::ConfirmAbortTx`] cancels anyway.
    Draining {
        /// Run the result belongs to.
        run_id: u64,
    },
    /// The running statement waits for a person to say whether an operation
    /// may run ([`SessionCommand::ConfirmOpAnswer`]). Nothing withdraws it
    /// but the end of the statement or of the session.
    ConfirmOp {
        /// Run the statement belongs to.
        run_id: u64,
        /// Which question this is; no other has the same number.
        question: u64,
        /// The operation, e.g. `db.c.drop`.
        op: String,
        /// What the operation does.
        class: OpClass,
        /// The call as it will be sent ([`OpQuestion::detail`]).
        detail: String,
        /// Whether it runs outside the transaction ([`OpQuestion::leaves_tx`]).
        leaves_tx: bool,
        /// Whether running it commits what the open transaction holds
        /// ([`OpQuestion::saves_earlier`]).
        saves_earlier: bool,
        /// Whether its collection is capped ([`OpQuestion::capped`]).
        capped: bool,
    },
    /// The statement is about to run, and the session keeps this log of what
    /// it writes ([`Session::write_journal`], the AI agent's on MongoDB). It
    /// can be read at any time, also once the session is gone.
    Writes {
        /// Run the statement belongs to.
        run_id: u64,
        /// The log.
        log: WriteJournal,
    },
    /// A cancellation request failed; the statement goes on running.
    CancelFailed {
        /// Why the request failed.
        error: DbError,
    },
    /// The connection was lost or closed by the worker; the worker has
    /// stopped and the next execution needs a new session.
    Disconnected {
        /// Why.
        error: DbError,
        /// Whether a transaction was (or may have been) open, and is lost.
        tx_lost: bool,
    },
    /// The worker panicked and has stopped.
    WorkerDied {
        /// The panic message.
        message: String,
    },
    /// The session's current database changed: after a statement, or while a script of
    /// MongoDB waits for a person (see the [module docs](self)).
    DatabaseChanged {
        /// The new current database.
        database: Option<String>,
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

/// Everything a worker needs to open its session.
#[derive(Clone)]
pub struct SessionSpec {
    /// The saved connection.
    pub config: ConnectionConfig,
    /// The database to open; `None` uses the connection's default.
    pub database: Option<String>,
    /// Where passwords come from, the tunnels and the SSH prompter. The
    /// worker reports the progress itself ([`SessionEvent::Connecting`]),
    /// after telling the context's own `progress`, if any.
    pub ctx: ConnectContext,
    /// The connect timeout.
    pub timeout: Duration,
    /// The transaction mode the session starts in. Manual gives way to
    /// [`TxMode::Auto`] when the session does not have it
    /// ([`Session::manual_tx`]), except in the agent's, which then fails the
    /// connect. It also fails that of a `read_only` session on the SQL engines.
    pub mode: TxMode,
    /// Whether the session may only read (see
    /// [`ConnectTarget::read_only`](crate::db::ConnectTarget::read_only)).
    pub read_only: bool,
    /// Whether the session is the AI agent's (see
    /// [`ConnectTarget::agent`](crate::db::ConnectTarget::agent)).
    pub agent: bool,
}

impl SessionSpec {
    /// The AI agent's session on `config` (in `database`, or the
    /// connection's default): read-only and autocommit when `read_only`,
    /// manual transactions otherwise (design §5.3: everything the agent
    /// writes waits for the user's commit). Either way an agent session
    /// ([`ConnectTarget::agent`](crate::db::ConnectTarget::agent)).
    pub fn agent(
        config: ConnectionConfig,
        database: Option<String>,
        read_only: bool,
        ctx: ConnectContext,
        timeout: Duration,
    ) -> SessionSpec {
        SessionSpec {
            config,
            database,
            ctx,
            timeout,
            mode: if read_only {
                TxMode::Auto
            } else {
                TxMode::Manual
            },
            read_only,
            agent: true,
        }
    }

    /// A metadata session on `config` (in `database`, or the connection's
    /// default): it only reads, so it never needs a transaction of its own,
    /// and on MongoDB it cannot write ([`side_session_reads_only`]).
    pub fn metadata(
        config: ConnectionConfig,
        database: Option<String>,
        ctx: ConnectContext,
        timeout: Duration,
    ) -> SessionSpec {
        SessionSpec {
            read_only: side_session_reads_only(config.kind),
            config,
            database,
            ctx,
            timeout,
            mode: TxMode::Auto,
            agent: false,
        }
    }
}

/// A future that opens a session.
pub type OpenFuture = BoxFuture<'static, Result<Box<dyn Session>, DbError>>;

/// Spawns a worker on `rt` that connects as `spec` says (through
/// [`open_session`]) and reports to `events`.
pub fn spawn_session(
    rt: &tokio::runtime::Handle,
    id: SessionId,
    spec: SessionSpec,
    events: Sender<(SessionId, SessionEvent)>,
) -> SessionHandle {
    let SessionSpec {
        config,
        database,
        mut ctx,
        timeout,
        mode,
        read_only,
        agent,
    } = spec;
    let progress = Emitter::new(id, events.clone());
    let outer = ctx.progress.take();
    ctx.progress = Some(Arc::new(move |stage: ConnectStage| {
        if let Some(outer) = &outer {
            outer(stage.clone());
        }
        progress.emit(SessionEvent::Connecting { stage });
    }));
    let open = move || -> OpenFuture {
        Box::pin(async move {
            let database = database.as_deref();
            if agent {
                open_agent_session(&config, database, &ctx, timeout, read_only).await
            } else {
                open_session(&config, database, &ctx, timeout, read_only).await
            }
        })
    };
    let start = Start {
        mode,
        agent,
        timeout,
    };
    spawn_session_with(rt, id, open, start, events)
}

/// How a worker starts on the session it opened: these of its [`SessionSpec`].
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct Start {
    /// [`SessionSpec::mode`].
    pub mode: TxMode,
    /// [`SessionSpec::agent`].
    pub agent: bool,
    /// [`SessionSpec::timeout`].
    pub timeout: Duration,
}

/// [`spawn_session`] with the session opened by `open` (for tests).
#[doc(hidden)]
pub fn spawn_session_with(
    rt: &tokio::runtime::Handle,
    id: SessionId,
    open: impl FnOnce() -> OpenFuture + Send + 'static,
    start: Start,
    events: Sender<(SessionId, SessionEvent)>,
) -> SessionHandle {
    let (tx, rx) = tmpsc::unbounded_channel();
    let watcher = Emitter::new(id, events.clone());
    let worker = rt.spawn(run_worker(open, start, Emitter::new(id, events), rx));
    // The panic watch: a worker that panicked tells the UI before going.
    rt.spawn(async move {
        if let Err(e) = worker.await {
            if e.is_panic() {
                let message = panic_message(e.into_panic());
                watcher.emit(SessionEvent::WorkerDied { message });
            }
        }
    });
    SessionHandle { id, tx }
}

/// The text of a panic payload.
pub(crate) fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(s) => *s,
        Err(payload) => match payload.downcast::<&'static str>() {
            Ok(s) => (*s).to_string(),
            Err(_) => "the session worker panicked".to_string(),
        },
    }
}

/// Event sink of one worker; a vanished receiver (UI gone) is ignored.
struct Emitter {
    id: SessionId,
    tx: Sender<(SessionId, SessionEvent)>,
    /// The end of the statement running, held until the state it left was
    /// reported ([`Emitter::hold_failure`], [`Emitter::hold_done`]).
    held: Mutex<Hold>,
}

/// Whether [`Emitter`] holds back the `Failed` of a statement (its run and
/// index), or its `Done` too, and the one it holds.
#[derive(Default)]
enum Hold {
    #[default]
    Off,
    On {
        run_id: u64,
        index: usize,
        done: bool,
        end: Option<Box<SessionEvent>>,
    },
}

impl Emitter {
    fn new(id: SessionId, tx: Sender<(SessionId, SessionEvent)>) -> Emitter {
        Emitter {
            id,
            tx,
            held: Mutex::default(),
        }
    }

    fn emit(&self, ev: SessionEvent) {
        let ends = match &ev {
            SessionEvent::Failed { run_id, index, .. } => Some((*run_id, *index, false)),
            SessionEvent::Done { run_id, index, .. } => Some((*run_id, *index, true)),
            _ => None,
        };
        if let Some((run, at, well)) = ends {
            // Only the statement's own: a run it cancels (queued behind a
            // drain) is reported at once.
            if let Hold::On {
                run_id,
                index,
                done,
                end,
            } = &mut *self.hold_lock()
            {
                if (run, at) == (*run_id, *index) && (*done || !well) {
                    *end = Some(Box::new(ev));
                    return;
                }
            }
        }
        let _ = self.tx.send((self.id, ev));
    }

    /// From now on the `Failed` of statement `index` of run `run_id` waits
    /// for [`Emitter::release_end`], so that the `TxState` the failure
    /// caused goes out before it.
    fn hold_failure(&self, run_id: u64, index: usize) {
        *self.hold_lock() = Hold::On {
            run_id,
            index,
            done: false,
            end: None,
        };
    }

    /// From now on the `Done` of the statement of [`Emitter::hold_failure`]
    /// waits too.
    fn hold_done(&self) {
        if let Hold::On { done, .. } = &mut *self.hold_lock() {
            *done = true;
        }
    }

    /// Sends the end of the statement held since [`Emitter::hold_failure`],
    /// if any, and stops holding.
    fn release_end(&self) {
        if let Hold::On { end: Some(ev), .. } = std::mem::take(&mut *self.hold_lock()) {
            let _ = self.tx.send((self.id, *ev));
        }
    }

    fn hold_lock(&self) -> std::sync::MutexGuard<'_, Hold> {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The language of the server a session talks to.
fn language_of(product: Product) -> Language {
    match product {
        Product::Sqlite => Language::Sql(Dialect::Sqlite),
        Product::Postgres => Language::Sql(Dialect::Postgres),
        Product::Mysql | Product::Mariadb => Language::Sql(Dialect::Mysql),
        Product::Mongodb => Language::MongoShell,
    }
}

/// Asks `session` whether it has the manual mode; a server that does not answer within
/// `timeout` is an error.
async fn ask_manual_tx(session: &mut dyn Session, timeout: Duration) -> Result<bool, DbError> {
    let asked = tokio::time::timeout(timeout, session.manual_tx()).await;
    asked.unwrap_or(Err(DbError::Timeout))
}

async fn run_worker(
    open: impl FnOnce() -> OpenFuture,
    start: Start,
    out: Emitter,
    mut cmds: UnboundedReceiver<SessionCommand>,
) {
    let Start {
        mode,
        agent,
        timeout,
    } = start;
    let connect = async move {
        let mut session = open().await?;
        let manual_tx = match ask_manual_tx(session.as_mut(), timeout).await {
            // Autocommit does without the answer, which stays unknown.
            Err(e) if mode == TxMode::Auto && !matches!(e, DbError::ConnectionLost(_)) => None,
            answer => Some(answer?),
        };
        // What the agent writes waits for a person: without the manual mode its
        // session fails, and says why.
        let mode = if manual_tx == Some(true) || agent {
            mode
        } else {
            TxMode::Auto
        };
        session.set_tx_mode(mode).await?;
        Ok((session, manual_tx, mode))
    };
    let mut early = VecDeque::new();
    let (mut session, manual_tx, mode) = match connecting(connect, &mut cmds, &mut early).await {
        Ok(opened) => opened,
        Err(e) => {
            out.emit(SessionEvent::ConnectFailed(e));
            return;
        }
    };
    let known = Known {
        tx: session.tx_state(),
        mode,
        database: session.current_database().map(str::to_owned),
    };
    out.emit(SessionEvent::Connected {
        version: session.server_version().clone(),
        has_database_level: session.has_database_level(),
        database: known.database.clone(),
        manual_tx,
        tx_limit: session.tx_limit(),
    });
    out.emit(SessionEvent::TxState {
        state: known.tx,
        mode,
    });
    let lang = language_of(session.server_version().product);
    let inbox = Inbox { early, rx: cmds };
    Worker::new(&out, lang, inbox, known, timeout)
        .serve(session.as_mut())
        .await;
}

/// Awaits `connect` while taking in the commands that arrive meanwhile
/// (see the module docs): `Cancel`, `Close` or every handle dropped gives
/// up the attempt (`Err(Cancelled)`); the others are kept in `early`, in
/// order, for the connected worker, except that only the latest `Execute`
/// or `Explain` is kept and `FetchMore`, `ConfirmAbortTx` and
/// `ConfirmOpAnswer` (nothing to act on) are dropped.
async fn connecting<T>(
    connect: impl std::future::Future<Output = Result<T, DbError>>,
    cmds: &mut UnboundedReceiver<SessionCommand>,
    early: &mut VecDeque<SessionCommand>,
) -> Result<T, DbError> {
    tokio::pin!(connect);
    loop {
        tokio::select! {
            res = &mut connect => return res,
            cmd = cmds.recv() => match cmd {
                None | Some(SessionCommand::Cancel | SessionCommand::Close) => {
                    // Dropping `connect` abandons the attempt.
                    return Err(DbError::Cancelled);
                }
                Some(
                    SessionCommand::FetchMore
                    | SessionCommand::ConfirmAbortTx
                    | SessionCommand::ConfirmOpAnswer { .. },
                ) => {}
                Some(cmd) if is_run(&cmd) => {
                    early.retain(|c| !is_run(c));
                    early.push_back(cmd);
                }
                Some(cmd) => early.push_back(cmd),
            },
        }
    }
}

/// The commands of a connected worker: those kept while it connected
/// first, then the channel's.
struct Inbox {
    early: VecDeque<SessionCommand>,
    rx: UnboundedReceiver<SessionCommand>,
}

impl Inbox {
    /// The next command; `None` once every handle is dropped. Cancel-safe.
    async fn recv(&mut self) -> Option<SessionCommand> {
        match self.early.pop_front() {
            Some(cmd) => Some(cmd),
            None => self.rx.recv().await,
        }
    }

    /// The next command, if one is waiting.
    fn try_recv(&mut self) -> Result<SessionCommand, TryRecvError> {
        match self.early.pop_front() {
            Some(cmd) => Ok(cmd),
            None => self.rx.try_recv(),
        }
    }
}

/// Session state as last reported to the UI.
struct Known {
    tx: TxState,
    mode: TxMode,
    database: Option<String>,
}

/// Whether a transaction is (or may be) open in `s`.
fn tx_open(s: TxState) -> bool {
    !matches!(s, TxState::Idle)
}

/// A transaction command waiting for the session.
#[derive(Debug)]
enum TxCommand {
    Commit,
    Rollback,
    SetMode(TxMode),
    UseDatabase(String),
}

/// A command that waits for the end of the run (or the release of its
/// pending result).
#[derive(Debug)]
enum Queued {
    Meta {
        generation: u64,
        request: MetadataRequest,
    },
    Locate {
        id: u64,
    },
    Tx(TxCommand),
}

impl Queued {
    /// Whether it does not wait behind a pending result, but releases it.
    fn releases(&self) -> bool {
        matches!(self, Queued::Tx(_) | Queued::Locate { .. })
    }

    fn is_rollback(&self) -> bool {
        matches!(self, Queued::Tx(TxCommand::Rollback))
    }
}

/// A run to start: the statements of an `Execute` or an `Explain`.
struct RunRequest {
    run_id: u64,
    statements: Vec<String>,
    kind: RunKind,
    /// The only place it may run in, for a [`SessionCommand::ExecuteIn`].
    only_in: Option<Wanted>,
    /// How many of the commands waiting for the session were sent before it: it starts once
    /// they were served, and the others wait for its end.
    behind: usize,
}

/// Whether `cmd` starts a run.
fn is_run(cmd: &SessionCommand) -> bool {
    matches!(
        cmd,
        SessionCommand::Execute { .. }
            | SessionCommand::ExecuteIn { .. }
            | SessionCommand::Explain { .. }
    )
}

/// The run `cmd` asks for, sent after the `behind` commands that wait; the command itself
/// otherwise.
fn run_request(cmd: SessionCommand, behind: usize) -> Result<RunRequest, SessionCommand> {
    match cmd {
        SessionCommand::Execute { run_id, statements } => Ok(RunRequest {
            run_id,
            statements,
            kind: RunKind::Query,
            only_in: None,
            behind,
        }),
        SessionCommand::ExecuteIn {
            run_id,
            statement,
            wanted,
        } => Ok(RunRequest {
            run_id,
            statements: vec![statement],
            kind: RunKind::Query,
            only_in: Some(wanted),
            behind,
        }),
        SessionCommand::Explain {
            run_id,
            statements,
            analyze,
        } => Ok(RunRequest {
            run_id,
            statements,
            kind: RunKind::Explain { analyze },
            only_in: None,
            behind,
        }),
        other => Err(other),
    }
}

/// `Ok` for the commands served between runs; the command itself otherwise.
fn queueable(cmd: SessionCommand) -> Result<Queued, SessionCommand> {
    Ok(match cmd {
        SessionCommand::LoadMetadata {
            generation,
            request,
        } => Queued::Meta {
            generation,
            request,
        },
        SessionCommand::Locate { id } => Queued::Locate { id },
        SessionCommand::Commit => Queued::Tx(TxCommand::Commit),
        SessionCommand::Rollback => Queued::Tx(TxCommand::Rollback),
        SessionCommand::SetTxMode(m) => Queued::Tx(TxCommand::SetMode(m)),
        SessionCommand::UseDatabase(db) => Queued::Tx(TxCommand::UseDatabase(db)),
        other => return Err(other),
    })
}

/// How a run ended.
enum RunEnd {
    /// All statements ran, or one failed.
    Finished,
    /// A new `Execute` or `Explain` arrived; run it next.
    Superseded(RunRequest),
    /// `Close` arrived or every handle was dropped.
    Close,
    /// The session is unusable (connection lost, or closed after a cancel
    /// timed out): report it and stop.
    Lost(DbError),
}

/// How one statement ended.
enum StmtEnd {
    /// Go on with the next statement of the run.
    Next,
    /// The run is over.
    Stop(RunEnd),
}

impl StmtEnd {
    /// How the run ends after the statement failed: a failure ends the
    /// run, even one that would have gone on.
    fn after_failure(self) -> StmtEnd {
        match self {
            StmtEnd::Next => StmtEnd::Stop(RunEnd::Finished),
            stop => stop,
        }
    }
}

/// Reports the outcome of statement `index` of run `run_id`. Shared by
/// queries and EXPLAINs, so that both end the same way when they fail, are
/// interrupted or their cancellation goes wrong.
#[derive(Clone, Copy)]
struct Report<'a> {
    out: &'a Emitter,
    run_id: u64,
    index: usize,
}

impl Report<'_> {
    fn emit_failed(&self, error: DbError, elapsed: Duration) {
        self.out.emit(SessionEvent::Failed {
            run_id: self.run_id,
            index: self.index,
            error,
            elapsed,
        });
    }

    /// Reports a failure, which ends the run (and the worker, when the
    /// connection was lost).
    fn failed(&self, error: DbError, elapsed: Duration) -> StmtEnd {
        let end = match &error {
            DbError::ConnectionLost(_) => RunEnd::Lost(error.clone()),
            _ => RunEnd::Finished,
        };
        self.emit_failed(error, elapsed);
        StmtEnd::Stop(end)
    }

    /// Reports a statement an abort interrupted that has nothing else to
    /// show: the error the driver returned, be it the cancel, with what the
    /// statement had written by then, or a real one that raced it (a lost
    /// connection stops the worker), and `Cancelled` even when the driver
    /// returned success. The run ends with `next` (see
    /// [`StmtEnd::after_failure`]).
    fn interrupted<T>(&self, res: Result<T, DbError>, elapsed: Duration, next: StmtEnd) -> StmtEnd {
        match res {
            Err(error @ DbError::ConnectionLost(_)) => self.failed(error, elapsed),
            Err(error) => {
                self.emit_failed(error, elapsed);
                next.after_failure()
            }
            Ok(_) => {
                self.emit_failed(DbError::Cancelled, elapsed);
                next.after_failure()
            }
        }
    }

    /// A cancellation request completed with `res`: one that failed is
    /// reported, unless `quiet` (closing, or nothing is left to cancel);
    /// the statement goes on either way.
    fn cancel_completed(&self, res: Result<(), DbError>, quiet: bool) {
        if let Err(error) = res {
            if !quiet {
                self.out.emit(SessionEvent::CancelFailed { error });
            }
        }
    }

    /// A cancellation did not complete within [`CANCEL_TIMEOUT`]: the
    /// worker gives up on the session (dropping it closes the connection).
    /// The statement reports `Failed { error: Cancelled }` first, unless it
    /// is closing or `quiet` (a pending page discarded for a new run).
    fn cancel_timed_out(&self, closing: bool, quiet: bool, elapsed: Duration) -> StmtEnd {
        if closing {
            return StmtEnd::Stop(RunEnd::Close);
        }
        if !quiet {
            self.emit_failed(DbError::Cancelled, elapsed);
        }
        StmtEnd::Stop(RunEnd::Lost(DbError::CancelTimeout))
    }
}

/// The command loop of a connected worker.
struct Worker<'a> {
    out: &'a Emitter,
    lang: Language,
    cmds: Inbox,
    /// Commands waiting for the current run to end, in arrival order. When another run waits
    /// too, some may have been sent before it ([`RunRequest::behind`]).
    queue: VecDeque<Queued>,
    /// The current transaction mode.
    mode: TxMode,
    /// What the UI was last told.
    known: Known,
    /// How long the question about the manual mode may take ([`ask_manual_tx`]).
    timeout: Duration,
}

impl<'a> Worker<'a> {
    fn new(out: &'a Emitter, lang: Language, cmds: Inbox, known: Known, timeout: Duration) -> Self {
        Worker {
            out,
            lang,
            cmds,
            queue: VecDeque::new(),
            mode: known.mode,
            known,
            timeout,
        }
    }

    /// Serves commands until the worker should stop.
    async fn serve(mut self, session: &mut dyn Session) {
        let mut next: Option<RunRequest> = None;
        loop {
            // What waited for the session, in order, before anything new; not what was sent
            // after the run that waits too.
            let first = next.as_ref().map_or(usize::MAX, |req| req.behind);
            for _ in 0..first {
                let Some(q) = self.queue.pop_front() else {
                    break;
                };
                if let Err(e) = self.serve_queued(session, q).await {
                    return self.lose(session, e);
                }
            }
            if let Some(req) = next.take() {
                match self.run(session, req).await {
                    RunEnd::Finished => {}
                    RunEnd::Superseded(req) => next = Some(req),
                    RunEnd::Close => return,
                    RunEnd::Lost(e) => return self.lose(session, e),
                }
                continue;
            }
            let check_at = session.tx_check_at().map(tokio::time::Instant::from_std);
            let cmd = tokio::select! {
                biased;
                cmd = self.cmds.recv() => cmd,
                () = sleep_until(check_at) => {
                    if let Err(e) = self.check_tx(session).await {
                        return self.lose(session, e);
                    }
                    continue;
                }
            };
            let Some(cmd) = cmd else {
                return;
            };
            let cmd = match run_request(cmd, 0) {
                Ok(req) => {
                    next = Some(req);
                    continue;
                }
                Err(cmd) => cmd,
            };
            match queueable(cmd) {
                Ok(q) => self.queue.push_back(q),
                Err(SessionCommand::Close) => return,
                // FetchMore, StopReading, Cancel, ConfirmAbortTx and
                // ConfirmOpAnswer: nothing to act on.
                Err(_) => {}
            }
        }
    }

    /// Asks whether the open transaction is still there and reports it when it is not (see the
    /// module docs); `Err` when the connection was lost.
    async fn check_tx(&mut self, session: &mut dyn Session) -> Result<(), DbError> {
        let notice = match session.check_tx().await {
            Ok(()) => None,
            Err(e @ DbError::ConnectionLost(_)) => return Err(e),
            Err(DbError::TxExpired(_)) => Some(Msg::MongoTxExpired),
            // Says that it was undone.
            Err(_) => (session.tx_state() == TxState::Idle).then_some(Msg::MongoTxCheckFailed),
        };
        if let Some(msg) = notice {
            self.out.emit(SessionEvent::TxNotice(msg));
        }
        self.report_state(session, None);
        Ok(())
    }

    /// Reports the session as gone.
    fn lose(&self, session: &dyn Session, error: DbError) {
        let tx_lost = tx_open(self.known.tx) || tx_open(session.tx_state());
        self.out.emit(SessionEvent::Disconnected { error, tx_lost });
    }

    /// Serves one queued command; `Err` when the connection was lost.
    async fn serve_queued(&mut self, session: &mut dyn Session, q: Queued) -> Result<(), DbError> {
        let cmd = match q {
            Queued::Meta {
                generation,
                request,
            } => {
                let result = answer_metadata(session, request.clone()).await;
                let lost = lost(&result);
                self.out.emit(SessionEvent::Metadata {
                    generation,
                    request,
                    result,
                });
                return lost.map_or(Ok(()), Err);
            }
            Queued::Locate { id } => {
                let place = self.place(session).await?;
                self.out.emit(SessionEvent::Located { id, place });
                return Ok(());
            }
            Queued::Tx(cmd) => cmd,
        };
        // PostgreSQL's `COMMIT` of a failed transaction succeeds as a rollback;
        // MongoDB's, the other to report `Failed`, is an error that says so.
        let commit_rolls_back = session.tx_state() == TxState::Failed;
        let (op, result) = match cmd {
            TxCommand::Commit => (TxOp::Commit, session.commit().await),
            TxCommand::Rollback => (TxOp::Rollback, session.rollback().await),
            TxCommand::SetMode(m) => {
                // The session asks too, but not for a limited time; what it asked already it
                // knows, and it says why there is none.
                let asked = match m {
                    TxMode::Manual => ask_manual_tx(session, self.timeout).await.map(drop),
                    TxMode::Auto => Ok(()),
                };
                let r = match asked {
                    Ok(()) => session.set_tx_mode(m).await,
                    Err(e) => Err(e),
                };
                if r.is_ok() {
                    self.mode = m;
                }
                (TxOp::SetMode, r)
            }
            TxCommand::UseDatabase(db) => (TxOp::UseDatabase, session.use_database(&db).await),
        };
        let lost = lost(&result);
        let notice = (op == TxOp::Commit && commit_rolls_back && result.is_ok())
            .then_some(Msg::TxFailedRolledBack);
        self.out.emit(SessionEvent::TxDone { op, result });
        if let Some(e) = lost {
            return Err(e);
        }
        if let Some(msg) = notice {
            self.out.emit(SessionEvent::TxNotice(msg));
        }
        self.report_state(session, None);
        Ok(())
    }

    /// Emits `TxState` and `DatabaseChanged` for what changed since last
    /// reported. `database` is what the server just reported, if anything.
    fn report_state(&mut self, session: &dyn Session, database: Option<String>) {
        let tx = session.tx_state();
        if (tx, self.mode) != (self.known.tx, self.known.mode) {
            self.known.tx = tx;
            self.known.mode = self.mode;
            self.out.emit(SessionEvent::TxState {
                state: tx,
                mode: self.mode,
            });
        }
        let database = database.or_else(|| session.current_database().map(str::to_owned));
        if database != self.known.database {
            self.known.database.clone_from(&database);
            self.out.emit(SessionEvent::DatabaseChanged { database });
        }
    }

    /// After a statement ran: asks the server when the session needs it,
    /// then reports what changed. Why the server did not say, if it did not;
    /// `Err` when the connection was lost.
    async fn after_statement(
        &mut self,
        session: &mut dyn Session,
    ) -> Result<Option<DbError>, DbError> {
        let mut database = None;
        let mut unsaid = None;
        if session.sync_after() {
            match session.sync_state().await {
                Ok(synced) => {
                    if let Some(m) = synced.mode {
                        self.mode = m;
                    }
                    database = synced.database;
                }
                Err(e @ DbError::ConnectionLost(_)) => return Err(e),
                // The session keeps the state it tracked.
                Err(e) => unsaid = Some(e),
            }
        }
        self.report_state(session, database);
        Ok(unsaid)
    }

    /// Where the session is: asked again when the last answer did not come
    /// ([`Session::sync_after`] stays true). `Err` when the connection was
    /// lost.
    async fn place(&mut self, session: &mut dyn Session) -> Result<Place, DbError> {
        let mut unsaid = None;
        if session.sync_after() {
            unsaid = self.after_statement(session).await?;
        }
        Ok(match unsaid {
            Some(e) if session.sync_after() => Place::Unknown(e),
            _ => Place::In(self.known.database.clone()),
        })
    }

    /// Takes the commands already waiting: queues those served between
    /// runs and returns the abort the others ask for, if any.
    fn queued_abort(&mut self) -> Option<Abort> {
        let mut queued: Option<Abort> = None;
        loop {
            let cmd = match self.cmds.try_recv() {
                Ok(cmd) => Some(cmd),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => None,
            };
            let disconnected = cmd.is_none();
            if let MidCommand::Abort(next) = mid_command(cmd, &mut self.queue) {
                queued = Some(merge_abort(self.out, queued.take(), next));
            }
            if disconnected {
                break;
            }
        }
        queued
    }

    async fn run(&mut self, session: &mut dyn Session, req: RunRequest) -> RunEnd {
        let RunRequest {
            run_id,
            statements,
            kind,
            only_in,
            behind: _,
        } = req;
        // What was sent before it was served, and nothing else uses the
        // session until it ends.
        if let Some(wanted) = only_in {
            let place = match self.place(session).await {
                Ok(place) => place,
                Err(e) => return RunEnd::Lost(e),
            };
            if !wanted.is(&place) {
                self.out.emit(SessionEvent::Elsewhere { run_id, place });
                return RunEnd::Finished;
            }
        }
        let last = statements.len().saturating_sub(1);
        for (index, sql) in statements.into_iter().enumerate() {
            self.out.emit(SessionEvent::Started {
                run_id,
                index,
                sql: sql.clone(),
            });
            // A Cancel/Execute/Explain/Close already waiting: do not start
            // the statement. (Interrupting a statement the engine has not
            // started yet is a no-op.)
            if let Some(abort) = self.queued_abort() {
                return self.not_started(run_id, index, abort);
            }
            let mut cancels = Cancels::new(session.cancel_handle(), session.cancel_retry());
            let saved = session.saved_by();
            self.out.hold_failure(run_id, index);
            let end = match kind {
                RunKind::Query => {
                    let kind = classify(&sql, self.lang);
                    let stmt = Statement {
                        run_id,
                        index,
                        out: self.out,
                        paging: if index < last {
                            Paging::FirstPage(kind)
                        } else {
                            Paging::OnDemand
                        },
                        kind,
                        query_may_write: self.lang == Language::MongoShell,
                        writes_done_before_rows: session.writes_done_before_rows(),
                        saved: saved.clone(),
                        policy: session.release_handle(&sql),
                    };
                    // Before it can write: whatever stops it, the log is there.
                    if let Some(log) = session.write_journal() {
                        self.out.emit(SessionEvent::Writes { run_id, log });
                    }
                    let inbox = Inboxes {
                        cmds: &mut self.cmds,
                        queue: &mut self.queue,
                    };
                    stmt.run(session, &sql, inbox, &mut self.known, &mut cancels)
                        .await
                }
                RunKind::Explain { analyze } => {
                    let report = Report {
                        out: self.out,
                        run_id,
                        index,
                    };
                    self.explain(session, report, &sql, analyze, &mut cancels)
                        .await
                }
            };
            // Before a lost connection is reported, too: that transaction is not lost with it.
            if report_saved(self.out, run_id, &saved, &mut self.known) {
                self.report_state(session, None);
            }
            if let StmtEnd::Stop(end @ (RunEnd::Close | RunEnd::Lost(_))) = end {
                self.out.release_end();
                return end;
            }
            // A cancellation still in flight could reach whatever runs next.
            let settled = match cancels.settle().await {
                Ok(()) => self.after_statement(session).await.map(drop),
                Err(e) => Err(e),
            };
            // A failure goes out after the state it left (`after_statement`).
            self.out.release_end();
            if let Err(e) = settled {
                return RunEnd::Lost(e);
            }
            if let StmtEnd::Stop(end) = end {
                return end;
            }
        }
        RunEnd::Finished
    }

    /// Ends a run whose statement `index` did not start because of `abort`
    /// (queued before it): `Failed { error: Cancelled }`, unless closing.
    fn not_started(&self, run_id: u64, index: usize, abort: Abort) -> RunEnd {
        if !matches!(abort, Abort::Close) {
            let report = Report {
                out: self.out,
                run_id,
                index,
            };
            report.emit_failed(DbError::Cancelled, Duration::ZERO);
        }
        abort.run_end()
    }

    /// Explains one statement (see the module docs). The driver's call is
    /// never dropped midway, which would leave its wrapper open: every
    /// interruption cancels it and keeps waiting for it to return, unless
    /// the cancellation times out, which closes the session.
    async fn explain(
        &mut self,
        session: &mut dyn Session,
        report: Report<'_>,
        sql: &str,
        analyze: bool,
        cancels: &mut Cancels,
    ) -> StmtEnd {
        let started = Instant::now();
        let mut call = session.explain(sql, analyze);
        let mut abort: Option<Abort> = None;
        // The arms shared with `Statement::run` (cancellations completing,
        // the deadline, retries) keep the same order and helpers.
        let res = loop {
            let closing = matches!(abort, Some(Abort::Close));
            let interrupting = cancels.requested() && abort.is_some();
            let deadline = cancels.deadline();
            tokio::select! {
                biased;
                // Before the commands, as for a query: a `Cancel` that came
                // with the end of the previous one sends a new one.
                res = cancels.sent.next(), if cancels.busy() => {
                    report.cancel_completed(res, closing);
                }
                // Disabled once closing: a closed channel would be ready forever.
                cmd = self.cmds.recv(), if !closing => {
                    // FetchMore, ConfirmAbortTx and ConfirmOpAnswer have
                    // nothing to act on; the commands served between runs
                    // are queued.
                    if let MidCommand::Abort(next) = mid_command(cmd, &mut self.queue) {
                        abort = Some(merge_abort(self.out, abort.take(), next));
                        cancels.send();
                    }
                }
                res = &mut call => break res,
                // The cancellation took too long: give up on the session.
                // Dropping `call` leaves its wrapper open, so the worker
                // stops and the connection is closed (the server undoes it).
                _ = sleep_until(deadline), if deadline.is_some() => {
                    return report.cancel_timed_out(closing, false, started.elapsed());
                }
                // An interrupt sent before the engine started the statement is
                // lost: repeat it until the driver returns.
                _ = cancels.retry.tick(), if interrupting => cancels.send(),
            }
        };
        let elapsed = started.elapsed();
        match (abort, res) {
            (Some(Abort::Close), _) => StmtEnd::Stop(RunEnd::Close),
            // Interrupted (a `Cancel` or a new run): like a read-only query,
            // the statement is cancelled even when the plan came back anyway
            // (an EXPLAIN has no lasting effects; ANALYZE is always undone).
            (Some(abort), res) => report.interrupted(res, elapsed, StmtEnd::Stop(abort.run_end())),
            (None, Ok(raw)) => {
                self.out.emit(SessionEvent::Plan {
                    run_id: report.run_id,
                    index: report.index,
                    plan: Box::new(plan::parse(raw)),
                });
                self.out.emit(SessionEvent::Done {
                    run_id: report.run_id,
                    index: report.index,
                    summary: ExecSummary {
                        kind: StatementKind::Explain,
                        rows_affected: None,
                        extra_results: 0,
                    },
                    elapsed,
                    rows_fetched: 0,
                });
                StmtEnd::Next
            }
            (None, Err(error)) => report.failed(error, elapsed),
        }
    }
}

/// Reports what the statement of run `run_id` saved by itself since the last time, with the
/// transaction it left. Whether there was anything.
fn report_saved(out: &Emitter, run_id: u64, saved: &SavedHandle, known: &mut Known) -> bool {
    let Some(TxSaved { op, state }) = saved.take() else {
        return false;
    };
    out.emit(SessionEvent::TxSavedBy { run_id, op });
    known.tx = state;
    out.emit(SessionEvent::TxState {
        state,
        mode: known.mode,
    });
    true
}

/// The connection error in `res`, if it lost the connection.
fn lost<T>(res: &Result<T, DbError>) -> Option<DbError> {
    match res {
        Err(e @ DbError::ConnectionLost(_)) => Some(e.clone()),
        _ => None,
    }
}

async fn answer_metadata(
    session: &mut dyn Session,
    req: MetadataRequest,
) -> Result<MetadataResponse, DbError> {
    match req {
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
        MetadataRequest::SearchPath => session
            .search_path()
            .await
            .map(MetadataResponse::SearchPath),
        MetadataRequest::Columns { schema } => session
            .schema_columns(&schema)
            .await
            .map(|columns| MetadataResponse::Columns { schema, columns }),
    }
}

/// Why the worker stopped consuming a statement's results early, from the
/// weakest reason to the strongest (see [`merge_abort`]).
enum Abort {
    /// The first page of a query followed by other statements is out and
    /// more rows exist: release the session, report `Done`, go on.
    Cut,
    /// A transaction command is waiting behind a pending result: release
    /// the session (cancelling for a `Rollback`) and end the run.
    Release {
        /// A `Rollback` is waiting: cancel whatever the policy says.
        rollback: bool,
    },
    /// The rows delivered are enough: release the session without cancelling
    /// what a transaction reads, and end the run.
    StopReading,
    /// The user cancelled: report the outcome and end the run.
    Cancel,
    /// A new run replaces this one: report the outcome (unless it was a
    /// pending page), then start the new run.
    Supersede(RunRequest),
    /// The worker is closing: end without reporting.
    Close,
}

impl Abort {
    fn rank(&self) -> u8 {
        match self {
            Abort::Cut => 0,
            Abort::Release { .. } | Abort::StopReading => 1,
            Abort::Cancel => 2,
            Abort::Supersede(_) => 3,
            Abort::Close => 4,
        }
    }

    /// How the run ends once the statement it stopped is over.
    fn run_end(self) -> RunEnd {
        match self {
            Abort::Cut | Abort::Release { .. } | Abort::StopReading | Abort::Cancel => {
                RunEnd::Finished
            }
            Abort::Supersede(req) => RunEnd::Superseded(req),
            Abort::Close => RunEnd::Close,
        }
    }
}

/// Combines a new abort reason with an earlier one: the stronger wins, a
/// newer run beats an older one and nothing beats `Close`. A `Cancel`
/// after an `Execute` or `Explain` cancels that run, which has not
/// started: it is reported to `out` as `Failed { index: 0, error:
/// Cancelled }` and the abort becomes the `Cancel`.
fn merge_abort(out: &Emitter, prev: Option<Abort>, next: Abort) -> Abort {
    match (prev, next) {
        (Some(Abort::Supersede(req)), Abort::Cancel) => {
            out.emit(SessionEvent::Failed {
                run_id: req.run_id,
                index: 0,
                error: DbError::Cancelled,
                elapsed: Duration::ZERO,
            });
            Abort::Cancel
        }
        (Some(prev), next) if prev.rank() > next.rank() => prev,
        (_, next) => next,
    }
}

/// What a command received while a statement runs asks for.
enum MidCommand {
    /// Open another page.
    FetchMore,
    /// Stop this statement.
    Abort(Abort),
    /// Stop reading the result of this run.
    StopReading {
        /// The run whose result it is.
        run_id: u64,
    },
    /// Cancel a result being drained.
    Confirm,
    /// Answer the statement's question.
    Answer {
        /// The run the answer is for.
        run_id: u64,
        /// The question it is for.
        question: u64,
        /// Whether the operation may run.
        allow: bool,
    },
    /// A transaction command was queued.
    TxQueued {
        /// It is a `Rollback`.
        rollback: bool,
    },
    /// Nothing for the statement (metadata now queued).
    None,
}

/// Classifies a command received mid-statement, queueing those served
/// between runs. `None` (every handle dropped) means `Close`.
fn mid_command(cmd: Option<SessionCommand>, queue: &mut VecDeque<Queued>) -> MidCommand {
    let Some(cmd) = cmd else {
        return MidCommand::Abort(Abort::Close);
    };
    let cmd = match run_request(cmd, queue.len()) {
        Ok(req) => return MidCommand::Abort(Abort::Supersede(req)),
        Err(cmd) => cmd,
    };
    match queueable(cmd) {
        Ok(q) => {
            let tx = q.releases().then(|| q.is_rollback());
            queue.push_back(q);
            match tx {
                Some(rollback) => MidCommand::TxQueued { rollback },
                None => MidCommand::None,
            }
        }
        Err(SessionCommand::FetchMore) => MidCommand::FetchMore,
        Err(SessionCommand::Cancel) => MidCommand::Abort(Abort::Cancel),
        Err(SessionCommand::StopReading { run_id }) => MidCommand::StopReading { run_id },
        Err(SessionCommand::ConfirmAbortTx) => MidCommand::Confirm,
        Err(SessionCommand::ConfirmOpAnswer {
            run_id,
            question,
            allow,
        }) => MidCommand::Answer {
            run_id,
            question,
            allow,
        },
        Err(_) => MidCommand::Abort(Abort::Close),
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

/// The cancellations sent for one statement (a query or an EXPLAIN).
///
/// The requests and the retry timer are separate fields so that a
/// statement's `select!` can await `cancels.sent.next()` and
/// `cancels.retry.tick()` side by side.
struct Cancels {
    /// The requests sent and not completed yet.
    sent: Requests,
    /// Repeats the interrupt while the statement is being interrupted.
    retry: Retry,
}

/// Sleeps until `deadline`, or forever without one.
async fn sleep_until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
    }
}

impl Cancels {
    /// `retry` is [`Session::cancel_retry`] of the session.
    fn new(handle: CancelHandle, retry: Option<Duration>) -> Self {
        Cancels {
            sent: Requests {
                handle,
                retries: retry.is_some(),
                inflight: JoinSet::new(),
                deadline: None,
                requested: false,
            },
            retry: Retry::every(retry),
        }
    }

    /// Sends a cancellation: its immediate part runs now, the rest on its
    /// own task. Without retries, only one is in flight at a time.
    fn send(&mut self) {
        self.sent.send();
    }

    /// Whether a request is in flight.
    fn busy(&self) -> bool {
        self.sent.busy()
    }

    /// Whether any cancellation was asked for.
    fn requested(&self) -> bool {
        self.sent.requested
    }

    /// When the oldest request in flight times out.
    fn deadline(&self) -> Option<tokio::time::Instant> {
        self.sent.deadline
    }

    /// Waits for every request in flight; `Err(CancelTimeout)` when one is still
    /// running at its deadline.
    async fn settle(&mut self) -> Result<(), DbError> {
        while self.busy() {
            let deadline = self.deadline();
            tokio::select! {
                _ = self.sent.next() => {}
                _ = sleep_until(deadline) => return Err(DbError::CancelTimeout),
            }
        }
        Ok(())
    }
}

/// The cancellation requests of one statement.
struct Requests {
    handle: CancelHandle,
    /// The session repeats lost interrupts ([`Session::cancel_retry`]).
    retries: bool,
    /// Requests not completed yet; each runs on its own task.
    inflight: JoinSet<Result<(), DbError>>,
    /// When the oldest request in flight times out.
    deadline: Option<tokio::time::Instant>,
    /// Whether any cancellation was asked for.
    requested: bool,
}

impl Requests {
    fn send(&mut self) {
        self.requested = true;
        if !self.retries && !self.inflight.is_empty() {
            return;
        }
        if self.inflight.is_empty() {
            self.deadline = Some(tokio::time::Instant::now() + CANCEL_TIMEOUT);
        }
        self.inflight.spawn(self.handle.start());
    }

    fn busy(&self) -> bool {
        !self.inflight.is_empty()
    }

    /// The outcome of the next request to complete; never resolves while
    /// none is in flight.
    async fn next(&mut self) -> Result<(), DbError> {
        let Some(joined) = self.inflight.join_next().await else {
            return std::future::pending().await;
        };
        if self.inflight.is_empty() {
            self.deadline = None;
        }
        joined.unwrap_or_else(|e| {
            // The request's task panicked (or was aborted): it is over, and
            // the statement goes on.
            let why = if e.is_panic() {
                panic_message(e.into_panic())
            } else {
                e.to_string()
            };
            Err(DbError::CancelFailed(why))
        })
    }
}

/// Repeats an interrupt every [`Session::cancel_retry`]: an interrupt sent
/// before the engine started the statement is lost (SQLite).
struct Retry(Option<tokio::time::Interval>);

impl Retry {
    fn every(period: Option<Duration>) -> Self {
        Retry(period.map(|period| {
            let mut i = tokio::time::interval(period);
            i.set_missed_tick_behavior(MissedTickBehavior::Delay);
            i
        }))
    }

    /// Waits for the next tick (the first one is immediate), or forever
    /// without retries.
    async fn tick(&mut self) {
        match &mut self.0 {
            Some(i) => {
                i.tick().await;
            }
            None => std::future::pending().await,
        }
    }
}

/// Receives from the sink, or never resolves once it is gone.
async fn recv_sink(rx: &mut Option<tmpsc::Receiver<SinkMsg>>) -> Option<SinkMsg> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// One statement being executed and paged.
struct Statement<'a> {
    run_id: u64,
    index: usize,
    out: &'a Emitter,
    paging: Paging,
    /// Classification of the statement.
    kind: StatementKind,
    /// Whether a query may have written, which only its end says (MongoDB: a
    /// script is classified as a query to page its rows).
    query_may_write: bool,
    /// [`Session::writes_done_before_rows`] of the session.
    writes_done_before_rows: bool,
    /// [`Session::saved_by`] of the statement.
    saved: SavedHandle,
    /// [`Session::release_handle`] of the statement.
    policy: ReleaseHandle,
}

/// Where a running statement hears from the others.
struct Inboxes<'a> {
    /// The worker's commands.
    cmds: &'a mut Inbox,
    /// The ones that wait for the end of the run.
    queue: &'a mut VecDeque<Queued>,
}

/// The consumption state of a running statement.
struct Progress {
    /// The session's result stream; `None` once dropped (nothing more is
    /// delivered).
    rx: Option<tmpsc::Receiver<SinkMsg>>,
    /// The driver's outcome, once it returned.
    result: Option<Result<ExecSummary, DbError>>,
    /// Rows received but not yet delivered (beyond the current page).
    carry: VecDeque<Vec<Value>>,
    /// Rows the current page can still take.
    budget: usize,
    columns_sent: bool,
    /// How many columns the stream has announced so far.
    column_count: usize,
    rows_fetched: u64,
    /// The question waiting for its answer; dropping it is a no.
    question: Option<OpQuestion>,
    abort: Option<Abort>,
    /// Whether the first abort was a new Execute hitting a pending page.
    quiet: bool,
    /// Releasing by draining, without a cancel ([`Release::DrainOnly`]).
    draining: bool,
}

/// The time a statement has run, without what it waited for the user.
struct Clock {
    started: Instant,
    /// The waits that are over.
    waited: Duration,
    /// When the wait going on began.
    waiting: Option<Instant>,
}

impl Clock {
    fn start() -> Clock {
        Clock {
            started: Instant::now(),
            waited: Duration::ZERO,
            waiting: None,
        }
    }

    /// Stops the clock while the statement is `waiting`.
    fn set_waiting(&mut self, waiting: bool) {
        if !waiting {
            self.waited += self
                .waiting
                .take()
                .map_or(Duration::ZERO, |at| at.elapsed());
        } else if self.waiting.is_none() {
            self.waiting = Some(Instant::now());
        }
    }

    fn elapsed(&self) -> Duration {
        let waiting = self.waiting.map_or(Duration::ZERO, |at| at.elapsed());
        self.started.elapsed().saturating_sub(self.waited + waiting)
    }
}

impl Statement<'_> {
    /// A write that already produced rows has made its changes (only the
    /// output is left): dropping the receiver ends it without undoing them,
    /// so it is not interrupted.
    fn write_applied(&self, p: &Progress) -> bool {
        p.columns_sent
            && self.writes_done_before_rows
            && matches!(
                self.kind,
                StatementKind::Insert | StatementKind::Update | StatementKind::Delete
            )
    }

    /// Page full and nothing abandoned yet: the result waits for FetchMore.
    fn pending_page(&self, p: &Progress) -> bool {
        p.abort.is_none() && p.columns_sent && p.budget == 0 && self.paging == Paging::OnDemand
    }

    /// Stops delivering the statement's results for `next`, and decides
    /// whether to cancel it on the server or drain it (see the module docs).
    fn stop(&self, p: &mut Progress, next: Abort, cancels: &mut Cancels) {
        let pending = self.pending_page(p);
        let first = p.abort.is_none();
        let release = first && (pending || matches!(next, Abort::Cut | Abort::StopReading));
        let stopping = matches!(p.abort, Some(Abort::StopReading));
        if first {
            p.quiet = pending
                && self.kind == StatementKind::Select
                && !self.query_may_write
                && matches!(next, Abort::Supersede(_));
        }
        let user_cancel = matches!(next, Abort::Cancel);
        if user_cancel && matches!(p.abort, Some(Abort::Supersede(_))) {
            // The new run is dropped: this statement's outcome is the
            // cancelled run's again, reported even for a pending page.
            p.quiet = false;
        }
        // One that stops reading already knows what a cancel costs.
        let forced = matches!(next, Abort::Close | Abort::Release { rollback: true })
            || (user_cancel && stopping);
        p.abort = Some(merge_abort(self.out, p.abort.take(), next));
        p.carry.clear();
        p.budget = 0;
        if p.result.is_some() || self.write_applied(p) {
            // Nothing left to interrupt.
        } else if forced {
            p.draining = false;
            cancels.send();
        } else if p.draining {
            if user_cancel {
                // Cancelling aborts the transaction: the UI asks first.
                self.emit_draining();
            }
        } else if release && self.policy.now() == Release::DrainOnly {
            p.draining = true;
            self.emit_draining();
        } else {
            cancels.send();
        }
        // Dropping the receiver unblocks a driver waiting on `sink.send`;
        // nothing more is delivered. Only now: a question dropped, here or
        // in the channel, is a no, and the statement would end as declined
        // if it saw that before the cancel.
        p.rx = None;
        p.question = None;
    }

    /// Answers the question waiting, if it is `question` of this run.
    fn answer(&self, p: &mut Progress, run_id: u64, question: u64, allow: bool) {
        let asked = p
            .question
            .take_if(|q| (self.run_id, q.id) == (run_id, question));
        if let Some(asked) = asked {
            asked.answer(allow);
        }
    }

    /// The user confirmed cancelling a result being drained.
    fn confirm(&self, p: &mut Progress, cancels: &mut Cancels) {
        if p.draining && p.result.is_none() {
            p.draining = false;
            cancels.send();
        }
    }

    fn emit_draining(&self) {
        self.out.emit(SessionEvent::Draining {
            run_id: self.run_id,
        });
    }

    async fn run(
        &self,
        session: &mut dyn Session,
        sql: &str,
        Inboxes { cmds, queue }: Inboxes<'_>,
        known: &mut Known,
        cancels: &mut Cancels,
    ) -> StmtEnd {
        let mut clock = Clock::start();

        // Capacity 1: once a page is full the driver can buffer at most one
        // more batch before `sink.send` blocks it.
        let (sink, rx) = tmpsc::channel(1);
        let mut exec = session.execute(sql, sink);
        let mut p = Progress {
            rx: Some(rx),
            result: None,
            carry: VecDeque::new(),
            budget: PAGE_SIZE,
            columns_sent: false,
            column_count: 0,
            rows_fetched: 0,
            question: None,
            abort: None,
            quiet: false,
            draining: false,
        };
        let report = self.report();

        loop {
            if let Some(res) = p.result.take() {
                // The driver has finished: everything it produced is in `carry`.
                if let Some(abort) = p.abort.take() {
                    return self.aborted(abort, p.quiet, res, clock.elapsed(), p.rows_fetched);
                }
                if let Err(error) = res {
                    return report.failed(error, clock.elapsed());
                }
                p.result = Some(res);
            }

            // Deliver carried rows into the current page. A finished result
            // with nothing left completes even when the page is full.
            let finished = p.result.is_some() && p.rx.is_none();
            if p.budget > 0 || (finished && p.carry.is_empty()) {
                let n = p.budget.min(p.carry.len());
                let complete = finished && n == p.carry.len();
                if n > 0 || (complete && p.columns_sent) {
                    let rows: Vec<_> = p.carry.drain(..n).collect();
                    p.budget -= n;
                    p.rows_fetched += n as u64;
                    self.out.emit(SessionEvent::Rows {
                        run_id: self.run_id,
                        rows,
                        complete,
                    });
                }
                if complete {
                    if let Some(Ok(summary)) = p.result.take() {
                        self.out.emit(SessionEvent::Done {
                            run_id: self.run_id,
                            index: self.index,
                            summary,
                            elapsed: clock.elapsed(),
                            rows_fetched: p.rows_fetched,
                        });
                    }
                    return StmtEnd::Next;
                }
            }

            if let Paging::FirstPage(kind) = self.paging {
                if p.budget == 0 && !p.carry.is_empty() && p.abort.is_none() {
                    // The first page is out and more rows exist.
                    if kind == StatementKind::Select {
                        // Abandon the rest, releasing the session.
                        self.stop(&mut p, Abort::Cut, cancels);
                        continue;
                    }
                    // A write must finish: drop what does not fit the page
                    // and go on reading.
                    p.carry.clear();
                    continue;
                }
            }

            // A transaction command waits behind this pending result: it
            // releases the session now rather than waiting for FetchMore.
            if self.pending_page(&p) && queue.iter().any(Queued::releases) {
                let rollback = queue.iter().any(Queued::is_rollback);
                self.stop(&mut p, Abort::Release { rollback }, cancels);
                continue;
            }

            // Nothing runs while the user is waited for.
            clock.set_waiting(self.pending_page(&p) || p.question.is_some());
            let closing = matches!(p.abort, Some(Abort::Close));
            let interrupting = cancels.requested()
                && p.abort.is_some()
                && p.result.is_none()
                && !p.draining
                && !self.write_applied(&p);
            let deadline = cancels.deadline();
            tokio::select! {
                biased;
                // Before the commands: a cancel that completed is no longer
                // in flight, so a `Cancel` that arrived with its end sends a
                // new one instead of being dropped.
                res = cancels.sent.next(), if cancels.busy() => {
                    report.cancel_completed(res, p.result.is_some() || closing);
                }
                // Disabled once closing: a closed channel would be ready forever.
                cmd = cmds.recv(), if !closing => match mid_command(cmd, queue) {
                    // Only the last statement pages on demand (R16): a
                    // statement followed by others never opens a page.
                    MidCommand::FetchMore => {
                        if p.budget == 0 && p.abort.is_none() && self.paging == Paging::OnDemand {
                            p.budget = PAGE_SIZE;
                        }
                    }
                    MidCommand::None => {}
                    MidCommand::Abort(next) => self.stop(&mut p, next, cancels),
                    MidCommand::StopReading { run_id } => {
                        if run_id == self.run_id && p.columns_sent && p.abort.is_none() {
                            self.out.hold_done();
                            self.stop(&mut p, Abort::StopReading, cancels);
                        }
                    }
                    MidCommand::Confirm => self.confirm(&mut p, cancels),
                    MidCommand::Answer { run_id, question, allow } => {
                        self.answer(&mut p, run_id, question, allow);
                    }
                    MidCommand::TxQueued { rollback } => {
                        // Not pending: it waits for the run to end. A
                        // Rollback behind a drain cancels it, unless a new
                        // run was sent before it: it is that one's.
                        let superseded = matches!(p.abort, Some(Abort::Supersede(_)));
                        if rollback && p.draining && !superseded {
                            self.stop(&mut p, Abort::Release { rollback }, cancels);
                        }
                    }
                },
                res = &mut exec, if p.result.is_none() => {
                    // `sink` was dropped with the finished future: move what
                    // is still buffered into `carry`.
                    if let Some(mut r) = p.rx.take() {
                        while let Ok(msg) = r.try_recv() {
                            // Nobody waits for the answer any more.
                            if !matches!(msg, SinkMsg::Confirm(_)) {
                                self.accept(msg, &mut p, known);
                            }
                        }
                    }
                    p.question = None;
                    p.result = Some(res);
                }
                // The cancellation took too long: close the connection rather
                // than risk it reaching the next statement.
                _ = sleep_until(deadline), if deadline.is_some() => {
                    return report.cancel_timed_out(closing, p.quiet, clock.elapsed());
                }
                // An interrupt sent before the engine started the statement is
                // lost: repeat it until the driver returns.
                _ = cancels.retry.tick(), if interrupting => cancels.send(),
                // With a full first page, keep reading to learn whether more
                // rows exist (and to drain a write that must finish).
                msg = recv_sink(&mut p.rx), if p.carry.is_empty()
                    && (p.budget > 0 || (p.abort.is_none() && self.paging != Paging::OnDemand)) => match msg {
                    Some(msg) => self.accept(msg, &mut p, known),
                    // The driver dropped the sink; its result follows.
                    None => p.rx = None,
                },
            }
        }
    }

    /// Takes one sink message: columns, log text and questions go out at
    /// once, rows wait in `carry`.
    /// Rows still in `carry` when late columns go out were sent before
    /// them, so they get [`Value::Missing`] for the new columns.
    /// Before the first columns goes what the statement saved, which is all it will.
    fn accept(&self, msg: SinkMsg, p: &mut Progress, known: &mut Known) {
        // Late columns before any columns are a driver bug; they are taken
        // as the columns.
        debug_assert!(
            p.columns_sent || !matches!(msg, SinkMsg::MoreColumns(_)),
            "MoreColumns before Columns"
        );
        match msg {
            SinkMsg::MoreColumns(columns) if p.columns_sent => {
                p.column_count += columns.len();
                for row in &mut p.carry {
                    row.resize(p.column_count, Value::Missing);
                }
                self.out.emit(SessionEvent::MoreColumns {
                    run_id: self.run_id,
                    columns,
                });
            }
            SinkMsg::Columns(columns) | SinkMsg::MoreColumns(columns) => {
                report_saved(self.out, self.run_id, &self.saved, known);
                p.columns_sent = true;
                p.column_count = columns.len();
                self.out.emit(SessionEvent::Columns {
                    run_id: self.run_id,
                    columns,
                });
            }
            SinkMsg::Log(text) => self.out.emit(SessionEvent::Log {
                run_id: self.run_id,
                text,
            }),
            SinkMsg::Wrote(kind) => self.out.emit(SessionEvent::Wrote {
                run_id: self.run_id,
                kind,
            }),
            SinkMsg::Rows(rows) => p.carry.extend(rows),
            SinkMsg::Database(database) => {
                let database = Some(database);
                if database != known.database {
                    known.database.clone_from(&database);
                    self.out.emit(SessionEvent::DatabaseChanged { database });
                }
            }
            SinkMsg::Confirm(question) => {
                self.out.emit(SessionEvent::ConfirmOp {
                    run_id: self.run_id,
                    question: question.id,
                    op: question.op.clone(),
                    class: question.class,
                    detail: question.detail.clone(),
                    leaves_tx: question.leaves_tx,
                    saves_earlier: question.saves_earlier,
                    capped: question.capped,
                });
                p.question = Some(question);
            }
        }
    }

    fn report(&self) -> Report<'_> {
        Report {
            out: self.out,
            run_id: self.run_id,
            index: self.index,
        }
    }

    /// Ends a statement whose results were abandoned, reporting its outcome
    /// unless it is closing or was a quietly discarded pending page.
    fn aborted(
        &self,
        abort: Abort,
        quiet: bool,
        res: Result<ExecSummary, DbError>,
        elapsed: Duration,
        rows_fetched: u64,
    ) -> StmtEnd {
        let (next, released) = match abort {
            Abort::Close => return StmtEnd::Stop(RunEnd::Close),
            Abort::Cut => (StmtEnd::Next, true),
            Abort::Release { .. } | Abort::StopReading => (StmtEnd::Stop(RunEnd::Finished), true),
            Abort::Cancel => (StmtEnd::Stop(RunEnd::Finished), false),
            Abort::Supersede(req) => (StmtEnd::Stop(RunEnd::Superseded(req)), false),
        };
        if let Some(e) = lost(&res) {
            if quiet {
                return StmtEnd::Stop(RunEnd::Lost(e));
            }
            return self.report().failed(e, elapsed);
        }
        if quiet {
            return next;
        }
        let done = |summary| {
            self.out.emit(SessionEvent::Done {
                run_id: self.run_id,
                index: self.index,
                summary,
                elapsed,
                rows_fetched,
            });
        };
        match res {
            // It completed anyway and had effects (write, DDL, ...): say so.
            Ok(summary) if summary.kind != StatementKind::Select => done(summary),
            // A released query: the rows delivered are its result.
            Ok(summary) if released => done(summary),
            Err(DbError::Cancelled) if released && self.kind == StatementKind::Select => {
                done(ExecSummary {
                    kind: StatementKind::Select,
                    rows_affected: None,
                    extra_results: 0,
                })
            }
            // The same of a statement that also wrote.
            Err(DbError::CancelledAfterWrites { kind, affected, .. }) if released => {
                done(ExecSummary {
                    kind,
                    rows_affected: affected,
                    extra_results: 0,
                })
            }
            // A genuine error that raced the cancel; otherwise interrupted,
            // or a query whose remaining rows are dropped.
            res => return self.report().interrupted(res, elapsed, next),
        }
        next
    }
}

#[cfg(test)]
mod tests {
    //! Deterministic tests with a fake session that loses an interrupt sent
    //! before its statement is running (like `sqlite3_interrupt`). The fake is
    //! driven by events, never by timing: `execute` reports when it has been
    //! entered, and every `cancel()` call wakes it.

    use std::future::Future;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
    use std::sync::Arc;

    use async_trait::async_trait;
    use tokio::sync::Notify;

    use tokio::sync::oneshot;

    use super::*;
    use crate::db::types::RowSink;

    const TIMEOUT: Duration = Duration::from_secs(2);
    const QUIET: Duration = Duration::from_millis(300);
    const AUTO: Start = Start {
        mode: TxMode::Auto,
        agent: false,
        timeout: TIMEOUT,
    };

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
        /// What [`Session::tx_state`] answers: `"abort"` fails and leaves it
        /// `Failed`, as a PostgreSQL error inside a transaction does.
        tx: TxState,
        /// Where the answer to the question asked arrives.
        answer: Arc<Mutex<Option<oneshot::Receiver<bool>>>>,
        /// The first cancel found the question already dropped: a "no" the
        /// statement may see before the cancel.
        dropped_first: Arc<AtomicBool>,
        /// What each question ended with.
        answers: mpsc::Sender<Result<bool, DbError>>,
    }

    impl Fake {
        /// Asks whether `op` may run and waits for the answer or a cancel.
        /// Signals `entered` once the question is in the sink.
        async fn ask(&self, op: &str, sink: &RowSink) -> Result<(), DbError> {
            let class = OpClass::Destructive;
            let (question, answer) = OpQuestion::new(op.into(), class, format!("shop.{op}()"));
            *self.answer.lock().unwrap() = Some(answer);
            let _ = sink.send(SinkMsg::Confirm(question)).await;
            let _ = self.entered.send(());
            let answered = std::future::poll_fn(|cx| match &mut *self.answer.lock().unwrap() {
                Some(answer) => std::pin::Pin::new(answer).poll(cx),
                None => std::task::Poll::Pending,
            });
            let got = tokio::select! {
                biased;
                _ = self.cancel_called.notified() => {
                    if self.dropped_first.load(Ordering::SeqCst) {
                        Ok(false)
                    } else {
                        Err(DbError::Cancelled)
                    }
                }
                answer = answered => Ok(answer.unwrap_or(false)),
            };
            *self.answer.lock().unwrap() = None;
            let _ = self.answers.send(got.clone());
            match got? {
                true => Ok(()),
                false => Err(DbError::OpDeclined { op: op.into() }),
            }
        }
    }

    /// How `"select after writes"` ends.
    fn after_writes() -> DbError {
        DbError::CancelledAfterWrites {
            done: 2,
            in_flight: false,
            kind: StatementKind::Insert,
            affected: Some(3),
        }
    }

    #[async_trait]
    impl Session for Fake {
        async fn explain(
            &mut self,
            _sql: &str,
            _analyze: bool,
        ) -> Result<crate::plan::RawPlan, DbError> {
            Err(DbError::Unsupported("explain in this fake"))
        }

        async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
            let _ = self.entered.send(());
            match sql {
                "ask" | "ask twice" => {
                    self.ask("a", &sink).await?;
                    if sql == "ask twice" {
                        self.ask("b", &sink).await?;
                    }
                    return Ok(ExecSummary {
                        kind: StatementKind::Ddl,
                        rows_affected: None,
                        extra_results: 0,
                    });
                }
                // A question right after a full page, then one more row.
                "ask after a page" => {
                    let col = Column {
                        name: "x".into(),
                        type_name: String::new(),
                    };
                    let page = (0..PAGE_SIZE as i64).map(|i| vec![Value::Int(i)]);
                    let _ = sink.send(SinkMsg::Columns(vec![col])).await;
                    let _ = sink.send(SinkMsg::Rows(page.collect())).await;
                    self.ask("a", &sink).await?;
                    let _ = sink.send(SinkMsg::Rows(vec![vec![Value::Int(-1)]])).await;
                    return Ok(ExecSummary {
                        kind: StatementKind::Select,
                        rows_affected: None,
                        extra_results: 0,
                    });
                }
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
                        extra_results: 0,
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
                                extra_results: 0,
                            });
                        }
                    }
                }
                // Writes, then sends one row beyond the first page and waits to
                // be interrupted: what it wrote stays, as on MongoDB.
                "select after writes" => {
                    let col = Column {
                        name: "x".into(),
                        type_name: String::new(),
                    };
                    let rows = (0..=PAGE_SIZE as i64).map(|i| vec![Value::Int(i)]);
                    let _ = sink.send(SinkMsg::Columns(vec![col])).await;
                    let _ = sink.send(SinkMsg::Rows(rows.collect())).await;
                    self.cancel_called.notified().await;
                    return Err(after_writes());
                }
                // One row beyond the first page, then a column that the
                // rows sent so far do not have.
                "select late column" => {
                    let col = |name: &str| Column {
                        name: name.into(),
                        type_name: String::new(),
                    };
                    let rows = (0..=PAGE_SIZE as i64).map(|i| vec![Value::Int(i)]);
                    let _ = sink.send(SinkMsg::Columns(vec![col("x")])).await;
                    let _ = sink.send(SinkMsg::Rows(rows.collect())).await;
                    let _ = sink.send(SinkMsg::MoreColumns(vec![col("y")])).await;
                    return Ok(ExecSummary {
                        kind: StatementKind::Select,
                        rows_affected: None,
                        extra_results: 0,
                    });
                }
                "quick" => {
                    return Ok(ExecSummary {
                        kind: StatementKind::Other,
                        rows_affected: None,
                        extra_results: 0,
                    })
                }
                "abort" => {
                    self.tx = TxState::Failed;
                    return Err(DbError::Query {
                        message: "aborted".into(),
                        position: None,
                    });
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
                    extra_results: 0,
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
            let answer = self.answer.clone();
            let dropped_first = self.dropped_first.clone();
            CancelHandle::new(move || {
                if let Some(mut answer) = answer.lock().unwrap().take() {
                    if answer.try_recv() == Err(oneshot::error::TryRecvError::Closed) {
                        dropped_first.store(true, Ordering::SeqCst);
                    }
                }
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
            self.tx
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
        async fn search_path(&mut self) -> Result<Vec<String>, DbError> {
            Err(DbError::Unsupported("fake"))
        }
        async fn schema_columns(&mut self, _: &str) -> Result<Vec<TableColumns>, DbError> {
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
        answers: Receiver<Result<bool, DbError>>,
    }

    fn spawn_fake() -> Harness {
        spawn_fake_with(Vec::new())
    }

    fn spawn_fake_writes_done(writes_done: bool) -> Harness {
        spawn_fake_in(Language::GENERIC, writes_done)
    }

    /// Spawns the worker for a connection that speaks `lang`.
    fn spawn_fake_in(lang: Language, writes_done: bool) -> Harness {
        spawn_fake_cfg(lang, Vec::new(), writes_done)
    }

    /// Spawns the worker with `queued` already in its command channel.
    fn spawn_fake_with(queued: Vec<SessionCommand>) -> Harness {
        spawn_fake_cfg(Language::GENERIC, queued, false)
    }

    fn spawn_fake_cfg(lang: Language, queued: Vec<SessionCommand>, writes_done: bool) -> Harness {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (etx, events) = mpsc::channel();
        let (ctx, crx) = tmpsc::unbounded_channel();
        for cmd in queued {
            ctx.send(cmd).unwrap();
        }
        let (entered_tx, entered) = mpsc::channel();
        let (answers_tx, answers) = mpsc::channel();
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
                tx: TxState::Idle,
                answer: Arc::default(),
                dropped_first: Arc::default(),
                answers: answers_tx,
            };
            let out = Emitter::new(1, etx);
            let known = Known {
                tx: TxState::Idle,
                mode: TxMode::Auto,
                database: None,
            };
            Worker::new(
                &out,
                lang,
                Inbox {
                    early: VecDeque::new(),
                    rx: crx,
                },
                known,
                Duration::from_secs(10),
            )
            .serve(&mut fake)
            .await;
        });
        Harness {
            _rt: rt,
            handle: SessionHandle { id: 1, tx: ctx },
            events,
            entered,
            proceed,
            answers,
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

    impl Harness {
        /// Runs `sql` as run 1, of one statement.
        fn execute(&self, sql: &str) {
            self.handle.send(SessionCommand::Execute {
                run_id: 1,
                statements: vec![sql.into()],
            });
            assert!(matches!(self.next(), SessionEvent::Started { .. }));
        }

        /// The question about `op` of run 1, which comes next.
        fn asked(&self, op: &str) -> u64 {
            match self.next() {
                SessionEvent::ConfirmOp {
                    run_id: 1,
                    question,
                    op: asked,
                    class: OpClass::Destructive,
                    detail,
                    ..
                } => {
                    assert_eq!((asked.as_str(), detail), (op, format!("shop.{op}()")));
                    question
                }
                other => panic!("{other:?}"),
            }
        }

        fn answer(&self, run_id: u64, question: u64, allow: bool) {
            self.handle.send(SessionCommand::ConfirmOpAnswer {
                run_id,
                question,
                allow,
            });
        }

        /// How run 1 fails, next, and after how long.
        fn failed(&self) -> (DbError, Duration) {
            match self.next() {
                SessionEvent::Failed {
                    run_id: 1,
                    error,
                    elapsed,
                    ..
                } => (error, elapsed),
                other => panic!("{other:?}"),
            }
        }

        /// What the next question of the statement ended with.
        fn outcome(&self) -> Result<bool, DbError> {
            self.answers.recv_timeout(TIMEOUT).expect("an outcome")
        }

        /// Whether the statement is gone without another question.
        fn outcome_channel_closed(&self) -> bool {
            self.answers.recv_timeout(TIMEOUT) == Err(RecvTimeoutError::Disconnected)
        }

        fn assert_no_event(&self) {
            assert_eq!(
                self.events.recv_timeout(QUIET),
                Err(RecvTimeoutError::Timeout)
            );
        }
    }

    /// How long the user takes in the tests of the clock.
    const THINKING: Duration = Duration::from_millis(600);

    #[test]
    fn a_question_waits_and_its_time_does_not_count() {
        let h = spawn_fake();
        h.execute("ask");
        let question = h.asked("a");
        std::thread::sleep(THINKING);
        assert!(h.events.try_recv().is_err(), "it waits");
        h.answer(1, question, true);
        match h.next() {
            SessionEvent::Done {
                summary, elapsed, ..
            } => {
                assert_eq!(summary.kind, StatementKind::Ddl);
                assert!(elapsed < THINKING, "{elapsed:?}");
            }
            other => panic!("{other:?}"),
        }
        // Neither does it when the answer is no, or a cancel.
        for no in [true, false] {
            h.execute("ask");
            let question = h.asked("a");
            std::thread::sleep(THINKING);
            let want = if no {
                h.answer(1, question, false);
                DbError::OpDeclined { op: "a".into() }
            } else {
                h.handle.send(SessionCommand::Cancel);
                DbError::Cancelled
            };
            let (error, elapsed) = h.failed();
            assert_eq!(error, want);
            assert!(elapsed < THINKING, "{elapsed:?}");
        }
    }

    #[test]
    fn cancel_while_asking_is_cancelled() {
        let h = spawn_fake();
        h.execute("ask twice");
        let question = h.asked("a");
        h.handle.send(SessionCommand::Cancel);
        // Too late: the cancel took the question away.
        h.answer(1, question, true);
        assert_eq!(h.failed().0, DbError::Cancelled);
        assert_eq!(h.outcome(), Err(DbError::Cancelled));
        // A new run does the same.
        h.execute("ask twice");
        h.asked("a");
        h.handle.send(SessionCommand::Execute {
            run_id: 2,
            statements: vec!["quick".into()],
        });
        assert_eq!(h.failed().0, DbError::Cancelled);
        assert!(matches!(h.next(), SessionEvent::Started { run_id: 2, .. }));
        assert!(matches!(h.next(), SessionEvent::Done { run_id: 2, .. }));
    }

    /// A full page keeps the question of this (SQL) statement in the sink:
    /// the cancel comes before anyone read it.
    #[test]
    fn cancel_before_the_question_is_read_is_cancelled() {
        let h = spawn_fake();
        h.execute("ask after a page");
        assert!(matches!(h.next(), SessionEvent::Columns { .. }));
        assert!(matches!(h.next(), SessionEvent::Rows { .. }));
        for _ in 0..2 {
            h.entered.recv_timeout(TIMEOUT).expect("the question sent");
        }
        h.handle.send(SessionCommand::Cancel);
        assert_eq!(h.failed().0, DbError::Cancelled);
        assert_eq!(h.outcome(), Err(DbError::Cancelled));
    }

    #[test]
    fn close_while_asking_answers_no() {
        let h = spawn_fake();
        h.execute("ask twice");
        h.asked("a");
        h.handle.send(SessionCommand::Close);
        assert_eq!(h.outcome(), Err(DbError::Cancelled));
        assert!(matches!(
            h.events.recv_timeout(TIMEOUT),
            Err(RecvTimeoutError::Disconnected)
        ));
        // The same once every handle is gone.
        let mut h = spawn_fake();
        h.execute("ask twice");
        h.asked("a");
        let (tx, _) = tmpsc::unbounded_channel();
        h.handle = SessionHandle { id: 1, tx };
        assert_eq!(h.outcome(), Err(DbError::Cancelled));
        assert!(h.outcome_channel_closed());
    }

    #[test]
    fn a_stray_answer_is_ignored() {
        // Before the statement starts, and between runs.
        let stray = SessionCommand::ConfirmOpAnswer {
            run_id: 1,
            question: 1,
            allow: true,
        };
        let h = spawn_fake_with(vec![
            stray.clone(),
            SessionCommand::Execute {
                run_id: 1,
                statements: vec!["quick".into()],
            },
            stray,
        ]);
        assert!(matches!(h.next(), SessionEvent::Started { .. }));
        assert!(matches!(h.next(), SessionEvent::Done { .. }));
        // While a statement runs that asked nothing.
        h.execute("slow");
        h.answer(1, 1, true);
        h.assert_no_event();
        h.handle.send(SessionCommand::Cancel);
        assert_eq!(h.failed().0, DbError::Cancelled);
        // For another run, or another question.
        h.execute("ask");
        let question = h.asked("a");
        h.answer(2, question, true);
        h.answer(1, question + 1, true);
        h.answer(1, question - 1, true);
        h.assert_no_event();
        h.answer(1, question, false);
        assert_eq!(h.failed().0, DbError::OpDeclined { op: "a".into() });
        assert_eq!(h.outcome(), Ok(false));
        // The session is still there.
        h.execute("quick");
        assert!(matches!(h.next(), SessionEvent::Done { .. }));
    }

    /// An answer never waits for a question to come.
    #[tokio::test]
    async fn an_answer_while_connecting_is_dropped() {
        let (tx, mut cmds) = tmpsc::unbounded_channel();
        tx.send(SessionCommand::ConfirmOpAnswer {
            run_id: 1,
            question: 1,
            allow: true,
        })
        .unwrap();
        tx.send(SessionCommand::Commit).unwrap();
        let mut early = VecDeque::new();
        let connect = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            Err::<(), _>(DbError::Timeout)
        };
        let res = connecting(connect, &mut cmds, &mut early).await;
        assert_eq!(res.err(), Some(DbError::Timeout));
        assert_eq!(early, [SessionCommand::Commit]);
    }

    #[test]
    fn two_questions_in_one_run() {
        let h = spawn_fake();
        h.execute("ask twice");
        let first = h.asked("a");
        h.answer(1, first, true);
        let second = h.asked("b");
        assert_ne!(first, second);
        // Another yes to the first one is not a yes to the second.
        h.answer(1, first, true);
        h.assert_no_event();
        h.answer(1, second, true);
        assert!(matches!(h.next(), SessionEvent::Done { .. }));
        assert_eq!((h.outcome(), h.outcome()), (Ok(true), Ok(true)));
        // Nor is it when both came before the second question.
        h.execute("ask twice");
        let first = h.asked("a");
        h.answer(1, first, true);
        h.answer(1, first, true);
        let second = h.asked("b");
        h.assert_no_event();
        h.answer(1, second, false);
        assert_eq!(h.failed().0, DbError::OpDeclined { op: "b".into() });
    }

    #[test]
    fn the_clock_leaves_out_every_wait_once() {
        let ago = |ms| {
            Instant::now()
                .checked_sub(Duration::from_millis(ms))
                .unwrap()
        };
        let mut clock = Clock {
            started: ago(10_000),
            waited: Duration::from_millis(1_000),
            waiting: Some(ago(4_000)),
        };
        let about = |clock: &Clock, ms: u64| {
            let elapsed = clock.elapsed();
            assert!(
                (Duration::from_millis(ms)..Duration::from_millis(ms + 900)).contains(&elapsed),
                "{elapsed:?}"
            );
        };
        about(&clock, 5_000);
        // Still the same wait.
        clock.set_waiting(true);
        about(&clock, 5_000);
        clock.set_waiting(false);
        clock.set_waiting(false);
        about(&clock, 5_000);
    }

    /// Whoever acts on a failure (the agent answers the model at once) must
    /// already know the transaction state the failure left: the `TxState`
    /// comes before the `Failed`.
    #[test]
    fn failed_statement_reports_its_tx_state_before_the_failure() {
        let h = spawn_fake();
        h.handle.send(SessionCommand::Execute {
            run_id: 1,
            statements: vec!["abort".into()],
        });
        assert!(matches!(h.next(), SessionEvent::Started { index: 0, .. }));
        h.entered.recv_timeout(TIMEOUT).expect("execute entered");
        assert!(
            matches!(
                h.next(),
                SessionEvent::TxState {
                    state: TxState::Failed,
                    ..
                }
            ),
            "the state first"
        );
        assert!(matches!(
            h.next(),
            SessionEvent::Failed {
                index: 0,
                error: DbError::Query { .. },
                ..
            }
        ));
        h.assert_quiet();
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

    /// Runs `"select after writes"` followed by `rest`, up to its first page.
    fn first_page_after_writes(h: &Harness, rest: &[&str]) {
        let statements = std::iter::once("select after writes").chain(rest.iter().copied());
        h.handle.send(SessionCommand::Execute {
            run_id: 1,
            statements: statements.map(str::to_owned).collect(),
        });
        assert!(matches!(h.next(), SessionEvent::Started { index: 0, .. }));
        assert!(matches!(h.next(), SessionEvent::Columns { .. }));
        assert!(matches!(h.next(), SessionEvent::Rows { .. }));
        h.entered.recv_timeout(TIMEOUT).expect("execute entered");
    }

    #[test]
    fn a_cancel_after_writes_keeps_its_counts() {
        let h = spawn_fake_writes_done(true);
        first_page_after_writes(&h, &[]);
        h.handle.send(SessionCommand::Cancel);
        match h.next() {
            SessionEvent::Failed {
                index: 0, error, ..
            } => assert_eq!(error, after_writes()),
            other => panic!("{other:?}"),
        }
        h.assert_quiet();
    }

    /// The rest of the page was not wanted, by nobody's cancel: the statement
    /// is done, and what it wrote is its summary.
    #[test]
    fn a_cut_page_of_a_writing_statement_is_done() {
        let done = |h: &Harness| match h.next() {
            SessionEvent::Done {
                index: 0,
                summary,
                rows_fetched,
                ..
            } => {
                assert_eq!(
                    summary,
                    ExecSummary {
                        kind: StatementKind::Insert,
                        rows_affected: Some(3),
                        extra_results: 0,
                    }
                );
                assert_eq!(rows_fetched, PAGE_SIZE as u64);
            }
            other => panic!("{other:?}"),
        };
        let h = spawn_fake_writes_done(true);
        first_page_after_writes(&h, &["quick"]);
        done(&h);
        assert!(matches!(h.next(), SessionEvent::Started { index: 1, .. }));
        assert!(matches!(h.next(), SessionEvent::Done { index: 1, .. }));
        // The same when a transaction command releases the page.
        let h = spawn_fake_writes_done(true);
        first_page_after_writes(&h, &[]);
        h.handle.send(SessionCommand::Commit);
        done(&h);
        assert!(matches!(h.next(), SessionEvent::TxDone { .. }));
    }

    /// Metadata sessions cannot write to MongoDB; the SQL ones open as the
    /// other sessions do.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_mongo_metadata_session_is_read_only() {
        use crate::db::mongo::barrier::Policy;
        use crate::db::testing::{fake_mongo_config, register_fake_docs, FakeDocs};
        let host = "fake://worker-metadata";
        register_fake_docs(FakeDocs::new(host));
        let env = crate::ssh::SshEnv::isolated(std::path::Path::new("/nonexistent/dbtui-tests"));
        let store = Arc::new(crate::secrets::MemorySecretStore::new());
        let secrets = crate::secrets::Secrets::new(store);
        let ctx = ConnectContext::headless(secrets, crate::ssh::Tunnels::new(env));
        let spec = SessionSpec::metadata(fake_mongo_config(host), None, ctx, TIMEOUT);
        let mut sql = spec.config.clone();
        sql.kind = crate::db::types::DriverKind::Postgres;
        let sql = SessionSpec::metadata(sql, None, spec.ctx.clone(), TIMEOUT);
        assert!(!sql.read_only && !spec.agent);
        let mut s = open_session(&spec.config, None, &spec.ctx, TIMEOUT, spec.read_only)
            .await
            .unwrap();
        let (tx, _rx) = tmpsc::channel(8);
        let res = s.execute("db.c.insertOne({})", tx).await;
        assert!(
            matches!(
                res,
                Err(DbError::OpRefused {
                    policy: Policy::ReadOnly,
                    ..
                })
            ),
            "{res:?}"
        );
    }

    /// A new run discards the page of a MongoDB statement, whose kind is
    /// only known when it ends, but not its outcome.
    #[test]
    fn a_replaced_mongo_page_reports_its_outcome() {
        let h = spawn_fake_in(Language::MongoShell, true);
        first_page_after_writes(&h, &[]);
        h.handle.send(SessionCommand::Execute {
            run_id: 2,
            statements: vec!["quick".into()],
        });
        match h.next() {
            SessionEvent::Failed {
                run_id: 1, error, ..
            } => assert_eq!(error, after_writes()),
            other => panic!("{other:?}"),
        }
        assert!(matches!(h.next(), SessionEvent::Started { run_id: 2, .. }));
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

    fn column(name: &str) -> Column {
        Column {
            name: name.into(),
            type_name: "text".into(),
        }
    }

    /// The fake driver's late columns reach the UI at once, between the
    /// rows sent before and after them.
    #[test]
    fn more_columns_are_forwarded_in_order() {
        use crate::config::connections::{ConnectionParams, PasswordMode, TlsMode, TxDefault};
        use crate::db::testing::{register_fake, FakeBehaviour, FakeExec};
        use crate::db::types::DriverKind;

        let host = "fake://worker-more-columns";
        register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new(host).respond(
                "find",
                FakeExec::RowsThenColumns {
                    columns: vec!["a".into()],
                    rows: vec![vec![Value::Int(1)]],
                    more: vec!["b".into()],
                    later: vec![vec![Value::Int(2), Value::Text("x".into())]],
                },
            ),
        );
        let cfg = ConnectionConfig {
            id: "f".into(),
            name: "f".into(),
            group: None,
            kind: DriverKind::Postgres,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: host.into(),
                port: 5432,
                user: "u".into(),
                database: Some("app".into()),
                password: PasswordMode::None,
                tls: TlsMode::default(),
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        };
        let secrets =
            crate::secrets::Secrets::new(Arc::new(crate::secrets::MemorySecretStore::new()));
        let env = crate::ssh::SshEnv::isolated(std::path::Path::new("/nonexistent/dbtui-tests"));
        let ctx = ConnectContext::headless(secrets, crate::ssh::Tunnels::new(env));
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (etx, events) = mpsc::channel();
        let open = move || -> OpenFuture {
            Box::pin(async move { open_session(&cfg, None, &ctx, TIMEOUT, false).await })
        };
        let handle = spawn_session_with(rt.handle(), 1, open, AUTO, etx);
        handle.send(SessionCommand::Execute {
            run_id: 1,
            statements: vec!["find".into()],
        });
        let mut got = Vec::new();
        loop {
            let ev = events.recv_timeout(TIMEOUT).expect("event").1;
            match ev {
                SessionEvent::Connected { .. }
                | SessionEvent::TxState { .. }
                | SessionEvent::Started { .. } => {}
                SessionEvent::Done { rows_fetched, .. } => {
                    assert_eq!(rows_fetched, 2);
                    break;
                }
                ev => got.push(ev),
            }
        }
        assert_eq!(
            got,
            [
                SessionEvent::Columns {
                    run_id: 1,
                    columns: vec![column("a")],
                },
                SessionEvent::Rows {
                    run_id: 1,
                    rows: vec![vec![Value::Int(1)]],
                    complete: false,
                },
                SessionEvent::MoreColumns {
                    run_id: 1,
                    columns: vec![column("b")],
                },
                SessionEvent::Rows {
                    run_id: 1,
                    rows: vec![vec![Value::Int(2), Value::Text("x".into())]],
                    complete: true,
                },
            ]
        );
    }

    /// What a statement prints reaches the UI at once, in order, before
    /// its columns, with the text intact.
    #[test]
    fn log_is_forwarded_before_columns() {
        use crate::config::connections::{ConnectionParams, PasswordMode, TlsMode, TxDefault};
        use crate::db::testing::{register_fake, FakeBehaviour, FakeExec};
        use crate::db::types::DriverKind;

        let host = "fake://worker-log";
        register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new(host).respond(
                "find",
                FakeExec::LogThen {
                    lines: vec!["a\nb".into(), "  ".into()],
                    then: Box::new(FakeExec::Rows {
                        columns: vec!["x".into()],
                        rows: vec![vec![Value::Int(1)]],
                    }),
                },
            ),
        );
        let cfg = ConnectionConfig {
            id: "f".into(),
            name: "f".into(),
            group: None,
            kind: DriverKind::Postgres,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: host.into(),
                port: 5432,
                user: "u".into(),
                database: Some("app".into()),
                password: PasswordMode::None,
                tls: TlsMode::default(),
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        };
        let secrets =
            crate::secrets::Secrets::new(Arc::new(crate::secrets::MemorySecretStore::new()));
        let env = crate::ssh::SshEnv::isolated(std::path::Path::new("/nonexistent/dbtui-tests"));
        let ctx = ConnectContext::headless(secrets, crate::ssh::Tunnels::new(env));
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (etx, events) = mpsc::channel();
        let open = move || -> OpenFuture {
            Box::pin(async move { open_session(&cfg, None, &ctx, TIMEOUT, false).await })
        };
        let handle = spawn_session_with(rt.handle(), 1, open, AUTO, etx);
        handle.send(SessionCommand::Execute {
            run_id: 1,
            statements: vec!["find".into()],
        });
        let mut got = Vec::new();
        loop {
            let ev = events.recv_timeout(TIMEOUT).expect("event").1;
            match ev {
                SessionEvent::Connected { .. }
                | SessionEvent::TxState { .. }
                | SessionEvent::Started { .. } => {}
                SessionEvent::Done { rows_fetched, .. } => {
                    assert_eq!(rows_fetched, 1);
                    break;
                }
                ev => got.push(ev),
            }
        }
        assert_eq!(
            got,
            [
                SessionEvent::Log {
                    run_id: 1,
                    text: "a\nb".into(),
                },
                SessionEvent::Log {
                    run_id: 1,
                    text: "  ".into(),
                },
                SessionEvent::Columns {
                    run_id: 1,
                    columns: vec![column("x")],
                },
                SessionEvent::Rows {
                    run_id: 1,
                    rows: vec![vec![Value::Int(1)]],
                    complete: true,
                },
            ]
        );
    }

    /// Late columns go out at once even when rows sent before them still
    /// wait for their page: those rows get `Missing` for the new columns.
    #[test]
    fn more_columns_pad_rows_still_waiting_for_their_page() {
        let h = spawn_fake();
        h.handle.send(SessionCommand::Execute {
            run_id: 1,
            statements: vec!["select late column".into()],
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
        assert_eq!(
            h.next(),
            SessionEvent::MoreColumns {
                run_id: 1,
                columns: vec![Column {
                    name: "y".into(),
                    type_name: String::new(),
                }],
            }
        );
        h.handle.send(SessionCommand::FetchMore);
        assert_eq!(
            h.next(),
            SessionEvent::Rows {
                run_id: 1,
                rows: vec![vec![Value::Int(PAGE_SIZE as i64), Value::Missing]],
                complete: true,
            }
        );
        assert!(matches!(
            h.next(),
            SessionEvent::Done {
                rows_fetched,
                ..
            } if rows_fetched == PAGE_SIZE as u64 + 1
        ));
    }
}
