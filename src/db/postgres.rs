//! PostgreSQL driver built on sqlx.
//!
//! User statements run through the simple query protocol
//! ([`sqlx::raw_sql`]), so every value arrives as text and is converted by
//! column type ([`net::text_value`]); internal queries are prepared with
//! parameters. The transaction state is followed by a [`Tracker`], which
//! also decides the `BEGIN` of manual mode. A statement is cancelled from a
//! short side connection running `pg_cancel_backend`.
//!
//! Metadata comes from `pg_catalog` through prepared statements with bound
//! parameters. Inside an open transaction each lookup runs under a
//! savepoint (`dbtui_meta`), so a lookup that fails is rolled back to it
//! and never aborts the user's transaction.
//!
//! The AI agent's sessions ([`ConnectTarget::agent`]) turn
//! `standard_conforming_strings` on at connect, so `\` in a `'...'` string
//! is an ordinary byte as the lexer reads it, and run one statement at a
//! time: the lexer's count first, then a Parse of the statement (the
//! extended protocol takes exactly one; it runs nothing) before it runs
//! through the simple protocol. In Free mode (manual transactions) each
//! statement inside an open transaction runs under the `dbtui_agent`
//! savepoint, released after it and rolled back to when it fails or is
//! cancelled (as psql's `ON_ERROR_ROLLBACK`): an error undoes that
//! statement only, never the agent's transaction.
//!
//! Agent sessions also bound how long they hold and wait for locks
//! (`AGENT_LIMITS`): a Free-mode transaction left idle (the user away
//! from the screen, a confirmation never answered) is ended by the server
//! after `idle_in_transaction_session_timeout`, which rolls it back and
//! closes the session, so its row locks never hold other sessions for
//! long; and a statement waiting for a lock gives up after
//! `lock_timeout`, rather than queueing others behind it. A server or role
//! that already sets a stricter value keeps it.
//!
//! Known limitation: sqlx sends `TimeZone=UTC` (and `DateStyle=ISO, MDY`)
//! in the startup packet, so `timestamptz` values show in UTC rather than
//! in the server's configured zone as psql would show them; `RESET
//! TimeZone` returns to that startup value, so there is no way back to the
//! server default from here.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use futures_util::StreamExt;
use sqlx::postgres::types::Oid;
use sqlx::postgres::{
    PgConnectOptions, PgDatabaseError, PgErrorPosition, PgRow, PgSslMode, PgTypeInfo,
};
use sqlx::{Column as _, ConnectOptions, Connection, Either, Executor, PgConnection, Row};
use sqlx::{SqlSafeStr as _, Statement as _, TypeInfo, ValueRef};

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
use crate::plan::{PlanFormat, RawPlan};
use crate::secrets::Secret;
use crate::sql::{classify, Dialect};

/// Rows per [`SinkMsg::Rows`] batch.
const BATCH_SIZE: usize = 100;
/// `application_name` of every connection.
const APPLICATION_NAME: &str = "databasetui";
/// SQLSTATE of a statement cancelled by `pg_cancel_backend` (or by
/// `statement_timeout`).
const QUERY_CANCELED: &str = "57014";
/// SQLSTATEs of rejected credentials: `invalid_password` and
/// `invalid_authorization_specification` (e.g. no `pg_hba.conf` entry).
const AUTH_FAILED: [&str; 2] = ["28P01", "28000"];
/// SQLSTATE `no_active_sql_transaction`: a `SAVEPOINT` outside a
/// transaction block.
const NO_ACTIVE_TRANSACTION: &str = "25P01";

/// Driver for PostgreSQL servers.
#[derive(Debug, Default, Clone, Copy)]
pub struct PostgresDriver;

/// A connected PostgreSQL session (one physical connection).
pub struct PgSession {
    conn: PgConnection,
    version: ServerVersion,
    /// The database the session is in.
    database: String,
    tracker: Tracker,
    /// Where a cancel goes: the session's own target and backend pid.
    side: Arc<Side>,
    /// Set when a cancel was requested for the current statement, so a
    /// `57014` is the user's cancel rather than a `statement_timeout`.
    /// Cleared when the statement's cancel handle is made, and between
    /// statements by metadata lookups (see [`net::side_cancel`]); never by
    /// the statement itself.
    cancel_requested: Arc<AtomicBool>,
    /// Held while the wrapper of an EXPLAIN (or of a read-only
    /// statement) is being set up or undone: a cancel landing there would
    /// abort the user's transaction, or go unseen (see [`gated`]).
    explain_gate: Arc<net::SendGate>,
    /// Every statement runs in a read-only transaction that is rolled back
    /// ([`ConnectTarget::read_only`]).
    read_only: bool,
    /// The AI agent's session ([`ConnectTarget::agent`]): one statement at
    /// a time, checked by the server, under a savepoint in an open
    /// transaction.
    agent: bool,
}

/// The savepoint each statement of an agent session runs under in an open
/// transaction.
const AGENT_SAVEPOINT: &str = "SAVEPOINT dbtui_agent";
/// Keeps what ran since [`AGENT_SAVEPOINT`] and drops it.
const AGENT_RELEASE: &str = "RELEASE SAVEPOINT dbtui_agent";
/// Undoes what ran since [`AGENT_SAVEPOINT`] and drops it.
const AGENT_UNDO: &str = "ROLLBACK TO SAVEPOINT dbtui_agent; RELEASE SAVEPOINT dbtui_agent";

/// Sets the lock limits of an agent session (see the module docs):
/// `idle_in_transaction_session_timeout` 10 minutes and `lock_timeout` 10
/// seconds, each only where the session's value is off (0) or looser.
/// `pg_settings` gives both in milliseconds.
const AGENT_LIMITS: &str = "SELECT pg_catalog.set_config(s.name, l.ms || 'ms', false) \
     FROM pg_catalog.pg_settings s \
     JOIN (VALUES ('idle_in_transaction_session_timeout', 600000), ('lock_timeout', 10000)) \
     AS l(name, ms) ON l.name = s.name \
     WHERE s.setting::int8 = 0 OR s.setting::int8 > l.ms";

/// What a cancel request needs; deliberately no reference to the session's
/// connection.
struct Side {
    target: Arc<ConnectTarget>,
    pid: i32,
}

/// The connection options for `target`, every field set from it: no
/// `.pgpass`, and no `PG*` environment variable for anything that can be
/// set here, the password included (design §6.3). sqlx offers no way to
/// clear `PGHOSTADDR`, `PGSSLCERT`, `PGSSLKEY`, `PGOPTIONS`, nor
/// `PGSSLROOTCERT` when the connection has no `tls_ca`; the `databasetui` binary
/// removes the libpq variables at startup for that reason.
///
/// Never format the result with `Debug`: it holds the password.
fn options(target: &ConnectTarget) -> Result<PgConnectOptions, DbError> {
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
    // Like libpq, the database defaults to the user name.
    let db = target
        .database
        .as_deref()
        .or(database.as_deref())
        .unwrap_or(user);
    let mode = match tls {
        TlsMode::Disable => PgSslMode::Disable,
        TlsMode::Prefer => PgSslMode::Prefer,
        TlsMode::Require => PgSslMode::Require,
        TlsMode::VerifyCa => PgSslMode::VerifyCa,
        TlsMode::VerifyFull => PgSslMode::VerifyFull,
    };
    // `new_without_pgpass` starts from the environment; each field below
    // overrides it. An empty password is what sqlx sends for none, and it
    // replaces `PGPASSWORD`.
    let mut opts = PgConnectOptions::new_without_pgpass()
        .host(host)
        .port(*port)
        .username(user)
        .password(target.password.as_ref().map_or("", Secret::expose))
        .database(db)
        .ssl_mode(mode)
        .application_name(APPLICATION_NAME)
        // The server's own float output, as psql gets it.
        .extra_float_digits(None)
        // Internal queries use the unnamed statement: no cache that grows.
        .statement_cache_capacity(0)
        .disable_statement_logging();
    if let Some(ca) = tls_ca {
        opts = opts.ssl_root_cert(ca);
    }
    // Through a tunnel: its socket directory, where sqlx opens
    // `.s.PGSQL.<port>` (so `port` stays the database's). TLS still runs
    // over it, end to end, with `host` as the certificate's name.
    if let Some(via) = &target.via {
        opts = opts.socket(via.socket_dir());
    }
    Ok(opts)
}

/// Opens a connection to `target`, mapping errors (passwords filtered out).
async fn connect(target: &ConnectTarget) -> Result<PgConnection, DbError> {
    let opts = options(target)?;
    PgConnection::connect_with(&opts)
        .await
        .map_err(|e| connect_error(e, target.password.as_ref()))
}

/// A failed connect or handshake query (passwords filtered out).
fn connect_error(e: sqlx::Error, secret: Option<&Secret>) -> DbError {
    net::connect_error(e, secret, &AUTH_FAILED)
}

impl net::SideConnect for PgConnection {
    fn open(target: &ConnectTarget) -> impl std::future::Future<Output = Result<Self, DbError>> {
        connect(target)
    }
}

/// `major.minor.patch` from `server_version_num` (`180001` is 18.1, and
/// `90624` is 9.6.24).
fn version_numbers(num: i32) -> Option<(u32, u32, u32)> {
    let n = u32::try_from(num).ok()?;
    Some(if n >= 100_000 {
        (n / 10_000, n % 10_000, 0)
    } else {
        (n / 10_000, n / 100 % 100, n % 100)
    })
}

#[async_trait]
impl Driver for PostgresDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Postgres
    }

    async fn connect(&self, target: &ConnectTarget) -> Result<Box<dyn Session>, DbError> {
        let mut conn = connect(target).await?;
        let secret = target.password.as_ref();
        let row = sqlx::query(
            "SELECT current_setting('server_version'), \
             current_setting('server_version_num')::int4, pg_backend_pid(), current_database()",
        )
        .fetch_one(&mut conn)
        .await
        .map_err(|e| connect_error(e, secret))?;
        let read = |e: sqlx::Error| connect_error(e, secret);
        let version: String = row.try_get(0).map_err(read)?;
        let num: i32 = row.try_get(1).map_err(read)?;
        let pid: i32 = row.try_get(2).map_err(read)?;
        let database: String = row.try_get(3).map_err(read)?;
        if target.agent {
            // How the lexer reads strings (see the module docs).
            sqlx::raw_sql("SET standard_conforming_strings = on")
                .execute(&mut conn)
                .await
                .map_err(|e| connect_error(e, secret))?;
            // Best effort: a compatible server without these settings (or
            // without `pg_settings`) still serves the agent; a lost
            // connection fails the next statement.
            let _ = sqlx::raw_sql(AGENT_LIMITS).execute(&mut conn).await;
        }
        let mut version = ServerVersion::new(Product::Postgres, version);
        version.numeric = version_numbers(num).or(version.numeric);
        let side = Side {
            target: Arc::new(ConnectTarget {
                database: Some(database.clone()),
                ..target.duplicate()
            }),
            pid,
        };
        Ok(Box::new(PgSession {
            conn,
            version,
            database,
            tracker: Tracker::new(Product::Postgres, TxMode::Auto),
            side: Arc::new(side),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            explain_gate: Arc::new(net::SendGate::default()),
            read_only: target.read_only,
            agent: target.agent || target.read_only,
        }))
    }
}

/// How the text of a column of type `ty` converts, by type OID (built-in
/// types only; anything else, arrays included, is [`TextType::Other`]).
fn text_type(ty: &PgTypeInfo) -> TextType {
    match ty.oid().map(|o| o.0) {
        Some(16) => TextType::Bool,
        Some(17) => TextType::Bytes,
        // char, name, text, unknown, bpchar, varchar
        Some(18 | 19 | 25 | 705 | 1042 | 1043) => TextType::Text,
        // int8, int2, int4
        Some(20 | 21 | 23) => TextType::Int,
        // oid
        Some(26) => TextType::UInt,
        // json, jsonb
        Some(114 | 3802) => TextType::Json,
        // float4, float8
        Some(700 | 701) => TextType::Float,
        Some(1700) => TextType::Decimal,
        Some(2950) => TextType::Uuid,
        Some(1082) => TextType::Date,
        // time, timetz
        Some(1083 | 1266) => TextType::Time,
        // timestamp, timestamptz
        Some(1114 | 1184) => TextType::Timestamp,
        _ => TextType::Other,
    }
}

/// The name shown for a column type: sqlx's name for the types it knows
/// (`INT4`, `TEXT`, ...), the OID for the others (enums, extensions).
fn type_name(ty: &PgTypeInfo) -> String {
    match (ty.name(), ty.oid()) {
        ("?", Some(oid)) => format!("oid {}", oid.0),
        (name, _) => name.to_string(),
    }
}

fn columns_of(row: &PgRow) -> Vec<Column> {
    row.columns()
        .iter()
        .map(|c| Column {
            name: c.name().to_string(),
            type_name: type_name(c.type_info()),
        })
        .collect()
}

/// The values of `row`, converted from the text protocol.
fn row_values(row: &PgRow) -> Vec<Value> {
    (0..row.len())
        .map(|i| {
            let raw = match row.try_get_raw(i) {
                Ok(raw) => raw,
                Err(e) => return Value::Other(format!("<undecodable: {e}>")),
            };
            if raw.is_null() {
                return Value::Null;
            }
            let kind = text_type(&raw.type_info());
            match raw.as_str() {
                Ok(s) => net::text_value(kind, s),
                // The session is UTF-8; keep whatever came anyway.
                Err(_) => {
                    Value::Other(String::from_utf8_lossy(raw.as_bytes().unwrap_or(&[])).into())
                }
            }
        })
        .collect()
}

/// Sends `msg`; `false` when the consumer is gone.
async fn send(sink: &RowSink, msg: SinkMsg) -> bool {
    sink.send(msg).await.is_ok()
}

/// Runs `sql` on `conn`, streaming its result into `sink`. Once the
/// consumer is gone, the rest of the result is read and dropped (never
/// cancelled: that is the worker's call).
async fn stream(
    conn: &mut PgConnection,
    sql: &str,
    sink: &RowSink,
) -> Result<ExecSummary, sqlx::Error> {
    let kind = classify(sql, Dialect::Postgres);
    let mut columns_sent = false;
    let mut batch: Vec<Vec<Value>> = Vec::with_capacity(BATCH_SIZE);
    let mut rows_affected: u64 = 0;
    let mut closed = false;
    {
        let mut results = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())).fetch_many(&mut *conn);
        while let Some(item) = results.next().await {
            // sqlx reads buffered rows without yielding: give the runtime
            // back now and then, or a task spawned from here (a cancel
            // request) could wait behind millions of rows.
            tokio::task::coop::consume_budget().await;
            match item? {
                Either::Left(done) => rows_affected += done.rows_affected(),
                Either::Right(_) if closed => {}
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
        } else if !columns_sent && may_return_rows(sql, kind) {
            // No rows: ask for the column list (a Parse and Describe of
            // the statement, which does not run it). Best effort.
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
        extra_results: 0,
    })
}

/// [`stream`], after a Parse of `sql` when `one` (an agent session): the
/// extended protocol takes exactly one statement, so the server refuses
/// several ("cannot insert multiple commands into a prepared statement")
/// before anything runs, whatever the lexer made of them.
async fn run_one(
    conn: &mut PgConnection,
    sql: &str,
    sink: &RowSink,
    one: bool,
) -> Result<ExecSummary, sqlx::Error> {
    if one {
        (&mut *conn)
            .prepare(sqlx::AssertSqlSafe(sql.to_owned()).into_sql_str())
            .await?;
    }
    stream(conn, sql, sink).await
}

/// The upper-cased keywords and identifiers of `sql`, in order.
fn words(sql: &str) -> Vec<String> {
    net::words(sql, Dialect::Postgres)
}

/// Whether `sql`, of kind `kind`, may produce a result set that came back
/// empty, so its column list is worth a Parse and Describe: a query, an
/// unclassified statement (`SHOW`, `EXPLAIN`, `FETCH`, ...), or a write
/// with `RETURNING`. Never plain DML, DDL or transaction control.
fn may_return_rows(sql: &str, kind: StatementKind) -> bool {
    match kind {
        StatementKind::Select | StatementKind::Other => true,
        StatementKind::Insert | StatementKind::Update | StatementKind::Delete => {
            words(sql).iter().any(|w| w == "RETURNING")
        }
        StatementKind::Ddl | StatementKind::Transaction | StatementKind::Explain => false,
    }
}

/// Whether `sql` is a `COPY` to or from the client (`FROM STDIN`, `TO
/// STDOUT`), whose data the session cannot exchange.
fn client_copy(sql: &str) -> bool {
    let w = words(sql);
    w.first().is_some_and(|f| f == "COPY") && w.iter().any(|x| x == "STDIN" || x == "STDOUT")
}

/// Converts PostgreSQL's error position (1-based, in characters of `sql`)
/// into a byte offset in `sql`; the end of the statement counts.
fn byte_position(sql: &str, chars: usize) -> Option<usize> {
    let index = chars.checked_sub(1)?;
    sql.char_indices()
        .map(|(b, _)| b)
        .chain(std::iter::once(sql.len()))
        .nth(index)
}

/// The prefix of an EXPLAIN of `sql`: the estimate, or the measured plan.
fn explain_prefix(analyze: bool) -> &'static str {
    if analyze {
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) "
    } else {
        "EXPLAIN (FORMAT JSON) "
    }
}

/// Runs EXPLAIN statement `sql` and returns its output: the text of each
/// row's single cell, joined with line breaks (one JSON document).
async fn plan_text(conn: &mut PgConnection, sql: &str) -> Result<String, sqlx::Error> {
    let rows = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_all(&mut *conn)
        .await?;
    let lines: Vec<String> = rows
        .iter()
        .map(|row| match row.try_get_raw(0) {
            Ok(raw) if !raw.is_null() => raw.as_str().unwrap_or_default().to_owned(),
            _ => String::new(),
        })
        .collect();
    Ok(lines.join("\n"))
}

/// Databases a session can open: no templates, none closed to connections.
const DATABASES_SQL: &str = "SELECT datname::text FROM pg_catalog.pg_database \
     WHERE NOT datistemplate AND datallowconn ORDER BY datname";

/// User schemas: none of the system ones (`pg_catalog`, `pg_toast`,
/// `pg_temp_N`, ...) nor `information_schema`.
const SCHEMAS_SQL: &str = "SELECT nspname::text FROM pg_catalog.pg_namespace \
     WHERE nspname NOT LIKE 'pg\\_%' AND nspname <> 'information_schema' \
     ORDER BY nspname";

/// Tables (plain, partitioned and foreign) and views (plain and
/// materialized) of schema `$1`, each partition with its parent.
const TABLES_SQL: &str = "SELECT c.relname::text, c.relkind::text, parent.relname::text \
     FROM pg_catalog.pg_class c \
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
     LEFT JOIN pg_catalog.pg_inherits inh ON inh.inhrelid = c.oid AND c.relispartition \
     LEFT JOIN pg_catalog.pg_class parent ON parent.oid = inh.inhparent \
     WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'f', 'v', 'm') \
     ORDER BY c.relname";

/// The OID and kind of table `$2` in schema `$1`. The cast to `regclass`
/// fails with the server's own "relation does not exist" when it is not
/// there; `format('%I.%I')` quotes both names.
const TABLE_SQL: &str = "SELECT c.oid, c.relkind::text FROM pg_catalog.pg_class c \
     WHERE c.oid = pg_catalog.format('%I.%I', $1::text, $2::text)::regclass";

/// Columns of table `$1` (an OID), in order: formatted type, nullability,
/// membership in the primary key, and whether the column is generated.
const COLUMNS_SQL: &str = "SELECT a.attname::text, \
     pg_catalog.format_type(a.atttypid, a.atttypmod), a.attnotnull, \
     COALESCE(a.attnum = ANY (pk.indkey::int2[]), false), a.attgenerated <> '' \
     FROM pg_catalog.pg_attribute a \
     LEFT JOIN pg_catalog.pg_index pk ON pk.indrelid = a.attrelid AND pk.indisprimary \
     WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped \
     ORDER BY a.attnum";

/// The columns of every table and view of schema `$1` that is not a
/// partition, as [`COLUMNS_SQL`] reports them, with the relation's name
/// first.
const SCHEMA_COLUMNS_SQL: &str = "SELECT c.relname::text, a.attname::text, \
     pg_catalog.format_type(a.atttypid, a.atttypmod), a.attnotnull, \
     COALESCE(a.attnum = ANY (pk.indkey::int2[]), false), a.attgenerated <> '' \
     FROM pg_catalog.pg_class c \
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
     JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid \
     LEFT JOIN pg_catalog.pg_index pk ON pk.indrelid = c.oid AND pk.indisprimary \
     WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'f', 'v', 'm') \
     AND NOT c.relispartition AND a.attnum > 0 AND NOT a.attisdropped \
     ORDER BY c.relname, a.attnum";

/// The schemas `search_path` resolves unqualified names against, in
/// order (the implicit `pg_catalog` left out).
const SEARCH_PATH_SQL: &str = "SELECT unnest(current_schemas(false))::text";

/// Indexes of table `$1` (an OID) with their key columns in order (an
/// expression key shows as its text; `INCLUDE` columns are left out).
const INDEXES_SQL: &str = "SELECT ic.relname::text, i.indisunique, \
     ARRAY(SELECT COALESCE(a.attname::text, \
                           pg_catalog.pg_get_indexdef(i.indexrelid, k.ord::int, true)) \
           FROM unnest(i.indkey::int2[]) WITH ORDINALITY AS k(attnum, ord) \
           LEFT JOIN pg_catalog.pg_attribute a \
             ON a.attrelid = i.indrelid AND a.attnum = k.attnum AND k.attnum <> 0 \
           WHERE k.ord <= i.indnkeyatts \
           ORDER BY k.ord) \
     FROM pg_catalog.pg_index i \
     JOIN pg_catalog.pg_class ic ON ic.oid = i.indexrelid \
     WHERE i.indrelid = $1 \
     ORDER BY ic.relname";

/// The foreign keys matching `$filter` (which binds `$1`), with their
/// columns in `conkey`/`confkey` order. The copies PostgreSQL keeps for
/// partitions (`conparentid <> 0`) are left out.
macro_rules! fk_sql {
    ($filter:literal) => {
        concat!(
            "SELECT con.conname::text, n.nspname::text, c.relname::text, \
             ARRAY(SELECT a.attname::text \
                   FROM unnest(con.conkey) WITH ORDINALITY AS k(attnum, ord) \
                   JOIN pg_catalog.pg_attribute a \
                     ON a.attrelid = con.conrelid AND a.attnum = k.attnum \
                   ORDER BY k.ord), \
             fn.nspname::text, fc.relname::text, \
             ARRAY(SELECT a.attname::text \
                   FROM unnest(con.confkey) WITH ORDINALITY AS k(attnum, ord) \
                   JOIN pg_catalog.pg_attribute a \
                     ON a.attrelid = con.confrelid AND a.attnum = k.attnum \
                   ORDER BY k.ord) \
             FROM pg_catalog.pg_constraint con \
             JOIN pg_catalog.pg_class c ON c.oid = con.conrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             JOIN pg_catalog.pg_class fc ON fc.oid = con.confrelid \
             JOIN pg_catalog.pg_namespace fn ON fn.oid = fc.relnamespace \
             WHERE con.contype = 'f' AND con.conparentid = 0 AND ",
            $filter,
            " ORDER BY c.relname, con.conname"
        )
    };
}

/// Foreign keys of table `$1` (an OID).
const TABLE_FKS_SQL: &str = fk_sql!("con.conrelid = $1");
/// Foreign keys of the tables of schema `$1`.
const SCHEMA_FKS_SQL: &str = fk_sql!("n.nspname = $1");

/// The kind of a `relkind`: views and materialized views are views,
/// everything else a table.
fn table_type(relkind: &str) -> TableType {
    match relkind {
        "v" | "m" => TableType::View,
        _ => TableType::Table,
    }
}

async fn query_databases(conn: &mut PgConnection) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(DATABASES_SQL).fetch_all(conn).await
}

async fn query_schemas(conn: &mut PgConnection) -> Result<Vec<SchemaInfo>, sqlx::Error> {
    let names: Vec<String> = sqlx::query_scalar(SCHEMAS_SQL).fetch_all(conn).await?;
    Ok(names.into_iter().map(|name| SchemaInfo { name }).collect())
}

async fn query_tables(
    conn: &mut PgConnection,
    schema: &str,
) -> Result<Vec<TableInfo>, sqlx::Error> {
    let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(TABLES_SQL)
        .bind(schema)
        .fetch_all(conn)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(name, relkind, partition_of)| TableInfo {
            schema: schema.to_string(),
            name,
            kind: table_type(&relkind),
            partition_of,
        })
        .collect())
}

async fn query_search_path(conn: &mut PgConnection) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(SEARCH_PATH_SQL).fetch_all(conn).await
}

async fn query_schema_columns(
    conn: &mut PgConnection,
    schema: &str,
) -> Result<Vec<TableColumns>, sqlx::Error> {
    let rows: Vec<(String, String, String, bool, bool, bool)> = sqlx::query_as(SCHEMA_COLUMNS_SQL)
        .bind(schema)
        .fetch_all(conn)
        .await?;
    let mut out: Vec<TableColumns> = Vec::new();
    for (table, name, type_name, not_null, primary_key, generated) in rows {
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
                nullable: !not_null,
                primary_key,
                generated,
            });
        }
    }
    Ok(out)
}

/// A row of [`fk_sql`]: name, from schema, table and columns, to schema,
/// table and columns.
type FkRow = (
    String,
    String,
    String,
    Vec<String>,
    String,
    String,
    Vec<String>,
);

fn foreign_key(r: FkRow) -> ForeignKey {
    let (name, from_schema, from_table, from_columns, to_schema, to_table, to_columns) = r;
    ForeignKey {
        name: Some(name),
        from_schema,
        from_table,
        from_columns,
        to_schema,
        to_table,
        to_columns,
    }
}

async fn query_fks<'q>(
    conn: &mut PgConnection,
    sql: &'static str,
    arg: impl sqlx::Encode<'q, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + 'q,
) -> Result<Vec<ForeignKey>, sqlx::Error> {
    let rows: Vec<FkRow> = sqlx::query_as(sql).bind(arg).fetch_all(conn).await?;
    Ok(rows.into_iter().map(foreign_key).collect())
}

async fn query_table(
    conn: &mut PgConnection,
    schema: &str,
    table: &str,
) -> Result<TableDetail, sqlx::Error> {
    let (oid, relkind): (Oid, String) = sqlx::query_as(TABLE_SQL)
        .bind(schema)
        .bind(table)
        .fetch_one(&mut *conn)
        .await?;
    let columns: Vec<(String, String, bool, bool, bool)> = sqlx::query_as(COLUMNS_SQL)
        .bind(oid)
        .fetch_all(&mut *conn)
        .await?;
    let indexes: Vec<(String, bool, Vec<String>)> = sqlx::query_as(INDEXES_SQL)
        .bind(oid)
        .fetch_all(&mut *conn)
        .await?;
    let foreign_keys = query_fks(conn, TABLE_FKS_SQL, oid).await?;
    Ok(TableDetail {
        table: TableInfo {
            schema: schema.to_string(),
            name: table.to_string(),
            kind: table_type(&relkind),
            partition_of: None,
        },
        columns: columns
            .into_iter()
            .map(
                |(name, type_name, not_null, primary_key, generated)| ColumnInfo {
                    name,
                    type_name,
                    nullable: !not_null,
                    primary_key,
                    generated,
                },
            )
            .collect(),
        indexes: indexes
            .into_iter()
            .map(|(name, unique, columns)| IndexInfo {
                name,
                columns,
                unique,
                ..Default::default()
            })
            .collect(),
        foreign_keys,
    })
}

#[async_trait]
impl net::TxControl for PgSession {
    fn tracker(&mut self) -> &mut Tracker {
        &mut self.tracker
    }

    async fn control(&mut self, sql: &'static str) -> Result<(), DbError> {
        PgSession::control(self, sql).await
    }
}

impl PgSession {
    /// The password filter for messages from this session.
    fn secret(&self) -> Option<&Secret> {
        self.side.target.password.as_ref()
    }

    /// Maps an error of running `sql`.
    fn map_err(&self, e: sqlx::Error, sql: &str) -> DbError {
        let redact = |m: &str| net::redact(m, self.secret());
        if net::is_connection_lost(&e) {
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
        if db.code().as_deref() == Some(QUERY_CANCELED)
            && self.cancel_requested.load(Ordering::SeqCst)
        {
            return DbError::Cancelled;
        }
        let Some(pg) = db.try_downcast_ref::<PgDatabaseError>() else {
            return DbError::Query {
                message: redact(db.message()),
                position: None,
            };
        };
        let mut message = pg.message().to_string();
        if let Some(detail) = pg.detail() {
            message.push_str("\nDETAIL: ");
            message.push_str(detail);
        }
        if let Some(hint) = pg.hint() {
            message.push_str("\nHINT: ");
            message.push_str(hint);
        }
        // An internal position points into a function body, not the editor.
        let position = match pg.position() {
            Some(PgErrorPosition::Original(n)) => byte_position(sql, n),
            _ => None,
        };
        DbError::Query {
            message: redact(&message),
            position,
        }
    }

    /// Runs transaction control `sql` (`BEGIN`, `COMMIT`, `ROLLBACK`).
    async fn control(&mut self, sql: &'static str) -> Result<(), DbError> {
        sqlx::raw_sql(sql)
            .execute(&mut self.conn)
            .await
            .map(|_| ())
            .map_err(|e| self.map_err(e, sql))
    }

    /// Opens the wrapper of an EXPLAIN (design §6.3) and says how to undo
    /// it: `BEGIN` with no transaction open, [`net::EXPLAIN_SAVEPOINT`]
    /// inside one. In a failed transaction the savepoint is refused, as any
    /// statement is. When the state is unknown, a savepoint the server
    /// refuses for lack of a transaction (`25P01`) means none is open.
    ///
    /// On failure nothing is left to undo, and the tracked state says what
    /// the server holds: a lost connection ends the transaction, and a
    /// failed savepoint aborts the open one.
    async fn explain_begin(&mut self) -> Result<net::ExplainUndo, DbError> {
        use net::ExplainControl as _;
        let state = self.tracker.state();
        let res = match state {
            TxState::Idle => self
                .internal("BEGIN")
                .await
                .map(|()| net::ExplainUndo::Transaction),
            TxState::Open | TxState::Failed => self
                .internal(net::EXPLAIN_SAVEPOINT)
                .await
                .map(|()| net::ExplainUndo::Savepoint),
            TxState::Unknown => match sqlx::raw_sql(net::EXPLAIN_SAVEPOINT)
                .execute(&mut self.conn)
                .await
            {
                Ok(_) => Ok(net::ExplainUndo::Savepoint),
                Err(sqlx::Error::Database(db))
                    if db.code().as_deref() == Some(NO_ACTIVE_TRANSACTION) =>
                {
                    self.internal("BEGIN")
                        .await
                        .map(|()| net::ExplainUndo::Transaction)
                }
                Err(e) => Err(self.meta_err(e)),
            },
        };
        match &res {
            Err(DbError::ConnectionLost(_)) => {
                self.tracker.after("", false, true);
            }
            Err(_) if state == TxState::Idle => {
                // A BEGIN that failed opened nothing; a ROLLBACK makes sure
                // (none open: only a warning).
                let _ = self.internal("ROLLBACK").await;
            }
            Err(_) if state == TxState::Open => self.tracker.apply_sync(&SyncedState {
                tx: Some(TxState::Failed),
                ..SyncedState::default()
            }),
            _ => {}
        }
        res
    }

    /// Ends an EXPLAIN that returned `res`: undoes it (see
    /// [`net::undo_explain`]) and returns `res`, or the undo's error. The
    /// tracked state stays the user's, unless the connection was lost (no
    /// transaction then) or the undo failed (the transaction, now failed,
    /// may still hold the EXPLAIN's work: the user rolls it back).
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
                        tx: Some(TxState::Failed),
                        ..SyncedState::default()
                    });
                }
                Err(e)
            }
        };
        if matches!(res, Err(DbError::ConnectionLost(_))) {
            self.tracker.after("", false, true);
        }
        res
    }

    /// Maps an error of an internal (metadata) query.
    fn meta_err(&self, e: sqlx::Error) -> DbError {
        net::meta_err(self.map_err(e, ""))
    }

    /// [`Session::execute`] on a read-only session: `sql`, exactly one
    /// statement (several are refused: a `COMMIT` among them would end the
    /// read-only transaction before the next), between `BEGIN READ ONLY`
    /// and a `ROLLBACK` run on every exit, with cancels kept off both (see
    /// [`gated`]). The tracker never hears of them: it stays idle.
    async fn execute_read_only(
        &mut self,
        sql: &str,
        sink: RowSink,
    ) -> Result<ExecSummary, DbError> {
        if net::several_statements(sql, Dialect::Postgres) {
            return Err(DbError::Unsupported(net::READ_ONLY_SEVERAL));
        }
        // Not cleared here, as for an EXPLAIN (see `cancel_handle`).
        let requested = Arc::clone(&self.cancel_requested);
        let gate = Arc::clone(&self.explain_gate);
        let mut steps = PgReadOnly {
            session: self,
            sql,
            sink,
        };
        gated(&mut steps, &gate, &requested).await
    }

    /// A statement of an agent session in an open transaction, under
    /// [`AGENT_SAVEPOINT`]: released when it succeeds, rolled back to when
    /// it fails or is cancelled, so the transaction stays open with
    /// everything before it (ruling R9). Cancels are kept off the
    /// savepoint's own statements as for an EXPLAIN (see [`gated`]); one
    /// that still lands on the release (sent as the statement ended) is
    /// undone like a cancel of the statement: back to the savepoint, and
    /// the statement reports [`DbError::Cancelled`].
    ///
    /// A savepoint that cannot be set or settled leaves the transaction
    /// failed (the tracker says so); a lost connection ends it.
    async fn execute_savepointed(
        &mut self,
        sql: &str,
        sink: RowSink,
    ) -> Result<ExecSummary, DbError> {
        use net::ExplainControl as _;
        let requested = Arc::clone(&self.cancel_requested);
        let gate = Arc::clone(&self.explain_gate);
        let hold = GateHold::new(&gate);
        if let Err(e) = self.internal(AGENT_SAVEPOINT).await {
            self.settle_failed(&e);
            return Err(e);
        }
        gate.release();
        let mut res = if requested.load(Ordering::SeqCst) {
            Err(DbError::Cancelled)
        } else {
            run_one(&mut self.conn, sql, &sink, true)
                .await
                .map_err(|e| self.map_err(e, sql))
        };
        gate.hold();
        if matches!(res, Err(DbError::ConnectionLost(_))) {
            self.tracker.after(sql, false, true);
            return res;
        }
        let mut retried = false;
        loop {
            let step = if res.is_ok() {
                AGENT_RELEASE
            } else {
                AGENT_UNDO
            };
            match self.internal(step).await {
                Ok(()) => break,
                Err(DbError::Cancelled) if !retried => {
                    // A cancel that reached the server late: the step
                    // failed and aborted the transaction, the savepoint is
                    // still there. Go back to it.
                    retried = true;
                    if res.is_ok() {
                        res = Err(DbError::Cancelled);
                    }
                }
                Err(e) => {
                    self.settle_failed(&e);
                    return Err(e);
                }
            }
        }
        drop(hold);
        res
    }

    /// The agent's savepoint could not be set or settled (`e`): the
    /// transaction is failed now, or gone with the connection.
    fn settle_failed(&mut self, e: &DbError) {
        if matches!(e, DbError::ConnectionLost(_)) {
            self.tracker.after("", false, true);
        } else {
            self.tracker.apply_sync(&SyncedState {
                tx: Some(TxState::Failed),
                ..SyncedState::default()
            });
        }
    }

    /// Prepares a metadata lookup; `true` when it runs under the
    /// `dbtui_meta` savepoint, which [`PgSession::meta_end`] then settles.
    ///
    /// With no transaction open, the lookup runs on its own. In a failed
    /// one, it runs as it is: the server refuses it and the transaction
    /// stays as it was. In an open one (or one that may be open), a
    /// savepoint keeps a failing lookup from aborting it.
    async fn meta_begin(&mut self) -> Result<bool, DbError> {
        // Lookups run between statements, with no cancel handle live: only
        // a stale request is dropped.
        self.cancel_requested.store(false, Ordering::SeqCst);
        match self.tracker.state() {
            TxState::Idle | TxState::Failed => Ok(false),
            TxState::Open | TxState::Unknown => {
                match sqlx::raw_sql("SAVEPOINT dbtui_meta")
                    .execute(&mut self.conn)
                    .await
                {
                    Ok(_) => Ok(true),
                    // No transaction after all.
                    Err(sqlx::Error::Database(db))
                        if db.code().as_deref() == Some(NO_ACTIVE_TRANSACTION) =>
                    {
                        Ok(false)
                    }
                    Err(e) => Err(self.meta_err(e)),
                }
            }
        }
    }

    /// Ends a metadata lookup that returned `res`: releases the savepoint
    /// when `guarded`, after rolling back to it when the lookup failed.
    async fn meta_end<T>(
        &mut self,
        guarded: bool,
        res: Result<T, sqlx::Error>,
    ) -> Result<T, DbError> {
        let res = res.map_err(|e| self.meta_err(e));
        if !guarded || matches!(res, Err(DbError::ConnectionLost(_))) {
            return res;
        }
        let settle = if res.is_ok() {
            "RELEASE SAVEPOINT dbtui_meta"
        } else {
            "ROLLBACK TO SAVEPOINT dbtui_meta; RELEASE SAVEPOINT dbtui_meta"
        };
        if let Err(e) = sqlx::raw_sql(settle).execute(&mut self.conn).await {
            let e = self.meta_err(e);
            if matches!(e, DbError::ConnectionLost(_)) {
                return Err(e);
            }
            // The savepoint could not be settled: the transaction is in
            // an error state now.
            self.tracker.apply_sync(&SyncedState {
                tx: Some(TxState::Failed),
                ..SyncedState::default()
            });
            return res.and(Err(e));
        }
        res
    }
}

/// The cancel handle of the backend `side.pid`: `pg_cancel_backend` from a
/// side connection, setting `requested` first. Making it clears
/// `requested` (a new statement; see [`net::side_cancel`] for the flag's
/// lifecycle): the session's statements only read it, so a request made
/// before the driver's call starts still counts. While `gate` is held the
/// request sends nothing ([`net::gated_side_cancel`]); the gate is looked
/// at again once the side connection is open, just before sending (the
/// gate may have been held again meanwhile, for the undo). `requested` was
/// stored before either look and nothing clears it during the statement,
/// so the handshake of [`net::SendGate`] holds for that look as well.
fn cancel_handle(
    side: &Side,
    requested: &Arc<AtomicBool>,
    gate: &Arc<net::SendGate>,
) -> CancelHandle {
    let pid = side.pid;
    let gate_again = Arc::clone(gate);
    net::gated_side_cancel(
        Arc::clone(&side.target),
        Arc::clone(requested),
        Arc::clone(gate),
        move |mut c: PgConnection| {
            let gate = Arc::clone(&gate_again);
            async move {
                if !gate.is_held() {
                    sqlx::query("SELECT pg_cancel_backend($1)")
                        .bind(pid)
                        .execute(&mut c)
                        .await?;
                }
                c.close().await
            }
        },
    )
}

/// The steps of a statement under a wrapper that is always undone (an
/// EXPLAIN, a statement of a read-only session), for [`gated`].
#[async_trait]
trait WrappedSteps: Send {
    /// How to undo the wrapper.
    type Undo: Send;
    /// What the statement returns.
    type Output: Send;
    /// Opens the wrapper (`BEGIN`, `BEGIN READ ONLY` or the
    /// `dbtui_explain` savepoint).
    async fn begin(&mut self) -> Result<Self::Undo, DbError>;
    /// Runs the statement.
    async fn statement(&mut self) -> Result<Self::Output, DbError>;
    /// Undoes the wrapper after the statement ended with `res`; `res`, or
    /// the undo's error.
    async fn end(
        &mut self,
        undo: Self::Undo,
        res: Result<Self::Output, DbError>,
    ) -> Result<Self::Output, DbError>;
}

/// An EXPLAIN on a [`PgSession`].
struct PgExplain<'a> {
    session: &'a mut PgSession,
    sql: &'a str,
    prefix: &'static str,
}

#[async_trait]
impl WrappedSteps for PgExplain<'_> {
    type Undo = net::ExplainUndo;
    type Output = String;

    async fn begin(&mut self) -> Result<net::ExplainUndo, DbError> {
        self.session.explain_begin().await
    }

    async fn statement(&mut self) -> Result<String, DbError> {
        let wrapped = format!("{}{}", self.prefix, self.sql);
        let res = plan_text(&mut self.session.conn, &wrapped).await;
        res.map_err(|e| {
            net::unprefix_position(self.session.map_err(e, &wrapped), self.prefix.len())
        })
    }

    async fn end(
        &mut self,
        undo: net::ExplainUndo,
        res: Result<String, DbError>,
    ) -> Result<String, DbError> {
        self.session.explain_end(undo, res).await
    }
}

/// A statement of a read-only session: `BEGIN READ ONLY` before it, and a
/// `ROLLBACK` after it on every exit, neither told to the tracker.
struct PgReadOnly<'a> {
    session: &'a mut PgSession,
    sql: &'a str,
    sink: RowSink,
}

#[async_trait]
impl WrappedSteps for PgReadOnly<'_> {
    type Undo = ();
    type Output = ExecSummary;

    /// A `BEGIN READ ONLY` that failed opened nothing; a `ROLLBACK` makes
    /// sure (none open: only a warning).
    async fn begin(&mut self) -> Result<(), DbError> {
        use net::ExplainControl as _;
        let res = self.session.internal("BEGIN READ ONLY").await;
        if matches!(&res, Err(e) if !matches!(e, DbError::ConnectionLost(_))) {
            let _ = self.session.internal("ROLLBACK").await;
        }
        res
    }

    async fn statement(&mut self) -> Result<ExecSummary, DbError> {
        let res = run_one(&mut self.session.conn, self.sql, &self.sink, true).await;
        res.map_err(|e| self.session.map_err(e, self.sql))
    }

    /// A failed `ROLLBACK` leaves the read-only transaction open: the
    /// next `BEGIN READ ONLY` only warns, its statement runs in that
    /// transaction (still read-only), and its `ROLLBACK` ends it.
    async fn end(
        &mut self,
        (): (),
        res: Result<ExecSummary, DbError>,
    ) -> Result<ExecSummary, DbError> {
        net::undo_explain(&mut *self.session, net::ExplainUndo::Transaction, res)
            .await
            .and_then(|res| res)
    }
}

/// Holds a [`net::SendGate`] until dropped, so every way out of
/// [`gated`] (an error of the wrapper's `BEGIN` or savepoint included)
/// releases it.
struct GateHold<'a>(&'a net::SendGate);

impl<'a> GateHold<'a> {
    fn new(gate: &'a net::SendGate) -> Self {
        gate.hold();
        GateHold(gate)
    }
}

impl Drop for GateHold<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Runs a wrapped statement (an EXPLAIN, a statement of a read-only
/// session) so that no cancel reaches the statements of its wrapper (on
/// PostgreSQL a cancel aborts the open transaction, one landing on the
/// opening `SAVEPOINT` leaves no savepoint to go back to, and one sent while
/// the backend sits idle after the opening `BEGIN` is lost): `gate` is held
/// while the wrapper is opened and while it is undone.
///
/// Ordering (all `SeqCst`; see [`net::SendGate`]): a cancel stores
/// `requested`, then reads the gate; here the gate is released after the
/// wrapper is open, then `requested` is read. So either the cancel saw the
/// gate released and sends, reaching the EXPLAIN statement (which the undo
/// goes back from), or the request is seen here and the statement is
/// skipped (`Cancelled`). A request that waited on the gate is not lost
/// either, as one sent while the backend sat idle between the savepoint
/// and the statement would be. A request held back while the wrapper is
/// undone is seen by the last read: the statement's result is dropped for
/// `Cancelled`, and the transaction is the user's either way. A signal
/// already on its way when the gate is held again is what
/// [`net::undo_explain`] retries for.
async fn gated<S: WrappedSteps>(
    steps: &mut S,
    gate: &net::SendGate,
    requested: &AtomicBool,
) -> Result<S::Output, DbError> {
    let hold = GateHold::new(gate);
    let undo = steps.begin().await?;
    gate.release();
    let res = if requested.load(Ordering::SeqCst) {
        Err(DbError::Cancelled)
    } else {
        steps.statement().await
    };
    gate.hold();
    let res = steps.end(undo, res).await;
    drop(hold);
    let out = res?;
    // A request held back during the undo, or one the server answered
    // without an error, is still the user's cancel.
    if requested.load(Ordering::SeqCst) {
        return Err(DbError::Cancelled);
    }
    Ok(out)
}

#[async_trait]
impl net::ExplainControl for PgSession {
    async fn internal(&mut self, sql: &str) -> Result<(), DbError> {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&mut self.conn)
            .await
            .map(|_| ())
            .map_err(|e| self.meta_err(e))
    }
}

#[async_trait]
impl Session for PgSession {
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
        if client_copy(sql) {
            return Err(DbError::Refused(Msg::CopyClientUnsupported));
        }
        if self.read_only {
            return self.execute_read_only(sql, sink).await;
        }
        if self.agent && net::several_statements(sql, Dialect::Postgres) {
            return Err(DbError::Unsupported(net::AGENT_SEVERAL));
        }
        let before = self.tracker.before(sql);
        if self.agent
            && before == Before::Run
            && self.tracker.state() == TxState::Open
            && classify(sql, Dialect::Postgres) != StatementKind::Transaction
        {
            return self.execute_savepointed(sql, sink).await;
        }
        match before {
            Before::Refuse => return Err(DbError::Refused(Msg::TxBlocksStatement)),
            Before::BeginFirst => {
                if let Err(e) = self.control("BEGIN").await {
                    let lost = matches!(e, DbError::ConnectionLost(_));
                    self.tracker.after("BEGIN", false, lost);
                    return Err(e);
                }
            }
            Before::Run => {}
        }
        let res = run_one(&mut self.conn, sql, &sink, self.agent)
            .await
            .map_err(|e| self.map_err(e, sql));
        let lost = matches!(res, Err(DbError::ConnectionLost(_)));
        if before == Before::BeginFirst && res.is_err() && !lost {
            // The statement failed in the transaction opened just for it:
            // undo that BEGIN. The user's error stands.
            match self.control("ROLLBACK").await {
                Ok(()) => {}
                Err(e @ DbError::ConnectionLost(_)) => {
                    self.tracker.after(sql, false, true);
                    return Err(e);
                }
                Err(_) => {
                    // The failed transaction is still there.
                    self.tracker.after(sql, false, false);
                    self.tracker.apply_sync(&SyncedState {
                        tx: Some(TxState::Failed),
                        ..SyncedState::default()
                    });
                    return res;
                }
            }
        }
        self.tracker.after(sql, res.is_ok(), lost);
        res
    }

    /// `EXPLAIN (FORMAT JSON)`, or `EXPLAIN (ANALYZE, BUFFERS, FORMAT
    /// JSON)`, inside `BEGIN` ... `ROLLBACK`, or under the `dbtui_explain`
    /// savepoint in an open transaction.
    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError> {
        if net::several_statements(sql, Dialect::Postgres) {
            return Err(DbError::Unsupported(net::SEVERAL_STATEMENTS));
        }
        // `cancel_requested` is not cleared here: a request made before
        // this call started is this statement's (see `cancel_handle`).
        let requested = Arc::clone(&self.cancel_requested);
        let gate = Arc::clone(&self.explain_gate);
        let mut steps = PgExplain {
            session: self,
            sql,
            prefix: explain_prefix(analyze),
        };
        let text = gated(&mut steps, &gate, &requested).await?;
        Ok(RawPlan {
            format: PlanFormat::PostgresJson,
            text,
            analyzed: analyze,
            notes: Vec::new(),
        })
    }

    fn cancel_handle(&self) -> CancelHandle {
        cancel_handle(&self.side, &self.cancel_requested, &self.explain_gate)
    }

    fn server_version(&self) -> &ServerVersion {
        &self.version
    }

    fn has_database_level(&self) -> bool {
        true
    }

    fn tx_state(&self) -> TxState {
        if self.read_only {
            return TxState::Idle;
        }
        self.tracker.state()
    }

    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError> {
        if self.read_only && mode == TxMode::Manual {
            return Err(DbError::Unsupported(net::READ_ONLY_MANUAL));
        }
        self.tracker.set_mode(mode);
        Ok(())
    }

    /// A `COMMIT` of a failed transaction succeeds: PostgreSQL rolls it
    /// back instead.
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

    fn current_database(&self) -> Option<&str> {
        Some(&self.database)
    }

    /// Cancelling inside a transaction block aborts the whole transaction,
    /// so a pending result is drained instead while one is open. In manual
    /// mode with none open, `sql` runs in the transaction the session opens
    /// for it: a write there is drained (cancelling would undo what the
    /// user means to commit), while a query is cancelled, since that
    /// transaction holds nothing else and the failed statement's `BEGIN`
    /// is rolled back.
    fn release_policy(&self, sql: &str) -> Release {
        match self.tracker.state() {
            TxState::Open | TxState::Failed => Release::DrainOnly,
            _ if self.tracker.before(sql) == Before::BeginFirst
                && classify(sql, Dialect::Postgres) != StatementKind::Select =>
            {
                Release::DrainOnly
            }
            _ => Release::CancelThenDrain,
        }
    }

    async fn list_databases(&mut self) -> Result<Vec<String>, DbError> {
        let guarded = self.meta_begin().await?;
        let res = query_databases(&mut self.conn).await;
        self.meta_end(guarded, res).await
    }

    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        let guarded = self.meta_begin().await?;
        let res = query_schemas(&mut self.conn).await;
        self.meta_end(guarded, res).await
    }

    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError> {
        let guarded = self.meta_begin().await?;
        let res = query_tables(&mut self.conn, schema).await;
        self.meta_end(guarded, res).await
    }

    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError> {
        let guarded = self.meta_begin().await?;
        let res = query_table(&mut self.conn, schema, table).await;
        self.meta_end(guarded, res).await
    }

    async fn foreign_keys(&mut self, schema: &str) -> Result<Vec<ForeignKey>, DbError> {
        let guarded = self.meta_begin().await?;
        let res = query_fks(&mut self.conn, SCHEMA_FKS_SQL, schema.to_owned()).await;
        self.meta_end(guarded, res).await
    }

    async fn search_path(&mut self) -> Result<Vec<String>, DbError> {
        let guarded = self.meta_begin().await?;
        let res = query_search_path(&mut self.conn).await;
        self.meta_end(guarded, res).await
    }

    async fn schema_columns(&mut self, schema: &str) -> Result<Vec<TableColumns>, DbError> {
        let guarded = self.meta_begin().await?;
        let res = query_schema_columns(&mut self.conn, schema).await;
        self.meta_end(guarded, res).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_characters() {
        let sql = "select 'ação', from x";
        let p = byte_position(sql, 16).unwrap();
        assert!(sql[p..].starts_with("from"), "{p}");
        assert_eq!(byte_position(sql, 1), Some(0));
        // One past the last character: the end of the statement.
        assert_eq!(byte_position(sql, sql.chars().count() + 1), Some(sql.len()));
        assert_eq!(byte_position(sql, sql.chars().count() + 2), None);
        assert_eq!(byte_position(sql, 0), None);
    }

    fn target(database: Option<&str>, tls: TlsMode) -> ConnectTarget {
        use crate::config::connections::{ConnectionConfig, PasswordMode, TxDefault};
        ConnectTarget {
            config: ConnectionConfig {
                id: "pg".into(),
                name: "pg".into(),
                group: None,
                kind: DriverKind::Postgres,
                production: false,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                ai_notice_accepted_for: Vec::new(),
                params: ConnectionParams::Network {
                    host: "db.example".into(),
                    port: 6543,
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
    fn options_come_from_the_connection() {
        let o = options(&target(None, TlsMode::VerifyFull)).unwrap();
        assert_eq!(o.get_host(), "db.example");
        assert_eq!(o.get_port(), 6543);
        assert_eq!(o.get_username(), "app");
        assert_eq!(o.get_database(), Some("main"));
        assert!(matches!(o.get_ssl_mode(), PgSslMode::VerifyFull));
        assert_eq!(o.get_application_name(), Some("databasetui"));
        // The tab's database wins over the connection's.
        let o = options(&target(Some("other"), TlsMode::Disable)).unwrap();
        assert_eq!(o.get_database(), Some("other"));
        assert!(matches!(o.get_ssl_mode(), PgSslMode::Disable));
    }

    #[test]
    fn options_through_a_tunnel() {
        let dir = std::path::Path::new("/run/databasetui/t1-1");
        let mut t = target(None, TlsMode::VerifyFull);
        t.via = Some(crate::ssh::tunnel::paths_only_lease(dir, 6543));
        let o = options(&t).unwrap();
        // sqlx opens `{socket}/.s.PGSQL.{port}`: the tunnel's socket.
        assert_eq!(o.get_socket(), Some(&dir.to_path_buf()));
        assert_eq!(o.get_port(), 6543);
        // The certificate's name stays the database's host.
        assert_eq!(o.get_host(), "db.example");
        assert!(matches!(o.get_ssl_mode(), PgSslMode::VerifyFull));
        assert_eq!(
            options(&target(None, TlsMode::Prefer))
                .unwrap()
                .get_socket(),
            None
        );
    }

    #[test]
    fn client_copy_is_recognized() {
        assert!(client_copy("COPY t FROM STDIN"));
        assert!(client_copy("copy (select 1) to stdout with (format csv)"));
        assert!(!client_copy("copy t from '/tmp/stdin'"));
        assert!(!client_copy("select 'copy stdin'"));
        assert!(!client_copy("COPY t TO '/tmp/x.csv'"));
    }

    #[test]
    fn describe_only_what_may_return_rows() {
        let may = |sql: &str| may_return_rows(sql, classify(sql, Dialect::Postgres));
        assert!(may("select 1 where false"));
        assert!(may("show work_mem"));
        assert!(may("delete from t returning id"));
        assert!(!may("delete from t"));
        assert!(!may("insert into t values ('returning')"));
        assert!(!may("create table t(id int)"));
        assert!(!may("commit"));
    }

    #[test]
    fn relkinds_map_to_table_types() {
        for k in ["r", "p", "f"] {
            assert_eq!(table_type(k), TableType::Table, "{k}");
        }
        for k in ["v", "m"] {
            assert_eq!(table_type(k), TableType::View, "{k}");
        }
    }

    #[test]
    fn version_from_server_version_num() {
        assert_eq!(version_numbers(180001), Some((18, 1, 0)));
        assert_eq!(version_numbers(130023), Some((13, 23, 0)));
        assert_eq!(version_numbers(90624), Some((9, 6, 24)));
    }

    /// A side of a backend on a port nothing listens on: connecting is
    /// refused at once.
    fn unreachable_side() -> Side {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut t = target(None, TlsMode::Disable);
        if let ConnectionParams::Network { host, port: p, .. } = &mut t.config.params {
            *host = "127.0.0.1".into();
            *p = port;
        }
        Side {
            target: Arc::new(t),
            pid: 1,
        }
    }

    #[tokio::test]
    async fn a_held_cancel_sends_nothing() {
        let side = unreachable_side();
        let requested = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(net::SendGate::default());
        let handle = cancel_handle(&side, &requested, &gate);
        gate.hold();
        let mut held = tokio::spawn(handle.start());
        // Waits for the gate (the worker's deadline keeps running) ...
        let waited = tokio::time::timeout(std::time::Duration::from_millis(100), &mut held).await;
        assert!(waited.is_err(), "{waited:?}");
        assert!(requested.load(Ordering::SeqCst));
        // ... and completes without connecting once it is released.
        gate.release();
        assert_eq!(held.await.unwrap(), Ok(()));
        // Not held: the request connects (and fails here).
        let res = handle.cancel().await;
        assert!(matches!(res, Err(DbError::CancelFailed(_))), "{res:?}");
    }

    /// An EXPLAIN whose steps only record themselves (each yields, as a
    /// round trip would); the cancel comes during the step named
    /// `cancel_in` (see [`run_fake`]), from a real cancel handle to a
    /// backend nobody listens for (so a request sent fails as
    /// `CancelFailed`, and one held back completes `Ok`).
    struct FakeSteps {
        handle: CancelHandle,
        gate: Arc<net::SendGate>,
        cancel_in: &'static str,
        begin_fails: bool,
        calls: Vec<&'static str>,
        /// Whether the gate was held at each step.
        held: Vec<bool>,
        ended_with: Option<Result<String, DbError>>,
        cancel: Option<tokio::task::JoinHandle<Result<(), DbError>>>,
    }

    impl FakeSteps {
        async fn step(&mut self, name: &'static str) {
            self.calls.push(name);
            self.held.push(self.gate.is_held());
            if self.cancel_in == name {
                self.cancel = Some(tokio::spawn(self.handle.start()));
            }
            // Lets a request look at the gate while the step runs, as a
            // round trip to the server would.
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
        }
    }

    #[async_trait]
    impl WrappedSteps for FakeSteps {
        type Undo = ();
        type Output = String;

        async fn begin(&mut self) -> Result<(), DbError> {
            self.step("begin").await;
            if self.begin_fails {
                return Err(DbError::Query {
                    message: "refused".into(),
                    position: None,
                });
            }
            Ok(())
        }

        async fn statement(&mut self) -> Result<String, DbError> {
            self.step("statement").await;
            Ok("plan".into())
        }

        async fn end(&mut self, (): (), res: Result<String, DbError>) -> Result<String, DbError> {
            self.step("end").await;
            self.ended_with = Some(res.clone());
            res
        }
    }

    /// How a [`FakeSteps`] EXPLAIN went.
    #[derive(Debug)]
    struct Outcome {
        res: Result<String, DbError>,
        calls: Vec<&'static str>,
        held: Vec<bool>,
        ended_with: Option<Result<String, DbError>>,
        /// Whether the request was sent (`None`: no request).
        sent: Option<bool>,
    }

    /// Runs a [`FakeSteps`] EXPLAIN under a new cancel handle made from
    /// `requested` and `gate`, as the worker does for each statement.
    /// `cancel_in` names the step the cancel comes in, or `"before"`: the
    /// request is started (its task spawned, not polled yet) before the
    /// EXPLAIN is, as when it comes between the worker's last look at its
    /// commands and the first poll of the driver's call.
    async fn run_fake(
        side: &Side,
        requested: &Arc<AtomicBool>,
        gate: &Arc<net::SendGate>,
        cancel_in: &'static str,
        begin_fails: bool,
    ) -> Outcome {
        let mut steps = FakeSteps {
            handle: cancel_handle(side, requested, gate),
            gate: Arc::clone(gate),
            cancel_in,
            begin_fails,
            calls: Vec::new(),
            held: Vec::new(),
            ended_with: None,
            cancel: None,
        };
        if cancel_in == "before" {
            steps.cancel = Some(tokio::spawn(steps.handle.start()));
        }
        let res = gated(&mut steps, gate, requested).await;
        let sent = match steps.cancel.take() {
            Some(c) => Some(matches!(c.await.unwrap(), Err(DbError::CancelFailed(_)))),
            None => None,
        };
        assert!(!gate.is_held(), "released on the way out");
        Outcome {
            res,
            calls: steps.calls,
            held: steps.held,
            ended_with: steps.ended_with,
            sent,
        }
    }

    /// [`run_fake`] with a new session's flag and gate.
    async fn run_fresh(side: &Side, cancel_in: &'static str, begin_fails: bool) -> Outcome {
        let requested = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(net::SendGate::default());
        run_fake(side, &requested, &gate, cancel_in, begin_fails).await
    }

    #[tokio::test]
    async fn cancels_never_reach_the_explain_wrapper() {
        let side = unreachable_side();
        let cancelled = || Err(DbError::Cancelled);
        // No cancel: the plan.
        let o = run_fresh(&side, "", false).await;
        assert_eq!(o.res, Ok("plan".into()));
        assert_eq!(o.calls, ["begin", "statement", "end"]);
        assert_eq!(o.held, [true, false, true]);
        assert_eq!(o.sent, None);
        // Started before the EXPLAIN (its task first looks at the gate
        // while the savepoint is set up): nothing is sent, the request is
        // kept, and the statement is skipped.
        let o = run_fresh(&side, "before", false).await;
        assert_eq!(o.res, cancelled());
        assert_eq!(o.calls, ["begin", "end"]);
        assert_eq!(o.ended_with, Some(cancelled()));
        assert_eq!(o.sent, Some(false));
        // During the savepoint: nothing is sent, and the statement is
        // skipped (also what a cancel coming while the backend sits idle
        // between the savepoint and the statement would have hit).
        let o = run_fresh(&side, "begin", false).await;
        assert_eq!(o.res, cancelled());
        assert_eq!(o.calls, ["begin", "end"]);
        assert_eq!(o.ended_with, Some(cancelled()));
        assert_eq!(o.sent, Some(false));
        // During the statement: sent.
        let o = run_fresh(&side, "statement", false).await;
        assert_eq!(o.res, cancelled());
        assert_eq!(o.calls, ["begin", "statement", "end"]);
        assert_eq!(o.ended_with, Some(Ok("plan".into())));
        assert_eq!(o.sent, Some(true));
        // During the undo: nothing is sent; the plan is dropped.
        let o = run_fresh(&side, "end", false).await;
        assert_eq!(o.res, cancelled());
        assert_eq!(o.calls, ["begin", "statement", "end"]);
        assert_eq!(o.sent, Some(false));
        // The wrapper refused: its error, and the gate is released.
        let o = run_fresh(&side, "", true).await;
        assert!(matches!(o.res, Err(DbError::Query { .. })), "{:?}", o.res);
        assert_eq!(o.calls, ["begin"]);
    }

    /// A Cancel (or a rerun) that comes after the worker's last look at
    /// its commands but before the driver's call is first polled: the
    /// request's task is spawned, then the EXPLAIN starts and holds the
    /// gate before the task first runs (one thread: the task runs only
    /// when the savepoint yields). The request must not be lost: the
    /// EXPLAIN statement (an ANALYZE, say) does not run, and nothing is
    /// sent, so the user's transaction stays Open (the undo goes back to
    /// the savepoint only).
    #[tokio::test(flavor = "current_thread")]
    async fn a_cancel_made_before_the_explain_starts_is_kept() {
        let side = unreachable_side();
        let o = run_fresh(&side, "before", false).await;
        assert_eq!(o.res, Err(DbError::Cancelled));
        assert!(!o.calls.contains(&"statement"), "{:?}", o.calls);
        assert_eq!(o.held, [true, true], "savepoint and undo under the gate");
        // The undo was told of the cancel, and no signal left: nothing
        // reached the server to abort the transaction.
        assert_eq!(o.ended_with, Some(Err(DbError::Cancelled)));
        assert_eq!(o.sent, Some(false));
    }

    /// A request of a statement that already finished (its task
    /// completed, as the worker's settle waits for) does not cancel the
    /// next statement: the next statement's handle starts afresh.
    #[tokio::test]
    async fn a_previous_statements_cancel_does_not_cancel_the_next() {
        let side = unreachable_side();
        let requested = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(net::SendGate::default());
        // The previous statement: cancelled (the request is sent, and
        // fails here), then settled.
        let previous = cancel_handle(&side, &requested, &gate);
        let res = previous.cancel().await;
        assert!(matches!(res, Err(DbError::CancelFailed(_))), "{res:?}");
        assert!(requested.load(Ordering::SeqCst));
        // The next one runs to its plan.
        let o = run_fake(&side, &requested, &gate, "", false).await;
        assert_eq!(o.res, Ok("plan".into()));
        assert_eq!(o.calls, ["begin", "statement", "end"]);
        // Its own request still counts.
        let o = run_fake(&side, &requested, &gate, "before", false).await;
        assert_eq!(o.res, Err(DbError::Cancelled));
        assert_eq!(o.calls, ["begin", "end"]);
    }
}
