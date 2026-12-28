//! The server operations the MongoDB shell API needs, behind a trait.
//!
//! The official driver implements [`MongoBackend`] in production; tests run the engine and the
//! session against the fake document server of `db::testing`. [`MongoBackend::write`] is the
//! one way to change the server through it, [`MongoBackend::run_command`] apart, which runs
//! whatever it is given: the barrier judges both before any backend call.

use std::time::Duration;

use async_trait::async_trait;
use bson::{doc, Bson, Document};

use super::writes::{Ns, WriteError, WriteOp, WriteReply};
use crate::db::DbError;

/// What `find` sends; the cursor methods of the shell fill it before it opens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FindSpec {
    /// The query filter (empty matches everything).
    pub filter: Document,
    /// The projection, if any.
    pub projection: Option<Document>,
    /// The sort specification, if any.
    pub sort: Option<Document>,
    /// How many documents to skip.
    pub skip: Option<u64>,
    /// The limit; a negative value is its absolute value, as the server reads it.
    pub limit: Option<i64>,
    /// The index hint, if any.
    pub hint: Option<Bson>,
    /// The server-side time limit in milliseconds.
    pub max_time_ms: Option<u64>,
    /// The documents per server batch.
    pub batch_size: Option<u32>,
    /// The user's other options, among the ones [`FIND_OPTIONS`] lists.
    pub options: Document,
}

/// The options `find` takes, sorted. `comment` is one of them, but the session's replaces it.
pub const FIND_OPTIONS: &[&str] = &[
    "allowDiskUse",
    "allowPartialResults",
    "batchSize",
    "collation",
    "comment",
    "hint",
    "let",
    "limit",
    "max",
    "maxTimeMS",
    "min",
    "noCursorTimeout",
    "projection",
    "readConcern",
    "returnKey",
    "showRecordId",
    "skip",
    "sort",
];

/// The options `findOne` takes, sorted: the ones of `find` that make sense for one document.
pub const FIND_ONE_OPTIONS: &[&str] = &[
    "allowDiskUse",
    "allowPartialResults",
    "collation",
    "comment",
    "hint",
    "let",
    "max",
    "maxTimeMS",
    "min",
    "projection",
    "readConcern",
    "returnKey",
    "showRecordId",
    "skip",
    "sort",
];

/// The options `countDocuments` takes, sorted.
pub const COUNT_OPTIONS: &[&str] = &[
    "collation",
    "comment",
    "hint",
    "limit",
    "maxTimeMS",
    "readConcern",
    "skip",
];

/// The options `estimatedDocumentCount` takes, sorted.
pub const ESTIMATED_COUNT_OPTIONS: &[&str] = &["comment", "maxTimeMS", "readConcern"];

/// The levels a `readConcern` takes, from the weakest.
pub const READ_CONCERN_LEVELS: &[&str] =
    &["available", "local", "majority", "snapshot", "linearizable"];

/// The options `distinct` takes, sorted.
pub const DISTINCT_OPTIONS: &[&str] = &["collation", "comment", "hint", "maxTimeMS", "readConcern"];

/// How much an `explain` measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verbosity {
    /// The plan the server chose; nothing runs.
    QueryPlanner,
    /// The query runs, and the reply has what the chosen plan did.
    ExecutionStats,
    /// Like [`Verbosity::ExecutionStats`], with the trial of the plans that were not chosen.
    AllPlansExecution,
}

impl Verbosity {
    /// Every verbosity, from the least it measures to the most.
    pub const ALL: [Verbosity; 3] = [
        Verbosity::QueryPlanner,
        Verbosity::ExecutionStats,
        Verbosity::AllPlansExecution,
    ];

    /// The name the server gives it.
    pub fn name(self) -> &'static str {
        match self {
            Verbosity::QueryPlanner => "queryPlanner",
            Verbosity::ExecutionStats => "executionStats",
            Verbosity::AllPlansExecution => "allPlansExecution",
        }
    }
}

/// A cursor to open on the server.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // Short-lived request value; boxing would complicate every constructor.
pub enum CursorRequest {
    /// `find` on a collection.
    Find {
        /// The database.
        db: String,
        /// The collection.
        coll: String,
        /// The query.
        spec: FindSpec,
    },
    /// `aggregate`; `coll: None` is a database-level aggregate (`db.aggregate`).
    Aggregate {
        /// The database.
        db: String,
        /// The collection, or `None` for a database-level aggregate.
        coll: Option<String>,
        /// The pipeline stages.
        pipeline: Vec<Document>,
        /// The documents per server batch.
        batch_size: Option<u32>,
        /// The server-side time limit in milliseconds.
        max_time_ms: Option<u64>,
        /// The index hint, if any.
        hint: Option<Bson>,
        /// The user's other options, among the ones
        /// [`options_of`](super::writes::options_of) lists for a [`WriteOp::Aggregate`].
        options: Document,
    },
}

impl CursorRequest {
    /// The database it reads.
    pub fn db(&self) -> &str {
        match self {
            CursorRequest::Find { db, .. } | CursorRequest::Aggregate { db, .. } => db,
        }
    }

    /// The user's options that have no field of their own here.
    pub fn options(&self) -> &Document {
        match self {
            CursorRequest::Find { spec, .. } => &spec.options,
            CursorRequest::Aggregate { options, .. } => options,
        }
    }

    /// The `explain` command of the query that opening this cursor sends. What is about the
    /// command itself goes beside `explain`: the server ignores in silence a `maxTimeMS` inside
    /// it, and only the `comment` outside finds it in `$currentOp`. The server takes no negative
    /// `limit` there, which the driver turns into a positive one of a single batch, nor a
    /// `writeConcern`.
    pub fn explain_command(&self, verbosity: Verbosity, comment: &str) -> Document {
        let (query, max_time_ms) = match self {
            CursorRequest::Find { coll, spec, .. } => (find_command(coll, spec), spec.max_time_ms),
            CursorRequest::Aggregate {
                coll,
                pipeline,
                batch_size,
                max_time_ms,
                hint,
                options,
                ..
            } => {
                let target = coll.clone().map_or(Bson::Int32(1), Bson::String);
                let mut cursor = Document::new();
                if let Some(n) = batch_size {
                    cursor.insert("batchSize", i64::from(*n));
                }
                let mut query = doc! {"aggregate": target, "pipeline": pipeline, "cursor": cursor};
                if let Some(index) = hint {
                    query.insert("hint", index);
                }
                query.extend(options.clone());
                query.remove("writeConcern");
                (query, *max_time_ms)
            }
        };
        let mut cmd = doc! {"explain": query, "verbosity": verbosity.name(), "comment": comment};
        if let Some(ms) = max_time_ms {
            cmd.insert("maxTimeMS", whole(ms));
        }
        cmd
    }
}

/// The `find` command of `spec`, without its `maxTimeMS`.
fn find_command(coll: &str, spec: &FindSpec) -> Document {
    let mut query = doc! {"find": coll, "filter": &spec.filter};
    for (name, value) in [("projection", &spec.projection), ("sort", &spec.sort)] {
        if let Some(value) = value {
            query.insert(name, value);
        }
    }
    if let Some(n) = spec.skip {
        query.insert("skip", whole(n));
    }
    if let Some(n) = spec.limit {
        query.insert("limit", whole(n.unsigned_abs()));
        if n < 0 {
            query.insert("singleBatch", true);
        }
    }
    if let Some(index) = &spec.hint {
        query.insert("hint", index);
    }
    if let Some(n) = spec.batch_size {
        query.insert("batchSize", i64::from(n));
    }
    query.extend(spec.options.clone());
    query
}

/// A count as the server takes it.
fn whole(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// One entry of `listDatabases`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseEntry {
    /// The database name.
    pub name: String,
    /// The size on disk in bytes.
    pub size_on_disk: u64,
    /// Whether the database holds no data.
    pub empty: bool,
}

/// The transactions a server has, from what it says of itself (`hello`): the driver goes by
/// the version and would call a standalone one that has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxSupport {
    /// A standalone server: none.
    None,
    /// A replica set.
    ReplicaSet,
    /// A sharded cluster, where a transaction takes no `distinct`.
    Sharded,
}

/// Whether a transaction takes writes to a collection, by the type of the collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxWrites {
    /// It does.
    Taken,
    /// It does not: the collection is capped, and a new document may remove the oldest ones.
    Capped,
    /// It does not: the collection is a time series.
    TimeSeries,
}

/// How long a server keeps a transaction open when nobody told it otherwise.
pub const DEFAULT_TX_LIFETIME: Duration = Duration::from_secs(60);

/// Why a commit failed.
#[derive(Debug, Clone, PartialEq)]
pub enum CommitError {
    /// Nothing was committed.
    Refused(DbError),
    /// Nobody knows: there was no definite answer, and the server may have committed.
    Unknown,
}

/// The server operations the shell API needs. Every call that reads or writes data carries
/// `comment`, which the cancel looks for in `$currentOp`.
///
/// # Transactions
///
/// A backend has at most one transaction open. The operations that take `tx` run in it when
/// `tx` is true, which is an error without one; the others never do.
///
/// An operation that fails in it may end it on the server or not: the server refuses some
/// commands (an unknown stage, for one) before it looks at the transaction, which goes on
/// without them and would still commit. So the caller ends it itself after any failure, which
/// is what [`TxControl`](super::tx::TxControl) does.
///
/// The server also ends one by itself, some time after it opened
/// ([`tx_lifetime`](MongoBackend::tx_lifetime)): what comes next in it, the commit included,
/// fails with [`DbError::TxExpired`].
///
/// An operation whose future is dropped before its end leaves the transaction interrupted:
/// nothing more runs in it, [`commit_tx`](MongoBackend::commit_tx) tries to undo it and fails,
/// and [`abort_tx`](MongoBackend::abort_tx) and [`begin_tx`](MongoBackend::begin_tx) close it
/// on the server first. [`kill_ops`](MongoBackend::kill_ops),
/// [`server_version`](MongoBackend::server_version) and
/// [`tx_support`](MongoBackend::tx_support) never wait for the operation running in it.
#[async_trait]
pub trait MongoBackend: Send + Sync {
    /// The server version, e.g. `"8.0.4"`.
    async fn server_version(&self) -> Result<String, DbError>;
    /// The databases the user may see.
    async fn list_databases(&self, comment: &str) -> Result<Vec<DatabaseEntry>, DbError>;
    /// The raw `listCollections` documents (`name`, `type`, `options`).
    async fn list_collections(&self, db: &str, comment: &str) -> Result<Vec<Document>, DbError>;
    /// Opens a cursor for `find` or `aggregate`. One opened with `tx` reads in its transaction,
    /// and once that ended its reads fail with
    /// [`Msg::MongoCursorTxEnded`](crate::i18n::Msg::MongoCursorTxEnded).
    async fn open_cursor(
        &self,
        req: &CursorRequest,
        tx: bool,
        comment: &str,
    ) -> Result<Box<dyn DocStream>, DbError>;
    /// The server's code of the last error of a cursor, opened or read, when it is the server's
    /// and has one: the [`DbError`] has only its text. It is given once: who wants the one of its
    /// own cursor takes, before, what an earlier one left.
    fn take_cursor_error_code(&self) -> Option<i32> {
        None
    }
    /// The server's plan for the cursor of `req`, which is not opened: the reply of `explain`,
    /// as it came. With a [`Verbosity`] that measures, a query that fails halfway is still an
    /// `Ok`, whose `executionStats` says so. A pipeline that writes is a [`DbError::Query`].
    ///
    /// The server refuses it in a transaction, so this never is in one.
    async fn explain(
        &self,
        req: &CursorRequest,
        verbosity: Verbosity,
        comment: &str,
    ) -> Result<Document, DbError>;
    /// `countDocuments`, with `options` among the ones [`COUNT_OPTIONS`] lists, but `skip` and
    /// `limit`.
    #[allow(clippy::too_many_arguments)]
    async fn count_documents(
        &self,
        db: &str,
        coll: &str,
        filter: Document,
        skip: Option<u64>,
        limit: Option<u64>,
        options: &Document,
        tx: bool,
        comment: &str,
    ) -> Result<u64, DbError>;
    /// `estimatedDocumentCount`, with `options` among the ones [`ESTIMATED_COUNT_OPTIONS`]
    /// lists.
    async fn estimated_count(
        &self,
        db: &str,
        coll: &str,
        options: &Document,
        comment: &str,
    ) -> Result<u64, DbError>;
    /// `distinct`, with `options` among the ones [`DISTINCT_OPTIONS`] lists.
    #[allow(clippy::too_many_arguments)]
    async fn distinct(
        &self,
        db: &str,
        coll: &str,
        key: &str,
        filter: Document,
        options: &Document,
        tx: bool,
        comment: &str,
    ) -> Result<Vec<Bson>, DbError>;
    /// The raw `listIndexes` documents.
    async fn list_indexes(
        &self,
        db: &str,
        coll: &str,
        comment: &str,
    ) -> Result<Vec<Document>, DbError>;
    /// Runs a command; `cmd` already holds `comment` (the caller adds it when absent).
    async fn run_command(&self, db: &str, cmd: Document) -> Result<Document, DbError>;
    /// Runs `op` with `comment` as its comment, whatever its options say. An option outside
    /// [`options_of`](super::writes::options_of) is a [`DbError::Query`] and nothing is sent.
    ///
    /// With `tx`, `op` is one a transaction takes ([`WriteOp::in_tx`], on a collection
    /// [`takes_tx_writes`](MongoBackend::takes_tx_writes) says yes to), without a
    /// `writeConcern`: that belongs to the commit.
    async fn write(&self, op: WriteOp, tx: bool, comment: &str) -> Result<WriteReply, WriteError>;
    /// The transactions the server has. Asked once: the answer is kept.
    async fn tx_support(&self) -> Result<TxSupport, DbError>;
    /// Whether the server takes writes to this collection in a transaction. One the user may
    /// not look up counts as one it does.
    async fn takes_tx_writes(&self, ns: &Ns, comment: &str) -> Result<TxWrites, DbError>;
    /// How long the server lets a transaction stay open; [`DEFAULT_TX_LIFETIME`] when it does
    /// not say, as to a user who does not administer it.
    async fn tx_lifetime(&self) -> Duration;
    /// Whether the open transaction is still there, by reading one document of `ns` in it;
    /// `Ok` without one. An error ends it, as that of any other operation.
    ///
    /// Unlike the others, one whose future is dropped before its end changes nothing: the
    /// transaction goes on, and what comes next in it waits for the read to end, a commit
    /// included ([`tx_free`](MongoBackend::tx_free)). [`abort_tx`](MongoBackend::abort_tx)
    /// does not wait. Killing the read on the server ends the transaction, so `comment` is not
    /// one of the operations somebody may cancel.
    async fn check_tx(&self, ns: &Ns, comment: &str) -> Result<(), DbError>;
    /// Waits until nothing runs in the open transaction, which only a check that nobody waits
    /// for does between two calls. Then a commit is sent at once.
    async fn tx_free(&self);
    /// Opens a transaction, which reads from the primary whatever the connection prefers.
    async fn begin_tx(&self) -> Result<(), DbError>;
    /// Commits the open transaction; `Ok` without one. After an error,
    /// [`abort_tx`](MongoBackend::abort_tx) closes what may be left of it on the server.
    async fn commit_tx(&self) -> Result<(), CommitError>;
    /// Undoes the open transaction; `Ok` without one. After an error it may still be open on
    /// the server, and this can be called again.
    async fn abort_tx(&self) -> Result<(), DbError>;
    /// Kills the server operations whose comment is `comment`; how many there were. The
    /// server's refusal (no permission for `killOp`) is [`DbError::CancelFailed`] with
    /// [`Msg::MongoKillOpDenied`](crate::i18n::Msg::MongoKillOpDenied); any other failure
    /// keeps its own error.
    async fn kill_ops(&self, comment: &str) -> Result<usize, DbError>;
}

/// An open cursor. Dropping it closes it on the server.
#[async_trait]
pub trait DocStream: Send {
    /// Up to `max` documents; empty once the cursor is exhausted.
    async fn next_batch(&mut self, max: usize) -> Result<Vec<Document>, DbError>;

    /// Whether it reads in a transaction, which a read that fails or is dropped would end.
    fn in_tx(&self) -> bool {
        false
    }
}
