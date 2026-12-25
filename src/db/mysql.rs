//! MySQL and MariaDB driver built on sqlx.
//!
//! User statements run through the text protocol (`COM_QUERY`, via
//! [`sqlx::raw_sql`]), so every value arrives as text, or as raw bytes for
//! binary columns, and is converted by column type; internal queries are
//! prepared with parameters. The session keeps the server's own defaults,
//! as the official client does: sqlx's `PIPES_AS_CONCAT`,
//! `NO_ENGINE_SUBSTITUTION`, forced `time_zone` and `CLIENT_FOUND_ROWS`
//! are all turned off, and the `IGNORE_SPACE` its handshake adds to
//! `sql_mode` is taken back out; only the `utf8mb4` character set is
//! asked for, since the text conversion depends on it.
//!
//! One driver serves MySQL and MariaDB: the product comes from the
//! server's version string (`SELECT VERSION()`), whatever the connection
//! is marked as ([`ServerVersion::differs_from`] tells the app). A
//! statement is cancelled with `KILL QUERY` from a short side connection.
//!
//! # Transactions
//!
//! The transaction state is followed by a [`Tracker`]. Manual mode is the
//! server's own `SET autocommit = 0`, so the session never sends a `BEGIN`
//! of its own; switching back to autocommit (`SET autocommit = 1`) commits
//! an open transaction, as the server does. After a statement whose effect
//! the tracker cannot predict (`CALL`, a `SET` of `autocommit`, `USE`),
//! [`Session::sync_after`] asks for [`Session::sync_state`], which reads
//! `@@autocommit` and `DATABASE()` back, plus `@@in_transaction` on
//! MariaDB. MySQL has no such variable: after a `CALL` its state stays
//! [`TxState::Unknown`].
//!
//! A read-only session ([`ConnectTarget::read_only`]) wraps each statement
//! in `START TRANSACTION READ ONLY` ... `ROLLBACK` instead, untracked, and
//! runs only queries (`SELECT`, `WITH`, `VALUES`, `TABLE`, `SHOW`,
//! `DESCRIBE`/`DESC`, `EXPLAIN`) and `USE`: many other statements end
//! that transaction before they write (an implicit commit such as DDL,
//! `CALL`, a `SET` of `autocommit`, the `EXECUTE` of a prepared one).
//!
//! # The AI agent's sessions
//!
//! An agent session ([`ConnectTarget::agent`]) reads statements as the
//! lexer does: at connect, `ANSI_QUOTES` and `NO_BACKSLASH_ESCAPES` (and
//! the combination modes that bring them back, such as `ANSI`) are taken
//! out of the session's `sql_mode`, and the connect fails if the server
//! keeps either. It runs one statement at a time: the lexer's count first,
//! then a prepare of the statement (the server takes exactly one in a
//! prepared statement, and preparing runs nothing) before it runs through
//! the text protocol. A statement the server cannot prepare
//! (`ER_UNSUPPORTED_PS`, such as `USE`) was still parsed as one statement,
//! so it runs.
//!
//! An agent session also bounds its lock waits at 10 seconds
//! (`innodb_lock_wait_timeout` for rows, `lock_wait_timeout` for table
//! metadata), and on MariaDB has the server end a transaction left idle
//! for 10 minutes (`idle_transaction_timeout`, which rolls it back and
//! closes the session), so a Free-mode transaction the user walked away
//! from does not hold its row locks for long. MySQL has no such setting.
//! A stricter value the server already sets stays (`agent_limits`).
//!
//! # Metadata
//!
//! Metadata comes from `information_schema`, through prepared statements
//! with bound parameters; the system schemas (`mysql`, `sys`,
//! `performance_schema`, `information_schema`) are left out. There is no
//! database level: [`Session::list_databases`] lists the schemas. Names
//! are ordered by their bytes (as in Rust and PostgreSQL), whatever the
//! collation of `information_schema`. A lookup never changes
//! `@@autocommit`, the current database or the tracked state, and a MySQL
//! error does not end a transaction. In manual mode with no transaction
//! open, the lookup is followed by a `ROLLBACK`: on MySQL, reading
//! `information_schema` with autocommit off starts a transaction with a
//! snapshot the user's next statements would read from.
//!
//! A statement that returns several result sets (a `CALL`) shows the first
//! one; the others are read, dropped and counted in
//! [`ExecSummary::extra_results`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use futures_util::StreamExt;
use sqlx::mysql::{
    MySqlConnectOptions, MySqlConnection, MySqlDatabaseError, MySqlRow, MySqlSslMode, MySqlTypeInfo,
};
use sqlx::{Column as _, ConnectOptions, Connection, Either, Executor, MySql, Row};
use sqlx::{SqlSafeStr as _, Statement as _, Type, TypeInfo, ValueRef};

use super::net::{self, TextType};
use super::tx::{Before, Tracker};
use super::types::{
    Column, ColumnInfo, DriverKind, ExecSummary, ForeignKey, IndexInfo, Product, RowSink,
    SchemaInfo, ServerVersion, SinkMsg, StatementKind, SyncedState, TableColumns, TableDetail,
    TableInfo, TableType, TxMode, TxState, Value,
};
use super::{CancelHandle, ConnectTarget, DbError, Driver, Release, Session};
use crate::config::connections::{ConnectionParams, TlsMode};
use crate::i18n::Msg;
use crate::plan::{PlanFormat, PlanNote, RawPlan};
use crate::secrets::Secret;
use crate::sql::{classify, Dialect};

/// Rows per [`SinkMsg::Rows`] batch.
const BATCH_SIZE: usize = 100;
/// The first words of the statements a read-only session runs: queries,
/// and `USE`. Anything else is refused before it runs, since a denylist of
/// what ends the read-only transaction cannot be complete: an implicit
/// commit (DDL, `LOCK TABLES`, ...), `CALL` of a procedure that commits,
/// `SET autocommit = 1`, and the `EXECUTE` (or MariaDB's `EXECUTE
/// IMMEDIATE`) of any of these all end it, and what follows runs
/// read-write. None of the words here ends a transaction.
const READ_ONLY_FIRST_WORDS: [&str; 9] = [
    "SELECT", "WITH", "VALUES", "TABLE", "SHOW", "DESCRIBE", "DESC", "EXPLAIN", "USE",
];
/// What [`DbError::Unsupported`] says for a statement a read-only session
/// does not run.
const READ_ONLY_STATEMENT: &str = "statements other than queries (SELECT, WITH, VALUES, \
     TABLE, SHOW, DESCRIBE, EXPLAIN) and USE in a read-only session";
/// `ER_ACCESS_DENIED_ERROR`: rejected credentials.
const ACCESS_DENIED_CODE: &str = "1045";
/// What a statement stopped by `KILL QUERY` fails with:
/// `ER_QUERY_INTERRUPTED` (1317), or `ER_FILSORT_ABORT` (1028, "Sort
/// aborted") when the kill landed in a sort.
const INTERRUPTED: [u16; 2] = [1317, 1028];
/// Error numbers that mean the connection is gone on both products: the
/// client's `CR_SERVER_GONE_ERROR` (2006) and `CR_SERVER_LOST` (2013), and
/// the server's shutdown (1053).
const CONNECTION_LOST: [u16; 3] = [2006, 2013, 1053];
/// MySQL's `ER_CLIENT_INTERACTION_TIMEOUT` (4031, 8.0.24+): the idle
/// connection was closed. On MariaDB 4031 is
/// `ER_REFERENCED_TRG_DOES_NOT_EXIST`, a plain statement error.
const MYSQL_IDLE_TIMEOUT: u16 = 4031;
/// `ER_SP_DOES_NOT_EXIST` (1305) for a savepoint: none survived its own
/// statement, so no transaction is open (autocommit on).
const NO_SUCH_SAVEPOINT: u16 = 1305;
/// MariaDB's `ER_CONNECTION_KILLED` (1927): a `KILL` of the connection.
/// MySQL has no such server error.
const MARIADB_CONNECTION_KILLED: u16 = 1927;
/// Takes `IGNORE_SPACE` back out of the session's `sql_mode` unless the
/// server's own mode has it: sqlx always connects with the
/// `CLIENT_IGNORE_SPACE` capability, which adds it (and with it makes
/// built-in function names such as `count` reserved words).
///
/// The server runs `init_connect` before this, so a mode it set stays,
/// except an `IGNORE_SPACE` it added while the global mode has none: that
/// one is taken out too (the handshake's and `init_connect`'s cannot be
/// told apart).
const DROP_IGNORE_SPACE: &str = "SET SESSION sql_mode = IF(\
     FIND_IN_SET('IGNORE_SPACE', @@GLOBAL.sql_mode), @@SESSION.sql_mode, \
     TRIM(BOTH ',' FROM REPLACE(CONCAT(',', @@SESSION.sql_mode, ','), ',IGNORE_SPACE,', ',')))";
/// `ER_UNSUPPORTED_PS` (1295): a statement the prepared statement protocol
/// does not take. The server parsed it whole first, so it is one statement.
const UNSUPPORTED_PS: u16 = 1295;
/// The `sql_mode` flags an agent session takes out: `ANSI_QUOTES` (`"`
/// quotes identifiers) and `NO_BACKSLASH_ESCAPES` (`\` is an ordinary
/// byte in strings), which the lexer does not follow, and the combination
/// modes that set `ANSI_QUOTES` again when the mode is set (`ANSI`, and
/// MariaDB's `DB2`, `MAXDB`, `MSSQL`, `ORACLE`, `POSTGRESQL`).
const UNPINNED_MODES: [&str; 8] = [
    "ANSI_QUOTES",
    "NO_BACKSLASH_ESCAPES",
    "ANSI",
    "DB2",
    "MAXDB",
    "MSSQL",
    "ORACLE",
    "POSTGRESQL",
];
/// What MariaDB's version string says (`10.6.12-MariaDB-1:10.6.12...`).
const MARIADB_MARKER: &str = "MariaDB";
/// The prefix MariaDB puts before its version in the handshake, for
/// clients that only accept 5.x servers.
const HANDSHAKE_PREFIX: &str = "5.5.5-";

/// Driver for MySQL and MariaDB servers.
#[derive(Debug, Clone, Copy)]
pub struct MySqlDriver {
    kind: DriverKind,
}

impl MySqlDriver {
    /// A driver for connections marked `kind` (MySQL or MariaDB); the
    /// sessions it opens follow the server they reach.
    pub fn new(kind: DriverKind) -> MySqlDriver {
        MySqlDriver { kind }
    }
}

/// A connected MySQL or MariaDB session (one physical connection).
pub struct MySqlSession {
    conn: MySqlConnection,
    version: ServerVersion,
    /// The current database (schema), if any.
    database: Option<String>,
    tracker: Tracker,
    /// Whether the last statement asked for [`Session::sync_state`].
    sync_pending: bool,
    /// Whether the transaction state after the last statement rests on
    /// the sync that follows it (`CALL`, a `SET` of `autocommit`).
    tx_uncertain: bool,
    /// Whether the sync after a `USE` failed: `database` is `None` because
    /// nobody knows it, until the server tells.
    database_unknown: bool,
    /// Where a cancel goes: the session's own target and connection id.
    side: Arc<Side>,
    /// Set when a cancel was requested for the current statement, so a
    /// 1317 is the user's cancel rather than someone else's `KILL QUERY`.
    /// Cleared when the statement's cancel handle is made, and between
    /// statements by session commands, metadata lookups and the state sync
    /// (see [`net::side_cancel`]); never by the statement itself, so a
    /// request made before the driver's call starts still counts.
    cancel_requested: Arc<AtomicBool>,
    /// Every statement runs in a read-only transaction that is rolled back
    /// ([`ConnectTarget::read_only`]).
    read_only: bool,
    /// The AI agent's session ([`ConnectTarget::agent`]): one statement at
    /// a time, checked by the server.
    agent: bool,
}

/// What a cancel request needs; deliberately no reference to the session's
/// connection.
struct Side {
    target: Arc<ConnectTarget>,
    id: u64,
}

/// The connection options for `target`, every field set from it, with
/// the server's session defaults kept (see the module docs).
///
/// Never format the result with `Debug`: it holds the password.
fn options(target: &ConnectTarget) -> Result<MySqlConnectOptions, DbError> {
    let ConnectionParams::Network {
        host,
        port,
        user,
        database,
        tls,
        tls_ca,
        ..
    } = &target.config.params
    else {
        return Err(DbError::Connect("not a network connection".into()));
    };
    let mode = match tls {
        TlsMode::Disable => MySqlSslMode::Disabled,
        TlsMode::Prefer => MySqlSslMode::Preferred,
        TlsMode::Require => MySqlSslMode::Required,
        TlsMode::VerifyCa => MySqlSslMode::VerifyCa,
        TlsMode::VerifyFull => MySqlSslMode::VerifyIdentity,
    };
    let mut opts = MySqlConnectOptions::new()
        .host(host)
        .port(*port)
        .username(user)
        .ssl_mode(mode)
        .charset("utf8mb4")
        .pipes_as_concat(false)
        .no_engine_substitution(false)
        .timezone(None)
        // Affected rows are the rows changed, as the official client
        // reports them, not the rows matched.
        .found_rows(false)
        // Internal queries are prepared and closed: no cache that grows.
        .statement_cache_capacity(0)
        .disable_statement_logging();
    if let Some(pw) = &target.password {
        opts = opts.password(pw.expose());
    }
    if let Some(db) = target.database.as_deref().or(database.as_deref()) {
        opts = opts.database(db);
    }
    if let Some(ca) = tls_ca {
        opts = opts.ssl_ca(ca);
    }
    // Through a tunnel: its socket. TLS still runs over it, end to end,
    // with the database's host as the certificate's name (sqlx falls back
    // to `host` too; said explicitly).
    if let Some(via) = &target.via {
        opts = opts.socket(via.endpoint()).tls_sni_servername(host);
    }
    Ok(opts)
}

/// Opens a connection to `target`, mapping errors (passwords filtered out).
async fn connect(target: &ConnectTarget) -> Result<MySqlConnection, DbError> {
    let opts = options(target)?;
    MySqlConnection::connect_with(&opts)
        .await
        .map_err(|e| connect_error(e, target.password.as_ref()))
}

/// The MySQL error number of `e`, when the server (or the client
/// library, for 2xxx) reported one.
fn error_number(e: &sqlx::Error) -> Option<u16> {
    match e {
        sqlx::Error::Database(db) => db
            .try_downcast_ref::<MySqlDatabaseError>()
            .map(MySqlDatabaseError::number),
        _ => None,
    }
}

/// A failed connect or handshake query (passwords filtered out).
fn connect_error(e: sqlx::Error, secret: Option<&Secret>) -> DbError {
    net::connect_error(e, secret, &[ACCESS_DENIED_CODE])
}

/// Whether `e`, from a session on `product`, means the connection is gone.
fn is_connection_lost(e: &sqlx::Error, product: Product) -> bool {
    net::is_connection_lost(e) || error_number(e).is_some_and(|n| lost_number(n, product))
}

/// Whether error number `n` on `product` means the connection is gone.
fn lost_number(n: u16, product: Product) -> bool {
    match (n, product) {
        (n, _) if CONNECTION_LOST.contains(&n) => true,
        (MYSQL_IDLE_TIMEOUT, Product::Mysql) => true,
        (MARIADB_CONNECTION_KILLED, Product::Mariadb) => true,
        _ => false,
    }
}

impl net::SideConnect for MySqlConnection {
    fn open(target: &ConnectTarget) -> impl std::future::Future<Output = Result<Self, DbError>> {
        connect(target)
    }
}

/// The product and version behind a `VERSION()` string: MariaDB when it
/// says so, MySQL otherwise. A leading `5.5.5-` (MariaDB's handshake
/// prefix) is dropped.
fn product_of(version: &str) -> (Product, String) {
    let version = version.strip_prefix(HANDSHAKE_PREFIX).unwrap_or(version);
    let product = if version.contains(MARIADB_MARKER) {
        Product::Mariadb
    } else {
        Product::Mysql
    };
    (product, version.to_string())
}

#[async_trait]
impl Driver for MySqlDriver {
    fn kind(&self) -> DriverKind {
        self.kind
    }

    async fn connect(&self, target: &ConnectTarget) -> Result<Box<dyn Session>, DbError> {
        let mut conn = connect(target).await?;
        let secret = target.password.as_ref();
        // Best effort: a server that refuses it keeps the mode it gave
        // (nothing is logged, and a lost connection fails the next query).
        let _ = sqlx::raw_sql(DROP_IGNORE_SPACE).execute(&mut conn).await;
        if target.agent || target.read_only {
            pin_sql_mode(&mut conn)
                .await
                .map_err(|e| connect_error(e, secret))?;
        }
        // The handshake's version is `5.5.5-10.x` on MariaDB: ask instead.
        let row = sqlx::query(
            "SELECT VERSION(), CAST(CONNECTION_ID() AS UNSIGNED), DATABASE(), \
             CAST(@@autocommit AS SIGNED)",
        )
        .fetch_one(&mut conn)
        .await
        .map_err(|e| connect_error(e, secret))?;
        let read = |e: sqlx::Error| connect_error(e, secret);
        let version: String = row.try_get(0).map_err(read)?;
        let id: u64 = row.try_get(1).map_err(read)?;
        let database: Option<String> = row.try_get(2).map_err(read)?;
        // A server whose default is autocommit off starts in manual mode
        // (the worker then sets the tab's mode).
        let autocommit: i64 = row.try_get(3).map_err(read)?;
        let (product, version) = product_of(&version);
        if target.agent {
            // Best effort, like `DROP_IGNORE_SPACE`: a server that refuses
            // one keeps its own value.
            let _ = sqlx::raw_sql(agent_limits(product))
                .execute(&mut conn)
                .await;
        }
        // `KILL QUERY` needs no database: the side connection opens none,
        // so one dropped since (the session's own, after a `USE`) cannot
        // make the cancel fail.
        let mut side_target = target.duplicate();
        side_target.database = None;
        if let ConnectionParams::Network { database, .. } = &mut side_target.config.params {
            *database = None;
        }
        let side = Side {
            target: Arc::new(side_target),
            id,
        };
        Ok(Box::new(MySqlSession {
            conn,
            version: ServerVersion::new(product, version),
            database,
            tracker: Tracker::new(product, mode_of(autocommit)),
            sync_pending: false,
            tx_uncertain: false,
            database_unknown: false,
            side: Arc::new(side),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            read_only: target.read_only,
            agent: target.agent || target.read_only,
        }))
    }
}

/// What sets the lock limits of an agent session on `product` (see the
/// module docs): lock waits of at most 10 seconds and, on MariaDB, idle
/// transactions ended after 10 minutes, each only where the session's
/// value is looser (an idle timeout of 0 is off). The `CAST`: MySQL
/// refuses `LEAST` of the unsigned variable and a literal, typed as a
/// decimal, as the variable's value (`ER_WRONG_TYPE_FOR_VAR`).
fn agent_limits(product: Product) -> &'static str {
    match product {
        Product::Mariadb => {
            "SET SESSION innodb_lock_wait_timeout = \
             CAST(LEAST(@@SESSION.innodb_lock_wait_timeout, 10) AS UNSIGNED), \
             SESSION lock_wait_timeout = CAST(LEAST(@@SESSION.lock_wait_timeout, 10) AS UNSIGNED), \
             SESSION idle_transaction_timeout = CAST(IF(@@SESSION.idle_transaction_timeout = 0, \
             600, LEAST(@@SESSION.idle_transaction_timeout, 600)) AS UNSIGNED)"
        }
        _ => {
            "SET SESSION innodb_lock_wait_timeout = \
             CAST(LEAST(@@SESSION.innodb_lock_wait_timeout, 10) AS UNSIGNED), \
             SESSION lock_wait_timeout = CAST(LEAST(@@SESSION.lock_wait_timeout, 10) AS UNSIGNED)"
        }
    }
}

/// `mode` (a `sql_mode` value) without [`UNPINNED_MODES`].
fn pinned_sql_mode(mode: &str) -> String {
    mode.split(',')
        .filter(|m| {
            let m = m.trim();
            !m.is_empty() && !UNPINNED_MODES.iter().any(|u| u.eq_ignore_ascii_case(m))
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Takes [`UNPINNED_MODES`] out of the session's `sql_mode` (an agent
/// session, see the module docs) and checks the server did: fails when
/// the mode still has `ANSI_QUOTES` or `NO_BACKSLASH_ESCAPES`.
async fn pin_sql_mode(conn: &mut MySqlConnection) -> Result<(), sqlx::Error> {
    let mode: String = sqlx::query_scalar("SELECT @@SESSION.sql_mode")
        .fetch_one(&mut *conn)
        .await?;
    let pinned = pinned_sql_mode(&mode);
    if pinned != mode {
        sqlx::query("SET SESSION sql_mode = ?")
            .bind(pinned)
            .execute(&mut *conn)
            .await?;
    }
    let now: String = sqlx::query_scalar("SELECT @@SESSION.sql_mode")
        .fetch_one(&mut *conn)
        .await?;
    if now
        .split(',')
        .any(|m| m == "ANSI_QUOTES" || m == "NO_BACKSLASH_ESCAPES")
    {
        return Err(sqlx::Error::Protocol(format!(
            "the server keeps sql_mode {now}, which the AI agent's sessions cannot follow"
        )));
    }
    Ok(())
}

/// How the value of a column converts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// From its text, by [`net::text_value`].
    Text(TextType),
    /// The bytes as they came.
    Bytes,
    /// Binary data shown in hex as [`Value::Other`]: bits (`BIT(n)`) and
    /// geometry (SRID + WKB).
    Hex,
}

/// The string types (character or binary, by collation).
const STRING_TYPES: [&str; 12] = [
    "CHAR",
    "VARCHAR",
    "BINARY",
    "VARBINARY",
    "TINYTEXT",
    "TEXT",
    "MEDIUMTEXT",
    "LONGTEXT",
    "TINYBLOB",
    "BLOB",
    "MEDIUMBLOB",
    "LONGBLOB",
];

/// Whether a string type holds binary data: its collation is `binary`.
/// (The column's BINARY flag also marks text in a `*_bin` collation, so
/// sqlx's type name alone cannot tell.)
fn is_binary(ty: &MySqlTypeInfo) -> bool {
    !<str as Type<MySql>>::compatible(ty)
}

/// How a column of type `ty` converts, by its type name.
fn kind_of(ty: &MySqlTypeInfo) -> Kind {
    let name = ty.name();
    if name.ends_with(" UNSIGNED") {
        return Kind::Text(TextType::UInt);
    }
    match name {
        // `BOOLEAN` is `TINYINT(1)`: an integer, as the server says.
        "BOOLEAN" | "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" | "YEAR" => {
            Kind::Text(TextType::Int)
        }
        "DECIMAL" => Kind::Text(TextType::Decimal),
        "FLOAT" | "DOUBLE" => Kind::Text(TextType::Float),
        "JSON" => Kind::Text(TextType::Json),
        "DATE" => Kind::Text(TextType::Date),
        "TIME" => Kind::Text(TextType::Time),
        "DATETIME" | "TIMESTAMP" => Kind::Text(TextType::Timestamp),
        "BIT" | "GEOMETRY" => Kind::Hex,
        "VECTOR" | "NULL" => Kind::Text(TextType::Other),
        n if STRING_TYPES.contains(&n) && is_binary(ty) => Kind::Bytes,
        // Character strings, ENUM and SET.
        _ => Kind::Text(TextType::Text),
    }
}

/// The name shown for a column type: sqlx's, except that text in a
/// `*_bin` collation keeps its text name (sqlx calls it binary).
fn type_name(ty: &MySqlTypeInfo) -> String {
    let name = ty.name();
    if is_binary(ty) {
        return name.to_string();
    }
    match name {
        "BINARY" => "CHAR",
        "VARBINARY" => "VARCHAR",
        "TINYBLOB" => "TINYTEXT",
        "BLOB" => "TEXT",
        "MEDIUMBLOB" => "MEDIUMTEXT",
        "LONGBLOB" => "LONGTEXT",
        other => other,
    }
    .to_string()
}

/// `0x` and the hex digits of `bytes`.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(2 + bytes.len() * 2);
    out.push_str("0x");
    for b in bytes {
        // Writing to a String cannot fail.
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Converts the bytes of a value of kind `kind`. Text that is not UTF-8
/// (WKB geometry, say) shows in hex as [`Value::Other`].
fn cell(kind: Kind, bytes: &[u8]) -> Value {
    match kind {
        Kind::Bytes => Value::Bytes(bytes.to_vec()),
        Kind::Hex => Value::Other(hex(bytes)),
        Kind::Text(t) => match std::str::from_utf8(bytes) {
            Ok(s) => net::text_value(t, s),
            Err(_) => Value::Other(hex(bytes)),
        },
    }
}

fn columns_of(row: &MySqlRow) -> Vec<Column> {
    row.columns()
        .iter()
        .map(|c| Column {
            name: c.name().to_string(),
            type_name: type_name(c.type_info()),
        })
        .collect()
}

/// The values of `row`, converted from the text protocol.
fn row_values(row: &MySqlRow) -> Vec<Value> {
    (0..row.len())
        .map(|i| {
            let kind = match row.try_get_raw(i) {
                Ok(raw) if raw.is_null() => return Value::Null,
                Ok(raw) => kind_of(&raw.type_info()),
                Err(e) => return Value::Other(format!("<undecodable: {e}>")),
            };
            // `&[u8]` takes the value's bytes as they are, whatever the type.
            match row.try_get_unchecked::<&[u8], _>(i) {
                Ok(bytes) => cell(kind, bytes),
                Err(e) => Value::Other(format!("<undecodable: {e}>")),
            }
        })
        .collect()
}

/// Sends `msg`; `false` when the consumer is gone.
async fn send(sink: &RowSink, msg: SinkMsg) -> bool {
    sink.send(msg).await.is_ok()
}

/// Runs `sql` on `conn`, streaming its first result set into `sink`. The
/// result sets after the first are read and dropped. Once the consumer is
/// gone, the rest of the result is read and dropped (never cancelled:
/// that is the worker's call).
async fn stream(
    conn: &mut MySqlConnection,
    sql: &str,
    sink: &RowSink,
) -> Result<ExecSummary, sqlx::Error> {
    let kind = classify(sql, Dialect::Mysql);
    let mut columns_sent = false;
    let mut batch: Vec<Vec<Value>> = Vec::with_capacity(BATCH_SIZE);
    let mut rows_affected: u64 = 0;
    let mut closed = false;
    // Result sets and OK packets seen: each result set ends with one, and
    // a statement with several result sets (a `CALL`) ends with an OK of
    // its own after them.
    let mut ends: usize = 0;
    {
        let mut results = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).fetch_many(&mut *conn);
        while let Some(item) = results.next().await {
            // sqlx reads buffered rows without yielding: give the runtime
            // back now and then, or a task spawned from here (a cancel
            // request) could wait behind millions of rows.
            tokio::task::coop::consume_budget().await;
            match item? {
                Either::Left(done) => {
                    rows_affected += done.rows_affected();
                    ends += 1;
                    if ends == 1 && !closed && !batch.is_empty() {
                        // The first result set is complete: show it while
                        // the others are read.
                        closed = !send(sink, SinkMsg::Rows(std::mem::take(&mut batch))).await;
                    }
                }
                Either::Right(_) if closed || ends > 0 => {}
                Either::Right(row) => {
                    if !columns_sent {
                        columns_sent = true;
                        closed = !send(sink, SinkMsg::Columns(columns_of(&row))).await;
                        if closed {
                            continue;
                        }
                    }
                    batch.push(row_values(&row));
                    if batch.len() >= BATCH_SIZE {
                        closed = !send(sink, SinkMsg::Rows(std::mem::take(&mut batch))).await;
                    }
                }
            }
        }
    }
    if !closed {
        if !batch.is_empty() {
            send(sink, SinkMsg::Rows(batch)).await;
        } else if !columns_sent && ends <= 1 && may_return_rows(sql, kind) {
            // No rows: ask for the column list (a prepare of the
            // statement, which does not run it). Best effort.
            if let Ok(stmt) = (&mut *conn)
                .prepare(sqlx::AssertSqlSafe(sql.to_owned()).into_sql_str())
                .await
            {
                if !stmt.columns().is_empty() {
                    let cols = stmt
                        .columns()
                        .iter()
                        .map(|c| Column {
                            name: c.name().to_string(),
                            type_name: type_name(c.type_info()),
                        })
                        .collect();
                    send(sink, SinkMsg::Columns(cols)).await;
                }
            }
        }
    }
    let rows_affected = matches!(
        kind,
        StatementKind::Insert | StatementKind::Update | StatementKind::Delete
    )
    .then_some(rows_affected);
    Ok(ExecSummary {
        kind,
        rows_affected,
        // Result sets beyond the first; the final OK is not one.
        extra_results: ends.saturating_sub(2),
    })
}

/// The upper-cased keywords and identifiers of `sql`, in order.
fn words(sql: &str) -> Vec<String> {
    net::words(sql, Dialect::Mysql)
}

/// Whether the words `w` of an unclassified statement start one that
/// returns rows: `DESCRIBE`/`DESC`, `HELP`, `TABLE`, `HANDLER ... READ`,
/// `XA RECOVER`, and `CHECK`/`ANALYZE`/`OPTIMIZE`/`REPAIR`/`CHECKSUM
/// TABLE` (`ANALYZE` classifies as DDL here and never gets this far).
/// Never `CALL`, whose result sets a prepare does not describe.
fn returns_rows(w: &[String]) -> bool {
    let at = |i: usize| w.get(i).map_or("", String::as_str);
    match at(0) {
        "DESCRIBE" | "DESC" | "HELP" | "TABLE" => true,
        "HANDLER" => w.iter().any(|x| x == "READ"),
        "XA" => at(1) == "RECOVER",
        // `TABLE` may follow `NO_WRITE_TO_BINLOG` or `LOCAL`.
        "CHECK" | "ANALYZE" | "OPTIMIZE" | "REPAIR" | "CHECKSUM" => w
            .iter()
            .skip(1)
            .take(2)
            .any(|x| x == "TABLE" || x == "TABLES"),
        _ => false,
    }
}

/// Whether `sql`, of kind `kind`, may produce a result set that came back
/// empty, so its column list is worth a prepare: a query, an unclassified
/// statement that returns rows ([`returns_rows`]), or a write with
/// `RETURNING` (MariaDB). Never plain DML, DDL, transaction control or any
/// other statement.
///
/// The prepare replaces the server's diagnostics: after an empty result
/// that got its columns this way, `@@warning_count` and `SHOW WARNINGS`
/// describe the prepare, not the statement. Column headers in the grid are
/// worth that for queries; every other statement keeps its diagnostics
/// (its warnings, and no error of a prepare the server refuses, such as
/// 1295 for `USE`).
fn may_return_rows(sql: &str, kind: StatementKind) -> bool {
    match kind {
        StatementKind::Select => true,
        StatementKind::Other => returns_rows(&words(sql)),
        StatementKind::Insert | StatementKind::Update | StatementKind::Delete => {
            words(sql).iter().any(|w| w == "RETURNING")
        }
        StatementKind::Ddl | StatementKind::Transaction | StatementKind::Explain => false,
    }
}

/// How to explain a statement on server `version` (design §6.3): the
/// prefix put before it, the format of what comes back, and what the plan
/// lacks.
///
/// MySQL 8.0.18 and later: `EXPLAIN FORMAT=TREE`, and `EXPLAIN ANALYZE`.
/// 8.0.16 and 8.0.17 have the tree but no ANALYZE: the estimate, with
/// [`PlanNote::NoAnalyze`]. Older servers (or a version that cannot be
/// read) only have `EXPLAIN FORMAT=JSON`, shown as text
/// ([`PlanNote::NoTree`]). MariaDB: `EXPLAIN FORMAT=JSON`, and `ANALYZE
/// FORMAT=JSON`. A statement the MySQL tree cannot show gets the JSON form
/// afterwards, in the session's `explain`.
pub fn explain_form(version: &ServerVersion, analyze: bool) -> (String, PlanFormat, Vec<PlanNote>) {
    let no_analyze = || {
        if analyze {
            vec![PlanNote::NoAnalyze]
        } else {
            Vec::new()
        }
    };
    let (prefix, format, notes) = match (version.product, version.numeric) {
        (Product::Mariadb, _) if analyze => {
            ("ANALYZE FORMAT=JSON ", PlanFormat::MariadbJson, Vec::new())
        }
        (Product::Mariadb, _) => (JSON_PREFIX, PlanFormat::MariadbJson, Vec::new()),
        (_, Some(v)) if v >= (8, 0, 18) && analyze => {
            ("EXPLAIN ANALYZE ", PlanFormat::MysqlTree, Vec::new())
        }
        (_, Some(v)) if v >= (8, 0, 16) => {
            ("EXPLAIN FORMAT=TREE ", PlanFormat::MysqlTree, no_analyze())
        }
        _ => {
            let mut notes = no_analyze();
            notes.push(PlanNote::NoTree);
            (JSON_PREFIX, PlanFormat::MysqlJson, notes)
        }
    };
    (prefix.to_string(), format, notes)
}

/// The prefix of MySQL's `EXPLAIN FORMAT=JSON`: on servers without the
/// tree, and for statements the tree cannot show (see
/// [`tree_unavailable`]). It holds no line break, as every prefix of
/// [`explain_form`].
const JSON_PREFIX: &str = "EXPLAIN FORMAT=JSON ";

/// What MySQL answers, in place of a tree, to `EXPLAIN FORMAT=TREE` and
/// `EXPLAIN ANALYZE` of a statement its iterator executor does not run
/// (single-table `UPDATE` and `DELETE`, and on 8.0 `INSERT ... VALUES`).
const NOT_EXECUTABLE: &str = "<not executable by iterator executor>";

/// Whether tree text `text` is only [`NOT_EXECUTABLE`] (8.0), or that
/// message as a node (`-> ` before it, 8.4): the server ran nothing and
/// has no tree for the statement, but `EXPLAIN FORMAT=JSON` has its plan.
fn tree_unavailable(text: &str) -> bool {
    let text = text.trim();
    text.strip_prefix("->").unwrap_or(text).trim() == NOT_EXECUTABLE
}

/// The notes of the JSON plan asked for when the tree was unavailable:
/// `notes` of the tree form plus [`PlanNote::NoAnalyze`] when ANALYZE was
/// asked for (the JSON form measures nothing). [`PlanNote::NoTree`] is
/// added by [`crate::plan::parse`].
fn json_fallback_notes(notes: &[PlanNote], analyze: bool) -> Vec<PlanNote> {
    let mut notes = notes.to_vec();
    if analyze && !notes.contains(&PlanNote::NoAnalyze) {
        notes.push(PlanNote::NoAnalyze);
    }
    notes
}

/// Runs EXPLAIN statement `sql` and returns its output: the text of each
/// row's first cell, joined with line breaks (one row on every server).
async fn plan_text(conn: &mut MySqlConnection, sql: &str) -> Result<String, sqlx::Error> {
    let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_all(&mut *conn)
        .await?;
    let lines: Vec<String> = rows
        .iter()
        .map(|row| match row.try_get_unchecked::<Option<&[u8]>, _>(0) {
            Ok(Some(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
            _ => String::new(),
        })
        .collect();
    Ok(lines.join("\n"))
}

/// The byte offset in `sql` of the line a MySQL error `message` points at:
/// MySQL ends syntax errors with `at line N` (1-based, counting the lines
/// of the statement as sent). `None` without such an ending, or when `sql`
/// has no line `N`.
fn error_line_to_byte(sql: &str, message: &str) -> Option<usize> {
    let (_, n) = message.trim_end().rsplit_once("at line ")?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match n.parse::<usize>().ok()? {
        0 => None,
        1 => Some(0),
        line => sql.match_indices('\n').nth(line - 2).map(|(i, _)| i + 1),
    }
}

/// The transaction mode an `@@autocommit` value means.
fn mode_of(autocommit: i64) -> TxMode {
    if autocommit == 0 {
        TxMode::Manual
    } else {
        TxMode::Auto
    }
}

/// What a sync read back, against what the session knew: the mode
/// (`autocommit`) and the database only when they changed, and the
/// transaction state only when the server reports it (`in_transaction`,
/// MariaDB).
fn synced_state(
    mode: TxMode,
    current: Option<&str>,
    autocommit: i64,
    database: Option<String>,
    in_transaction: Option<i64>,
) -> SyncedState {
    let server_mode = mode_of(autocommit);
    SyncedState {
        tx: in_transaction.map(|n| if n == 0 { TxState::Idle } else { TxState::Open }),
        mode: (server_mode != mode).then_some(server_mode),
        database: database.filter(|d| Some(d.as_str()) != current),
    }
}

/// `USE` of database `db`, its name quoted (backticks doubled).
fn use_sql(db: &str) -> String {
    format!("USE `{}`", db.replace('`', "``"))
}

/// What a sync reads on MySQL.
const SYNC_SQL: &str = "SELECT CAST(@@autocommit AS SIGNED), DATABASE()";
/// What a sync reads on MariaDB, which also knows whether a transaction
/// is open.
const SYNC_SQL_MARIADB: &str =
    "SELECT CAST(@@autocommit AS SIGNED), DATABASE(), CAST(@@in_transaction AS SIGNED)";

/// User schemas: none of the system ones.
const SCHEMAS_SQL: &str = "SELECT SCHEMA_NAME FROM information_schema.SCHEMATA \
     WHERE SCHEMA_NAME NOT IN ('mysql', 'sys', 'performance_schema', 'information_schema') \
     ORDER BY CAST(SCHEMA_NAME AS BINARY)";

/// Tables and views of schema `?`.
const TABLES_SQL: &str = "SELECT TABLE_NAME, TABLE_TYPE FROM information_schema.TABLES \
     WHERE TABLE_SCHEMA = ? ORDER BY CAST(TABLE_NAME AS BINARY)";

/// The type of table `?` (name) in schema `?` (bound schema first).
const TABLE_SQL: &str = "SELECT TABLE_TYPE FROM information_schema.TABLES \
     WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?";

/// Columns of table `?` in schema `?` (bound schema first), in order:
/// full type, nullability and `EXTRA` (which says whether it is generated).
const COLUMNS_SQL: &str = "SELECT COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, EXTRA \
     FROM information_schema.COLUMNS \
     WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION";

/// Columns of every table and view of schema `?`, in order, with the
/// table's name first: name, full type, nullability, whether the column
/// is in the primary key, and whether it is generated.
const SCHEMA_COLUMNS_SQL: &str = "SELECT TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, \
     CAST(COLUMN_KEY = 'PRI' AS SIGNED), CAST(EXTRA LIKE '%GENERATED%' AS SIGNED) \
     FROM information_schema.COLUMNS \
     WHERE TABLE_SCHEMA = ? ORDER BY CAST(TABLE_NAME AS BINARY), ORDINAL_POSITION";

/// Index key parts of table `?` in schema `?` (bound schema first), each
/// index's parts in order. A functional key part (MySQL 8.0.13+) has no
/// column: it shows as its expression.
macro_rules! indexes_sql {
    ($column:literal) => {
        concat!(
            "SELECT INDEX_NAME, CAST(NON_UNIQUE AS SIGNED), ",
            $column,
            " FROM information_schema.STATISTICS \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? \
             ORDER BY CAST(INDEX_NAME AS BINARY), SEQ_IN_INDEX"
        )
    };
}

/// [`indexes_sql`] for servers with `STATISTICS.EXPRESSION`.
const INDEXES_SQL_EXPRESSION: &str = indexes_sql!("COALESCE(COLUMN_NAME, EXPRESSION)");
/// [`indexes_sql`] for the others (MariaDB, MySQL before 8.0.13).
const INDEXES_SQL: &str = indexes_sql!("COLUMN_NAME");

/// Foreign key columns matching `$filter` (bound after the schema, which
/// both tables are also filtered on so the server reads only that
/// schema), each constraint's columns in order. Only key columns that
/// reference a table count: a unique key of the same table may carry the
/// constraint's name.
macro_rules! fk_sql {
    ($filter:literal) => {
        concat!(
            "SELECT k.CONSTRAINT_NAME, k.TABLE_NAME, k.COLUMN_NAME, \
             k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, k.REFERENCED_COLUMN_NAME \
             FROM information_schema.KEY_COLUMN_USAGE k \
             JOIN information_schema.REFERENTIAL_CONSTRAINTS r \
               ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA \
              AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME \
              AND r.TABLE_NAME = k.TABLE_NAME \
             WHERE k.TABLE_SCHEMA = ? AND r.CONSTRAINT_SCHEMA = ? \
               AND k.REFERENCED_TABLE_NAME IS NOT NULL",
            $filter,
            " ORDER BY CAST(k.TABLE_NAME AS BINARY), CAST(k.CONSTRAINT_NAME AS BINARY), \
             k.ORDINAL_POSITION"
        )
    };
}

/// Foreign keys of the tables of schema `?` (bound twice).
const SCHEMA_FKS_SQL: &str = fk_sql!("");
/// Foreign keys of table `?` in schema `?` (schema twice, then the table
/// twice).
const TABLE_FKS_SQL: &str = fk_sql!(" AND k.TABLE_NAME = ? AND r.TABLE_NAME = ?");

/// The kind of a `TABLE_TYPE`: views (`VIEW`, `SYSTEM VIEW`) are views,
/// everything else (`BASE TABLE`, MariaDB's `SEQUENCE` ...) a table.
fn table_type(t: &str) -> TableType {
    match t {
        "VIEW" | "SYSTEM VIEW" => TableType::View,
        _ => TableType::Table,
    }
}

/// Whether a column's `EXTRA` marks it generated (`VIRTUAL GENERATED`,
/// `STORED GENERATED`); a default expression (MySQL's
/// `DEFAULT_GENERATED`) does not.
fn is_generated(extra: &str) -> bool {
    extra
        .split_whitespace()
        .any(|w| w.eq_ignore_ascii_case("GENERATED"))
}

/// A row of [`fk_sql`]: constraint, table, column, referenced schema,
/// table and column.
type FkRow = (String, String, String, String, String, String);

/// Groups the rows of [`fk_sql`] of schema `schema` into foreign keys.
fn foreign_keys_of(schema: &str, rows: Vec<FkRow>) -> Vec<ForeignKey> {
    let mut out: Vec<ForeignKey> = Vec::new();
    for (name, table, column, to_schema, to_table, to_column) in rows {
        match out.last_mut() {
            Some(fk) if fk.name.as_deref() == Some(name.as_str()) && fk.from_table == table => {
                fk.from_columns.push(column);
                fk.to_columns.push(to_column);
            }
            _ => out.push(ForeignKey {
                name: Some(name),
                from_schema: schema.to_string(),
                from_table: table,
                from_columns: vec![column],
                to_schema,
                to_table,
                to_columns: vec![to_column],
            }),
        }
    }
    out
}

/// Groups the rows of [`indexes_sql`] (name, non-unique, column) into
/// indexes.
fn indexes_of(rows: Vec<(String, i64, Option<String>)>) -> Vec<IndexInfo> {
    let mut out: Vec<IndexInfo> = Vec::new();
    for (name, non_unique, column) in rows {
        let column = column.unwrap_or_default();
        match out.last_mut() {
            Some(ix) if ix.name == name => ix.columns.push(column),
            _ => out.push(IndexInfo {
                name,
                columns: vec![column],
                unique: non_unique == 0,
                ..Default::default()
            }),
        }
    }
    out
}

/// The name of the primary key's index.
const PRIMARY: &str = "PRIMARY";

async fn query_schemas(conn: &mut MySqlConnection) -> Result<Vec<SchemaInfo>, sqlx::Error> {
    let names: Vec<String> = sqlx::query_scalar(SCHEMAS_SQL).fetch_all(conn).await?;
    Ok(names.into_iter().map(|name| SchemaInfo { name }).collect())
}

async fn query_tables(
    conn: &mut MySqlConnection,
    schema: &str,
) -> Result<Vec<TableInfo>, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as(TABLES_SQL)
        .bind(schema)
        .fetch_all(conn)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(name, kind)| TableInfo {
            schema: schema.to_string(),
            name,
            kind: table_type(&kind),
            partition_of: None,
        })
        .collect())
}

/// The session's current database, as the search path: empty when there is
/// none.
async fn query_search_path(conn: &mut MySqlConnection) -> Result<Vec<String>, sqlx::Error> {
    let db: Option<String> = sqlx::query_scalar("SELECT DATABASE()")
        .fetch_one(conn)
        .await?;
    Ok(db.into_iter().collect())
}

async fn query_schema_columns(
    conn: &mut MySqlConnection,
    schema: &str,
) -> Result<Vec<TableColumns>, sqlx::Error> {
    let rows: Vec<(String, String, String, String, i64, i64)> = sqlx::query_as(SCHEMA_COLUMNS_SQL)
        .bind(schema)
        .fetch_all(conn)
        .await?;
    let mut out: Vec<TableColumns> = Vec::new();
    for (table, name, type_name, nullable, primary_key, generated) in rows {
        if out.last().is_none_or(|t| t.table != table) {
            out.push(TableColumns {
                table,
                columns: Vec::new(),
            });
        }
        if let Some(t) = out.last_mut() {
            t.columns.push(ColumnInfo {
                name,
                type_name,
                nullable: nullable == "YES",
                primary_key: primary_key != 0,
                generated: generated != 0,
            });
        }
    }
    Ok(out)
}

async fn query_schema_fks(
    conn: &mut MySqlConnection,
    schema: &str,
) -> Result<Vec<ForeignKey>, sqlx::Error> {
    let rows: Vec<FkRow> = sqlx::query_as(SCHEMA_FKS_SQL)
        .bind(schema)
        .bind(schema)
        .fetch_all(conn)
        .await?;
    Ok(foreign_keys_of(schema, rows))
}

/// Describes `schema`.`table`; `Ok(None)` when there is no such table.
/// `expression`: the server has `STATISTICS.EXPRESSION`.
async fn query_table(
    conn: &mut MySqlConnection,
    schema: &str,
    table: &str,
    expression: bool,
) -> Result<Option<TableDetail>, sqlx::Error> {
    let kind: Option<String> = sqlx::query_scalar(TABLE_SQL)
        .bind(schema)
        .bind(table)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(kind) = kind else {
        return Ok(None);
    };
    let columns: Vec<(String, String, String, String)> = sqlx::query_as(COLUMNS_SQL)
        .bind(schema)
        .bind(table)
        .fetch_all(&mut *conn)
        .await?;
    let indexes_sql = if expression {
        INDEXES_SQL_EXPRESSION
    } else {
        INDEXES_SQL
    };
    let indexes = indexes_of(
        sqlx::query_as(indexes_sql)
            .bind(schema)
            .bind(table)
            .fetch_all(&mut *conn)
            .await?,
    );
    let fks: Vec<FkRow> = sqlx::query_as(TABLE_FKS_SQL)
        .bind(schema)
        .bind(schema)
        .bind(table)
        .bind(table)
        .fetch_all(&mut *conn)
        .await?;
    let primary: &[String] = indexes
        .iter()
        .find(|ix| ix.name == PRIMARY)
        .map_or(&[], |ix| &ix.columns);
    let columns = columns
        .into_iter()
        .map(|(name, type_name, nullable, extra)| ColumnInfo {
            primary_key: primary.contains(&name),
            name,
            type_name,
            nullable: nullable == "YES",
            generated: is_generated(&extra),
        })
        .collect();
    Ok(Some(TableDetail {
        table: TableInfo {
            schema: schema.to_string(),
            name: table.to_string(),
            kind: table_type(&kind),
            partition_of: None,
        },
        columns,
        indexes,
        foreign_keys: foreign_keys_of(schema, fks),
    }))
}

#[async_trait]
impl net::TxControl for MySqlSession {
    fn tracker(&mut self) -> &mut Tracker {
        &mut self.tracker
    }

    async fn control(&mut self, sql: &'static str) -> Result<(), DbError> {
        self.command(sql).await
    }
}

impl MySqlSession {
    /// The password filter for messages from this session.
    fn secret(&self) -> Option<&Secret> {
        self.side.target.password.as_ref()
    }

    /// Maps an error of running `sql`.
    fn map_err(&self, e: sqlx::Error, sql: &str) -> DbError {
        let redact = |m: &str| net::redact(m, self.secret());
        if is_connection_lost(&e, self.version.product) {
            let msg = match &e {
                sqlx::Error::Database(db) => db.message().to_string(),
                e => e.to_string(),
            };
            return DbError::ConnectionLost(redact(&msg));
        }
        let sqlx::Error::Database(db) = &e else {
            return DbError::Query {
                message: redact(&e.to_string()),
                position: None,
            };
        };
        if error_number(&e).is_some_and(|n| INTERRUPTED.contains(&n))
            && self.cancel_requested.load(Ordering::SeqCst)
        {
            return DbError::Cancelled;
        }
        DbError::Query {
            message: redact(db.message()),
            position: error_line_to_byte(sql, db.message()),
        }
    }

    /// Maps an error of an internal query.
    fn meta_err(&self, e: sqlx::Error) -> DbError {
        net::meta_err(self.map_err(e, ""))
    }

    /// Runs session command `sql` (not a user statement) through the text
    /// protocol. A lost connection is recorded (no transaction is left).
    async fn command(&mut self, sql: &str) -> Result<(), DbError> {
        self.cancel_requested.store(false, Ordering::SeqCst);
        let res = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&mut self.conn)
            .await
            .map(|_| ())
            .map_err(|e| self.meta_err(e));
        if matches!(res, Err(DbError::ConnectionLost(_))) {
            self.tracker.after(sql, false, true);
        }
        res
    }

    /// Opens the wrapper of an EXPLAIN (design §6.3) and says how to undo
    /// it. The server decides, not the tracker: a [`net::EXPLAIN_SAVEPOINT`]
    /// that a `ROLLBACK TO` still finds means a transaction is open (or
    /// autocommit is off, where the savepoint started one), and the
    /// EXPLAIN runs under it. Otherwise (`1305`) none is open with
    /// autocommit on, the only case where `START TRANSACTION` is safe: with
    /// a transaction open it would commit it. This also covers what the
    /// tracker cannot know, such as a transaction a `CALL` left open.
    ///
    /// On failure nothing is left to undo (a MySQL error does not end the
    /// transaction), unless the connection was lost.
    async fn explain_begin(&mut self) -> Result<net::ExplainUndo, DbError> {
        use net::ExplainControl as _;
        let res = async {
            self.internal(net::EXPLAIN_SAVEPOINT).await?;
            match sqlx::raw_sql(net::EXPLAIN_ROLLBACK_TO)
                .execute(&mut self.conn)
                .await
            {
                // The savepoint lives: in manual mode with no transaction
                // of the user's, the one it started is ended afterwards.
                Ok(_)
                    if self.tracker.mode() == TxMode::Manual
                        && self.tracker.state() == TxState::Idle =>
                {
                    Ok(net::ExplainUndo::SavepointThenRollback)
                }
                Ok(_) => Ok(net::ExplainUndo::Savepoint),
                Err(e) if error_number(&e) == Some(NO_SUCH_SAVEPOINT) => {
                    if let Err(e) = self.internal("START TRANSACTION").await {
                        // Make sure nothing stays open (none was before).
                        if !matches!(e, DbError::ConnectionLost(_)) {
                            let _ = self.internal("ROLLBACK").await;
                        }
                        return Err(e);
                    }
                    Ok(net::ExplainUndo::Transaction)
                }
                Err(e) => Err(self.meta_err(e)),
            }
        }
        .await;
        let res = match res {
            Err(e) if !matches!(e, DbError::ConnectionLost(_)) => {
                self.explain_probe_cleanup().await;
                Err(e)
            }
            res => res,
        };
        if matches!(res, Err(DbError::ConnectionLost(_))) {
            self.tracker.after("", false, true);
        }
        res
    }

    /// After a probe of [`Self::explain_begin`] failed (a cancel can land
    /// on it): best effort, releases the savepoint if it exists and, in
    /// manual mode with no transaction of the user's, ends the one the
    /// savepoint may have started. The probe's error is the one reported.
    async fn explain_probe_cleanup(&mut self) {
        use net::ExplainControl as _;
        let _ = self.internal(net::EXPLAIN_RELEASE).await;
        if self.tracker.mode() == TxMode::Manual && self.tracker.state() == TxState::Idle {
            let _ = self.internal("ROLLBACK").await;
        }
    }

    /// Ends an EXPLAIN that returned `res`: undoes it (see
    /// [`net::undo_explain`]) and returns `res`, or the undo's error. The
    /// tracked state stays the user's, unless the connection was lost (no
    /// transaction then) or the undo failed: the transaction may then
    /// still hold the EXPLAIN's work, so its state becomes
    /// [`TxState::Unknown`] and a sync is asked for (MariaDB reports it).
    async fn explain_end<T>(
        &mut self,
        undo: net::ExplainUndo,
        res: Result<T, DbError>,
    ) -> Result<T, DbError> {
        let res = match net::undo_explain(self, undo, res).await {
            Ok(res) => res,
            Err(e) => {
                if !matches!(e, DbError::ConnectionLost(_)) {
                    self.tracker.apply_sync(&SyncedState {
                        tx: Some(TxState::Unknown),
                        ..SyncedState::default()
                    });
                    self.sync_pending = true;
                    self.tx_uncertain = true;
                }
                Err(e)
            }
        };
        if matches!(res, Err(DbError::ConnectionLost(_))) {
            self.tracker.after("", false, true);
        }
        res
    }

    /// [`Session::execute`] on a read-only session: `sql` between `START
    /// TRANSACTION READ ONLY` and a `ROLLBACK` run on every exit (a
    /// cancelled one is tried again, see [`net::undo_explain`]), neither told
    /// to the tracker, which stays idle. Refused before anything runs:
    /// several statements, and one whose first word is not in
    /// [`READ_ONLY_FIRST_WORDS`] (others may end the read-only transaction
    /// so that what follows runs outside it). A `USE` still asks for the
    /// sync.
    async fn execute_read_only(
        &mut self,
        sql: &str,
        sink: RowSink,
    ) -> Result<ExecSummary, DbError> {
        use net::ExplainControl as _;
        if net::several_statements(sql, Dialect::Mysql) {
            return Err(DbError::Unsupported(net::READ_ONLY_SEVERAL));
        }
        let first = words(sql).into_iter().next();
        if !first
            .as_deref()
            .is_some_and(|w| READ_ONLY_FIRST_WORDS.contains(&w))
        {
            return Err(DbError::Unsupported(READ_ONLY_STATEMENT));
        }
        let is_use = first.as_deref() == Some("USE");
        self.server_checks_one(sql).await?;
        if let Err(e) = self.internal("START TRANSACTION READ ONLY").await {
            // Make sure nothing stays open.
            if !matches!(e, DbError::ConnectionLost(_)) {
                let _ = self.internal("ROLLBACK").await;
            }
            return Err(e);
        }
        let res = stream(&mut self.conn, sql, &sink)
            .await
            .map_err(|e| self.map_err(e, sql));
        self.sync_pending = is_use;
        net::undo_explain(self, net::ExplainUndo::Transaction, res)
            .await
            .and_then(|res| res)
    }

    /// The server's own count of the statements in `sql` (an agent
    /// session): a prepare, which takes exactly one statement and runs
    /// nothing. A statement the prepared protocol does not take
    /// ([`UNSUPPORTED_PS`]) was parsed whole, so it passes; any other error
    /// is the statement's.
    async fn server_checks_one(&mut self, sql: &str) -> Result<(), DbError> {
        let res = (&mut self.conn)
            .prepare(sqlx::AssertSqlSafe(sql.to_owned()).into_sql_str())
            .await;
        match res {
            Ok(_) => Ok(()),
            Err(e) if error_number(&e) == Some(UNSUPPORTED_PS) => Ok(()),
            Err(e) => {
                let e = self.map_err(e, sql);
                if matches!(e, DbError::ConnectionLost(_)) && !self.read_only {
                    self.tracker.after(sql, false, true);
                }
                Err(e)
            }
        }
    }

    /// Prepares a metadata lookup.
    fn meta_begin(&mut self) {
        self.cancel_requested.store(false, Ordering::SeqCst);
    }

    /// Ends a metadata lookup that returned `res`. In manual mode with no
    /// transaction open, the transaction the lookup may have started on
    /// the server (with its snapshot, on MySQL) is rolled back.
    async fn meta_end<T>(&mut self, res: Result<T, sqlx::Error>) -> Result<T, DbError> {
        let res = res.map_err(|e| self.meta_err(e));
        if matches!(res, Err(DbError::ConnectionLost(_))) {
            return res;
        }
        if self.tracker.mode() == TxMode::Manual && self.tracker.state() == TxState::Idle {
            if let Err(e) = self.command("ROLLBACK").await {
                return res.and(Err(e));
            }
        }
        res
    }
}

#[async_trait]
impl net::ExplainControl for MySqlSession {
    /// Unlike `MySqlSession::command`, keeps the cancel flag: a late
    /// `KILL QUERY` that hits the undo is then known as the user's.
    async fn internal(&mut self, sql: &str) -> Result<(), DbError> {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&mut self.conn)
            .await
            .map(|_| ())
            .map_err(|e| self.meta_err(e))
    }
}

#[async_trait]
impl Session for MySqlSession {
    /// Manual mode is the server's `autocommit = 0`, so the tracker never
    /// asks for a `BEGIN` here (and the session never sends one).
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
        self.sync_pending = false;
        self.tx_uncertain = false;
        if self.read_only {
            return self.execute_read_only(sql, sink).await;
        }
        if self.tracker.before(sql) == Before::Refuse {
            return Err(DbError::Refused(Msg::TxBlocksStatement));
        }
        if self.agent {
            if net::several_statements(sql, Dialect::Mysql) {
                return Err(DbError::Unsupported(net::AGENT_SEVERAL));
            }
            self.server_checks_one(sql).await?;
        }
        self.sync_pending = self.tracker.needs_sync(sql);
        self.tx_uncertain = self.sync_pending && words(sql).first().is_none_or(|w| w != "USE");
        let res = stream(&mut self.conn, sql, &sink)
            .await
            .map_err(|e| self.map_err(e, sql));
        let lost = matches!(res, Err(DbError::ConnectionLost(_)));
        self.tracker.after(sql, res.is_ok(), lost);
        res
    }

    /// The form [`explain_form`] picks, inside `START TRANSACTION` ...
    /// `ROLLBACK` only with autocommit on and no transaction open, under
    /// the `dbtui_explain` savepoint otherwise. Non-transactional tables
    /// (MyISAM, MEMORY) are not undone.
    ///
    /// A tree the server cannot build for the statement
    /// (`tree_unavailable`: it ran nothing) is replaced, inside the same
    /// wrapper, by `EXPLAIN FORMAT=JSON`: the estimate, never measured
    /// ([`PlanNote::NoAnalyze`] when ANALYZE was asked for).
    ///
    /// Every prefix holds no line break, so the `at line N` of an error is
    /// line `N` of `sql`.
    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError> {
        if net::several_statements(sql, Dialect::Mysql) {
            return Err(DbError::Unsupported(net::SEVERAL_STATEMENTS));
        }
        self.sync_pending = false;
        self.tx_uncertain = false;
        let (prefix, format, notes) = explain_form(&self.version, analyze);
        let analyzed = analyze && !notes.contains(&PlanNote::NoAnalyze);
        let undo = self.explain_begin().await?;
        let wrapped = format!("{prefix}{sql}");
        let res = match plan_text(&mut self.conn, &wrapped).await {
            Ok(text) if format == PlanFormat::MysqlTree && tree_unavailable(&text) => {
                plan_text(&mut self.conn, &format!("{JSON_PREFIX}{sql}"))
                    .await
                    .map(|text| RawPlan {
                        format: PlanFormat::MysqlJson,
                        text,
                        analyzed: false,
                        notes: json_fallback_notes(&notes, analyze),
                    })
            }
            res => res.map(|text| RawPlan {
                format,
                text,
                analyzed,
                notes,
            }),
        }
        .map_err(|e| self.map_err(e, sql));
        let plan = self.explain_end(undo, res).await?;
        // A cancel the server answered without an error (MySQL ends a
        // killed EXPLAIN ANALYZE early and returns the partial plan) is
        // still the user's cancel.
        if self.cancel_requested.load(Ordering::SeqCst) {
            return Err(DbError::Cancelled);
        }
        Ok(plan)
    }

    fn cancel_handle(&self) -> CancelHandle {
        let kill = format!("KILL QUERY {}", self.side.id);
        net::side_cancel(
            Arc::clone(&self.side.target),
            Arc::clone(&self.cancel_requested),
            move |mut c: MySqlConnection| {
                let kill = kill.clone();
                async move {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(kill))
                        .execute(&mut c)
                        .await?;
                    c.close().await
                }
            },
        )
    }

    fn server_version(&self) -> &ServerVersion {
        &self.version
    }

    /// The "database" of MySQL is the schema.
    fn has_database_level(&self) -> bool {
        false
    }

    fn tx_state(&self) -> TxState {
        if self.read_only {
            return TxState::Idle;
        }
        self.tracker.state()
    }

    /// `SET autocommit = 0` (manual) or `= 1` (auto). Switching to auto
    /// commits an open transaction (the server does): callers confirm
    /// that with the user first.
    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError> {
        if self.read_only && mode == TxMode::Manual {
            return Err(DbError::Unsupported(net::READ_ONLY_MANUAL));
        }
        let sql = match mode {
            TxMode::Auto => "SET autocommit = 1",
            TxMode::Manual => "SET autocommit = 0",
        };
        self.command(sql).await?;
        self.tracker.set_mode(mode);
        Ok(())
    }

    async fn commit(&mut self) -> Result<(), DbError> {
        if self.read_only {
            return Ok(());
        }
        net::end_tx(self, "COMMIT").await
    }

    async fn rollback(&mut self) -> Result<(), DbError> {
        if self.read_only {
            return Ok(());
        }
        net::end_tx(self, "ROLLBACK").await
    }

    /// `USE`, with the name quoted; the transaction stays as it was.
    async fn use_database(&mut self, db: &str) -> Result<(), DbError> {
        self.command(&use_sql(db)).await?;
        self.database = Some(db.to_owned());
        self.database_unknown = false;
        Ok(())
    }

    fn current_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    /// After `CALL`, a `SET` of `autocommit` and `USE` (see
    /// [`Tracker::needs_sync`]), whether or not it succeeded; and as long as
    /// the database is not known.
    fn sync_after(&self) -> bool {
        self.sync_pending || self.database_unknown
    }

    /// Reads `@@autocommit` and `DATABASE()` (and `@@in_transaction` on
    /// MariaDB) and adopts them. On MySQL `tx` is always `None`, so the
    /// [`TxState::Unknown`] a `CALL` leaves stays. A changed autocommit
    /// flag switches the tracker's mode as [`Tracker::set_mode`] does (to
    /// autocommit: the server committed), then MariaDB's transaction state
    /// is adopted.
    ///
    /// When the read fails (the connection still up), the state after a
    /// `CALL` or a `SET` of `autocommit`, which rested on this read,
    /// becomes [`TxState::Unknown`] rather than claim what the tracker
    /// guessed; after a `USE` it stays, and the database is not known any
    /// more: the old name could be the wrong one.
    async fn sync_state(&mut self) -> Result<SyncedState, DbError> {
        self.sync_pending = false;
        self.cancel_requested.store(false, Ordering::SeqCst);
        let mariadb = self.version.product == Product::Mariadb;
        let sql = if mariadb { SYNC_SQL_MARIADB } else { SYNC_SQL };
        let read = async {
            let row = sqlx::query(sql).fetch_one(&mut self.conn).await?;
            let autocommit: i64 = row.try_get(0)?;
            let database: Option<String> = row.try_get(1)?;
            let in_transaction: Option<i64> = if mariadb { Some(row.try_get(2)?) } else { None };
            Ok::<_, sqlx::Error>((autocommit, database, in_transaction))
        };
        let (autocommit, database, in_transaction) = match read.await {
            Ok(r) => r,
            Err(e) => {
                let e = self.meta_err(e);
                // A lost connection leaves the state as it was, for the
                // worker's `tx_lost`.
                let lost = matches!(e, DbError::ConnectionLost(_));
                if !lost && self.tx_uncertain {
                    self.tracker.apply_sync(&SyncedState {
                        tx: Some(TxState::Unknown),
                        ..SyncedState::default()
                    });
                } else if !lost {
                    self.database = None;
                    self.database_unknown = true;
                }
                return Err(e);
            }
        };
        let synced = synced_state(
            self.tracker.mode(),
            self.database.as_deref(),
            autocommit,
            database.clone(),
            in_transaction,
        );
        if let Some(m) = synced.mode {
            self.tracker.set_mode(m);
        }
        self.tracker.apply_sync(&synced);
        self.database = database;
        self.database_unknown = false;
        Ok(synced)
    }

    /// `KILL QUERY` stops the statement, never the transaction, so a
    /// pending result is always cancelled before what is left is read.
    fn release_policy(&self, sql: &str) -> Release {
        let _ = sql;
        Release::CancelThenDrain
    }

    /// The schemas: there is no database level.
    async fn list_databases(&mut self) -> Result<Vec<String>, DbError> {
        let schemas = self.list_schemas().await?;
        Ok(schemas.into_iter().map(|s| s.name).collect())
    }

    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        self.meta_begin();
        let res = query_schemas(&mut self.conn).await;
        self.meta_end(res).await
    }

    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError> {
        self.meta_begin();
        let res = query_tables(&mut self.conn, schema).await;
        self.meta_end(res).await
    }

    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError> {
        self.meta_begin();
        let expression = self.version.product == Product::Mysql
            && self.version.numeric.is_some_and(|v| v >= (8, 0, 13));
        let res = query_table(&mut self.conn, schema, table, expression).await;
        match self.meta_end(res).await? {
            Some(detail) => Ok(detail),
            // The server's own words (`ER_NO_SUCH_TABLE`).
            None => Err(DbError::Query {
                message: format!("Table '{schema}.{table}' doesn't exist"),
                position: None,
            }),
        }
    }

    async fn foreign_keys(&mut self, schema: &str) -> Result<Vec<ForeignKey>, DbError> {
        self.meta_begin();
        let res = query_schema_fks(&mut self.conn, schema).await;
        self.meta_end(res).await
    }

    async fn search_path(&mut self) -> Result<Vec<String>, DbError> {
        self.meta_begin();
        let res = query_search_path(&mut self.conn).await;
        self.meta_end(res).await
    }

    async fn schema_columns(&mut self, schema: &str) -> Result<Vec<TableColumns>, DbError> {
        self.meta_begin();
        let res = query_schema_columns(&mut self.conn, schema).await;
        self.meta_end(res).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explain_form_by_version() {
        use PlanFormat::{MariadbJson, MysqlJson, MysqlTree};
        use PlanNote::{NoAnalyze, NoTree};
        let mysql = |v: &str| ServerVersion::new(Product::Mysql, v.into());
        let form = |v: &ServerVersion, analyze| {
            let (prefix, format, notes) = explain_form(v, analyze);
            (prefix, format, notes)
        };
        let s = |p: &str| p.to_string();
        // 8.0.18 and later: TREE, and EXPLAIN ANALYZE.
        for v in ["8.0.18", "8.4.3", "9.1.0"] {
            assert_eq!(
                form(&mysql(v), false),
                (s("EXPLAIN FORMAT=TREE "), MysqlTree, vec![])
            );
            assert_eq!(
                form(&mysql(v), true),
                (s("EXPLAIN ANALYZE "), MysqlTree, vec![])
            );
        }
        // 8.0.16 and 8.0.17: TREE, no ANALYZE.
        for v in ["8.0.16", "8.0.17"] {
            assert_eq!(
                form(&mysql(v), false),
                (s("EXPLAIN FORMAT=TREE "), MysqlTree, vec![])
            );
            assert_eq!(
                form(&mysql(v), true),
                (s("EXPLAIN FORMAT=TREE "), MysqlTree, vec![NoAnalyze])
            );
        }
        // Before 8.0.16: JSON, no tree; also for a version it cannot read.
        for v in ["8.0.15", "5.7.44", "unknown"] {
            assert_eq!(
                form(&mysql(v), false),
                (s("EXPLAIN FORMAT=JSON "), MysqlJson, vec![NoTree])
            );
            assert_eq!(
                form(&mysql(v), true),
                (
                    s("EXPLAIN FORMAT=JSON "),
                    MysqlJson,
                    vec![NoAnalyze, NoTree]
                )
            );
        }
        // MariaDB: JSON, and ANALYZE FORMAT=JSON.
        let maria = ServerVersion::new(Product::Mariadb, "10.6.12-MariaDB-1".into());
        assert_eq!(
            form(&maria, false),
            (s("EXPLAIN FORMAT=JSON "), MariadbJson, vec![])
        );
        assert_eq!(
            form(&maria, true),
            (s("ANALYZE FORMAT=JSON "), MariadbJson, vec![])
        );
    }

    #[test]
    fn tree_unavailable_detects_both_forms() {
        // 8.0 answers without the arrow, 8.4 with it; both end in a
        // line break.
        assert!(tree_unavailable("<not executable by iterator executor>\n"));
        assert!(tree_unavailable(
            "-> <not executable by iterator executor>\n"
        ));
        assert!(tree_unavailable("  <not executable by iterator executor>"));
        // A real tree, or the message inside a longer plan, is not it.
        assert!(!tree_unavailable(
            "-> Insert into t\n    -> Rows fetched before execution\n"
        ));
        assert!(!tree_unavailable(
            "-> Filter: (t.v = '<not executable by iterator executor>')\n    -> Table scan on t"
        ));
        assert!(!tree_unavailable(""));
        // The fallback's prefix keeps `at line N` on line `N` of the
        // statement.
        assert!(!JSON_PREFIX.contains('\n'));
    }

    #[test]
    fn json_fallback_adds_no_analyze_once() {
        use PlanNote::{NoAnalyze, NoTree};
        assert_eq!(json_fallback_notes(&[], false), vec![]);
        assert_eq!(json_fallback_notes(&[], true), vec![NoAnalyze]);
        // Already there (8.0.16 and 8.0.17): not twice.
        assert_eq!(json_fallback_notes(&[NoAnalyze], true), vec![NoAnalyze]);
        // NoTree is added by `plan::parse`, not here.
        assert!(!json_fallback_notes(&[], true).contains(&NoTree));
    }

    #[test]
    fn error_line_to_byte_finds_the_line_start() {
        let sql = "select 1,\n  from x";
        let msg = "You have an error in your SQL syntax; check the manual that corresponds \
                   to your MySQL server version for the right syntax to use near 'from x' at line 2";
        let p = error_line_to_byte(sql, msg).unwrap();
        assert_eq!(p, sql.find('\n').unwrap() + 1);
        assert!(sql[p..].starts_with("  from"));
        assert_eq!(
            error_line_to_byte(sql, "near 'select 1,' at line 1"),
            Some(0)
        );
        // A line past the end, line 0, and no line at all.
        assert_eq!(error_line_to_byte(sql, "near '' at line 3"), None);
        assert_eq!(error_line_to_byte(sql, "at line 0"), None);
        assert_eq!(
            error_line_to_byte(sql, "Unknown column 'x' in 'field list'"),
            None
        );
        assert_eq!(error_line_to_byte(sql, "at line 2x"), None);
    }

    #[test]
    fn product_from_the_version_string() {
        assert_eq!(product_of("8.4.3"), (Product::Mysql, "8.4.3".into()));
        assert_eq!(
            product_of("10.6.12-MariaDB-1:10.6.12+maria~ubu2004"),
            (
                Product::Mariadb,
                "10.6.12-MariaDB-1:10.6.12+maria~ubu2004".into()
            )
        );
        // The handshake form of MariaDB.
        let (product, version) = product_of("5.5.5-11.4.2-MariaDB");
        assert_eq!(product, Product::Mariadb);
        assert_eq!(
            ServerVersion::new(product, version).numeric,
            Some((11, 4, 2))
        );
    }

    fn target(database: Option<&str>, tls: TlsMode) -> ConnectTarget {
        use crate::config::connections::{ConnectionConfig, PasswordMode, TxDefault};
        ConnectTarget {
            config: ConnectionConfig {
                id: "my".into(),
                name: "my".into(),
                group: None,
                kind: DriverKind::Mysql,
                production: false,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                ai_notice_accepted_for: Vec::new(),
                params: ConnectionParams::Network {
                    host: "db.example".into(),
                    port: 3307,
                    user: "app".into(),
                    database: Some("main".into()),
                    password: PasswordMode::Keyring,
                    tls,
                    tls_ca: None,
                    ssh: None,
                    docker: None,
                    mongo: None,
                },
            },
            database: database.map(str::to_owned),
            password: None,
            timeout: std::time::Duration::from_secs(10),
            via: None,
            read_only: false,
            agent: false,
            attended: false,
            mongo: crate::config::settings::MongoSettings::default(),
        }
    }

    #[test]
    fn agent_sql_mode_drops_what_the_lexer_does_not_follow() {
        assert_eq!(
            pinned_sql_mode(
                "REAL_AS_FLOAT,PIPES_AS_CONCAT,ANSI_QUOTES,IGNORE_SPACE,\
                 ONLY_FULL_GROUP_BY,ANSI,NO_BACKSLASH_ESCAPES,STRICT_TRANS_TABLES"
            ),
            "REAL_AS_FLOAT,PIPES_AS_CONCAT,IGNORE_SPACE,ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES"
        );
        assert_eq!(
            pinned_sql_mode("PIPES_AS_CONCAT,ANSI_QUOTES,ORACLE,SIMULTANEOUS_ASSIGNMENT"),
            "PIPES_AS_CONCAT,SIMULTANEOUS_ASSIGNMENT"
        );
        assert_eq!(
            pinned_sql_mode("ansi_quotes,mssql,db2,maxdb,postgresql"),
            ""
        );
        let default = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ZERO_IN_DATE,\
                       NO_ZERO_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION";
        assert_eq!(pinned_sql_mode(default), default);
        assert_eq!(pinned_sql_mode(""), "");
    }

    #[test]
    fn options_come_from_the_connection() {
        let o = options(&target(None, TlsMode::VerifyFull)).unwrap();
        assert_eq!(o.get_host(), "db.example");
        assert_eq!(o.get_port(), 3307);
        assert_eq!(o.get_username(), "app");
        assert_eq!(o.get_database(), Some("main"));
        assert_eq!(o.get_charset(), "utf8mb4");
        assert!(matches!(o.get_ssl_mode(), MySqlSslMode::VerifyIdentity));
        // The tab's database wins over the connection's.
        let o = options(&target(Some("other"), TlsMode::Disable)).unwrap();
        assert_eq!(o.get_database(), Some("other"));
        assert!(matches!(o.get_ssl_mode(), MySqlSslMode::Disabled));
        for (tls, want) in [
            (TlsMode::Prefer, MySqlSslMode::Preferred),
            (TlsMode::Require, MySqlSslMode::Required),
            (TlsMode::VerifyCa, MySqlSslMode::VerifyCa),
        ] {
            let o = options(&target(None, tls)).unwrap();
            assert_eq!(
                std::mem::discriminant(&o.get_ssl_mode()),
                std::mem::discriminant(&want)
            );
        }
    }

    #[test]
    fn options_through_a_tunnel() {
        let dir = std::path::Path::new("/run/databasetui/t1-1");
        let mut t = target(None, TlsMode::VerifyFull);
        t.via = Some(crate::ssh::tunnel::paths_only_lease(dir, 3307));
        let o = options(&t).unwrap();
        assert_eq!(
            o.get_socket(),
            Some(&dir.join(".s.PGSQL.3307")),
            "the tunnel's socket"
        );
        // The certificate's name stays the database's host (sqlx has no
        // getter for the SNI name, set to the same).
        assert_eq!(o.get_host(), "db.example");
        assert!(matches!(o.get_ssl_mode(), MySqlSslMode::VerifyIdentity));
        assert_eq!(
            options(&target(None, TlsMode::Prefer))
                .unwrap()
                .get_socket(),
            None
        );
    }

    #[test]
    fn cells_convert_by_kind() {
        assert_eq!(cell(Kind::Text(TextType::Int), b"42"), Value::Int(42));
        assert_eq!(
            cell(Kind::Text(TextType::UInt), b"18446744073709551615"),
            Value::Decimal("18446744073709551615".into())
        );
        // Binary data is taken as it is, never as PostgreSQL's `\x` hex.
        assert_eq!(cell(Kind::Bytes, b"\\x00"), Value::Bytes(b"\\x00".to_vec()));
        assert_eq!(
            cell(Kind::Hex, &[0x01, 0xff]),
            Value::Other("0x01ff".into())
        );
        assert_eq!(
            cell(Kind::Text(TextType::Other), &[0, 0, 0, 0, 1, 0xfe]),
            Value::Other("0x0000000001fe".into())
        );
        assert_eq!(
            cell(Kind::Text(TextType::Text), "ação".as_bytes()),
            Value::Text("ação".into())
        );
    }

    #[test]
    fn describe_only_what_may_return_rows() {
        let may = |sql: &str| may_return_rows(sql, classify(sql, Dialect::Mysql));
        for sql in [
            "select 1 from dual where false",
            "show tables",
            "explain select 1",
            "delete from t returning id",
            "describe t",
            "desc t",
            "help 'select'",
            "table t",
            "handler h read first",
            "xa recover",
            "check table t",
            "optimize no_write_to_binlog table t",
            "repair local table t",
            "checksum table t",
        ] {
            assert!(may(sql), "{sql}");
        }
        for sql in [
            "call p()",
            "do sleep(0)",
            "set @x = 1",
            "use dbtui",
            "handler h open",
            "xa start 'x'",
            "flush status",
            "kill query 1",
            "delete from t",
            "create table t(id int)",
            "commit",
        ] {
            assert!(!may(sql), "{sql}");
        }
    }

    #[test]
    fn sync_reports_what_changed() {
        // Same mode and database: nothing but MariaDB's transaction state.
        assert_eq!(
            synced_state(TxMode::Auto, Some("db"), 1, Some("db".into()), None),
            SyncedState::default()
        );
        assert_eq!(
            synced_state(TxMode::Auto, Some("db"), 1, Some("db".into()), Some(1)),
            SyncedState {
                tx: Some(TxState::Open),
                ..SyncedState::default()
            }
        );
        assert_eq!(
            synced_state(TxMode::Manual, None, 0, None, Some(0)).tx,
            Some(TxState::Idle)
        );
        // A changed autocommit flag is a new mode; a changed database is
        // reported.
        assert_eq!(
            synced_state(TxMode::Auto, Some("db"), 0, Some("d2".into()), None),
            SyncedState {
                tx: None,
                mode: Some(TxMode::Manual),
                database: Some("d2".into()),
            }
        );
        assert_eq!(
            synced_state(TxMode::Manual, None, 1, None, None).mode,
            Some(TxMode::Auto)
        );
        assert_eq!(mode_of(0), TxMode::Manual);
        assert_eq!(mode_of(1), TxMode::Auto);
    }

    #[test]
    fn use_quotes_the_name() {
        assert_eq!(use_sql("dbtui"), "USE `dbtui`");
        assert_eq!(use_sql("a`b"), "USE `a``b`");
        assert_eq!(
            use_sql("x`; drop database y; `"),
            "USE `x``; drop database y; ```"
        );
    }

    #[test]
    fn metadata_rows_convert() {
        assert_eq!(table_type("BASE TABLE"), TableType::Table);
        assert_eq!(table_type("VIEW"), TableType::View);
        assert_eq!(table_type("SYSTEM VIEW"), TableType::View);
        assert_eq!(table_type("SEQUENCE"), TableType::Table);
        for extra in ["VIRTUAL GENERATED", "STORED GENERATED", "stored generated"] {
            assert!(is_generated(extra), "{extra}");
        }
        for extra in [
            "",
            "auto_increment",
            "DEFAULT_GENERATED",
            "on update CURRENT_TIMESTAMP",
        ] {
            assert!(!is_generated(extra), "{extra}");
        }
        let s = |x: &str| x.to_string();
        let ix = indexes_of(vec![
            (s("PRIMARY"), 0, Some(s("b"))),
            (s("PRIMARY"), 0, Some(s("a"))),
            (s("f"), 1, Some(s("(lower(x))"))),
            (s("u"), 0, None),
        ]);
        assert_eq!(
            ix,
            [
                IndexInfo {
                    name: s("PRIMARY"),
                    columns: vec![s("b"), s("a")],
                    unique: true,
                    ..Default::default()
                },
                IndexInfo {
                    name: s("f"),
                    columns: vec![s("(lower(x))")],
                    unique: false,
                    ..Default::default()
                },
                IndexInfo {
                    name: s("u"),
                    columns: vec![s("")],
                    unique: true,
                    ..Default::default()
                },
            ]
        );
        let row = |n: &str, t: &str, c: &str, rt: &str, rc: &str| {
            (s(n), s(t), s(c), s("o"), s(rt), s(rc))
        };
        let fks = foreign_keys_of(
            "sc",
            vec![
                row("k", "a", "x", "p", "px"),
                row("k", "a", "y", "p", "py"),
                // The same name on another table is another key.
                row("k", "b", "z", "p", "pz"),
            ],
        );
        assert_eq!(fks.len(), 2);
        assert_eq!(fks[0].from_columns, ["x", "y"]);
        assert_eq!(fks[0].to_columns, ["px", "py"]);
        assert_eq!(
            (fks[0].from_schema.as_str(), fks[0].to_schema.as_str()),
            ("sc", "o")
        );
        assert_eq!(
            (fks[1].from_table.as_str(), fks[1].to_columns.len()),
            ("b", 1)
        );
    }

    #[test]
    fn connection_lost_numbers_by_product() {
        for p in [Product::Mysql, Product::Mariadb] {
            for n in [2006, 2013, 1053] {
                assert!(lost_number(n, p), "{n} {p:?}");
            }
            assert!(!lost_number(1317, p));
        }
        assert!(lost_number(4031, Product::Mysql));
        assert!(!lost_number(4031, Product::Mariadb));
        assert!(lost_number(1927, Product::Mariadb));
        assert!(!lost_number(1927, Product::Mysql));
    }
}
