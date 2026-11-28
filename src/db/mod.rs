//! Database abstraction: neutral types, the [`Driver`]/[`Session`] traits and drivers.

pub mod sqlite;
pub mod types;
pub mod worker;

use std::sync::Arc;

use async_trait::async_trait;

use crate::config::connections::ConnectionConfig;
use types::{
    DriverKind, ExecSummary, ForeignKey, RowSink, SchemaInfo, ServerVersion, TableDetail, TableInfo,
};

/// Errors produced by drivers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DbError {
    /// The connection could not be established.
    #[error("connection failed: {0}")]
    Connect(String),
    /// A statement failed; `message` comes from the database.
    #[error("{message}")]
    Query {
        /// Database error message.
        message: String,
        /// Character offset of the error in the statement, if known.
        position: Option<usize>,
    },
    /// The statement was cancelled by the user.
    #[error("cancelled")]
    Cancelled,
    /// The operation is not supported by this driver.
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
}

impl DbError {
    /// Localized, user-facing text of the error (its `Display` is English
    /// only and meant for logs).
    pub fn localized(&self) -> String {
        use crate::i18n::{tr, trf, Msg};
        match self {
            DbError::Query { message, .. } => message.clone(),
            DbError::Cancelled => tr(Msg::RunCancelled).to_string(),
            DbError::Connect(m) => trf(Msg::ConnectFailed, &[("msg", m)]),
            DbError::Unsupported(m) => trf(Msg::Unsupported, &[("msg", m)]),
        }
    }
}

/// Thread-safe handle that cancels the statement a session is running.
#[derive(Clone)]
pub struct CancelHandle(Arc<dyn Fn() + Send + Sync>);

impl CancelHandle {
    /// Wraps a cancel function.
    pub fn new(f: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    /// A handle that does nothing.
    pub fn noop() -> Self {
        Self::new(|| {})
    }

    /// Requests cancellation of the running statement; safe from any thread.
    pub fn cancel(&self) {
        (self.0)()
    }
}

impl std::fmt::Debug for CancelHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CancelHandle")
    }
}

/// A database engine driver; creates sessions.
#[async_trait]
pub trait Driver: Send + Sync {
    /// The engine this driver talks to.
    fn kind(&self) -> DriverKind;
    /// Opens a new physical connection.
    async fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Session>, DbError>;
}

/// One physical connection to a database.
#[async_trait]
pub trait Session: Send {
    /// Runs exactly ONE statement (the worker splits scripts); passing several
    /// is unsupported and its results are unspecified. Streams columns then row batches (up to 100 rows each)
    /// into `sink`. Awaiting `sink.send` provides backpressure. `rows_affected`
    /// is `None` for queries and `Some` only for data-modifying statements.
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError>;
    /// A handle that can cancel a statement running on this session.
    fn cancel_handle(&self) -> CancelHandle;
    /// Server product and version.
    fn server_version(&self) -> &ServerVersion;
    /// Whether the engine has a database level above schemas.
    fn has_database_level(&self) -> bool;
    /// Lists databases.
    async fn list_databases(&mut self) -> Result<Vec<String>, DbError>;
    /// Lists schemas.
    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError>;
    /// Lists tables and views of a schema.
    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError>;
    /// Describes a table: columns, indexes and foreign keys.
    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError>;
    /// Lists all foreign keys of a schema.
    async fn foreign_keys(&mut self, schema: &str) -> Result<Vec<ForeignKey>, DbError>;
}

/// Returns the driver for an engine; only SQLite is available in M1.
pub fn driver_for(kind: DriverKind) -> Result<Box<dyn Driver>, DbError> {
    match kind {
        DriverKind::Sqlite => Ok(Box::new(sqlite::SqliteDriver)),
        DriverKind::Postgres | DriverKind::Mysql | DriverKind::Mariadb => {
            Err(DbError::Unsupported("driver not available yet"))
        }
    }
}
