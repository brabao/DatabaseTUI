//! ClickHouse over its HTTP interface.
//!
//! One session is one HTTP endpoint and what every request of it carries:
//! the credentials, the current database and, for a read-only session, the
//! server's `readonly = 1`, which refuses every write and every change of
//! a setting. The server keeps nothing for the session between requests
//! ([`Session::use_database`] is a header), so there is no connection to
//! lose: a request that cannot reach the server, or whose answer is cut,
//! fails with [`DbError::ConnectionLost`] and the next one starts over.
//!
//! Rows come as `JSONCompact`: a `meta` block naming every column and its
//! ClickHouse type, then one line per row, streamed into the sink in
//! batches. A statement with a `FORMAT` clause of its own keeps it: its
//! output then streams as one text column. The errors are the server's own
//! (`Code: N. DB::Exception: message (ERROR_NAME)`), a syntax error with
//! the position it names. A statement is cancelled by `KILL QUERY WHERE
//! query_id = '...'`, sent on a request of its own and never waited for: a
//! query blocked in an integration engine keeps a synchronous kill
//! waiting, and the worker gives a cancellation 5 seconds before it
//! closes the session.
//!
//! The plan is `EXPLAIN json = 1, header = 1, indexes = 1`: a tree of steps
//! with their descriptions and the indexes that pruned parts and granules.
//! `EXPLAIN ANALYZE` executes the query, so it is only asked for queries;
//! a server without the mode (23.8 to 25.3, among others) answers the
//! request with a syntax error, and gets the plain plan and
//! [`PlanNote::NoAnalyze`] from then on.
//!
//! There are no transactions: [`Session::tx_state`] is [`TxState::Idle`],
//! manual mode is refused, and commit and rollback do nothing. The
//! databases are the schemas ([`Session::has_database_level`] is `false`).
//!
//! Through one of the app's tunnels, every request goes to its socket
//! (the client's `unix_socket`) instead of `host:port`; `host` stays the
//! name TLS checks, and the session holds its lease so the tunnel stays
//! open.

mod errors;
mod rows;
#[cfg(test)]
mod tests;
mod tls;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use futures_util::future::BoxFuture;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Client, Response, Url};
use serde_json::Value as Json;

use super::net;
use super::types::{
    Column, ColumnInfo, DriverKind, ExecSummary, ForeignKey, IndexInfo, Product, SchemaInfo,
    ServerVersion, SinkMsg, StatementKind, TableColumns, TableDetail, TableInfo, TableType, TxMode,
    TxState, Value,
};
use super::{CancelHandle, ConnectTarget, DbError, Driver, Release, RowSink, Session};
use crate::config::connections::{ConnectionParams, TlsMode};
use crate::plan::{PlanFormat, PlanNote, RawPlan};
use crate::sql::{classify, tokenize, Dialect, Token, TokenKind};
use crate::ssh::TunnelLease;

use errors::ServerError;
use rows::{row_values, Rows};

/// Rows per [`SinkMsg::Rows`].
const BATCH_SIZE: usize = 100;
/// The format rows are asked in.
const ROW_FORMAT: &str = "JSONCompact";
/// The format of a version string and of a plan in JSON.
const TEXT_FORMAT: &str = "TSVRaw";

/// The plan prefix. It holds no line break, so a position the server names
/// is one in the explained statement.
const PLAN_PREFIX: &str = "EXPLAIN json = 1, header = 1, indexes = 1 ";
const ANALYZE_PREFIX: &str = "EXPLAIN ANALYZE json = 1, header = 1, indexes = 1 ";
/// Where the parser stops when the server has no `ANALYZE` mode: the
/// first byte after `EXPLAIN ANALYZE `, as an offset in the request.
const NO_ANALYZE_POSITION: usize = "EXPLAIN ANALYZE ".len();

const NO_MANUAL_TX: &str = "manual transactions (ClickHouse has none)";
const NO_ANALYZE_WRITES: &str =
    "EXPLAIN ANALYZE of a statement that writes: ClickHouse cannot undo it";
const NO_FILE_DATABASE: &str = "a server address: ClickHouse is reached over HTTP";
/// The engines that are views.
const VIEW_ENGINES: [&str; 3] = ["View", "LiveView", "WindowView"];
/// The kinds of a column computed from others.
const GENERATED_KINDS: [&str; 3] = ["MATERIALIZED", "ALIAS", "COMPUTED"];

const SCHEMAS_SQL: &str = "SELECT name FROM system.databases ORDER BY name";
const DATABASE_SQL: &str = "SELECT name FROM system.databases WHERE name = {name:String}";
const TABLES_SQL: &str =
    "SELECT name, engine FROM system.tables WHERE database = {schema:String} ORDER BY name";
const TABLE_SQL: &str = "SELECT engine FROM system.tables WHERE database = {schema:String} \
    AND name = {table:String}";
const KEYS_SQL: &str = "SELECT primary_key, sorting_key FROM system.tables \
    WHERE database = {schema:String} AND name = {table:String}";
const COLUMNS_SQL: &str = "SELECT name, type, default_kind, is_in_primary_key \
    FROM system.columns WHERE database = {schema:String} AND table = {table:String} \
    ORDER BY position";
const SCHEMA_COLUMNS_SQL: &str = "SELECT table, name, type, default_kind, is_in_primary_key \
    FROM system.columns WHERE database = {schema:String} ORDER BY table, position";
const SKIPPING_SQL: &str = "SELECT name, expr FROM system.data_skipping_indices \
    WHERE database = {schema:String} AND table = {table:String} ORDER BY name";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// ClickHouse over its HTTP interface; creates sessions.
#[derive(Debug, Default, Clone, Copy)]
pub struct ClickHouseDriver;

#[async_trait]
impl Driver for ClickHouseDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Clickhouse
    }

    /// Opens the endpoint: `https` unless TLS is disabled (`prefer` falls
    /// back to plain HTTP when the handshake fails), through the tunnel's
    /// socket when there is one, then asks the server's version.
    async fn connect(&self, target: &ConnectTarget) -> Result<Box<dyn Session>, DbError> {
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
            return Err(DbError::Unsupported(NO_FILE_DATABASE));
        };
        let (tls, ca, timeout) = (*tls, tls_ca.clone(), target.timeout);
        let socket = target.via.as_ref().map(|via| via.endpoint().to_path_buf());
        let http = tokio::task::spawn_blocking(move || {
            tls::build_client(tls, ca.as_deref(), timeout, socket.as_deref())
        })
        .await
        .map_err(|e| DbError::Connect(e.to_string()))?
        .map_err(DbError::Connect)?;
        let mut auth = HeaderMap::new();
        let value = |text: &str| -> Result<HeaderValue, DbError> {
            HeaderValue::from_str(text).map_err(|_| {
                DbError::Connect("the user or the password is not valid HTTP text".into())
            })
        };
        auth.insert("x-clickhouse-user", value(user)?);
        if let Some(password) = &target.password {
            let mut key = value(password.expose())?;
            key.set_sensitive(true);
            auth.insert("x-clickhouse-key", key);
        }
        let mut last = None;
        for scheme in schemes(tls) {
            let mut session = ClickHouseSession {
                http: http.clone(),
                base: format!("{scheme}://{host}:{port}/"),
                auth: auth.clone(),
                database: target.database.clone().or_else(|| database.clone()),
                read_only: target.read_only,
                agent: target.agent,
                version: ServerVersion::new(Product::Clickhouse, String::new()),
                running: Arc::new(Mutex::new(None)),
                cancel_requested: Arc::new(AtomicBool::new(false)),
                analyze: None,
                next_id: Arc::new(AtomicU64::new(1)),
                via: target.via.clone(),
            };
            match session.handshake().await {
                Ok(()) => return Ok(Box::new(session)),
                // `prefer`: the next scheme is plain HTTP.
                Err(e @ (DbError::Connect(_) | DbError::ConnectionLost(_))) => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| DbError::Connect("no way to reach the server".into())))
    }
}

/// The schemes to try, in order.
fn schemes(tls: TlsMode) -> &'static [&'static str] {
    match tls {
        TlsMode::Disable => &["http"],
        TlsMode::Prefer => &["https", "http"],
        TlsMode::Require | TlsMode::VerifyCa | TlsMode::VerifyFull => &["https"],
    }
}

/// One session: the endpoint, what every request carries, and the
/// statement in flight.
pub struct ClickHouseSession {
    http: Client,
    /// `http(s)://host:port/`.
    base: String,
    /// `X-ClickHouse-User` and `X-ClickHouse-Key` (the key is sensitive:
    /// its `Debug` hides it).
    auth: HeaderMap,
    database: Option<String>,
    read_only: bool,
    agent: bool,
    version: ServerVersion,
    /// The query id of the statement in flight, for a cancel handle.
    running: Arc<Mutex<Option<String>>>,
    cancel_requested: Arc<AtomicBool>,
    /// Whether the server has `EXPLAIN ANALYZE`: unknown until asked.
    analyze: Option<bool>,
    /// The numbers of the session's query ids.
    next_id: Arc<AtomicU64>,
    /// The tunnel the endpoint is reached through, held so it stays open
    /// (its drop would let the tunnel close).
    #[expect(dead_code, reason = "held for its drop, never read")]
    via: Option<TunnelLease>,
}

impl std::fmt::Debug for ClickHouseSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseSession")
            .field("base", &self.base)
            .field("database", &self.database)
            .field("read_only", &self.read_only)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

/// A request to the server: the statement and what goes in its URL.
struct Request<'a> {
    sql: &'a str,
    format: &'static str,
    /// Settings, by the names ClickHouse knows them.
    settings: Vec<(&'static str, String)>,
    /// `{name: Type}` parameters of `sql`, as `param_name`.
    params: Vec<(&'static str, String)>,
    /// What the server reports as the statement's `query_id`.
    query_id: String,
}

/// What a cancel handle needs: a copy of the session's endpoint.
#[derive(Clone)]
struct Endpoint {
    http: Client,
    base: String,
    auth: HeaderMap,
    /// The query id of the statement in flight.
    running: Arc<Mutex<Option<String>>>,
    /// Whether a cancellation was asked for since the handle was made.
    requested: Arc<AtomicBool>,
}

impl Endpoint {
    /// `KILL QUERY WHERE query_id = '...'` for the statement in flight:
    /// not synchronous, so it returns even when the statement is stuck in
    /// an integration engine.
    async fn kill(self) -> Result<(), DbError> {
        let Some(id) = lock(&self.running).clone() else {
            // Nothing in flight: nothing was cancelled.
            return Ok(());
        };
        // From here on, the server ends the statement without an error
        // (a killed query's answer is cut, not refused): that is the
        // user's cancel, not a result.
        self.requested.store(true, Ordering::SeqCst);
        let url = Url::parse(&self.base).expect("a base URL built by the driver");
        let killed = async {
            let resp = self
                .http
                .post(url)
                .headers(self.auth.clone())
                .body(format!("KILL QUERY WHERE query_id = '{id}'"))
                .send()
                .await
                .map_err(|e| DbError::CancelFailed(describe(&e)))?;
            if resp.status().is_success() {
                return Ok(());
            }
            let code =
                header(&resp, "x-clickhouse-exception-code").and_then(|c| c.parse::<u16>().ok());
            let body = resp.text().await.unwrap_or_default();
            Err(DbError::CancelFailed(
                ServerError::parse(&body, code).message,
            ))
        }
        .await;
        if killed.is_err() {
            // The statement was not killed: it ends as a result.
            self.requested.store(false, Ordering::SeqCst);
        }
        killed
    }
}

impl ClickHouseSession {
    /// The session's endpoint, for a cancel handle.
    fn endpoint(&self) -> Endpoint {
        Endpoint {
            http: self.http.clone(),
            base: self.base.clone(),
            auth: self.auth.clone(),
            running: Arc::clone(&self.running),
            requested: Arc::clone(&self.cancel_requested),
        }
    }

    /// Asks the server's version.
    async fn handshake(&mut self) -> Result<(), DbError> {
        let req = Request {
            sql: "SELECT version()",
            format: TEXT_FORMAT,
            settings: Vec::new(),
            params: Vec::new(),
            query_id: self.next_query_id(),
        };
        let resp = self.send(&req).await?;
        if !resp.status().is_success() {
            return Err(refused(resp).await.error());
        }
        let text = resp
            .text()
            .await
            .map_err(|e| DbError::ConnectionLost(describe(&e)))?;
        let version = text.trim();
        if !version.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(DbError::Connect(format!(
                "not a ClickHouse HTTP endpoint: {version:?}"
            )));
        }
        self.version = ServerVersion::new(Product::Clickhouse, version.to_owned());
        Ok(())
    }

    /// Sends `req` and returns the server's answer, whatever its status.
    async fn send(&self, req: &Request<'_>) -> Result<Response, DbError> {
        let url = self.url(req);
        let mut request = self
            .http
            .post(url)
            .headers(self.auth.clone())
            .body(req.sql.to_owned());
        if let Some(database) = &self.database {
            request = request.header("x-clickhouse-database", database);
        }
        request.send().await.map_err(|e| transport_error(&e))
    }

    /// The URL of `req`: the endpoint with its settings and parameters.
    fn url(&self, req: &Request<'_>) -> String {
        let mut url = Url::parse(&self.base).expect("a base URL built by the driver");
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("query_id", &req.query_id);
            if self.read_only {
                pairs.append_pair("readonly", "1");
            }
            for (k, v) in &req.settings {
                pairs.append_pair(k, v);
            }
            for (k, v) in &req.params {
                pairs.append_pair(k, v);
            }
            pairs.append_pair("default_format", req.format);
            if req.format == ROW_FORMAT {
                // 64-bit numbers as JSON numbers: a quoted one is a string.
                pairs.append_pair("output_format_json_quote_64bit_integers", "0");
                pairs.append_pair("output_format_json_quote_64bit_floats", "0");
            }
        }
        url.to_string()
    }

    /// The next query id: never one of another session or statement.
    fn next_query_id(&self) -> String {
        let n = self.next_id.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!("dbtui-{:x}-{:x}-{n:x}", std::process::id(), nanos)
    }

    /// Runs `sql` and streams its answer into `sink` (nowhere when
    /// `None`).
    async fn run(
        &mut self,
        sql: &str,
        kind: StatementKind,
        sink: Option<RowSink>,
    ) -> Result<ExecSummary, DbError> {
        let mut req = Request {
            sql,
            format: ROW_FORMAT,
            settings: Vec::new(),
            params: Vec::new(),
            query_id: self.next_query_id(),
        };
        if kind == StatementKind::Insert {
            // Without it the server may answer before the rows are in.
            req.settings.push(("wait_end_of_query", "1".to_owned()));
        }
        *lock(&self.running) = Some(req.query_id.clone());
        let result = self.answer(&req, kind, sink).await;
        *lock(&self.running) = None;
        result
    }

    /// The rows of a lookup on the system tables.
    async fn lookup(
        &self,
        sql: &str,
        params: Vec<(&'static str, String)>,
    ) -> Result<Vec<Vec<Json>>, DbError> {
        let req = Request {
            sql,
            format: ROW_FORMAT,
            settings: Vec::new(),
            params,
            query_id: self.next_query_id(),
        };
        *lock(&self.running) = Some(req.query_id.clone());
        let sent = async {
            let resp = self.send(&req).await?;
            if !resp.status().is_success() {
                return Err(refused(resp).await.error());
            }
            let mut rows = Rows::new(resp);
            rows.meta().await?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().await? {
                out.push(row);
            }
            Ok(out)
        }
        .await;
        *lock(&self.running) = None;
        sent
    }

    /// The rows of one of the metadata statements of a schema.
    async fn meta(&self, sql: &str, schema: &str) -> Result<Vec<Vec<Json>>, DbError> {
        self.lookup(sql, vec![("param_schema", schema.to_owned())])
            .await
    }

    /// The rows of one of the metadata statements of a table.
    async fn meta_table(
        &self,
        sql: &str,
        schema: &str,
        table: &str,
    ) -> Result<Vec<Vec<Json>>, DbError> {
        self.lookup(
            sql,
            vec![
                ("param_schema", schema.to_owned()),
                ("param_table", table.to_owned()),
            ],
        )
        .await
    }

    /// Streams the answer to `req` into `sink`, as the outcome of a
    /// statement of kind `kind`.
    async fn answer(
        &self,
        req: &Request<'_>,
        kind: StatementKind,
        sink: Option<RowSink>,
    ) -> Result<ExecSummary, DbError> {
        let resp = self.send(req).await?;
        if !resp.status().is_success() {
            return Err(refused(resp).await.error());
        }
        let summary = Summary::of(&resp);
        // The format the server used: the statement's own when it has one.
        let compact = header(&resp, "x-clickhouse-format").as_deref() == Some(ROW_FORMAT);
        let mut rows = Rows::new(resp);
        let columns = if compact {
            let columns = rows.meta().await?;
            // An `INSERT`'s answer names no column.
            if !columns.is_empty() {
                deliver(
                    &sink,
                    SinkMsg::Columns(
                        columns
                            .iter()
                            .map(|c| Column {
                                name: c.name.clone(),
                                type_name: c.r#type.clone(),
                            })
                            .collect(),
                    ),
                )
                .await;
            }
            columns
        } else {
            deliver(
                &sink,
                SinkMsg::Columns(vec![Column {
                    name: "output".to_owned(),
                    type_name: "String".to_owned(),
                }]),
            )
            .await;
            Vec::new()
        };
        let mut batch: Vec<Vec<Value>> = Vec::with_capacity(BATCH_SIZE);
        if compact {
            while let Some(row) = rows.next().await? {
                batch.push(row_values(row, &columns));
                if batch.len() == BATCH_SIZE {
                    deliver(&sink, SinkMsg::Rows(std::mem::take(&mut batch))).await;
                }
            }
        } else {
            while let Some(line) = rows.line().await? {
                batch.push(vec![Value::Text(line)]);
                if batch.len() == BATCH_SIZE {
                    deliver(&sink, SinkMsg::Rows(std::mem::take(&mut batch))).await;
                }
            }
        }
        if !batch.is_empty() {
            deliver(&sink, SinkMsg::Rows(batch)).await;
        }
        Ok(ExecSummary {
            kind,
            rows_affected: summary.rows_affected(kind),
            extra_results: 0,
        })
    }

    /// A `USE` the user ran: the server keeps nothing of a session between
    /// requests, so its effect is the header of those that follow, which
    /// the caller sets. In a read-only session the server refuses it (it
    /// changes a setting), so the name is checked against
    /// `system.databases` instead; elsewhere the server runs it, and says
    /// itself when the database does not exist.
    async fn use_statement(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
        let db = use_of(sql).expect("the caller checked for a `USE`");
        if !self.read_only {
            return self.run(sql, StatementKind::Other, Some(sink)).await;
        }
        let rows = self
            .lookup(DATABASE_SQL, vec![("param_name", db.clone())])
            .await?;
        if rows.is_empty() {
            return Err(DbError::Query {
                message: format!("Database {db} does not exist. (UNKNOWN_DATABASE)"),
                position: None,
            });
        }
        Ok(ExecSummary {
            kind: StatementKind::Other,
            rows_affected: None,
            extra_results: 0,
        })
    }

    /// The plan of `sql`: the ANALYZE form when asked for and the server
    /// has it, else the plain plan.
    async fn plan(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError> {
        if analyze && self.analyze != Some(false) {
            match self.plan_text(&format!("{ANALYZE_PREFIX}{sql}")).await {
                Ok(text) => {
                    self.analyze = Some(true);
                    return Ok(RawPlan {
                        format: PlanFormat::ClickhouseJson,
                        text,
                        analyzed: true,
                        notes: Vec::new(),
                    });
                }
                // The parser stopped right after the word: there is no such
                // mode on this server.
                Err(DbError::Query {
                    position: Some(p), ..
                }) if p == NO_ANALYZE_POSITION => self.analyze = Some(false),
                Err(e) => return Err(net::unprefix_position(e, ANALYZE_PREFIX.len())),
            }
        }
        // A cancel the server answered without an error is still the user's.
        let notes = if analyze {
            vec![PlanNote::NoAnalyze]
        } else {
            Vec::new()
        };
        let text = self
            .plan_text(&format!("{PLAN_PREFIX}{sql}"))
            .await
            .map_err(|e| net::unprefix_position(e, PLAN_PREFIX.len()))?;
        Ok(RawPlan {
            format: PlanFormat::ClickhouseJson,
            text,
            analyzed: false,
            notes,
        })
    }

    /// The text of the plan the server answers to `wrapped` (a request
    /// whose errors keep the positions they name in `wrapped`).
    async fn plan_text(&self, wrapped: &str) -> Result<String, DbError> {
        let req = Request {
            sql: wrapped,
            format: TEXT_FORMAT,
            settings: Vec::new(),
            params: Vec::new(),
            query_id: self.next_query_id(),
        };
        *lock(&self.running) = Some(req.query_id.clone());
        let sent = async {
            let resp = self.send(&req).await?;
            if !resp.status().is_success() {
                return Err(refused(resp).await.error());
            }
            resp.text()
                .await
                .map_err(|e| DbError::ConnectionLost(describe(&e)))
        }
        .await;
        *lock(&self.running) = None;
        if self.cancel_requested.load(Ordering::SeqCst) {
            return Err(DbError::Cancelled);
        }
        sent
    }
}

#[async_trait]
impl Session for ClickHouseSession {
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
        let kind = classify(sql, Dialect::Clickhouse);
        // One statement per request: the server would refuse the second.
        if self.agent && net::several_statements(sql, Dialect::Clickhouse) {
            return Err(DbError::Unsupported(net::AGENT_SEVERAL));
        }
        // A `USE`: from here on, every request carries that database.
        let result = if let Some(db) = use_of(sql) {
            let summary = self.use_statement(sql, sink).await?;
            self.database = Some(db);
            summary
        } else {
            self.run(sql, kind, Some(sink)).await?
        };
        // A cancel the server answered without an error is still the user's.
        if self.cancel_requested.load(Ordering::SeqCst) {
            return Err(DbError::Cancelled);
        }
        Ok(result)
    }

    /// ClickHouse explains queries only; ANALYZE runs the query, so it
    /// is never asked for a statement that writes.
    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError> {
        if net::several_statements(sql, Dialect::Clickhouse) {
            return Err(DbError::Unsupported(net::SEVERAL_STATEMENTS));
        }
        if analyze && classify(sql, Dialect::Clickhouse) != StatementKind::Select {
            return Err(DbError::Unsupported(NO_ANALYZE_WRITES));
        }
        self.plan(sql, analyze).await
    }

    /// A new statement: a request of an earlier one no longer counts.
    fn cancel_handle(&self) -> CancelHandle {
        self.cancel_requested.store(false, Ordering::SeqCst);
        let endpoint = self.endpoint();
        CancelHandle::new(move || {
            let endpoint = endpoint.clone();
            Box::pin(endpoint.kill()) as BoxFuture<'static, Result<(), DbError>>
        })
    }

    fn server_version(&self) -> &ServerVersion {
        &self.version
    }

    /// The "database" of ClickHouse is the schema.
    fn has_database_level(&self) -> bool {
        false
    }

    fn tx_state(&self) -> TxState {
        TxState::Idle
    }

    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError> {
        match mode {
            TxMode::Auto => Ok(()),
            TxMode::Manual => Err(DbError::Unsupported(NO_MANUAL_TX)),
        }
    }

    async fn commit(&mut self) -> Result<(), DbError> {
        Ok(())
    }

    async fn rollback(&mut self) -> Result<(), DbError> {
        Ok(())
    }

    /// A header of every request from now on; nothing is sent.
    async fn use_database(&mut self, db: &str) -> Result<(), DbError> {
        self.database = Some(db.to_owned());
        Ok(())
    }

    fn current_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    /// `KILL QUERY` ends the statement on the server, so a pending result
    /// is cancelled before what is left is read.
    fn release_policy(&self, _sql: &str) -> Release {
        Release::CancelThenDrain
    }

    async fn list_databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(self
            .list_schemas()
            .await?
            .into_iter()
            .map(|s| s.name)
            .collect())
    }

    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        Ok(self
            .lookup(SCHEMAS_SQL, Vec::new())
            .await?
            .into_iter()
            .map(|row| SchemaInfo {
                name: text(&row, 0),
            })
            .collect())
    }

    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError> {
        Ok(self
            .meta(TABLES_SQL, schema)
            .await?
            .into_iter()
            .map(|row| TableInfo {
                schema: schema.to_owned(),
                name: text(&row, 0),
                kind: table_kind(&text(&row, 1)),
                partition_of: None,
            })
            .collect())
    }

    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError> {
        let engine = self.meta_table(TABLE_SQL, schema, table).await?;
        let Some(engine) = engine.first().map(|row| text(row, 0)) else {
            // The server's own words.
            return Err(DbError::Query {
                message: format!("Table {schema}.{table} does not exist. (UNKNOWN_TABLE)"),
                position: None,
            });
        };
        let columns = self.meta_table(COLUMNS_SQL, schema, table).await?;
        let keys = self.meta_table(KEYS_SQL, schema, table).await?;
        // Not every profile may read them: a table without the list is
        // still described.
        let skipping = self
            .meta_table(SKIPPING_SQL, schema, table)
            .await
            .unwrap_or_default();
        Ok(table_detail(
            schema,
            table,
            &engine,
            &columns,
            keys.first(),
            &skipping,
        ))
    }

    async fn foreign_keys(&mut self, _schema: &str) -> Result<Vec<ForeignKey>, DbError> {
        Ok(Vec::new())
    }

    /// Unqualified names resolve against the current database.
    async fn search_path(&mut self) -> Result<Vec<String>, DbError> {
        Ok(self.database.iter().cloned().collect())
    }

    async fn schema_columns(&mut self, schema: &str) -> Result<Vec<TableColumns>, DbError> {
        let mut out: Vec<TableColumns> = Vec::new();
        for row in self.meta(SCHEMA_COLUMNS_SQL, schema).await? {
            let name = text(&row, 0);
            match out.last_mut().filter(|t| t.table == name) {
                Some(t) => t.columns.push(column_info(&row[1..])),
                None => out.push(TableColumns {
                    table: name,
                    columns: vec![column_info(&row[1..])],
                }),
            }
        }
        Ok(out)
    }
}

/// The database a `USE` statement names, unquoted; `None` for any other
/// statement, or a `USE` without a plain name.
fn use_of(sql: &str) -> Option<String> {
    let text = |t: &Token| &sql[t.start..t.end];
    let mut tokens = tokenize(sql, Dialect::Clickhouse).into_iter();
    let word = |t: &Token| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment);
    // `USE` is no keyword of the lexer: a bare word will do.
    let first = tokens.find(word)?;
    if !matches!(first.kind, TokenKind::Keyword | TokenKind::Identifier)
        || !text(&first).eq_ignore_ascii_case("use")
    {
        return None;
    }
    let name = tokens.find(word)?;
    match name.kind {
        // A keyword reads as a name here too (`USE system`).
        TokenKind::Identifier | TokenKind::Keyword => Some(text(&name).to_owned()),
        // `` `name` `` or `"name"`, the quote doubled inside.
        TokenKind::QuotedIdentifier => {
            let raw = text(&name);
            let quote = raw.chars().next()?;
            let inner = raw.get(1..raw.len().checked_sub(1)?)?;
            Some(inner.replace(&format!("{quote}{quote}"), &quote.to_string()))
        }
        _ => None,
    }
}

/// Hands `msg` to `sink`, waiting while the channel is full (the
/// backpressure the worker's reading gives). A dropped receiver is the
/// worker releasing a pending result: the rest is read and dropped.
async fn deliver(sink: &Option<RowSink>, msg: SinkMsg) {
    if let Some(sink) = sink {
        let _ = sink.send(msg).await;
    }
}

/// A transport failure: the connection to the server, or its answer.
fn transport_error(e: &reqwest::Error) -> DbError {
    if e.is_timeout() {
        DbError::Timeout
    } else if e.is_connect() {
        DbError::Connect(describe(e))
    } else {
        DbError::ConnectionLost(describe(e))
    }
}

/// An error's message, with its causes.
fn describe(e: &reqwest::Error) -> String {
    let mut msg = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        source = s.source();
    }
    msg
}

/// Reads an answer the server refused.
async fn refused(resp: Response) -> ServerError {
    let code = header(&resp, "x-clickhouse-exception-code").and_then(|c| c.parse().ok());
    let body = resp.text().await.unwrap_or_default();
    ServerError::parse(&body, code)
}

/// A header's value, when it holds text.
fn header(resp: &Response, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

/// What the server reports of a statement (`X-ClickHouse-Summary`).
#[derive(Debug, Default, PartialEq, Eq)]
struct Summary {
    /// The rows an `INSERT` wrote.
    written_rows: Option<u64>,
}

impl Summary {
    /// The summary of an answer, when it carries one.
    fn of(resp: &Response) -> Summary {
        let json = header(resp, "x-clickhouse-summary")
            .and_then(|s| serde_json::from_str::<Json>(&s).ok());
        Summary {
            written_rows: json
                .as_ref()
                .and_then(|j| j.get("written_rows"))
                .and_then(number),
        }
    }

    /// The rows a statement changed: an `INSERT`'s. A mutation runs in the
    /// background, so what it wrote so far is not "the rows it changed".
    fn rows_affected(&self, kind: StatementKind) -> Option<u64> {
        match kind {
            StatementKind::Insert => self.written_rows,
            _ => None,
        }
    }
}

/// A number the server reports as digits, quoted or not.
fn number(v: &Json) -> Option<u64> {
    match v {
        Json::Number(n) => n.as_u64(),
        Json::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A cell of a metadata row as text.
fn text(row: &[Json], i: usize) -> String {
    match row.get(i) {
        Some(Json::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// A cell of a metadata row as a flag.
fn flag(row: &[Json], i: usize) -> bool {
    matches!(row.get(i), Some(Json::Number(n)) if n.as_u64().is_some_and(|n| n != 0))
        || matches!(row.get(i), Some(Json::String(s)) if s == "1")
}

/// A table or a view, by its engine.
fn table_kind(engine: &str) -> TableType {
    if VIEW_ENGINES.contains(&engine) {
        TableType::View
    } else {
        TableType::Table
    }
}

/// A column of `system.columns`: `name`, `type`, `default_kind` and
/// `is_in_primary_key`.
fn column_info(row: &[Json]) -> ColumnInfo {
    let type_name = text(row, 1);
    ColumnInfo {
        nullable: type_name
            .trim_start()
            .get(..9)
            .is_some_and(|p| p.eq_ignore_ascii_case("Nullable(")),
        primary_key: flag(row, 3),
        generated: GENERATED_KINDS.contains(&text(row, 2).as_str()),
        name: text(row, 0),
        type_name,
    }
}

/// The keys of a table, as `system.tables` writes them: `a, b`.
fn key_columns(key: &str) -> Vec<String> {
    key.trim_matches(|c| c == '(' || c == ')')
        .split(',')
        .map(|c| c.trim().to_owned())
        .filter(|c| !c.is_empty())
        .collect()
}

/// The detail of a table from what the system tables say of it: its
/// engine, its columns, the `PRIMARY KEY` and `ORDER BY` keys (the latter
/// when it differs) and its data skipping indices.
fn table_detail(
    schema: &str,
    table: &str,
    engine: &str,
    columns: &[Vec<Json>],
    keys: Option<&Vec<Json>>,
    skipping: &[Vec<Json>],
) -> TableDetail {
    let (primary, sorting) = keys.map_or_else(
        || (Vec::new(), Vec::new()),
        |k| (key_columns(&text(k, 0)), key_columns(&text(k, 1))),
    );
    let mut indexes = Vec::new();
    if !primary.is_empty() {
        indexes.push(IndexInfo {
            name: "PRIMARY KEY".to_owned(),
            columns: primary.clone(),
            unique: false,
        });
    }
    if !sorting.is_empty() && sorting != primary {
        indexes.push(IndexInfo {
            name: "ORDER BY".to_owned(),
            columns: sorting,
            unique: false,
        });
    }
    for row in skipping {
        indexes.push(IndexInfo {
            name: text(row, 0),
            columns: vec![text(row, 1)],
            unique: false,
        });
    }
    TableDetail {
        table: TableInfo {
            schema: schema.to_owned(),
            name: table.to_owned(),
            kind: table_kind(engine),
            partition_of: None,
        },
        columns: columns.iter().map(|row| column_info(row)).collect(),
        indexes,
        foreign_keys: Vec::new(),
    }
}

#[cfg(test)]
mod mapping_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_summary_gives_the_rows_an_insert_wrote() {
        assert_eq!(
            Summary {
                written_rows: Some(3)
            }
            .rows_affected(StatementKind::Insert),
            Some(3)
        );
        for kind in [
            StatementKind::Select,
            StatementKind::Update,
            StatementKind::Delete,
            StatementKind::Ddl,
        ] {
            assert_eq!(
                Summary {
                    written_rows: Some(3)
                }
                .rows_affected(kind),
                None,
                "{kind:?}"
            );
        }
        assert_eq!(
            Summary::default().rows_affected(StatementKind::Insert),
            None
        );
    }

    #[test]
    fn cells_of_metadata_rows() {
        assert_eq!(text(&[json!("a"), json!(5)], 1), "5");
        assert_eq!(text(&[json!("a")], 3), "");
        assert!(flag(&[json!(1)], 0));
        assert!(!flag(&[json!(0)], 0));
        assert!(flag(&[json!("1")], 0));
        assert_eq!(number(&json!("12")), Some(12));
        assert_eq!(number(&json!(12)), Some(12));
        assert_eq!(number(&json!("x")), None);
    }

    #[test]
    fn views_are_views() {
        assert_eq!(table_kind("View"), TableType::View);
        assert_eq!(table_kind("LiveView"), TableType::View);
        assert_eq!(table_kind("MergeTree"), TableType::Table);
        assert_eq!(table_kind("MaterializedView"), TableType::Table);
        assert_eq!(table_kind("MySQL"), TableType::Table);
    }

    #[test]
    fn columns_come_from_the_system_table() {
        let c = |name: &str, ty: &str, kind: &str, pk: u8| {
            column_info(&[json!(name), json!(ty), json!(kind), json!(pk)])
        };
        assert_eq!(
            c("platform_id", "UInt64", "", 1),
            ColumnInfo {
                name: "platform_id".into(),
                type_name: "UInt64".into(),
                nullable: false,
                primary_key: true,
                generated: false,
            }
        );
        assert!(c("x", "Nullable(String)", "", 0).nullable);
        assert!(c("x", "nullable(String)", "", 0).nullable);
        assert!(!c("x", "Array(Nullable(String))", "", 0).nullable);
        assert!(!c("updated_at", "DateTime", "DEFAULT", 0).generated);
        assert!(c("k", "UInt64", "MATERIALIZED", 0).generated);
        assert!(c("k", "UInt64", "ALIAS", 0).generated);
        assert!(c("k", "UInt64", "COMPUTED", 0).generated);
    }

    #[test]
    fn keys_and_indices_become_indexes() {
        assert_eq!(key_columns("item_id, date"), vec!["item_id", "date"]);
        assert_eq!(key_columns("(a, b)"), vec!["a", "b"]);
        assert!(key_columns("").is_empty());
        let columns = vec![
            vec![json!("item_id"), json!("String"), json!(""), json!(1)],
            vec![json!("price"), json!("UInt32"), json!(""), json!(0)],
        ];
        let keys = vec![json!("item_id"), json!("item_id, date")];
        let skipping = vec![vec![json!("idx_price"), json!("minmax(price)")]];
        let detail = table_detail(
            "default",
            "t",
            "MergeTree",
            &columns,
            Some(&keys),
            &skipping,
        );
        assert_eq!(detail.table.kind, TableType::Table);
        assert_eq!(detail.columns.len(), 2);
        assert_eq!(
            detail.indexes,
            vec![
                IndexInfo {
                    name: "PRIMARY KEY".into(),
                    columns: vec!["item_id".into()],
                    unique: false
                },
                IndexInfo {
                    name: "ORDER BY".into(),
                    columns: vec!["item_id".into(), "date".into()],
                    unique: false
                },
                IndexInfo {
                    name: "idx_price".into(),
                    columns: vec!["minmax(price)".into()],
                    unique: false
                },
            ]
        );
        // The same keys: one index.
        let same = vec![json!("item_id, date"), json!("item_id, date")];
        let detail = table_detail("default", "t", "MergeTree", &columns, Some(&same), &[]);
        assert_eq!(detail.indexes.len(), 1);
        let none = table_detail("default", "v", "View", &columns, None, &[]);
        assert!(none.indexes.is_empty());
        assert_eq!(none.table.kind, TableType::View);
    }

    #[test]
    fn a_use_statement_names_its_database() {
        assert_eq!(use_of("USE amazon"), Some("amazon".into()));
        assert_eq!(use_of("use amazon"), Some("amazon".into()));
        assert_eq!(use_of("USE `my db`"), Some("my db".into()));
        assert_eq!(use_of("USE \"my db\""), Some("my db".into()));
        assert_eq!(use_of("USE `a``b`"), Some("a`b".into()));
        assert_eq!(use_of("USE system"), Some("system".into()));
        assert_eq!(
            use_of("-- c\nUSE amazon SETTINGS x = 1"),
            Some("amazon".into())
        );
        assert_eq!(use_of("SELECT 1"), None);
        assert_eq!(use_of("USEless"), None);
        assert_eq!(use_of("USE 1"), None);
        assert_eq!(use_of("USE"), None);
    }

    #[test]
    fn schemes_by_tls_mode() {
        assert_eq!(schemes(TlsMode::Disable), &["http"]);
        assert_eq!(schemes(TlsMode::Prefer), &["https", "http"]);
        assert_eq!(schemes(TlsMode::Require), &["https"]);
        assert_eq!(schemes(TlsMode::VerifyCa), &["https"]);
        assert_eq!(schemes(TlsMode::VerifyFull), &["https"]);
    }
}
