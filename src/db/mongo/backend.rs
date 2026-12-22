//! The server operations the MongoDB shell API needs, behind a trait.
//!
//! The official driver implements [`MongoBackend`] in production; tests run the engine and the
//! session against the fake document server of `db::testing`. [`MongoBackend::write`] is the
//! one way to change the server through it, [`MongoBackend::run_command`] apart, which runs
//! whatever it is given: the barrier judges both before any backend call.

use async_trait::async_trait;
use bson::{Bson, Document};

use super::writes::{WriteError, WriteOp, WriteReply};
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

/// The server operations the shell API needs. Every call carries `comment`, which the
/// cancel looks for in `$currentOp`.
#[async_trait]
pub trait MongoBackend: Send + Sync {
    /// The server version, e.g. `"8.0.4"`.
    async fn server_version(&self) -> Result<String, DbError>;
    /// The databases the user may see.
    async fn list_databases(&self, comment: &str) -> Result<Vec<DatabaseEntry>, DbError>;
    /// The raw `listCollections` documents (`name`, `type`, `options`).
    async fn list_collections(&self, db: &str, comment: &str) -> Result<Vec<Document>, DbError>;
    /// Opens a cursor for `find` or `aggregate`.
    async fn open_cursor(
        &self,
        req: &CursorRequest,
        comment: &str,
    ) -> Result<Box<dyn DocStream>, DbError>;
    /// `countDocuments`.
    async fn count_documents(
        &self,
        db: &str,
        coll: &str,
        filter: Document,
        skip: Option<u64>,
        limit: Option<u64>,
        comment: &str,
    ) -> Result<u64, DbError>;
    /// `estimatedDocumentCount`.
    async fn estimated_count(&self, db: &str, coll: &str, comment: &str) -> Result<u64, DbError>;
    /// `distinct`.
    async fn distinct(
        &self,
        db: &str,
        coll: &str,
        key: &str,
        filter: Document,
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
    async fn write(&self, op: WriteOp, comment: &str) -> Result<WriteReply, WriteError>;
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
}
