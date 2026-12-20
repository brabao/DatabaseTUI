//! SQLite driver built on sqlx.

use std::ptr::NonNull;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::StreamExt;
use sqlx::sqlite::{SqliteConnectOptions, SqliteRow};
use sqlx::SqlSafeStr as _;
use sqlx::{Column as _, ConnectOptions, Either, Executor, Row, Statement, TypeInfo, ValueRef};

use super::types::{
    Column, ColumnInfo, DriverKind, ExecSummary, ForeignKey, IndexInfo, Product, RowSink,
    SchemaInfo, ServerVersion, SinkMsg, StatementKind, TableColumns, TableDetail, TableInfo,
    TableType, TxMode, TxState, Value,
};
use super::{net, CancelHandle, ConnectTarget, DbError, Driver, Session};
use crate::config::connections::ConnectionParams;
use crate::plan::{PlanFormat, PlanNote, RawPlan};
use crate::sql::{tokenize, Dialect, TokenKind};

/// Rows per [`SinkMsg::Rows`] batch.
const BATCH_SIZE: usize = 100;
/// How long to wait on a locked database before failing.
const BUSY_TIMEOUT: Duration = Duration::from_secs(2);
/// Primary result code of `SQLITE_INTERRUPT`.
const SQLITE_INTERRUPT: &str = "9";
/// SQLite's message for a statement that ends too early.
const INCOMPLETE_INPUT: &str = "incomplete input";
/// What an EXPLAIN puts before the statement.
const EXPLAIN_PREFIX: &str = "EXPLAIN QUERY PLAN ";
/// How often an interrupt is repeated until the statement returns: an
/// interrupt sent before SQLite starts the statement is lost.
const CANCEL_RETRY: Duration = Duration::from_millis(50);

/// What [`DbError::Unsupported`] says for a `VACUUM` in a read-only
/// session.
const READ_ONLY_VACUUM: &str = "VACUUM in a read-only session";

/// Driver for local SQLite files.
#[derive(Debug, Default, Clone, Copy)]
pub struct SqliteDriver;

/// Raw `sqlite3*` of a live connection.
struct RawDb(NonNull<libsqlite3_sys::sqlite3>);

// SAFETY: the pointer is only used to call `sqlite3_interrupt`, which SQLite
// documents as safe to call from any thread. Validity is guaranteed by
// `InterruptSlot`, which is cleared (under its mutex) before the connection
// owning the pointer is dropped.
unsafe impl Send for RawDb {}
unsafe impl Sync for RawDb {}

type InterruptSlot = Arc<Mutex<Option<RawDb>>>;

/// A connected SQLite session (one physical connection).
pub struct SqliteSession {
    conn: sqlx::SqliteConnection,
    interrupt: InterruptSlot,
    version: ServerVersion,
    mode: TxMode,
    /// Transaction state, read from SQLite after each statement, commit
    /// and rollback.
    tx: TxState,
    /// Set while a statement runs: an `execute` future dropped midway
    /// leaves `tx` unconfirmed until the next refresh.
    tx_stale: bool,
    /// The file was opened read-only ([`ConnectTarget::read_only`]).
    read_only: bool,
}

impl Drop for SqliteSession {
    fn drop(&mut self) {
        // Invalidate the pointer before `conn` (dropped after this) goes away,
        // so a late `cancel()` becomes a no-op. A poisoned lock still holds a
        // usable value.
        let mut slot = self.interrupt.lock().unwrap_or_else(|e| e.into_inner());
        *slot = None;
    }
}

/// Quotes an identifier for SQLite: double quotes, doubled inside.
fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn map_err(e: sqlx::Error) -> DbError {
    if let sqlx::Error::Database(db) = &e {
        if db.code().as_deref() == Some(SQLITE_INTERRUPT) {
            return DbError::Cancelled;
        }
        return DbError::Query {
            message: db.message().to_string(),
            position: None,
        };
    }
    DbError::Query {
        message: e.to_string(),
        position: None,
    }
}

#[async_trait]
impl Driver for SqliteDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Sqlite
    }

    /// Opens the file (never creating it), read-only when
    /// `target.read_only`: SQLite's open mode, which no SQL can turn off
    /// (`PRAGMA query_only` could be). The password, database and timeout
    /// of `target` do not apply to SQLite.
    async fn connect(&self, target: &ConnectTarget) -> Result<Box<dyn Session>, DbError> {
        let ConnectionParams::Sqlite { path } = &target.config.params else {
            return Err(DbError::Connect("not a SQLite connection".into()));
        };
        let mut conn = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false)
            .read_only(target.read_only)
            .busy_timeout(BUSY_TIMEOUT)
            .connect()
            .await
            .map_err(|e| DbError::Connect(e.to_string()))?;
        let raw = RawDb(
            conn.lock_handle()
                .await
                .map_err(|e| DbError::Connect(e.to_string()))?
                .as_raw_handle(),
        );
        let version: String = sqlx::query_scalar("SELECT sqlite_version()")
            .fetch_one(&mut conn)
            .await
            .map_err(|e| DbError::Connect(e.to_string()))?;
        Ok(Box::new(SqliteSession {
            conn,
            interrupt: Arc::new(Mutex::new(Some(raw))),
            version: ServerVersion::new(Product::Sqlite, version),
            mode: TxMode::Auto,
            tx: TxState::Idle,
            tx_stale: false,
            read_only: target.read_only,
        }))
    }
}

fn columns_of(row: &SqliteRow) -> Vec<Column> {
    row.columns()
        .iter()
        .map(|c| Column {
            name: c.name().to_string(),
            type_name: c.type_info().name().to_string(),
        })
        .collect()
}

/// Converts one cell to a [`Value`].
///
/// The mapping follows the runtime storage class (sqlx reports the stored
/// value's class, falling back to the declared type only for NULL). A TEXT
/// value in a column declared DATE/DATETIME/TIMESTAMP becomes
/// `Date`/`Timestamp` with the original text. A cell that cannot be read is
/// never shown as NULL or empty: it becomes `Value::Other("<undecodable: …>")`.
fn value_at(row: &SqliteRow, idx: usize) -> Value {
    fn undecodable(e: impl std::fmt::Display) -> Value {
        Value::Other(format!("<undecodable: {e}>"))
    }
    let raw = match row.try_get_raw(idx) {
        Ok(raw) => raw,
        Err(e) => return undecodable(e),
    };
    if raw.is_null() {
        return Value::Null;
    }
    match raw.type_info().name() {
        "INTEGER" => row
            .try_get_unchecked::<i64, _>(idx)
            .map_or_else(undecodable, Value::Int),
        "REAL" => row
            .try_get_unchecked::<f64, _>(idx)
            .map_or_else(undecodable, Value::Float),
        "BLOB" => row
            .try_get_unchecked::<Vec<u8>, _>(idx)
            .map_or_else(undecodable, Value::Bytes),
        _ => match row.try_get_unchecked::<String, _>(idx) {
            Ok(text) => match row.columns()[idx]
                .type_info()
                .name()
                .to_ascii_uppercase()
                .as_str()
            {
                "DATE" => Value::Date(text),
                "DATETIME" | "TIMESTAMP" => Value::Timestamp(text),
                _ => Value::Text(text),
            },
            Err(e) => undecodable(e),
        },
    }
}

fn row_values(row: &SqliteRow) -> Vec<Value> {
    (0..row.len()).map(|i| value_at(row, i)).collect()
}

/// Sends `msg`; `false` when the consumer is gone.
async fn send(sink: &RowSink, msg: SinkMsg) -> bool {
    sink.send(msg).await.is_ok()
}

/// Runs `sql` on `conn`, streaming its result into `sink`, except for the
/// last message, which is returned for the caller to send right before it
/// returns: a consumer then sees the end of the result together with its
/// last rows.
async fn stream(
    conn: &mut sqlx::SqliteConnection,
    sql: &str,
    sink: &RowSink,
) -> Result<(ExecSummary, Option<SinkMsg>), sqlx::Error> {
    let kind = crate::sql::classify(sql, Dialect::Sqlite);
    let is_write = !matches!(kind, StatementKind::Select);
    let mut columns_sent = false;
    let mut batch: Vec<Vec<Value>> = Vec::with_capacity(BATCH_SIZE);
    let mut rows_affected: u64 = 0;
    // The consumer went away: stop sending. A SELECT also stops reading
    // (dropping the stream resets the statement, and a read has nothing left
    // to report). A write keeps reading and discarding until the statement
    // finishes: sqlx ignores the result of `sqlite3_reset` when the stream is
    // dropped early, which swallows a deferred foreign key or commit error
    // that SQLite reports only at the final step. Stepping to the end does
    // not run anything twice. The outcome is the driver's own; the consumer
    // decides whether a cancel is to blame.
    let mut closed = false;
    {
        let mut stream = (&mut *conn).fetch_many(sqlx::AssertSqlSafe(sql.to_owned()));
        while let Some(item) = stream.next().await {
            match item? {
                Either::Left(done) => rows_affected = done.rows_affected(),
                Either::Right(row) => {
                    if !columns_sent {
                        closed = !send(sink, SinkMsg::Columns(columns_of(&row))).await;
                        columns_sent = true;
                    }
                    if !closed {
                        batch.push(row_values(&row));
                        if batch.len() >= BATCH_SIZE {
                            closed = !send(sink, SinkMsg::Rows(std::mem::take(&mut batch))).await;
                        }
                    }
                }
            }
            if closed && !is_write {
                break;
            }
        }
    }
    let mut last = (!closed && !batch.is_empty()).then_some(SinkMsg::Rows(batch));
    // No rows: ask SQLite for the column list instead. Not for schema
    // changes or transaction control: they have no columns, and compiling
    // them again against the changed schema fails.
    if !columns_sent && !matches!(kind, StatementKind::Ddl | StatementKind::Transaction) {
        let prepared = (&mut *conn)
            .prepare(sqlx::AssertSqlSafe(sql.to_owned()).into_sql_str())
            .await;
        // A write already succeeded: its column list is best effort.
        let stmt = match prepared {
            Ok(stmt) => Some(stmt),
            Err(_) if is_write => None,
            Err(e) => return Err(e),
        };
        if let Some(stmt) = stmt.filter(|s| !s.columns().is_empty()) {
            let cols = stmt
                .columns()
                .iter()
                .map(|c| Column {
                    name: c.name().to_string(),
                    type_name: c.type_info().name().to_string(),
                })
                .collect();
            last = Some(SinkMsg::Columns(cols));
        }
    }
    let rows_affected = matches!(
        kind,
        StatementKind::Insert | StatementKind::Update | StatementKind::Delete
    )
    .then_some(rows_affected);
    let summary = ExecSummary {
        kind,
        rows_affected,
        extra_results: 0,
    };
    Ok((summary, last))
}

/// PRAGMAs that only read, even with an argument.
const READ_PRAGMAS: [&str; 6] = [
    "TABLE_INFO",
    "TABLE_XINFO",
    "INDEX_LIST",
    "INDEX_INFO",
    "FOREIGN_KEY_LIST",
    "DATABASE_LIST",
];

/// PRAGMA writes SQLite refuses or ignores inside a transaction.
const OUTSIDE_PRAGMAS: [&str; 3] = ["JOURNAL_MODE", "FOREIGN_KEYS", "LOCKING_MODE"];

/// Whether manual mode opens a transaction before `sql`. Not before
/// transaction control (the user's own `BEGIN`, `COMMIT`, ...), nor before
/// what SQLite refuses inside a transaction (`VACUUM`, `ATTACH`, `DETACH`),
/// nor before a PRAGMA that only reads or that a transaction would break
/// (see [`pragma_outside_transaction`]), nor before an empty statement.
fn opens_transaction(sql: &str) -> bool {
    let words: Vec<String> = tokenize(sql, Dialect::Sqlite)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .map(|t| sql[t.start..t.end].to_ascii_uppercase())
        .collect();
    let Some(first) = words.first() else {
        return false;
    };
    match first.as_str() {
        "BEGIN" | "COMMIT" | "END" | "ROLLBACK" | "SAVEPOINT" | "RELEASE" | "VACUUM" | "ATTACH"
        | "DETACH" => false,
        "PRAGMA" => !pragma_outside_transaction(&words[1..]),
        _ => true,
    }
}

/// Whether the PRAGMA whose words (after `PRAGMA`, uppercased) are `rest`
/// runs without a transaction: a read (`PRAGMA user_version`, or the
/// argument form of [`READ_PRAGMAS`]) or one of [`OUTSIDE_PRAGMAS`]. Any
/// other write (`PRAGMA user_version = 5`) is wrapped like other statements.
fn pragma_outside_transaction(rest: &[String]) -> bool {
    // `[schema .] name`
    let (name, args) = match rest {
        [_, dot, name, args @ ..] if dot == "." => (name, args),
        [name, args @ ..] => (name, args),
        [] => return false,
    };
    let name = name.trim_matches(|c| matches!(c, '"' | '`' | '[' | ']'));
    match args.first().map(String::as_str) {
        None | Some(";") => true,
        Some("=") | Some("(") if OUTSIDE_PRAGMAS.contains(&name) => true,
        Some("(") => READ_PRAGMAS.contains(&name),
        _ => false,
    }
}

/// Converts an offset from `sqlite3_error_offset` (bytes into the text
/// SQLite compiled, which sqlx trims first) into a byte offset in `sql`.
/// `None` for -1 (no token) or an offset outside the statement.
fn statement_offset(sql: &str, offset: std::ffi::c_int) -> Option<usize> {
    let offset = usize::try_from(offset).ok()?;
    let lead = sql.len() - sql.trim_start().len();
    if offset > sql.trim().len() {
        return None;
    }
    let pos = lead + offset;
    sql.is_char_boundary(pos).then_some(pos)
}

#[async_trait]
impl Session for SqliteSession {
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
        if self.read_only {
            if net::several_statements(sql, Dialect::Sqlite) {
                return Err(DbError::Unsupported(net::READ_ONLY_SEVERAL));
            }
            // `VACUUM INTO` writes a new file even from a read-only
            // connection.
            if net::words(sql, Dialect::Sqlite)
                .first()
                .is_some_and(|w| w == "VACUUM")
            {
                return Err(DbError::Unsupported(READ_ONLY_VACUUM));
            }
        }
        if self.tx_stale {
            self.refresh_tx().await?;
        }
        // Set before every await: a future dropped midway leaves the state
        // to be read again.
        self.tx_stale = true;
        let auto_begin =
            self.mode == TxMode::Manual && self.tx == TxState::Idle && opens_transaction(sql);
        if auto_begin {
            sqlx::raw_sql("BEGIN")
                .execute(&mut self.conn)
                .await
                .map_err(map_err)?;
            self.tx = TxState::Open;
        }
        let res = match stream(&mut self.conn, sql, &sink).await {
            Ok(done) => Ok(done),
            Err(e) => {
                let engine = matches!(e, sqlx::Error::Database(_));
                let mut err = map_err(e);
                if let DbError::Query { message, position } = &mut err {
                    if engine {
                        *position = self.error_position(sql, message).await;
                    }
                }
                // The statement failed in the transaction opened just for
                // it: undo that BEGIN (after reading the error position,
                // which the ROLLBACK would clear). The user's error stands.
                if auto_begin {
                    let _ = sqlx::raw_sql("ROLLBACK").execute(&mut self.conn).await;
                }
                Err(err)
            }
        };
        // A failed refresh leaves `tx_stale` set; the next call retries.
        let _ = self.refresh_tx().await;
        if self.read_only && self.tx != TxState::Idle {
            // A read-only session keeps no transaction (a `BEGIN` of the
            // SQL's would hold a lock on the file): it wrote nothing, so
            // undo it.
            let _ = sqlx::raw_sql("ROLLBACK").execute(&mut self.conn).await;
            let _ = self.refresh_tx().await;
        }
        let (summary, last) = res?;
        if let Some(msg) = last {
            // A consumer that left needs no more; the statement's own result
            // stands.
            let _ = send(&sink, msg).await;
        }
        Ok(summary)
    }

    /// `EXPLAIN QUERY PLAN`, one `id|parent|detail` line per row. SQLite
    /// cannot measure a plan: with `analyze` the estimate comes back with
    /// [`PlanNote::NoAnalyze`]. Nothing runs, so nothing is undone, and the
    /// transaction state does not change.
    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError> {
        if net::several_statements(sql, Dialect::Sqlite) {
            return Err(DbError::Unsupported(net::SEVERAL_STATEMENTS));
        }
        let wrapped = format!("{EXPLAIN_PREFIX}{sql}");
        let rows = match sqlx::raw_sql(sqlx::AssertSqlSafe(wrapped.clone()))
            .fetch_all(&mut self.conn)
            .await
        {
            Ok(rows) => rows,
            Err(e) => {
                let engine = matches!(e, sqlx::Error::Database(_));
                let mut err = map_err(e);
                if let DbError::Query { message, position } = &mut err {
                    if engine {
                        *position = self.error_position(&wrapped, message).await;
                    }
                }
                return Err(net::unprefix_position(err, EXPLAIN_PREFIX.len()));
            }
        };
        let lines: Vec<String> = rows
            .iter()
            .map(|r| {
                let id: i64 = r.try_get("id").unwrap_or_default();
                let parent: i64 = r.try_get("parent").unwrap_or_default();
                let detail: String = r.try_get("detail").unwrap_or_default();
                format!("{id}|{parent}|{detail}")
            })
            .collect();
        Ok(RawPlan {
            format: PlanFormat::SqliteRows,
            text: lines.join("\n"),
            analyzed: false,
            notes: if analyze {
                vec![PlanNote::NoAnalyze]
            } else {
                Vec::new()
            },
        })
    }

    fn cancel_retry(&self) -> Option<Duration> {
        Some(CANCEL_RETRY)
    }

    /// SQLite applies a `RETURNING` write on the first step.
    fn writes_done_before_rows(&self) -> bool {
        true
    }

    fn tx_state(&self) -> TxState {
        if self.read_only {
            return TxState::Idle;
        }
        self.tx
    }

    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError> {
        if self.read_only && mode == TxMode::Manual {
            return Err(DbError::Unsupported(net::READ_ONLY_MANUAL));
        }
        self.mode = mode;
        Ok(())
    }

    async fn commit(&mut self) -> Result<(), DbError> {
        if self.read_only {
            return Ok(());
        }
        self.end_tx("COMMIT").await
    }

    async fn rollback(&mut self) -> Result<(), DbError> {
        if self.read_only {
            return Ok(());
        }
        self.end_tx("ROLLBACK").await
    }

    fn cancel_handle(&self) -> CancelHandle {
        let slot = Arc::clone(&self.interrupt);
        // The interrupt happens in the call itself; the future is ready.
        CancelHandle::new(move || {
            let guard = slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(raw) = guard.as_ref() {
                // SAFETY: the pointer is valid while the slot holds it (see
                // `SqliteSession::drop`), and sqlite3_interrupt is thread-safe.
                unsafe { libsqlite3_sys::sqlite3_interrupt(raw.0.as_ptr()) };
            }
            Box::pin(std::future::ready(Ok(())))
        })
    }

    fn server_version(&self) -> &ServerVersion {
        &self.version
    }

    fn has_database_level(&self) -> bool {
        false
    }

    async fn list_databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(vec!["main".to_string()])
    }

    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        // `main` plus ATTACHed databases; `temp` only once it holds objects.
        let rows = sqlx::query(
            "SELECT name FROM pragma_database_list \
             WHERE name <> 'temp' OR EXISTS (SELECT 1 FROM temp.sqlite_master) \
             ORDER BY seq",
        )
        .fetch_all(&mut self.conn)
        .await
        .map_err(map_err)?;
        Ok(rows
            .iter()
            .map(|r| SchemaInfo {
                name: r.get("name"),
            })
            .collect())
    }

    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError> {
        let sql = format!(
            "SELECT name, type FROM {}.sqlite_master \
             WHERE type IN ('table','view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
             ORDER BY name",
            quote_ident(schema)
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&mut self.conn)
            .await
            .map_err(map_err)?;
        Ok(rows
            .iter()
            .map(|r| TableInfo {
                schema: schema.to_string(),
                name: r.get("name"),
                kind: if r.get::<String, _>("type") == "view" {
                    TableType::View
                } else {
                    TableType::Table
                },
                partition_of: None,
            })
            .collect())
    }

    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError> {
        let sql = format!(
            "SELECT type FROM {}.sqlite_master WHERE name = ?1",
            quote_ident(schema)
        );
        let kind_row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(table)
            .fetch_optional(&mut self.conn)
            .await
            .map_err(map_err)?;
        let kind = match kind_row {
            Some(r) if r.get::<String, _>("type") == "view" => TableType::View,
            _ => TableType::Table,
        };
        // `table_xinfo` also lists hidden columns; `hidden` 2 and 3 are
        // generated (virtual and stored).
        let columns = sqlx::query(
            "SELECT name, type, \"notnull\" AS not_null, pk, hidden \
             FROM pragma_table_xinfo(?1, ?2) ORDER BY cid",
        )
        .bind(table)
        .bind(schema)
        .fetch_all(&mut self.conn)
        .await
        .map_err(map_err)?
        .iter()
        .map(|r| ColumnInfo {
            name: r.get("name"),
            type_name: r.get("type"),
            nullable: r.get::<i64, _>("not_null") == 0,
            primary_key: r.get::<i64, _>("pk") > 0,
            generated: matches!(r.get::<i64, _>("hidden"), 2 | 3),
        })
        .collect();

        let index_rows = sqlx::query(
            "SELECT name, \"unique\" AS uniq FROM pragma_index_list(?1, ?2) ORDER BY seq",
        )
        .bind(table)
        .bind(schema)
        .fetch_all(&mut self.conn)
        .await
        .map_err(map_err)?;
        let mut indexes = Vec::new();
        for r in &index_rows {
            let name: String = r.get("name");
            let cols = sqlx::query(
                "SELECT name FROM pragma_index_info(?1, ?2) WHERE name IS NOT NULL ORDER BY seqno",
            )
            .bind(&name)
            .bind(schema)
            .fetch_all(&mut self.conn)
            .await
            .map_err(map_err)?
            .iter()
            .map(|c| c.get::<String, _>("name"))
            .collect();
            indexes.push(IndexInfo {
                name,
                columns: cols,
                unique: r.get::<i64, _>("uniq") != 0,
                ..Default::default()
            });
        }
        let foreign_keys = self.table_fks(schema, table).await?;
        Ok(TableDetail {
            table: TableInfo {
                schema: schema.to_string(),
                name: table.to_string(),
                kind,
                partition_of: None,
            },
            columns,
            indexes,
            foreign_keys,
        })
    }

    async fn foreign_keys(&mut self, schema: &str) -> Result<Vec<ForeignKey>, DbError> {
        let tables = self.list_tables(schema).await?;
        let mut all = Vec::new();
        for t in tables.iter().filter(|t| t.kind == TableType::Table) {
            all.extend(self.table_fks(schema, &t.name).await?);
        }
        Ok(all)
    }

    async fn search_path(&mut self) -> Result<Vec<String>, DbError> {
        // The databases SQLite looks a bare name up in, in its order.
        Ok(self
            .list_schemas()
            .await?
            .into_iter()
            .map(|s| s.name)
            .collect())
    }

    async fn schema_columns(&mut self, schema: &str) -> Result<Vec<TableColumns>, DbError> {
        // Same filter as `list_tables`; `hidden` 2 and 3 are generated.
        let sql = format!(
            "SELECT m.name AS tbl, p.name, p.type, p.\"notnull\" AS not_null, p.pk, p.hidden \
             FROM {}.sqlite_schema m JOIN pragma_table_xinfo(m.name, ?1) p \
             WHERE m.type IN ('table','view') AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
             ORDER BY m.name, p.cid",
            quote_ident(schema)
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(schema)
            .fetch_all(&mut self.conn)
            .await
            .map_err(map_err)?;
        let mut out: Vec<TableColumns> = Vec::new();
        for r in &rows {
            let table: String = r.get("tbl");
            if out.last().is_none_or(|t| t.table != table) {
                out.push(TableColumns {
                    table,
                    columns: Vec::new(),
                });
            }
            if let Some(t) = out.last_mut() {
                t.columns.push(ColumnInfo {
                    name: r.get("name"),
                    type_name: r.get("type"),
                    nullable: r.get::<i64, _>("not_null") == 0,
                    primary_key: r.get::<i64, _>("pk") > 0,
                    generated: matches!(r.get::<i64, _>("hidden"), 2 | 3),
                });
            }
        }
        Ok(out)
    }
}

impl SqliteSession {
    /// Reads the transaction state from SQLite (`sqlite3_get_autocommit`).
    async fn refresh_tx(&mut self) -> Result<(), DbError> {
        let mut handle = self
            .conn
            .lock_handle()
            .await
            .map_err(|e| DbError::ConnectionLost(e.to_string()))?;
        let db = handle.as_raw_handle();
        // SAFETY: `handle` holds sqlx's lock on the connection, so `db` is a
        // live `sqlite3*` and sqlx's worker thread does not use it while we
        // read the autocommit flag.
        let autocommit = unsafe { libsqlite3_sys::sqlite3_get_autocommit(db.as_ptr()) };
        drop(handle);
        self.tx = if autocommit == 0 {
            TxState::Open
        } else {
            TxState::Idle
        };
        self.tx_stale = false;
        Ok(())
    }

    /// Byte offset in `sql` of the error SQLite just reported (`message`):
    /// the token it names (`sqlite3_error_offset`), or the end of the
    /// statement for "incomplete input", which names none. Best effort:
    /// read right after the failure, before any other call on the
    /// connection.
    async fn error_position(&mut self, sql: &str, message: &str) -> Option<usize> {
        let mut handle = self.conn.lock_handle().await.ok()?;
        let db = handle.as_raw_handle();
        // SAFETY: as in `refresh_tx`, the lock keeps `db` alive and unused
        // by other threads during the call.
        let offset = unsafe { libsqlite3_sys::sqlite3_error_offset(db.as_ptr()) };
        drop(handle);
        statement_offset(sql, offset)
            .or_else(|| (message == INCOMPLETE_INPUT).then(|| sql.trim_end().len()))
    }

    /// Commits or rolls back (`sql`), unless no transaction is open.
    async fn end_tx(&mut self, sql: &'static str) -> Result<(), DbError> {
        self.refresh_tx().await?;
        if self.tx == TxState::Idle {
            return Ok(());
        }
        self.tx_stale = true;
        let res = sqlx::raw_sql(sql)
            .execute(&mut self.conn)
            .await
            .map(|_| ())
            .map_err(map_err);
        let refreshed = self.refresh_tx().await;
        res.and(refreshed)
    }

    /// Foreign keys declared on `table`, grouping multi-column keys by id.
    async fn table_fks(&mut self, schema: &str, table: &str) -> Result<Vec<ForeignKey>, DbError> {
        let rows = sqlx::query(
            "SELECT id, \"table\" AS ref_table, \"from\" AS from_col, \"to\" AS to_col \
             FROM pragma_foreign_key_list(?1, ?2) ORDER BY id, seq",
        )
        .bind(table)
        .bind(schema)
        .fetch_all(&mut self.conn)
        .await
        .map_err(map_err)?;
        // The key's parent columns; `None` entries when it names none.
        let mut out: Vec<(i64, ForeignKey, bool)> = Vec::new();
        for r in &rows {
            let id: i64 = r.get("id");
            let from: String = r.get("from_col");
            // `to` is NULL when the key references the parent's primary key.
            let to: Option<String> = r.get("to_col");
            let implicit = to.is_none();
            let to = to.unwrap_or_default();
            match out.last_mut() {
                Some((last, fk, _)) if *last == id => {
                    fk.from_columns.push(from);
                    fk.to_columns.push(to);
                }
                _ => out.push((
                    id,
                    ForeignKey {
                        name: None,
                        from_schema: schema.to_string(),
                        from_table: table.to_string(),
                        from_columns: vec![from],
                        to_schema: schema.to_string(),
                        to_table: r.get("ref_table"),
                        to_columns: vec![to],
                    },
                    implicit,
                )),
            }
        }
        let mut fks = Vec::with_capacity(out.len());
        for (_, mut fk, implicit) in out {
            if implicit {
                fk.to_columns = self.primary_key_columns(schema, &fk.to_table).await?;
            }
            fks.push(fk);
        }
        Ok(fks)
    }

    /// The primary key columns of `table` in key order, or `rowid` when it
    /// declares none: what a foreign key without parent columns refers to.
    /// None when the table does not exist.
    async fn primary_key_columns(
        &mut self,
        schema: &str,
        table: &str,
    ) -> Result<Vec<String>, DbError> {
        let rows = sqlx::query("SELECT name, pk FROM pragma_table_info(?1, ?2) ORDER BY pk")
            .bind(table)
            .bind(schema)
            .fetch_all(&mut self.conn)
            .await
            .map_err(map_err)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let cols: Vec<String> = rows
            .iter()
            .filter(|r| r.get::<i64, _>("pk") > 0)
            .map(|r| r.get("name"))
            .collect();
        Ok(if cols.is_empty() {
            vec!["rowid".to_string()]
        } else {
            cols
        })
    }
}
