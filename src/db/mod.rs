//! Database abstraction: neutral types, the [`Driver`]/[`Session`] traits and drivers.

pub mod mysql;
pub mod net;
pub mod postgres;
pub mod sqlite;
#[doc(hidden)]
pub mod testing;
pub mod tx;
pub mod types;
pub mod worker;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::future::BoxFuture;

use crate::config::connections::{ConnectionConfig, ConnectionParams, PasswordMode};
use crate::secrets::{Secret, Secrets};
use types::{
    DriverKind, ExecSummary, ForeignKey, RowSink, SchemaInfo, ServerVersion, SyncedState,
    TableDetail, TableInfo, TxMode, TxState,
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
            DbError::PasswordRequired => tr(Msg::PasswordRequired).to_string(),
            DbError::AuthFailed(m) => trf(Msg::AuthFailed, &[("msg", m)]),
            DbError::Timeout => tr(Msg::ConnectTimeout).to_string(),
            DbError::ConnectionLost(m) => trf(Msg::ConnectionLost, &[("msg", m)]),
            DbError::Unsupported(m) => trf(Msg::Unsupported, &[("msg", m)]),
            DbError::Refused(m) => tr(*m).to_string(),
            DbError::CancelFailed(m) => trf(Msg::CancelFailed, &[("msg", m)]),
            DbError::CancelTimeout => tr(Msg::CancelTimeout).to_string(),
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
        }
    }
}

/// How the worker frees a session that still has a result pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    /// Cancel the statement on the server, then read what is left.
    CancelThenDrain,
    /// Read what is left without cancelling (cancelling would abort the
    /// open transaction, as on PostgreSQL).
    DrainOnly,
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
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError>;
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
    /// Whether the last executed statement may have changed session state
    /// the session cannot track by itself; the caller then calls
    /// [`Session::sync_state`].
    fn sync_after(&self) -> bool {
        false
    }
    /// Asks the server for the session state (transaction, autocommit,
    /// current database) and adopts it.
    async fn sync_state(&mut self) -> Result<SyncedState, DbError> {
        Ok(SyncedState::default())
    }
    /// How to free this session while the result of `sql` is pending. The
    /// worker asks right before it runs `sql`, so the answer must describe
    /// the state `sql` will run in (including a transaction the session
    /// itself opens for it in manual mode) and may depend on what `sql` is.
    fn release_policy(&self, sql: &str) -> Release {
        let _ = sql;
        Release::CancelThenDrain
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
}

/// Returns the driver for an engine. MySQL and MariaDB share one, which
/// follows the server it reaches whatever the connection is marked as.
pub fn driver_for(kind: DriverKind) -> Result<Box<dyn Driver>, DbError> {
    match kind {
        DriverKind::Sqlite => Ok(Box::new(sqlite::SqliteDriver)),
        DriverKind::Postgres => Ok(Box::new(postgres::PostgresDriver)),
        DriverKind::Mysql | DriverKind::Mariadb => Ok(Box::new(mysql::MySqlDriver::new(kind))),
    }
}

/// The driver for a saved connection: [`driver_for`] its kind, unless a
/// test registered a fake server for its host (see [`testing`]).
pub fn driver_for_config(cfg: &ConnectionConfig) -> Result<Box<dyn Driver>, DbError> {
    match testing::fake_driver(cfg) {
        Some(fake) => Ok(fake),
        None => driver_for(cfg.kind),
    }
}

/// Opens a session on `cfg` (in `database`, or the connection's default
/// when `None`): the single entry point for every connection the app makes.
///
/// The password comes from `secrets`: memory then keyring in the `keyring`
/// mode, memory only in the `ask` mode ([`DbError::PasswordRequired`] when
/// there is none, or the keyring fails); `none` and SQLite send no
/// password. Connecting is bounded by `timeout` ([`DbError::Timeout`]).
pub async fn open_session(
    cfg: &ConnectionConfig,
    database: Option<&str>,
    secrets: &Secrets,
    timeout: Duration,
) -> Result<Box<dyn Session>, DbError> {
    let driver = driver_for_config(cfg)?;
    connect_with(driver.as_ref(), cfg, database, secrets, timeout).await
}

/// [`open_session`] with a given driver.
async fn connect_with(
    driver: &dyn Driver,
    cfg: &ConnectionConfig,
    database: Option<&str>,
    secrets: &Secrets,
    timeout: Duration,
) -> Result<Box<dyn Session>, DbError> {
    let password = match &cfg.params {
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
    };
    let target = ConnectTarget {
        config: cfg.clone(),
        database: database.map(str::to_owned),
        password,
        timeout,
    };
    tokio::time::timeout(timeout, driver.connect(&target))
        .await
        .unwrap_or(Err(DbError::Timeout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{ConnectionParams, PasswordMode, TlsMode, TxDefault};
    use crate::secrets::{MemorySecretStore, Secret};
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
        };
        let d = t.duplicate();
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
            kind: DriverKind::Postgres,
            production: false,
            transactions: TxDefault::Default,
            params: ConnectionParams::Network {
                host: "localhost".into(),
                port: 5432,
                user: "u".into(),
                database: None,
                password,
                tls: TlsMode::Prefer,
                tls_ca: None,
                ssh: None,
            },
        }
    }

    fn secrets() -> Secrets {
        Secrets::new(Arc::new(MemorySecretStore::new()))
    }

    #[tokio::test(start_paused = true)]
    async fn open_session_timeout() {
        let hang = Hang(Default::default());
        let res = connect_with(
            &hang,
            &network(PasswordMode::None),
            None,
            &secrets(),
            Duration::from_secs(10),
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
            let res = connect_with(&rec, &network(mode), None, &s, timeout).await;
            assert!(matches!(res, Err(DbError::PasswordRequired)), "{mode:?}");
            assert_eq!(*rec.0.lock().unwrap(), None, "never connected");
        }
        s.remember("pg", Secret::new("hunter2".into()));
        for mode in [PasswordMode::Keyring, PasswordMode::Ask] {
            let rec = Record(Default::default());
            let res = connect_with(&rec, &network(mode), None, &s, timeout).await;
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
        let res = connect_with(&rec, &network(PasswordMode::Ask), None, &s, timeout).await;
        assert!(matches!(res, Err(DbError::PasswordRequired)));
        assert_eq!(*rec.0.lock().unwrap(), None, "never connected");
        assert!(s.recall("pg").is_none(), "nothing read from the keyring");
        // The keyring mode does find it.
        let rec = Record(Default::default());
        let _ = connect_with(&rec, &network(PasswordMode::Keyring), None, &s, timeout).await;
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
        assert_eq!(
            DbError::Refused(Msg::TxBlocksStatement).localized(),
            tr(Msg::TxBlocksStatement)
        );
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
