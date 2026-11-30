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
//! is marked as ([`ServerVersion::differs_from`] tells the app). The
//! transaction state is followed by a [`Tracker`]; manual mode is the
//! server's `autocommit = 0`, so the session never sends a `BEGIN` of its
//! own. A statement is cancelled with `KILL QUERY` from a short side
//! connection.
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
    Column, DriverKind, ExecSummary, ForeignKey, Product, RowSink, SchemaInfo, ServerVersion,
    SinkMsg, StatementKind, TableDetail, TableInfo, TxMode, TxState, Value,
};
use super::{CancelHandle, ConnectTarget, DbError, Driver, Release, Session};
use crate::config::connections::{ConnectionParams, TlsMode};
use crate::i18n::Msg;
use crate::secrets::Secret;
use crate::sql::{classify, Dialect};

/// Rows per [`SinkMsg::Rows`] batch.
const BATCH_SIZE: usize = 100;
/// `ER_ACCESS_DENIED_ERROR`: rejected credentials.
const ACCESS_DENIED: u16 = 1045;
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
    /// Where a cancel goes: the session's own target and connection id.
    side: Arc<Side>,
    /// Set when a cancel was requested during the current statement, so a
    /// 1317 is the user's cancel rather than someone else's `KILL QUERY`.
    cancel_requested: Arc<AtomicBool>,
}

/// What a cancel request needs; deliberately no reference to the session's
/// connection.
struct Side {
    target: ConnectTarget,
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
    Ok(opts)
}

/// Opens a connection to `target`, mapping errors (passwords filtered out).
async fn connect(target: &ConnectTarget) -> Result<MySqlConnection, DbError> {
    let opts = options(target)?;
    MySqlConnection::connect_with(&opts)
        .await
        .map_err(|e| connect_error(&e, target.password.as_ref()))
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

fn connect_error(e: &sqlx::Error, secret: Option<&Secret>) -> DbError {
    if let sqlx::Error::Database(db) = e {
        let message = net::redact(db.message(), secret);
        return match error_number(e) {
            Some(ACCESS_DENIED) => DbError::AuthFailed(message),
            _ => DbError::Connect(message),
        };
    }
    DbError::Connect(net::redact(&e.to_string(), secret))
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
        // The handshake's version is `5.5.5-10.x` on MariaDB: ask instead.
        let row = sqlx::query("SELECT VERSION(), CAST(CONNECTION_ID() AS UNSIGNED), DATABASE()")
            .fetch_one(&mut conn)
            .await
            .map_err(|e| connect_error(&e, secret))?;
        let read = |e: sqlx::Error| connect_error(&e, secret);
        let version: String = row.try_get(0).map_err(read)?;
        let id: u64 = row.try_get(1).map_err(read)?;
        let database: Option<String> = row.try_get(2).map_err(read)?;
        let (product, version) = product_of(&version);
        // `KILL QUERY` needs no database: the side connection opens none,
        // so one dropped since (the session's own, after a `USE`) cannot
        // make the cancel fail.
        let mut config = target.config.clone();
        if let ConnectionParams::Network { database, .. } = &mut config.params {
            *database = None;
        }
        let side = Side {
            target: ConnectTarget {
                config,
                database: None,
                password: secret.map(|s| Secret::new(s.expose().to_owned())),
                timeout: target.timeout,
            },
            id,
        };
        Ok(Box::new(MySqlSession {
            conn,
            version: ServerVersion::new(product, version),
            database,
            tracker: Tracker::new(product, TxMode::Auto),
            side: Arc::new(side),
            cancel_requested: Arc::new(AtomicBool::new(false)),
        }))
    }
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
        StatementKind::Ddl | StatementKind::Transaction => false,
    }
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

    /// Commits or rolls back (`sql`) unless no transaction is open.
    async fn end_tx(&mut self, sql: &'static str) -> Result<(), DbError> {
        if self.tracker.state() == TxState::Idle {
            return Ok(());
        }
        let res = sqlx::raw_sql(sql)
            .execute(&mut self.conn)
            .await
            .map(|_| ())
            .map_err(|e| self.map_err(e, sql));
        let lost = matches!(res, Err(DbError::ConnectionLost(_)));
        self.tracker.after(sql, res.is_ok(), lost);
        res
    }
}

/// Metadata of MySQL and MariaDB is not read yet.
const NO_METADATA: DbError = DbError::Unsupported("metadata of MySQL and MariaDB");

#[async_trait]
impl Session for MySqlSession {
    /// Manual mode is the server's `autocommit = 0`, so the tracker never
    /// asks for a `BEGIN` here (and the session never sends one).
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
        self.cancel_requested.store(false, Ordering::SeqCst);
        if self.tracker.before(sql) == Before::Refuse {
            return Err(DbError::Refused(Msg::TxBlocksStatement));
        }
        let res = stream(&mut self.conn, sql, &sink)
            .await
            .map_err(|e| self.map_err(e, sql));
        let lost = matches!(res, Err(DbError::ConnectionLost(_)));
        self.tracker.after(sql, res.is_ok(), lost);
        res
    }

    fn cancel_handle(&self) -> CancelHandle {
        let side = Arc::clone(&self.side);
        let requested = Arc::clone(&self.cancel_requested);
        CancelHandle::new(move || {
            requested.store(true, Ordering::SeqCst);
            let side = Arc::clone(&side);
            Box::pin(async move {
                let kill = format!("KILL QUERY {}", side.id);
                // No time limit here: the worker bounds the request.
                net::on_side_connection(&side.target, move |mut c: MySqlConnection| async move {
                    sqlx::raw_sql(sqlx::AssertSqlSafe(kill))
                        .execute(&mut c)
                        .await?;
                    c.close().await
                })
                .await
                .map_err(|e| DbError::CancelFailed(e.to_string()))
            })
        })
    }

    fn server_version(&self) -> &ServerVersion {
        &self.version
    }

    /// The "database" of MySQL is the schema.
    fn has_database_level(&self) -> bool {
        false
    }

    fn tx_state(&self) -> TxState {
        self.tracker.state()
    }

    /// Only autocommit for now: manual mode (`SET autocommit = 0`) is not
    /// wired yet.
    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError> {
        match mode {
            TxMode::Auto => {
                self.tracker.set_mode(mode);
                Ok(())
            }
            TxMode::Manual => Err(DbError::Unsupported(
                "manual transactions on MySQL and MariaDB",
            )),
        }
    }

    async fn commit(&mut self) -> Result<(), DbError> {
        self.end_tx("COMMIT").await
    }

    async fn rollback(&mut self) -> Result<(), DbError> {
        self.end_tx("ROLLBACK").await
    }

    fn current_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    /// `KILL QUERY` stops the statement, never the transaction, so a
    /// pending result is always cancelled before what is left is read.
    fn release_policy(&self, sql: &str) -> Release {
        let _ = sql;
        Release::CancelThenDrain
    }

    async fn list_databases(&mut self) -> Result<Vec<String>, DbError> {
        Err(NO_METADATA)
    }

    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        Err(NO_METADATA)
    }

    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError> {
        let _ = schema;
        Err(NO_METADATA)
    }

    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError> {
        let _ = (schema, table);
        Err(NO_METADATA)
    }

    async fn foreign_keys(&mut self, schema: &str) -> Result<Vec<ForeignKey>, DbError> {
        let _ = schema;
        Err(NO_METADATA)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                kind: DriverKind::Mysql,
                production: false,
                transactions: TxDefault::Default,
                params: ConnectionParams::Network {
                    host: "db.example".into(),
                    port: 3307,
                    user: "app".into(),
                    database: Some("main".into()),
                    password: PasswordMode::Keyring,
                    tls,
                    tls_ca: None,
                },
            },
            database: database.map(str::to_owned),
            password: None,
            timeout: std::time::Duration::from_secs(10),
        }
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
