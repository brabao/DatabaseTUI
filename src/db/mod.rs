//! Database abstraction: neutral types, the [`Driver`]/[`Session`] traits and drivers.

pub mod caps;
pub mod journal;
pub mod mongo;
pub mod mysql;
pub mod net;
pub mod postgres;
pub mod sqlite;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod testing;
pub mod tx;
pub mod types;
pub mod worker;

pub use caps::Caps;

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::future::BoxFuture;

use crate::config::connections::{ConnectionConfig, ConnectionParams, PasswordMode};
use crate::config::settings::MongoSettings;
use crate::lang::Language;
use crate::plan::RawPlan;
use crate::secrets::{Secret, Secrets};
use crate::ssh::prompt::DenyPrompter;
use crate::ssh::tunnel::LeaseRequest;
use crate::ssh::{ConnectStage, Prompter, SshError, TunnelLease, Tunnels};
use journal::WriteJournal;
use types::{
    DriverKind, ExecSummary, ForeignKey, RowSink, SchemaInfo, ServerVersion, StatementKind,
    SyncedState, TableColumns, TableDetail, TableInfo, TxMode, TxState, WriteCounts,
};

/// Errors produced by drivers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DbError {
    /// The connection could not be established.
    #[error("connection failed: {0}")]
    Connect(String),
    /// The connection needs a password and none is known (ask the user).
    #[error("password required")]
    PasswordRequired,
    /// The server rejected the credentials; holds the server's message.
    #[error("authentication failed: {0}")]
    AuthFailed(String),
    /// Connecting took longer than the connect timeout.
    #[error("timed out while connecting")]
    Timeout,
    /// The connection dropped (I/O error, server restart, idle timeout);
    /// the session is unusable.
    #[error("connection lost: {0}")]
    ConnectionLost(String),
    /// A statement failed; `message` comes from the database.
    #[error("{message}")]
    Query {
        /// Database error message.
        message: String,
        /// Byte offset of the error in the statement, if known.
        position: Option<usize>,
    },
    /// The statement was cancelled by the user.
    #[error("cancelled")]
    Cancelled,
    /// The statement was cancelled by the user after it had written to the
    /// server, without a transaction to undo it (MongoDB): what the finished
    /// operations wrote stays.
    #[error("cancelled after {done} write operations")]
    CancelledAfterWrites {
        /// The write operations known to have run.
        done: u64,
        /// One more had been sent and not answered: it may have been applied.
        in_flight: bool,
        /// The strongest kind among the operations sent.
        kind: StatementKind,
        /// The documents written, when they are known.
        affected: Option<u64>,
    },
    /// The operation is not supported by this driver.
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    /// A cancellation request could not be made; holds why.
    #[error("cancel request failed: {0}")]
    CancelFailed(String),
    /// A cancellation request did not complete in time, so the worker
    /// closed the connection.
    #[error("cancel request timed out; connection closed")]
    CancelTimeout,
    /// The session refused to run the statement (it would fail in the
    /// current transaction state); holds the reason.
    #[error("refused: {0:?}")]
    Refused(crate::i18n::Msg),
    /// The server no longer has the open transaction, which it ends by
    /// itself some time after it opens (MongoDB); holds its message. Only
    /// what looks after the transaction gets it ([`Session::check_tx`]): a
    /// statement or a commit fails with [`DbError::Query`].
    #[error("the server ended the transaction: {0}")]
    TxExpired(String),
    /// The SSH tunnel could not be set up (boxed: it would make every
    /// `DbError` several times larger).
    #[error("ssh: {0}")]
    Ssh(Box<SshError>),
    /// The Docker container of a Docker-linked connection cannot be
    /// reached (not found, stopped, port not published).
    #[error("docker: {0:?}")]
    Docker(crate::docker::LinkError),
    /// The barrier refused a MongoDB operation the session's policy does not
    /// let through, before it reached the server.
    #[error("refused: {op}")]
    OpRefused {
        /// The operation, e.g. `db.c.insertOne`.
        op: String,
        /// What the operation does.
        class: mongo::barrier::OpClass,
        /// The policy of the session that refused it.
        policy: mongo::barrier::Policy,
    },
    /// A MongoDB operation that needs a person's confirmation did not get
    /// it, so it never reached the server.
    #[error("declined: {op}")]
    OpDeclined {
        /// The operation, e.g. `db.c.drop`.
        op: String,
    },
}

impl DbError {
    /// Whether the statement ended because the user cancelled it, having
    /// written something or not.
    pub fn is_cancelled(&self) -> bool {
        matches!(
            self,
            DbError::Cancelled | DbError::CancelledAfterWrites { .. }
        )
    }

    /// Localized, user-facing text of the error (its `Display` is English
    /// only and meant for logs).
    pub fn localized(&self) -> String {
        use crate::i18n::{tr, trf, Msg};
        match self {
            DbError::Query { message, .. } => message.clone(),
            DbError::Cancelled => tr(Msg::RunCancelled).to_string(),
            DbError::CancelledAfterWrites {
                done, in_flight, ..
            } => {
                let msg = if *in_flight {
                    Msg::MongoCancelledInFlight
                } else {
                    Msg::MongoCancelledAfterWrites
                };
                trf(msg, &[("n", done)])
            }
            DbError::Connect(m) => trf(Msg::ConnectFailed, &[("msg", m)]),
            DbError::PasswordRequired => tr(Msg::PasswordRequired).to_string(),
            DbError::AuthFailed(m) => trf(Msg::AuthFailed, &[("msg", m)]),
            DbError::Timeout => tr(Msg::ConnectTimeout).to_string(),
            DbError::ConnectionLost(m) => trf(Msg::ConnectionLost, &[("msg", m)]),
            DbError::Unsupported(m) => trf(Msg::Unsupported, &[("msg", m)]),
            DbError::Refused(m) => tr(*m).to_string(),
            DbError::TxExpired(_) => tr(Msg::MongoTxExpired).to_string(),
            DbError::CancelFailed(m) => trf(Msg::CancelFailed, &[("msg", m)]),
            DbError::CancelTimeout => tr(Msg::CancelTimeout).to_string(),
            DbError::Ssh(e) => e.localized(),
            DbError::OpRefused { op, class, policy } => {
                mongo::barrier::refusal_text(op, *class, *policy)
            }
            DbError::OpDeclined { op } => trf(Msg::MongoOpDeclined, &[("op", op)]),
            DbError::Docker(e) => match e {
                crate::docker::LinkError::NotFound(name) => {
                    trf(Msg::DockerNotFound, &[("name", name)])
                }
                crate::docker::LinkError::NotRunning(name) => {
                    trf(Msg::DockerNotRunning, &[("name", name)])
                }
                crate::docker::LinkError::NotPublished(name, port) => {
                    trf(Msg::DockerNotPublished, &[("name", name), ("port", port)])
                }
            },
        }
    }
}

/// The function behind a [`CancelHandle`].
type CancelFn = dyn Fn() -> BoxFuture<'static, Result<(), DbError>> + Send + Sync;

/// Thread-safe handle that cancels the statement a session is running.
#[derive(Clone)]
pub struct CancelHandle(Arc<CancelFn>);

impl CancelHandle {
    /// Wraps a cancel function. Calling it starts the cancellation (work
    /// that can be done at once, such as `sqlite3_interrupt`, happens in
    /// the call); the future it returns completes it (e.g. a request on a
    /// side connection).
    pub fn new(
        f: impl Fn() -> BoxFuture<'static, Result<(), DbError>> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(f))
    }

    /// A handle that does nothing.
    pub fn noop() -> Self {
        Self::new(|| Box::pin(std::future::ready(Ok(()))))
    }

    /// Requests cancellation of the running statement and waits until the
    /// request was delivered; safe from any task.
    pub async fn cancel(&self) -> Result<(), DbError> {
        self.start().await
    }

    /// Starts a cancellation now and returns the future that completes it,
    /// which owns everything it needs (so it can be spawned).
    pub fn start(&self) -> BoxFuture<'static, Result<(), DbError>> {
        (self.0)()
    }
}

impl std::fmt::Debug for CancelHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CancelHandle")
    }
}

/// Everything a driver needs to open a connection.
#[derive(Debug)]
pub struct ConnectTarget {
    /// The saved connection.
    pub config: ConnectionConfig,
    /// The database to open; `None` uses the connection's default.
    pub database: Option<String>,
    /// The password, already resolved (see [`open_session`]).
    pub password: Option<Secret>,
    /// How long connecting may take. [`open_session`] enforces it; drivers
    /// may also hand it to the client library.
    pub timeout: Duration,
    /// The SSH tunnel to connect through, when the connection has one:
    /// drivers connect to its socket ([`TunnelLease::endpoint`]) and keep
    /// using the database's host as the TLS name. Holding it keeps the
    /// tunnel open, so side connections carry a copy.
    pub via: Option<TunnelLease>,
    /// Whether the session may only read: the database itself refuses
    /// every write (see [`Session::execute`]). The AI agent's sessions in
    /// its read-only mode (design §5.2). Implies [`ConnectTarget::agent`].
    pub read_only: bool,
    /// Whether the session is the AI agent's (in either mode): the network
    /// drivers pin how the server reads statements at connect (MySQL's
    /// `sql_mode` without `ANSI_QUOTES` and `NO_BACKSLASH_ESCAPES`,
    /// PostgreSQL's `standard_conforming_strings` on), so they split as the
    /// lexer splits them, and run one statement at a time, which the
    /// server also checks by preparing it first (a prepared statement
    /// holds exactly one).
    pub agent: bool,
    /// Whether a person is there to answer the session's questions (see
    /// [`ConnectContext::attended`]).
    pub attended: bool,
    /// The `[mongodb]` settings (the MongoDB driver's engine limits).
    pub mongo: MongoSettings,
}

impl ConnectTarget {
    /// A copy for a session's side connections. [`Secret`] is not `Clone`
    /// (so a password is never copied by accident); this copies it on
    /// purpose.
    pub fn duplicate(&self) -> ConnectTarget {
        ConnectTarget {
            config: self.config.clone(),
            database: self.database.clone(),
            password: self
                .password
                .as_ref()
                .map(|s| Secret::new(s.expose().to_owned())),
            timeout: self.timeout,
            via: self.via.clone(),
            read_only: self.read_only,
            agent: self.agent,
            attended: self.attended,
            mongo: self.mongo,
        }
    }
}

/// Whether a session that only serves reads (metadata, an export) opens as
/// [`ConnectTarget::read_only`] on a `kind` connection: on MongoDB, where a
/// script may do anything and the session is what refuses a write. The SQL
/// ones send only the app's own lookups or a query, and `read_only` would
/// make them the AI agent's.
pub fn side_session_reads_only(kind: DriverKind) -> bool {
    Language::for_kind(kind) == Language::MongoShell
}

/// Told each stage of opening a connection (for the tab's status).
pub type ProgressFn = Arc<dyn Fn(ConnectStage) + Send + Sync>;

/// What opening a connection needs besides the connection itself: where
/// passwords come from, the app's tunnels, who answers SSH questions and
/// who hears the progress. Clones share all of it.
#[derive(Clone)]
pub struct ConnectContext {
    /// Database and SSH passwords (memory, then the OS keyring).
    pub secrets: Secrets,
    /// The tunnels connections with an `ssh` block go through.
    pub tunnels: Tunnels,
    /// Answers the questions of SSH logins. A tunnel being set up for
    /// several callers asks through the prompter of the first one, so the
    /// app passes its one prompter everywhere.
    pub prompter: Arc<dyn Prompter>,
    /// Told [`ConnectStage::Ssh`] before each hop's login and
    /// [`ConnectStage::Database`] before the driver connects through the
    /// tunnel; a connection without a tunnel reports nothing.
    pub progress: Option<ProgressFn>,
    /// Whether the connection may ask anything. `false` (the app's
    /// background loads, design §6.2) uses only a tunnel that is already
    /// open ([`Tunnels::lease_existing`]): it never starts one, so it never
    /// asks an SSH question.
    pub interactive: bool,
    /// Whether a person is there to answer questions about what the session
    /// runs: `true` only for the sessions of the app's editor tabs. A
    /// session asks or lets destructive operations through only when this is
    /// set; in doubt it is `false`.
    pub attended: bool,
    /// The `[mongodb]` settings, handed to MongoDB sessions through
    /// [`ConnectTarget::mongo`]; headless callers use the defaults.
    pub mongo: MongoSettings,
}

impl ConnectContext {
    /// A context for callers without a UI: every SSH question is declined
    /// ([`DenyPrompter`]; an unknown host key is still recorded where
    /// `StrictHostKeyChecking` is `accept-new`), and no progress.
    pub fn headless(secrets: Secrets, tunnels: Tunnels) -> ConnectContext {
        ConnectContext {
            secrets,
            tunnels,
            prompter: Arc::new(DenyPrompter),
            progress: None,
            interactive: true,
            attended: false,
            mongo: MongoSettings::default(),
        }
    }
}

impl std::fmt::Debug for ConnectContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectContext")
            .field("tunnels", &self.tunnels)
            .field("progress", &self.progress.is_some())
            .field("interactive", &self.interactive)
            .field("attended", &self.attended)
            .finish_non_exhaustive()
    }
}

/// How the worker frees a session that still has a result pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    /// Cancel the statement on the server, then read what is left.
    CancelThenDrain,
    /// Read what is left without cancelling (cancelling would abort the
    /// open transaction, as on PostgreSQL and MongoDB).
    DrainOnly,
}

/// Says how to free a session while a statement runs in it.
#[derive(Clone)]
pub struct ReleaseHandle(Arc<dyn Fn() -> Release + Send + Sync>);

impl ReleaseHandle {
    /// Answers what `f` does when asked.
    pub fn new(f: impl Fn() -> Release + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    /// How to free the session now.
    pub fn now(&self) -> Release {
        (self.0)()
    }
}

/// What committed the open transaction of a running statement by itself
/// ([`Session::saved_by`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxSaved {
    /// The operation, e.g. `db.c.createIndex`.
    pub op: String,
    /// The transaction there is now: the statement may have opened another.
    pub state: TxState,
}

/// Says what a statement saved, while it runs and once it ended.
#[derive(Clone)]
pub struct SavedHandle(Arc<dyn Fn() -> Option<TxSaved> + Send + Sync>);

impl SavedHandle {
    /// Answers what `f` does when asked.
    pub fn new(f: impl Fn() -> Option<TxSaved> + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    /// What was saved since the last time somebody asked, if anything.
    pub fn take(&self) -> Option<TxSaved> {
        (self.0)()
    }
}

/// A database engine driver; creates sessions.
#[async_trait]
pub trait Driver: Send + Sync {
    /// The engine this driver talks to.
    fn kind(&self) -> DriverKind;
    /// Opens a new physical connection. Callers go through
    /// [`open_session`], which resolves the password and applies the
    /// timeout.
    async fn connect(&self, target: &ConnectTarget) -> Result<Box<dyn Session>, DbError>;
}

/// One physical connection to a database.
#[async_trait]
pub trait Session: Send {
    /// Runs exactly ONE statement (the worker splits scripts); passing several
    /// is unsupported and its results are unspecified. Streams columns then row batches (up to 100 rows each)
    /// into `sink`. Awaiting `sink.send` provides backpressure. `rows_affected`
    /// is `None` for queries and `Some` only for data-modifying statements.
    ///
    /// In [`TxMode::Manual`], with no transaction open, a statement that is
    /// not transaction control runs inside a transaction: PostgreSQL and
    /// SQLite sessions send `BEGIN` before it themselves, and MySQL and
    /// MariaDB sessions run with `autocommit = 0` (set by
    /// [`Session::set_tx_mode`]), where the server opens one.
    ///
    /// When the receiver of `sink` is dropped (the worker releasing a
    /// pending result), the session stops sending but keeps reading and
    /// discarding the rest of the result before it returns: it never
    /// cancels on its own (with [`Release::DrainOnly`] that would abort the
    /// open transaction; cancelling is the worker's decision, through the
    /// [`CancelHandle`]) and never leaves unread results for the next call.
    /// A MongoDB session sends [`SinkMsg::Log`](types::SinkMsg::Log) before `Columns` (one line
    /// more may end a statement that fails after it wrote, and the notes of a `SELECT` that
    /// found nothing come after its rows) and
    /// [`SinkMsg::Confirm`](types::SinkMsg::Confirm) when the statement waits for a person's
    /// yes, which only happens before its first `Columns`: whoever reads the sink may stop at
    /// a page of rows and miss no question. When the receiver is dropped it stops reading and
    /// drops its cursor instead of draining it: the protocol keeps no state to drain (plan 2a,
    /// decision 16).
    ///
    /// # Read-only sessions
    ///
    /// On a session opened with [`ConnectTarget::read_only`], **no write to
    /// a table or a schema survives `execute`**, whatever `sql` is; the
    /// database itself refuses it (design §5.2):
    /// - SQLite opens the file read-only (`SQLITE_OPEN_READONLY`, which no
    ///   SQL can undo, unlike `PRAGMA query_only`, and which databases
    ///   attached later inherit); a transaction the SQL opens is rolled
    ///   back before this returns, and `VACUUM` (whose `INTO` writes a new
    ///   file even so) is refused ([`DbError::Unsupported`]).
    /// - PostgreSQL runs `sql` between `BEGIN READ ONLY` and a `ROLLBACK`
    ///   that always runs (success, error, cancellation), with cancels kept
    ///   off both, as the wrapper of [`Session::explain`] does.
    /// - MySQL and MariaDB do the same with `START TRANSACTION READ ONLY`
    ///   ... `ROLLBACK`, and run only queries (`SELECT`, `WITH`, `VALUES`,
    ///   `TABLE`, `SHOW`, `DESCRIBE`/`DESC`, `EXPLAIN`) and `USE`; anything
    ///   else is refused ([`DbError::Unsupported`]), since many statements
    ///   end that transaction before they write (an implicit commit such as
    ///   DDL, `CALL`, `SET autocommit = 1`, the `EXECUTE` of a prepared
    ///   one).
    ///
    /// Text holding several statements is refused
    /// ([`DbError::Unsupported`]). The wrapper's statements bypass the
    /// transaction tracking: [`Session::tx_state`] is always
    /// [`TxState::Idle`], [`Session::set_tx_mode`] refuses
    /// [`TxMode::Manual`] ([`DbError::Unsupported`]), and
    /// [`Session::commit`] and [`Session::rollback`] do nothing. As for an
    /// EXPLAIN, a cancel requested through a handle made before this call
    /// counts for it, so make one handle per statement (the worker does).
    ///
    /// Not covered (a database user that may only `SELECT` is the full
    /// guarantee): what writes outside the transaction, such as
    /// administrative functions (`pg_terminate_backend`), extensions that
    /// open their own connection (`dblink`), or writing a file on the
    /// server (`COPY ... TO` a file, `SELECT ... INTO OUTFILE`, for a user
    /// allowed to).
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError>;
    /// The plan of `sql` (exactly ONE statement) in the richest form the
    /// database has (design §6.3), as the server sent it. The driver picks
    /// the form from the server version and puts what it could not do in
    /// [`RawPlan::notes`] (an ANALYZE the database cannot run is answered
    /// with the estimate and [`PlanNote::NoAnalyze`]).
    ///
    /// The EXPLAIN runs in a transaction opened for it, or under the
    /// `dbtui_explain` savepoint when one is open, and that is always undone
    /// before this returns, on every exit (success, server error,
    /// cancellation): with `analyze`, which executes `sql`, no write
    /// survives, and neither does one a server makes while only planning it
    /// (MariaDB evaluates constant functions then). Those internal
    /// statements bypass the transaction tracking, so [`Session::tx_state`]
    /// afterwards is the state before. An error inside an open transaction
    /// leaves it open and usable; PostgreSQL refuses to explain in a failed
    /// one, as it refuses any statement. If the undo fails, its error is
    /// returned and the tracked state says what the transaction may still
    /// hold; if the connection drops, the server undoes it. SQLite runs
    /// nothing (`EXPLAIN QUERY PLAN`), so it has nothing to undo.
    ///
    /// Cancelled like [`Session::execute`], through
    /// [`Session::cancel_handle`]: the undo runs before
    /// [`DbError::Cancelled`] is returned, also when the server ended the
    /// statement early without an error (MySQL returns the partial plan of
    /// a killed `EXPLAIN ANALYZE`). An error position is a byte
    /// offset in `sql` (one inside the text the driver added is dropped).
    /// Text holding several statements is refused
    /// ([`DbError::Unsupported`]). Dropping the future midway leaves the
    /// wrapper open: a caller that does so must close the session.
    ///
    /// [`PlanNote::NoAnalyze`]: crate::plan::PlanNote::NoAnalyze
    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError>;
    /// A handle that can cancel a statement running on this session.
    fn cancel_handle(&self) -> CancelHandle;
    /// How often a cancellation must be repeated until the statement
    /// returns, for engines that lose a cancel sent before the statement
    /// starts (SQLite). `None`: one cancellation per request.
    fn cancel_retry(&self) -> Option<Duration> {
        None
    }
    /// True when a data-modifying statement has applied all its changes
    /// before its first result row, so interrupting while rows are delivered
    /// would only roll back a finished write.
    fn writes_done_before_rows(&self) -> bool {
        false
    }
    /// Server product and version.
    fn server_version(&self) -> &ServerVersion;
    /// Whether the engine has a database level above schemas.
    fn has_database_level(&self) -> bool;
    /// Transaction state after the last statement, commit or rollback.
    fn tx_state(&self) -> TxState;
    /// Whether this session has the manual mode, which on MongoDB depends on
    /// the server and on what the session may write: when it does not,
    /// [`Session::set_tx_mode`] refuses [`TxMode::Manual`] with the reason. The
    /// SQL engines all have it, and say so in a read-only session too, which
    /// takes no manual mode either.
    ///
    /// An error says that nobody knows, which is not a no: the session may
    /// be asked again.
    async fn manual_tx(&mut self) -> Result<bool, DbError> {
        Ok(true)
    }
    /// How long the server lets a transaction stay open before it ends it by
    /// itself; `None` when it does not (the SQL engines), or before
    /// [`Session::manual_tx`] said that the session has the manual mode.
    fn tx_limit(&self) -> Option<Duration> {
        None
    }
    /// When to call [`Session::check_tx`], if nothing else runs until then:
    /// from then on the server may have ended the open transaction by itself.
    /// `None` when there is nothing to check.
    fn tx_check_at(&self) -> Option<Instant> {
        None
    }
    /// Asks the server whether the open transaction is still there, for a
    /// short time: without an answer, everything stays as it was. It moves
    /// [`Session::tx_check_at`] on.
    ///
    /// An error is why the transaction is over: [`DbError::TxExpired`] when
    /// the server had ended it. The session has undone it then, and the next
    /// [`Session::commit`] fails with the reason, unless a statement runs
    /// before. If the undoing fails, [`Session::tx_state`] is still
    /// [`TxState::Failed`].
    async fn check_tx(&mut self) -> Result<(), DbError> {
        Ok(())
    }
    /// Switches between autocommit and manual transactions.
    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError>;
    /// Commits the open transaction (a no-op without one).
    async fn commit(&mut self) -> Result<(), DbError>;
    /// Rolls back the open transaction (a no-op without one).
    async fn rollback(&mut self) -> Result<(), DbError>;
    /// Makes `db` the current database of this session (MySQL `USE`).
    async fn use_database(&mut self, db: &str) -> Result<(), DbError> {
        let _ = db;
        Err(DbError::Unsupported("switching databases in a session"))
    }
    /// The database this session is in, for engines with databases.
    fn current_database(&self) -> Option<&str> {
        None
    }
    /// Forgets what earlier statements left behind (variables, `use`), so the next statement
    /// starts as on a new session. Only sessions with a script context (MongoDB) do anything.
    fn reset_context(&mut self) {}
    /// What the statements run since [`Session::reset_context`] (or since the session was
    /// opened) wrote, whatever they ended with. Only sessions that count their operations
    /// (MongoDB) say anything.
    fn write_counts(&self) -> WriteCounts {
        WriteCounts::default()
    }
    /// Whether the last executed statement may have changed session state
    /// the session cannot track by itself; the caller then calls
    /// [`Session::sync_state`]. It stays true while the session does not
    /// know its current database, because that call failed.
    fn sync_after(&self) -> bool {
        false
    }
    /// Asks the server for the session state (transaction, autocommit,
    /// current database) and adopts it.
    async fn sync_state(&mut self) -> Result<SyncedState, DbError> {
        Ok(SyncedState::default())
    }
    /// How to free this session while the result of `sql` is pending. It is
    /// asked right before `sql` runs, so the answer must describe
    /// the state `sql` will run in (including a transaction the session
    /// itself opens for it in manual mode) and may depend on what `sql` is.
    fn release_policy(&self, sql: &str) -> Release {
        let _ = sql;
        Release::CancelThenDrain
    }
    /// [`Session::release_policy`] for the worker to ask when it frees the
    /// session, not before `sql` runs. By default the answer is the one of
    /// before; a session whose statement may open a transaction that nobody
    /// could tell from its text (a MongoDB script) answers with the state of
    /// that moment. The worker only asks once rows of `sql` came.
    fn release_handle(&self, sql: &str) -> ReleaseHandle {
        let policy = self.release_policy(sql);
        ReleaseHandle::new(move || policy)
    }
    /// The log that the next statement ([`Session::execute`]) will write
    /// ([`WriteJournal`]); `None` when nobody has to be told what became of
    /// each write.
    fn write_journal(&mut self) -> Option<WriteJournal> {
        None
    }
    /// Says which operation of the statement that runs next committed by
    /// itself what the open transaction held, e.g. `db.c.createIndex`
    /// (MongoDB runs no DDL in a transaction): the last one if they were many.
    /// Nothing where a person always was asked before (the AI agent's session)
    /// or the server says nothing of it (the SQL engines).
    fn saved_by(&self) -> SavedHandle {
        SavedHandle::new(|| None)
    }
    /// Lists databases.
    ///
    /// This and the other metadata lookups below leave the transaction
    /// state as it was: inside an open transaction, a lookup that fails
    /// must not abort it.
    async fn list_databases(&mut self) -> Result<Vec<String>, DbError>;
    /// Lists schemas.
    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError>;
    /// Lists tables and views of a schema.
    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError>;
    /// Describes a table: columns, indexes and foreign keys.
    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError>;
    /// Lists all foreign keys of a schema.
    async fn foreign_keys(&mut self, schema: &str) -> Result<Vec<ForeignKey>, DbError>;
    /// The schemas (databases, for MySQL) unqualified names resolve
    /// against, in order.
    async fn search_path(&mut self) -> Result<Vec<String>, DbError>;
    /// The columns of every table and view of a schema, ordered by table
    /// name, in one round trip. PostgreSQL leaves partitions out.
    async fn schema_columns(&mut self, schema: &str) -> Result<Vec<TableColumns>, DbError>;
}

/// Returns the driver for an engine. MySQL and MariaDB share one, which
/// follows the server it reaches whatever the connection is marked as.
pub fn driver_for(kind: DriverKind) -> Result<Box<dyn Driver>, DbError> {
    match kind {
        DriverKind::Sqlite => Ok(Box::new(sqlite::SqliteDriver)),
        DriverKind::Postgres => Ok(Box::new(postgres::PostgresDriver)),
        DriverKind::Mysql | DriverKind::Mariadb => Ok(Box::new(mysql::MySqlDriver::new(kind))),
        DriverKind::Mongodb => Ok(Box::new(mongo::MongoDriver::new())),
    }
}

/// The driver for a saved connection: [`driver_for`] its kind, unless a
/// test registered a fake server for its host (the `testing` feature).
pub fn driver_for_config(cfg: &ConnectionConfig) -> Result<Box<dyn Driver>, DbError> {
    #[cfg(any(test, feature = "testing"))]
    if let Some(fake) = testing::fake_driver(cfg) {
        return Ok(fake);
    }
    driver_for(cfg.kind)
}

/// Opens a session on `cfg` (in `database`, or the connection's default
/// when `None`), read-only when `read_only` (see [`ConnectTarget::read_only`]):
/// the single entry point for every connection the app makes.
///
/// 1. The password comes from `ctx.secrets`: memory then keyring in the
///    `keyring` mode, memory only in the `ask` mode
///    ([`DbError::PasswordRequired`] when there is none, or the keyring
///    fails); `none` and SQLite send no password.
/// 2. A connection with an `ssh` block takes a lease on its tunnel from
///    `ctx.tunnels` (live, being set up, or new), asking `ctx.prompter`
///    what the login needs; a failure is [`DbError::Ssh`]. A context that
///    is not `interactive` only takes a tunnel that is open now
///    ([`SshError::NotEstablished`] otherwise), so it asks nothing. The
///    time the user takes to answer never counts: each network step of the login
///    has its own limit (`ConnectTimeout`, else `timeout`).
/// 3. The driver connects (through the tunnel's socket), bounded by
///    `timeout` ([`DbError::Timeout`]). Through a tunnel, a connection
///    that cannot be opened because of the tunnel says why, and a session
///    that loses its connection when the tunnel goes down reports
///    [`DbError::ConnectionLost`] with the tunnel's reason.
pub async fn open_session(
    cfg: &ConnectionConfig,
    database: Option<&str>,
    ctx: &ConnectContext,
    timeout: Duration,
    read_only: bool,
) -> Result<Box<dyn Session>, DbError> {
    let driver = driver_for_config(cfg)?;
    let access = Access {
        read_only,
        agent: read_only,
    };
    connect_with(driver.as_ref(), cfg, database, ctx, timeout, access).await
}

/// [`open_session`] for the AI agent ([`ConnectTarget::agent`]), read-only
/// when `read_only`.
pub async fn open_agent_session(
    cfg: &ConnectionConfig,
    database: Option<&str>,
    ctx: &ConnectContext,
    timeout: Duration,
    read_only: bool,
) -> Result<Box<dyn Session>, DbError> {
    let driver = driver_for_config(cfg)?;
    let access = Access {
        read_only,
        agent: true,
    };
    connect_with(driver.as_ref(), cfg, database, ctx, timeout, access).await
}

/// What a session lets through: [`ConnectTarget::read_only`] and
/// [`ConnectTarget::agent`].
#[derive(Debug, Clone, Copy, Default)]
struct Access {
    read_only: bool,
    agent: bool,
}

/// [`open_session`] with a given driver.
async fn connect_with(
    driver: &dyn Driver,
    cfg: &ConnectionConfig,
    database: Option<&str>,
    ctx: &ConnectContext,
    timeout: Duration,
    access: Access,
) -> Result<Box<dyn Session>, DbError> {
    let (resolved, docker_note) = docker_target(&crate::docker::SystemRunner, cfg).await?;
    let cfg = &resolved;
    let password = password_for(cfg, &ctx.secrets).await?;
    let via = match &cfg.params {
        ConnectionParams::Network { ssh: Some(_), .. } => {
            let req = LeaseRequest {
                secrets: &ctx.secrets,
                prompter: ctx.prompter.clone(),
                timeout,
                progress: ctx.progress.as_deref(),
            };
            let lease = if ctx.interactive {
                ctx.tunnels.lease(cfg, req).await
            } else {
                ctx.tunnels.lease_existing(cfg)
            }
            .map_err(|e| DbError::Ssh(Box::new(e)))?;
            if let Some(progress) = &ctx.progress {
                let warnings = lease.take_new_warnings();
                if !warnings.is_empty() {
                    progress(ConnectStage::Warnings(warnings));
                }
                progress(ConnectStage::Database);
            }
            Some(lease)
        }
        _ => None,
    };
    let target = ConnectTarget {
        config: cfg.clone(),
        database: database.map(str::to_owned),
        password,
        timeout,
        via: via.clone(),
        read_only: access.read_only,
        agent: access.agent || access.read_only,
        attended: ctx.attended,
        mongo: ctx.mongo,
    };
    let connected = tokio::time::timeout(timeout, driver.connect(&target))
        .await
        .unwrap_or(Err(DbError::Timeout));
    // Docker was not there to ask: say the saved address was used.
    let connected = match (connected, docker_note) {
        (Err(DbError::Connect(m)), Some(note)) => Err(DbError::Connect(format!("{m} ({note})"))),
        (other, _) => other,
    };
    match via {
        None => connected,
        Some(lease) => match connected {
            Ok(session) => Ok(Box::new(net::Tunneled::new(session, lease))),
            Err(e) => Err(net::connect_failed_through(e, &lease)),
        },
    }
}

/// `cfg` with the host and port its Docker container publishes now (see
/// [`ConnectionConfig::docker`]), and, when Docker could not be asked, the
/// note for a failed connect to the saved host and port; `cfg` as is
/// without a container.
async fn docker_target(
    r: &dyn crate::docker::Runner,
    cfg: &ConnectionConfig,
) -> Result<(ConnectionConfig, Option<String>), DbError> {
    let Some(link) = cfg.docker() else {
        return Ok((cfg.clone(), None));
    };
    let mut out = cfg.clone();
    let ConnectionParams::Network { host, port, .. } = &mut out.params else {
        return Ok((out, None));
    };
    match crate::docker::resolve(r, link, cfg.kind, host)
        .await
        .map_err(DbError::Docker)?
    {
        crate::docker::Resolved::At { host: h, port: p } => {
            *host = h;
            *port = p;
            Ok((out, None))
        }
        crate::docker::Resolved::Unavailable(_) => {
            let note = crate::i18n::trf(
                crate::i18n::Msg::DockerFallback,
                &[("host", host), ("port", port)],
            );
            Ok((out, Some(note)))
        }
    }
}

/// The database password of `cfg` (see [`open_session`]).
async fn password_for(
    cfg: &ConnectionConfig,
    secrets: &Secrets,
) -> Result<Option<Secret>, DbError> {
    Ok(match &cfg.params {
        ConnectionParams::Sqlite { .. }
        | ConnectionParams::Network {
            password: PasswordMode::None,
            ..
        } => None,
        ConnectionParams::Network {
            password: PasswordMode::Keyring,
            ..
        } => match secrets.lookup(&cfg.id).await {
            Ok(Some(s)) => Some(s),
            // A keyring that fails is switched off by `Secrets`; asking
            // the user is the way forward either way.
            Ok(None) | Err(_) => return Err(DbError::PasswordRequired),
        },
        // Never kept in the keyring: never asked there either.
        ConnectionParams::Network {
            password: PasswordMode::Ask,
            ..
        } => match secrets.recall(&cfg.id) {
            Some(s) => Some(s),
            None => return Err(DbError::PasswordRequired),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{ConnectionParams, PasswordMode, TlsMode, TxDefault};
    use crate::secrets::{MemorySecretStore, Secret};
    use crate::ssh::SshEnv;
    use types::{Product, ServerVersion};

    fn version(product: Product, v: &str) -> ServerVersion {
        ServerVersion::new(product, v.to_string())
    }

    #[test]
    fn connect_target_duplicate_keeps_password() {
        let t = ConnectTarget {
            config: network(PasswordMode::Keyring),
            database: Some("d".into()),
            password: Some(Secret::new("s3cret".into())),
            timeout: Duration::from_secs(3),
            via: None,
            read_only: false,
            agent: true,
            attended: false,
            mongo: MongoSettings::default(),
        };
        let d = t.duplicate();
        assert!(d.agent);
        assert_eq!(d.password.as_ref().map(Secret::expose), Some("s3cret"));
        assert_eq!(d.database.as_deref(), Some("d"));
        assert_eq!(d.timeout, t.timeout);
        assert!(!format!("{d:?}").contains("s3cret"));
        let none = ConnectTarget {
            password: None,
            ..t
        };
        assert!(none.duplicate().password.is_none());
    }

    /// A driver that refuses to connect, recording whether the target was attended.
    struct Attended(std::sync::Mutex<Vec<(bool, bool)>>);

    #[async_trait]
    impl Driver for Attended {
        fn kind(&self) -> DriverKind {
            DriverKind::Postgres
        }
        async fn connect(&self, t: &ConnectTarget) -> Result<Box<dyn Session>, DbError> {
            let seen = (t.attended, t.duplicate().attended);
            self.0.lock().unwrap().push(seen);
            Err(DbError::Connect("not here".into()))
        }
    }

    /// The driver, and the side connections it opens, see what the context says; nobody is
    /// there in a context without a UI.
    #[tokio::test]
    async fn the_target_is_attended_when_the_context_is() {
        let driver = Attended(Default::default());
        let cfg = network(PasswordMode::None);
        let headless = headless(&secrets());
        let attended = ConnectContext {
            attended: true,
            ..headless.clone()
        };
        for ctx in [&headless, &attended] {
            let timeout = Duration::from_secs(5);
            let access = Access::default();
            let _ = connect_with(&driver, &cfg, None, ctx, timeout, access).await;
        }
        assert_eq!(*driver.0.lock().unwrap(), [(false, false), (true, true)]);
    }

    #[test]
    fn server_version_minimums() {
        assert!(version(Product::Postgres, "12.9").below_minimum());
        assert!(!version(Product::Postgres, "13.0").below_minimum());
        assert!(!version(Product::Postgres, "18.1 (Debian 18.1-1.pgdg13+2)").below_minimum());
        assert!(version(Product::Mysql, "5.7.44").below_minimum());
        assert!(!version(Product::Mysql, "8.0.40").below_minimum());
        assert!(version(Product::Mariadb, "10.5").below_minimum());
        assert!(!version(Product::Mariadb, "10.6.1").below_minimum());
        assert!(!version(Product::Sqlite, "3.0.0").below_minimum());
        // An unreadable version never warns.
        assert!(!version(Product::Postgres, "devel").below_minimum());
        assert_eq!(
            version(Product::Mariadb, "10.6.12-MariaDB-1:10.6.12+maria~ubu2004").numeric,
            Some((10, 6, 12))
        );
    }

    /// A driver whose connect never finishes, recording the password it got.
    struct Hang(std::sync::Mutex<Option<Option<String>>>);

    #[async_trait]
    impl Driver for Hang {
        fn kind(&self) -> DriverKind {
            DriverKind::Postgres
        }
        async fn connect(&self, t: &ConnectTarget) -> Result<Box<dyn Session>, DbError> {
            *self.0.lock().unwrap() = Some(t.password.as_ref().map(|s| s.expose().to_owned()));
            std::future::pending().await
        }
    }

    fn network(password: PasswordMode) -> ConnectionConfig {
        ConnectionConfig {
            id: "pg".into(),
            name: "pg".into(),
            group: None,
            kind: DriverKind::Postgres,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: "localhost".into(),
                port: 5432,
                user: "u".into(),
                database: None,
                password,
                tls: TlsMode::Prefer,
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        }
    }

    fn secrets() -> Secrets {
        Secrets::new(Arc::new(MemorySecretStore::new()))
    }

    /// A `docker` command that answers each call with the next answer.
    struct Docker(std::sync::Mutex<Vec<Result<String, String>>>);

    #[async_trait::async_trait]
    impl crate::docker::Runner for Docker {
        async fn run(&self, _: &[String]) -> Result<Vec<u8>, crate::docker::Unavailable> {
            let mut answers = self.0.lock().unwrap();
            assert!(!answers.is_empty(), "docker called once too often");
            answers
                .remove(0)
                .map(String::into_bytes)
                .map_err(crate::docker::Unavailable)
        }
    }

    fn docker(answers: Vec<Result<&str, &str>>) -> Docker {
        Docker(std::sync::Mutex::new(
            answers
                .into_iter()
                .map(|a| a.map(str::to_owned).map_err(str::to_owned))
                .collect(),
        ))
    }

    /// `docker inspect` of one container publishing 5432 on `port`.
    fn inspect_running(running: bool, port: &str) -> String {
        serde_json::json!([{
            "Name": "/meuprojeto-db-1",
            "Config": {"Image": "postgres:16", "Labels": {
                "com.docker.compose.project": "meuprojeto",
                "com.docker.compose.service": "db"}},
            "State": {"Running": running},
            "NetworkSettings": {"Ports": {"5432/tcp": [{"HostIp": "0.0.0.0", "HostPort": port}]}},
        }])
        .to_string()
    }

    fn linked() -> ConnectionConfig {
        let mut c = network(PasswordMode::None);
        if let ConnectionParams::Network {
            host, port, docker, ..
        } = &mut c.params
        {
            *host = "127.0.0.1".into();
            *port = 1;
            *docker = Some(crate::config::connections::DockerLink {
                target: crate::config::connections::DockerTarget::Compose {
                    project: "meuprojeto".into(),
                    service: "db".into(),
                },
                container_port: None,
            });
        }
        c
    }

    fn host_port(c: &ConnectionConfig) -> (String, u16) {
        match &c.params {
            ConnectionParams::Network { host, port, .. } => (host.clone(), *port),
            ConnectionParams::Sqlite { .. } => unreachable!(),
        }
    }

    #[tokio::test]
    async fn docker_target_swaps_host_and_port() {
        let d = docker(vec![Ok("abc\n"), Ok(&inspect_running(true, "55432"))]);
        let (cfg, note) = docker_target(&d, &linked()).await.unwrap();
        assert_eq!(host_port(&cfg), ("127.0.0.1".into(), 55432));
        assert_eq!(cfg.id, "pg");
        assert_eq!(note, None);
    }

    #[tokio::test]
    async fn docker_target_without_link_is_identity() {
        let d = docker(vec![]);
        let cfg = network(PasswordMode::None);
        let (got, note) = docker_target(&d, &cfg).await.unwrap();
        assert_eq!(got, cfg);
        assert_eq!(note, None);
    }

    #[tokio::test]
    async fn docker_target_fallback_note() {
        let d = docker(vec![Err("docker: daemon down")]);
        let (cfg, note) = docker_target(&d, &linked()).await.unwrap();
        assert_eq!(host_port(&cfg), ("127.0.0.1".into(), 1));
        let note = note.unwrap();
        assert!(note.contains("127.0.0.1:1"), "{note}");
    }

    #[tokio::test]
    async fn docker_target_errors_map() {
        let d = docker(vec![Ok("abc\n"), Ok(&inspect_running(false, ""))]);
        let err = docker_target(&d, &linked()).await.unwrap_err();
        assert!(matches!(
            err,
            DbError::Docker(crate::docker::LinkError::NotRunning(_))
        ));
        assert!(
            err.localized().contains("meuprojeto · db"),
            "{}",
            err.localized()
        );
        let d = docker(vec![Ok("")]);
        let err = docker_target(&d, &linked()).await.unwrap_err();
        assert!(
            err.localized().contains("docker compose up"),
            "{}",
            err.localized()
        );
    }

    /// A headless context on `s`, with tunnels that are never used.
    fn headless(s: &Secrets) -> ConnectContext {
        let env = SshEnv::isolated(std::path::Path::new("/nonexistent/dbtui-tests"));
        ConnectContext::headless(s.clone(), Tunnels::new(env))
    }

    #[tokio::test(start_paused = true)]
    async fn open_session_timeout() {
        let hang = Hang(Default::default());
        let res = connect_with(
            &hang,
            &network(PasswordMode::None),
            None,
            &headless(&secrets()),
            Duration::from_secs(10),
            Access::default(),
        )
        .await;
        assert!(matches!(res, Err(DbError::Timeout)));
        // `None` sends no password.
        assert_eq!(*hang.0.lock().unwrap(), Some(None));
    }

    /// A driver that records the password it got and refuses to connect.
    struct Record(std::sync::Mutex<Option<Option<String>>>);

    #[async_trait]
    impl Driver for Record {
        fn kind(&self) -> DriverKind {
            DriverKind::Postgres
        }
        async fn connect(&self, t: &ConnectTarget) -> Result<Box<dyn Session>, DbError> {
            *self.0.lock().unwrap() = Some(t.password.as_ref().map(|s| s.expose().to_owned()));
            Err(DbError::AuthFailed("recorded".into()))
        }
    }

    // Real time: a paused clock would spin while `Secrets` waits on its
    // blocking keyring call.
    #[tokio::test]
    async fn open_session_resolves_passwords() {
        let s = secrets();
        let timeout = Duration::from_secs(10);
        for mode in [PasswordMode::Keyring, PasswordMode::Ask] {
            let rec = Record(Default::default());
            let res = connect_with(
                &rec,
                &network(mode),
                None,
                &headless(&s),
                timeout,
                Access::default(),
            )
            .await;
            assert!(matches!(res, Err(DbError::PasswordRequired)), "{mode:?}");
            assert_eq!(*rec.0.lock().unwrap(), None, "never connected");
        }
        s.remember("pg", Secret::new("hunter2".into()));
        for mode in [PasswordMode::Keyring, PasswordMode::Ask] {
            let rec = Record(Default::default());
            let res = connect_with(
                &rec,
                &network(mode),
                None,
                &headless(&s),
                timeout,
                Access::default(),
            )
            .await;
            assert!(matches!(res, Err(DbError::AuthFailed(_))));
            assert_eq!(*rec.0.lock().unwrap(), Some(Some("hunter2".into())));
        }
    }

    #[tokio::test]
    async fn ask_mode_never_reads_the_keyring() {
        let keyring = Arc::new(MemorySecretStore::new());
        crate::secrets::SecretStore::set(keyring.as_ref(), "pg", &Secret::new("kept".into()))
            .unwrap();
        let s = Secrets::new(keyring);
        let timeout = Duration::from_secs(10);
        let rec = Record(Default::default());
        let res = connect_with(
            &rec,
            &network(PasswordMode::Ask),
            None,
            &headless(&s),
            timeout,
            Access::default(),
        )
        .await;
        assert!(matches!(res, Err(DbError::PasswordRequired)));
        assert_eq!(*rec.0.lock().unwrap(), None, "never connected");
        assert!(s.recall("pg").is_none(), "nothing read from the keyring");
        // The keyring mode does find it.
        let rec = Record(Default::default());
        let _ = connect_with(
            &rec,
            &network(PasswordMode::Keyring),
            None,
            &headless(&s),
            timeout,
            Access::default(),
        )
        .await;
        assert_eq!(*rec.0.lock().unwrap(), Some(Some("kept".into())));
    }

    #[test]
    fn new_errors_are_localized() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        use crate::i18n::{tr, trf, Msg};
        assert_eq!(
            DbError::PasswordRequired.localized(),
            tr(Msg::PasswordRequired)
        );
        assert_eq!(DbError::Timeout.localized(), tr(Msg::ConnectTimeout));
        assert_eq!(
            DbError::AuthFailed("bad".into()).localized(),
            trf(Msg::AuthFailed, &[("msg", &"bad")])
        );
        assert_eq!(
            DbError::ConnectionLost("eof".into()).localized(),
            trf(Msg::ConnectionLost, &[("msg", &"eof")])
        );
        assert_eq!(
            DbError::CancelFailed("x".into()).localized(),
            trf(Msg::CancelFailed, &[("msg", &"x")])
        );
        assert_eq!(DbError::CancelTimeout.localized(), tr(Msg::CancelTimeout));
        let after = |in_flight| DbError::CancelledAfterWrites {
            done: 2,
            in_flight,
            kind: StatementKind::Insert,
            affected: None,
        };
        assert_eq!(
            after(false).localized(),
            trf(Msg::MongoCancelledAfterWrites, &[("n", &2)])
        );
        assert_eq!(
            after(true).localized(),
            trf(Msg::MongoCancelledInFlight, &[("n", &2)])
        );
        assert!(after(true).is_cancelled() && DbError::Cancelled.is_cancelled());
        assert!(!DbError::CancelTimeout.is_cancelled());
        assert_eq!(
            DbError::Refused(Msg::TxBlocksStatement).localized(),
            tr(Msg::TxBlocksStatement)
        );
    }

    /// A Postgres connection to the fake server `db` through the fake SSH
    /// server `ssh`.
    fn tunneled(db: &str, ssh: &str) -> ConnectionConfig {
        let mut cfg = network(PasswordMode::None);
        cfg.id = db.into();
        if let ConnectionParams::Network {
            host, ssh: tunnel, ..
        } = &mut cfg.params
        {
            *host = db.into();
            *tunnel = Some(crate::config::connections::SshParams {
                host: ssh.into(),
                user: Some("dbtui".into()),
                port: Some(2222),
                identity_file: None,
                secrets: PasswordMode::Ask,
            });
        }
        cfg
    }

    /// A context with `prompter` that records the stages it is told.
    fn context(
        dir: &std::path::Path,
        prompter: Arc<dyn Prompter>,
    ) -> (ConnectContext, Arc<std::sync::Mutex<Vec<ConnectStage>>>) {
        let stages = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = stages.clone();
        let ctx = ConnectContext {
            prompter,
            progress: Some(Arc::new(move |s| seen.lock().unwrap().push(s))),
            ..ConnectContext::headless(secrets(), Tunnels::new(SshEnv::isolated(dir)))
        };
        (ctx, stages)
    }

    #[tokio::test]
    async fn open_session_ssh_failure_is_ssh_error() {
        use testing::{register_fake, register_fake_ssh, FakeBehaviour, FakeSsh};
        let db = register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new("fake://db-ssh-failure"),
        );
        let refused = SshError::ForwardRefused {
            db_host: "fake://db-ssh-failure".into(),
            db_port: 5432,
            reason: "Connection refused".into(),
        };
        let ssh = register_fake_ssh(
            "fake-ssh://db-ssh-failure",
            FakeSsh {
                outcome: Err(refused.clone()),
                ..FakeSsh::default()
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let (ctx, stages) = context(dir.path(), Arc::new(DenyPrompter));
        let cfg = tunneled("fake://db-ssh-failure", "fake-ssh://db-ssh-failure");
        match open_session(&cfg, None, &ctx, Duration::from_secs(10), false).await {
            Err(e) => assert_eq!(e, DbError::Ssh(Box::new(refused))),
            Ok(_) => panic!("connected through a refused tunnel"),
        }
        assert_eq!(db.attempts(), 0, "the driver never ran");
        assert_eq!(ssh.establishments(), 1);
        // The hop was reported; the database stage never came.
        let stages = stages.lock().unwrap().clone();
        assert!(
            matches!(stages.as_slice(), [ConnectStage::Ssh(hop)] if hop.host == "fake-ssh://db-ssh-failure"),
            "{stages:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn open_session_timeout_excludes_ssh_prompts() {
        use crate::ssh::prompt::ScriptedPrompter;
        use crate::ssh::{HopLabel, PromptAnswer, PromptRequest};
        use testing::{register_fake, register_fake_ssh, FakeBehaviour, FakeSsh};
        let timeout = Duration::from_secs(10);
        let db = register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new("fake://db-ssh-slow-answer"),
        );
        let hop = HopLabel {
            user: "dbtui".into(),
            host: "fake-ssh://db-ssh-slow-answer".into(),
            port: 2222,
            via: None,
        };
        let question = PromptRequest::HostKey {
            hop: hop.clone(),
            host_key_name: "[bastion]:2222".into(),
            algorithm: "ssh-ed25519".into(),
            fingerprint_sha256: "SHA256:x".into(),
            save_to: "/nowhere/known_hosts".into(),
        };
        register_fake_ssh(
            "fake-ssh://db-ssh-slow-answer",
            FakeSsh {
                prompts: vec![question.clone()],
                ..FakeSsh::default()
            },
        );
        // The user thinks it over for twice the connect timeout.
        let prompter =
            Arc::new(ScriptedPrompter::new(vec![PromptAnswer::Trust]).with_delay(timeout * 2));
        let dir = tempfile::tempdir().unwrap();
        let (ctx, stages) = context(dir.path(), prompter.clone());
        let cfg = tunneled("fake://db-ssh-slow-answer", "fake-ssh://db-ssh-slow-answer");
        let started = tokio::time::Instant::now();
        let session = open_session(&cfg, None, &ctx, timeout, false).await;
        assert!(session.is_ok(), "{:?}", session.err());
        assert!(started.elapsed() >= timeout * 2);
        assert_eq!(prompter.requests(), vec![question]);
        assert_eq!(db.connections(), 1);
        assert_eq!(
            *stages.lock().unwrap(),
            vec![ConnectStage::Ssh(hop), ConnectStage::Database]
        );
    }

    #[tokio::test]
    async fn fake_tunnels_share_one_flight_and_decline_like_real_ones() {
        use crate::ssh::{HopLabel, PromptRequest};
        use testing::{register_fake, register_fake_ssh, FakeBehaviour, FakeSsh};
        let db = register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new("fake://db-ssh-shared"),
        );
        let hop = HopLabel {
            user: "dbtui".into(),
            host: "fake-ssh://db-ssh-shared".into(),
            port: 2222,
            via: None,
        };
        let hold = Arc::new(tokio::sync::Notify::new());
        let ssh = register_fake_ssh(
            "fake-ssh://db-ssh-shared",
            FakeSsh {
                prompts: vec![PromptRequest::Password {
                    hop: hop.clone(),
                    retry: false,
                }],
                hold: Some(hold.clone()),
                ..FakeSsh::default()
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let (ctx, _) = context(dir.path(), Arc::new(DenyPrompter));
        let cfg = tunneled("fake://db-ssh-shared", "fake-ssh://db-ssh-shared");
        let t = Duration::from_secs(5);
        let both = futures_util::future::join(
            open_session(&cfg, None, &ctx, t, false),
            open_session(&cfg, None, &ctx, t, false),
        );
        let release = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            hold.notify_one();
        };
        let ((a, b), ()) = futures_util::future::join(both, release).await;
        // One establishment, one question (declined): the same error for
        // both callers, and no database connection.
        let rejected = DbError::Ssh(Box::new(SshError::Declined { hop }));
        assert_eq!(a.err(), Some(rejected.clone()));
        assert_eq!(b.err(), Some(rejected));
        assert_eq!(ssh.establishments(), 1);
        assert_eq!(db.attempts(), 0);
    }

    #[tokio::test]
    async fn open_session_without_ssh_reports_no_stage() {
        use testing::{register_fake, FakeBehaviour};
        register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new("fake://db-no-ssh-stage"),
        );
        let dir = tempfile::tempdir().unwrap();
        let (ctx, stages) = context(dir.path(), Arc::new(DenyPrompter));
        let mut cfg = network(PasswordMode::None);
        if let ConnectionParams::Network { host, .. } = &mut cfg.params {
            *host = "fake://db-no-ssh-stage".into();
        }
        let session = open_session(&cfg, None, &ctx, Duration::from_secs(5), false).await;
        assert!(session.is_ok());
        assert!(stages.lock().unwrap().is_empty());
    }

    #[test]
    fn ssh_errors_are_localized_by_the_tunnel() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        let e = SshError::Lost {
            message: "eof".into(),
        };
        assert_eq!(DbError::Ssh(Box::new(e.clone())).localized(), e.localized());
    }

    #[tokio::test]
    async fn cancel_handle_runs_its_future() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h = {
            let hits = hits.clone();
            CancelHandle::new(move || {
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async { Err(DbError::Cancelled) })
            })
        };
        assert_eq!(h.cancel().await, Err(DbError::Cancelled));
        // `start` runs the synchronous part at once.
        let fut = h.start();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(fut.await, Err(DbError::Cancelled));
        assert_eq!(CancelHandle::noop().cancel().await, Ok(()));
    }
}
