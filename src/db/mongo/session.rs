//! The MongoDB [`Session`]: each statement runs in the session's JavaScript engine, and its
//! final value becomes the worker's results (plan decisions 15–18, 23, 27 and 35).
//!
//! **Statements.** The shell commands (`use`, `show dbs`, `show collections`, `it`) run
//! here; anything else is JavaScript for the session's [`Engine`], whose thread starts with
//! the first statement that needs it (a session that only answers metadata never has one).
//! What the statement printed goes out first ([`SinkMsg::Log`]), then its final value: a
//! cursor, an array made only of documents or a document is a grid with a column per
//! top-level key ([`Shape`]), sent 100 documents at a time, the keys first seen in a
//! later batch going out as [`SinkMsg::MoreColumns`]; any other value is one `result`
//! column (`undefined` is no result at all). A cursor is read only as fast as the worker
//! takes its rows, so the grid pages on demand; once the receiver is gone the session stops
//! reading and drops the cursor, which closes it on the server (decision 16).
//!
//! **Cancellation.** Every `execute` runs under a generation (1, 2, ...), and every server
//! operation it makes carries the comment `dbtui:<tag>:<generation>` ([`op_comment`]), with
//! a random `<tag>` per session. A [`CancelHandle`] belongs to the generation current when it
//! was made. Cancelling interrupts that generation in the session's [`Interrupter`], which the
//! engine (its JavaScript and its backend calls) and the session's own reads watch, so a
//! statement of that generation that has not started yet ends with [`DbError::Cancelled`]
//! at once; then it asks the server to kill the operations with that comment (`killOp`
//! through the session's own client). The interrupter exists before the engine does, so a
//! cancel before the first statement counts. Known limit: a cursor opened by one statement
//! and read by a later one (`c = db.c.find(); c.next()`, then `c.next()`) keeps the comment
//! of the statement that opened it, so cancelling the later one stops its read in the
//! process but does not kill that `getMore` on the server, which ends by itself.
//!
//! **Watchdog.** QuickJS-ng drops the interrupt in a few shapes of code (a job that queues
//! itself again inside a loop that catches everything, see the engine's documentation). When
//! the engine has not answered three seconds after a cancel, the session answers
//! [`DbError::Cancelled`] and gives the engine up: its thread keeps running, detached, until
//! the script ends by itself, which it may never do (a core stays busy until the app
//! exits). The next statement starts a fresh engine, with a fresh interrupter (an engine's
//! interrupter is spent once the engine is dropped) and the database the session is on, and
//! says first that the variables of earlier statements are gone.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bson::{doc, Bson, Document};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::runtime::Handle;

use super::backend::{DocStream, MongoBackend};
use super::barrier::Policy;
use super::convert::{scalar_rows, Shape};
use super::engine::{
    op_comment, CursorSource, Engine, EngineConfig, Evaluated, Final, Interrupter, PendingCursor,
};
use crate::config::connections::ConnectionParams;
use crate::db::types::{
    ExecSummary, ForeignKey, Product, RowSink, SchemaInfo, ServerVersion, SinkMsg, StatementKind,
    TableColumns, TableDetail, TableInfo, TableType, TxMode, TxState,
};
use crate::db::{CancelHandle, ConnectTarget, DbError, Session};
use crate::i18n::{tr, trf, Msg};
use crate::mongo::{parse, ShellCommand};
use crate::plan::RawPlan;
use crate::ssh::tunnel::socks::SocksFront;

/// The most documents (or values) in one batch sent to the worker.
const BATCH: usize = 100;

/// How long after a cancel the session waits for the engine's answer before it gives the
/// engine up. The engine stops a statement well under a second after a cancel in every
/// shape known to keep the interrupt; three seconds leaves room for a loaded machine and
/// still gives the tab back quickly.
const WATCHDOG: Duration = Duration::from_secs(3);

/// The database `db` starts on when the connection names none, as in mongosh.
const DEFAULT_DATABASE: &str = "test";

/// A session on a MongoDB server (see the module documentation).
pub struct MongoSession {
    /// Where every operation goes.
    backend: Arc<dyn MongoBackend>,
    version: ServerVersion,
    /// What the barrier lets through: reads only, worded for the TUI or for read-only access.
    policy: Policy,
    /// The session's random tag in operation comments.
    tag: String,
    /// The connection's database: the only one listed when the user may not list them.
    home: String,
    /// The database `db` points at.
    database: String,
    /// The generation of the next (or running) `execute`.
    generation: u64,
    /// The interrupter of the current engine (or of the next one), shared with every cancel
    /// handle; replaced when the engine is given up.
    interrupter: Arc<Mutex<Interrupter>>,
    /// The JavaScript engine, started by the first statement that needs it.
    engine: Option<Engine>,
    /// The engine was given up: the next statement says the context is gone.
    context_lost: bool,
    /// The SOCKS5 front the client reaches the server through over an SSH tunnel; it
    /// stops (closing those connections) when the session is dropped.
    _front: Option<SocksFront>,
}

impl MongoSession {
    /// A session over `backend` (already connected, at server version `version`), on the
    /// target's database, else the connection's, else `test`.
    pub(crate) fn new(
        backend: Arc<dyn MongoBackend>,
        target: &ConnectTarget,
        version: String,
    ) -> MongoSession {
        let configured = match &target.config.params {
            ConnectionParams::Network { database, .. } => database.clone(),
            ConnectionParams::Sqlite { .. } => None,
        };
        let home = target
            .database
            .clone()
            .or(configured)
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| DEFAULT_DATABASE.to_string());
        MongoSession {
            backend,
            version: ServerVersion::new(Product::Mongodb, version),
            policy: if target.read_only {
                Policy::ReadOnly
            } else {
                Policy::ReadsOnly
            },
            tag: session_tag(),
            database: home.clone(),
            home,
            generation: 1,
            interrupter: Arc::default(),
            engine: None,
            context_lost: false,
            _front: None,
        }
    }

    /// The session keeping `front`, the SOCKS5 front its client goes through, open for as
    /// long as it lives.
    pub(crate) fn with_front(mut self, front: Option<SocksFront>) -> MongoSession {
        self._front = front;
        self
    }

    /// The interrupter cancels go to now.
    fn interrupter(&self) -> Interrupter {
        lock(&self.interrupter).clone()
    }

    /// The operation comment of the current generation.
    fn comment(&self) -> String {
        op_comment(&self.tag, self.generation)
    }

    /// Runs statement `sql` of generation `generation`.
    async fn statement(
        &mut self,
        sql: &str,
        out: &mut Out,
        generation: u64,
    ) -> Result<ExecSummary, DbError> {
        let stop = self.interrupter();
        if stop.is_interrupted(generation) {
            return Err(DbError::Cancelled);
        }
        if std::mem::take(&mut self.context_lost) {
            out.send(SinkMsg::Log(tr(Msg::MongoContextLost).to_string()))
                .await;
        }
        match parse(sql) {
            Some(ShellCommand::Use(name)) => {
                self.switch(&name).await?;
                let line = trf(Msg::MongoSwitchedDb, &[("name", &name)]);
                out.send(SinkMsg::Log(line)).await;
                Ok(summary(StatementKind::Other))
            }
            Some(ShellCommand::It) => {
                out.send(SinkMsg::Log(tr(Msg::MongoItNotNeeded).to_string()))
                    .await;
                Ok(summary(StatementKind::Other))
            }
            Some(ShellCommand::ShowDatabases) => {
                let comment = self.comment();
                let dbs = race(&stop, generation, self.backend.list_databases(&comment)).await?;
                let docs = dbs
                    .into_iter()
                    .map(|e| {
                        doc! {
                            "name": e.name,
                            "sizeOnDisk": i64::try_from(e.size_on_disk).unwrap_or(i64::MAX),
                            "empty": e.empty,
                        }
                    })
                    .collect();
                send_docs(out, Docs::new(docs), "name", &stop, generation).await?;
                Ok(summary(StatementKind::Select))
            }
            Some(ShellCommand::ShowCollections) => {
                let comment = self.comment();
                let colls = race(
                    &stop,
                    generation,
                    self.collections(&self.database, &comment),
                )
                .await?;
                let docs = colls
                    .into_iter()
                    .map(|(name, _)| doc! {"name": name})
                    .collect();
                send_docs(out, Docs::new(docs), "name", &stop, generation).await?;
                Ok(summary(StatementKind::Select))
            }
            None => self.javascript(sql, out, &stop, generation).await,
        }
    }

    /// Runs JavaScript statement `sql` in the engine and sends its log and final value
    /// (plan decision 23).
    async fn javascript(
        &mut self,
        sql: &str,
        out: &mut Out,
        stop: &Interrupter,
        generation: u64,
    ) -> Result<ExecSummary, DbError> {
        let Evaluated { log, result } = self.eval(sql, stop, generation).await?;
        for line in log {
            out.send(SinkMsg::Log(line)).await;
        }
        let docs = match result? {
            Final::Nothing => return Ok(summary(StatementKind::Other)),
            Final::Cursor(cursor) => self.open(cursor, stop, generation).await?,
            Final::Docs(docs) => Docs::new(docs),
            Final::Values(values) => {
                send_values(out, &values).await;
                return Ok(summary(StatementKind::Select));
            }
            Final::Scalar(value) => {
                send_values(out, &[value]).await;
                return Ok(summary(StatementKind::Select));
            }
        };
        send_docs(out, docs, "_id", stop, generation).await?;
        Ok(summary(StatementKind::Select))
    }

    /// Evaluates `sql` in the engine (started if there is none), giving the engine up when
    /// it has not answered [`WATCHDOG`] after a cancel.
    async fn eval(
        &mut self,
        sql: &str,
        stop: &Interrupter,
        generation: u64,
    ) -> Result<Evaluated, DbError> {
        let engine = self.engine().await?;
        let reply = tokio::select! {
            evaluated = engine.eval(sql, generation) => Some(evaluated),
            () = watchdog(stop, generation) => None,
        };
        match reply {
            Some(evaluated) => Ok(evaluated),
            None => {
                self.lose_engine();
                Err(DbError::Cancelled)
            }
        }
    }

    /// The engine, started on the first call (plan decision 17).
    async fn engine(&mut self) -> Result<&Engine, DbError> {
        let engine = match self.engine.take() {
            Some(engine) => engine,
            None => {
                let cfg = EngineConfig {
                    backend: self.backend.clone(),
                    policy: self.policy,
                    database: self.database.clone(),
                    tag: self.tag.clone(),
                    runtime: Handle::current(),
                    interrupter: self.interrupter(),
                };
                // `Engine::start` waits for the thread to have the prelude ready.
                tokio::task::spawn_blocking(move || Engine::start(cfg))
                    .await
                    .map_err(|e| DbError::ConnectionLost(e.to_string()))??
            }
        };
        Ok(self.engine.insert(engine))
    }

    /// Gives the engine up after it ignored a cancel (see the module documentation).
    fn lose_engine(&mut self) {
        // The engine's drop spends its interrupter: cancels go to a fresh one from now on.
        *lock(&self.interrupter) = Interrupter::new();
        self.engine = None;
        self.context_lost = true;
    }

    /// Opens the cursor a statement ended with (when the script never read from it).
    async fn open(
        &self,
        cursor: PendingCursor,
        stop: &Interrupter,
        generation: u64,
    ) -> Result<Docs, DbError> {
        let stream = match cursor.source {
            CursorSource::Unopened(req) => {
                let comment = self.comment();
                let opened = self.backend.open_cursor(&req, &comment);
                Some(race(stop, generation, opened).await?)
            }
            CursorSource::Open(stream) => Some(stream),
            CursorSource::Exhausted => None,
        };
        Ok(Docs {
            buffered: cursor.buffered.into(),
            stream,
        })
    }

    /// Makes `db` (and the engine's `db`, if it runs) database `db`.
    async fn switch(&mut self, db: &str) -> Result<(), DbError> {
        if let Some(engine) = &self.engine {
            engine.set_database(db).await?;
        }
        self.database = db.to_string();
        Ok(())
    }

    /// The collections and views of `db` by name, without the `system.*` ones.
    async fn collections(
        &self,
        db: &str,
        comment: &str,
    ) -> Result<Vec<(String, TableType)>, DbError> {
        let infos = self.backend.list_collections(db, comment).await?;
        let mut out: Vec<(String, TableType)> = infos
            .iter()
            .filter_map(|info| {
                let name = info.get_str("name").ok()?;
                if name.starts_with("system.") {
                    return None;
                }
                let kind = if info.get_str("type").is_ok_and(|t| t == "view") {
                    TableType::View
                } else {
                    TableType::Table
                };
                Some((name.to_string(), kind))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

#[async_trait]
impl Session for MongoSession {
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
        let generation = self.generation;
        let mut out = Out { sink, open: true };
        let result = self.statement(sql, &mut out, generation).await;
        self.generation = generation + 1;
        result
    }

    async fn explain(&mut self, _sql: &str, _analyze: bool) -> Result<RawPlan, DbError> {
        Err(DbError::Unsupported("explain on MongoDB"))
    }

    fn cancel_handle(&self) -> CancelHandle {
        let generation = self.generation;
        let interrupter = self.interrupter.clone();
        let backend = self.backend.clone();
        let comment = op_comment(&self.tag, generation);
        CancelHandle::new(move || {
            lock(&interrupter).interrupt(generation);
            let backend = backend.clone();
            let comment = comment.clone();
            Box::pin(async move {
                match backend.kill_ops(&comment).await {
                    Ok(_) => Ok(()),
                    // The server's refusal, already worded by the backend.
                    Err(e @ DbError::CancelFailed(_)) => Err(e),
                    Err(e) => Err(DbError::CancelFailed(e.localized())),
                }
            })
        })
    }

    fn writes_done_before_rows(&self) -> bool {
        // The rows go out only after the statement's JavaScript ended (spec §7.5).
        true
    }

    fn server_version(&self) -> &ServerVersion {
        &self.version
    }

    fn has_database_level(&self) -> bool {
        false
    }

    fn tx_state(&self) -> TxState {
        TxState::Idle
    }

    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError> {
        match mode {
            TxMode::Auto => Ok(()),
            TxMode::Manual => Err(DbError::Unsupported("transactions on MongoDB")),
        }
    }

    async fn commit(&mut self) -> Result<(), DbError> {
        Ok(())
    }

    async fn rollback(&mut self) -> Result<(), DbError> {
        Ok(())
    }

    async fn use_database(&mut self, db: &str) -> Result<(), DbError> {
        self.switch(db).await
    }

    fn current_database(&self) -> Option<&str> {
        Some(&self.database)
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
        match self.backend.list_databases(&self.comment()).await {
            Ok(dbs) => Ok(dbs
                .into_iter()
                .map(|d| SchemaInfo { name: d.name })
                .collect()),
            // No permission to list them: the connection's database.
            Err(DbError::Query { .. }) => Ok(vec![SchemaInfo {
                name: self.home.clone(),
            }]),
            Err(e) => Err(e),
        }
    }

    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError> {
        let colls = self.collections(schema, &self.comment()).await?;
        Ok(colls
            .into_iter()
            .map(|(name, kind)| TableInfo {
                schema: schema.to_string(),
                name,
                kind,
                partition_of: None,
            })
            .collect())
    }

    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError> {
        // Sampled fields and indexes arrive in stage 2b.
        Ok(TableDetail {
            table: TableInfo {
                schema: schema.to_string(),
                name: table.to_string(),
                kind: TableType::Table,
                partition_of: None,
            },
            columns: Vec::new(),
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
        })
    }

    async fn foreign_keys(&mut self, _schema: &str) -> Result<Vec<ForeignKey>, DbError> {
        Ok(Vec::new())
    }

    async fn search_path(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    async fn schema_columns(&mut self, _schema: &str) -> Result<Vec<TableColumns>, DbError> {
        Ok(Vec::new())
    }
}

/// The summary of a statement that changed nothing.
fn summary(kind: StatementKind) -> ExecSummary {
    ExecSummary {
        kind,
        rows_affected: None,
        extra_results: 0,
    }
}

/// The 16 hex digits that tell this session's operations apart in `$currentOp`.
fn session_tag() -> String {
    let mut bytes = [0u8; 8];
    if SystemRandom::new().fill(&mut bytes).is_err() {
        // Not a secret, only unlikely to repeat: the clock and the process do then.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        bytes = (nanos ^ u64::from(std::process::id()).rotate_left(32)).to_le_bytes();
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Locks the interrupter slot (a plain value: valid after any panic).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Completes [`WATCHDOG`] after generation `generation` is interrupted.
async fn watchdog(stop: &Interrupter, generation: u64) {
    stop.interrupted(generation).await;
    tokio::time::sleep(WATCHDOG).await;
}

/// Runs a backend call raced against the interruption of generation `generation`.
async fn race<T>(
    stop: &Interrupter,
    generation: u64,
    call: impl Future<Output = Result<T, DbError>>,
) -> Result<T, DbError> {
    if stop.is_interrupted(generation) {
        return Err(DbError::Cancelled);
    }
    tokio::select! {
        biased;
        () = stop.interrupted(generation) => Err(DbError::Cancelled),
        r = call => r,
    }
}

/// A statement's sink, which stops sending once the receiver is gone.
struct Out {
    sink: RowSink,
    open: bool,
}

impl Out {
    /// Sends `msg`; whether the receiver is still there.
    async fn send(&mut self, msg: SinkMsg) -> bool {
        if self.open && self.sink.send(msg).await.is_err() {
            self.open = false;
        }
        self.open
    }
}

/// Documents to send: those in memory, then the rest of a cursor.
struct Docs {
    buffered: VecDeque<Document>,
    stream: Option<Box<dyn DocStream>>,
}

impl Docs {
    fn new(docs: Vec<Document>) -> Docs {
        Docs {
            buffered: docs.into(),
            stream: None,
        }
    }

    /// The next [`BATCH`] documents or fewer; none once there are no more. An exhausted
    /// cursor is dropped (closed) at once.
    async fn batch(
        &mut self,
        stop: &Interrupter,
        generation: u64,
    ) -> Result<Vec<Document>, DbError> {
        let n = BATCH.min(self.buffered.len());
        let mut out: Vec<Document> = self.buffered.drain(..n).collect();
        while out.len() < BATCH {
            let Some(stream) = &mut self.stream else {
                break;
            };
            let read = race(stop, generation, stream.next_batch(BATCH - out.len())).await?;
            if read.is_empty() {
                self.stream = None;
                break;
            }
            out.extend(read);
        }
        Ok(out)
    }
}

/// Sends documents as a grid: the columns of the first batch (or the lone column `empty`
/// when it has no keys, as an empty cursor has), then each batch's new columns and rows.
/// Stops once the receiver is gone; dropping `docs` then closes its cursor (decision 16).
async fn send_docs(
    out: &mut Out,
    mut docs: Docs,
    empty: &str,
    stop: &Interrupter,
    generation: u64,
) -> Result<(), DbError> {
    let mut batch = docs.batch(stop, generation).await?;
    let mut shape = Shape::from_first_batch(&batch);
    if shape.columns().is_empty() {
        let mut key = Document::new();
        key.insert(empty, Bson::Null);
        shape = Shape::from_first_batch(&[key]);
    }
    if !out.send(SinkMsg::Columns(shape.columns().to_vec())).await {
        return Ok(());
    }
    while !batch.is_empty() {
        let more: Vec<_> = batch.iter().flat_map(|d| shape.admit(d)).collect();
        if !more.is_empty() && !out.send(SinkMsg::MoreColumns(more)).await {
            return Ok(());
        }
        let rows = batch.iter().map(|d| shape.row(d)).collect();
        if !out.send(SinkMsg::Rows(rows)).await {
            return Ok(());
        }
        batch = docs.batch(stop, generation).await?;
    }
    Ok(())
}

/// Sends values that are not documents as the column `result`, one row each.
async fn send_values(out: &mut Out, values: &[Bson]) {
    let (columns, rows) = scalar_rows(values);
    if !out.send(SinkMsg::Columns(columns)).await {
        return;
    }
    let mut rows = rows.into_iter();
    loop {
        let batch: Vec<_> = rows.by_ref().take(BATCH).collect();
        if batch.is_empty() || !out.send(SinkMsg::Rows(batch)).await {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use bson::doc;

    use super::*;
    use crate::config::connections::{
        ConnectionConfig, ConnectionParams, PasswordMode, TlsMode, TxDefault,
    };
    use crate::db::testing::{register_fake_docs, FakeDocs};
    use crate::db::types::{DriverKind, Value};
    use crate::db::{open_session, ConnectContext};
    use crate::secrets::{MemorySecretStore, Secrets};
    use crate::ssh::{SshEnv, Tunnels};

    /// A MongoDB connection to the fake document server at `host`, without a password.
    fn config(host: &str) -> ConnectionConfig {
        ConnectionConfig {
            id: host.into(),
            name: "mongo".into(),
            group: None,
            kind: DriverKind::Mongodb,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            params: ConnectionParams::Network {
                host: host.into(),
                port: 27017,
                user: String::new(),
                database: None,
                password: PasswordMode::None,
                tls: TlsMode::Prefer,
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        }
    }

    /// Passwords in memory only, no SSH.
    fn ctx() -> ConnectContext {
        let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
        let env = SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
        ConnectContext::headless(secrets, Tunnels::new(env))
    }

    /// A session on the fake document server already registered at `host`.
    async fn open(host: &str, read_only: bool) -> Box<dyn Session> {
        open_session(
            &config(host),
            None,
            &ctx(),
            Duration::from_secs(10),
            read_only,
        )
        .await
        .unwrap()
    }

    /// Runs `js`, collecting the sink in a task of its own while `execute` runs (a channel
    /// read only afterwards would block `execute` past its capacity).
    async fn run(
        s: &mut Box<dyn Session>,
        js: &str,
    ) -> (Vec<SinkMsg>, Result<ExecSummary, DbError>) {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let collect = tokio::spawn(async move {
            let mut msgs = Vec::new();
            while let Some(m) = rx.recv().await {
                msgs.push(m);
            }
            msgs
        });
        let res = s.execute(js, tx).await;
        (collect.await.unwrap(), res)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn find_streams_columns_rows_and_more_columns() {
        let docs = (0..150)
            .map(|i| {
                if i == 120 {
                    doc! {"_id": i, "n": i, "extra": true}
                } else {
                    doc! {"_id": i, "n": i}
                }
            })
            .collect();
        register_fake_docs(FakeDocs::new("fake://sess-find").collection("test", "c", docs));
        let mut s = open("fake://sess-find", false).await;
        let (msgs, res) = run(&mut s, "db.c.find()").await;
        assert_eq!(res.unwrap().kind, StatementKind::Select);
        let shape: Vec<String> = msgs
            .iter()
            .map(|m| match m {
                SinkMsg::Columns(c) => format!("columns {}", c.len()),
                SinkMsg::MoreColumns(c) => format!("more {}", c[0].name),
                SinkMsg::Rows(r) => format!("rows {}", r.len()),
                SinkMsg::Log(t) => format!("log {t}"),
            })
            .collect();
        assert_eq!(shape, ["columns 2", "rows 100", "more extra", "rows 50"]);
        // Rows after the new column have it; a document without the key is `Missing` there.
        match &msgs[3] {
            SinkMsg::Rows(r) => {
                assert_eq!(
                    r[20],
                    vec![Value::Int(120), Value::Int(120), Value::Bool(true)]
                );
                assert_eq!(r[0][2], Value::Missing);
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn log_comes_before_columns_and_scalars_have_a_result_column() {
        register_fake_docs(FakeDocs::new("fake://sess-log"));
        let mut s = open("fake://sess-log", false).await;
        let (msgs, _) = run(&mut s, "print('oi'); 41 + 1").await;
        assert!(matches!(&msgs[0], SinkMsg::Log(t) if t == "oi"));
        assert!(matches!(&msgs[1], SinkMsg::Columns(c) if c[0].name == "result"));
        assert!(matches!(&msgs[2], SinkMsg::Rows(r) if r == &vec![vec![Value::Int(42)]]));
        let (msgs, res) = run(&mut s, "var y = 1").await;
        assert!(msgs.is_empty());
        assert_eq!(res.unwrap().kind, StatementKind::Other);
        let (msgs, _) = run(&mut s, "db.vazia.find()").await;
        assert!(matches!(&msgs[0], SinkMsg::Columns(c) if c.len() == 1 && c[0].name == "_id"));
        assert_eq!(msgs.len(), 1);
        // A failure keeps what was printed before it.
        let (msgs, res) = run(&mut s, "print('antes'); nope").await;
        assert!(matches!(&msgs[..], [SinkMsg::Log(t)] if t == "antes"));
        assert!(matches!(res, Err(DbError::Query { .. })));
        // Arrays: documents go to the grid, anything else to `result`.
        let (msgs, _) = run(&mut s, "[{a: 1}, {b: 2}]").await;
        assert!(
            matches!(&msgs[0], SinkMsg::Columns(c) if c.iter().map(|c| c.name.as_str()).eq(["a", "b"]))
        );
        assert!(matches!(&msgs[1], SinkMsg::Rows(r) if r.len() == 2));
        let (msgs, _) = run(&mut s, "[1, {a: 1}, 'x']").await;
        assert!(matches!(&msgs[0], SinkMsg::Columns(c) if c.len() == 1 && c[0].name == "result"));
        assert!(matches!(&msgs[1], SinkMsg::Rows(r) if r.len() == 3));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn use_show_and_it() {
        register_fake_docs(
            FakeDocs::new("fake://sess-shell")
                .collection("loja", "b", vec![])
                .collection("loja", "a", vec![]),
        );
        let mut s = open("fake://sess-shell", false).await;
        assert_eq!(s.current_database(), Some("test"));
        let (msgs, res) = run(&mut s, "use loja").await;
        assert_eq!(res.unwrap().kind, StatementKind::Other);
        assert!(
            matches!(&msgs[0], SinkMsg::Log(t) if t == &trf(Msg::MongoSwitchedDb, &[("name", &"loja")]))
        );
        assert_eq!(s.current_database(), Some("loja"));
        let (msgs, _) = run(&mut s, "db.getName()").await;
        assert!(matches!(&msgs[1], SinkMsg::Rows(r) if r[0][0] == Value::Text("loja".into())));
        let (msgs, _) = run(&mut s, "show collections").await;
        assert!(
            matches!(&msgs[1], SinkMsg::Rows(r) if r == &vec![vec![Value::Text("a".into())], vec![Value::Text("b".into())]])
        );
        let (msgs, _) = run(&mut s, "show dbs").await;
        assert!(
            matches!(&msgs[0], SinkMsg::Columns(c) if c.iter().map(|c| c.name.as_str()).eq(["name", "sizeOnDisk", "empty"]))
        );
        let (msgs, _) = run(&mut s, "it").await;
        assert!(matches!(&msgs[0], SinkMsg::Log(t) if t == tr(Msg::MongoItNotNeeded)));
        // `use` with the engine running moves its `db` too; `use_database` does the same.
        let (_, res) = run(&mut s, "use outro").await;
        assert!(res.is_ok());
        let (msgs, _) = run(&mut s, "db.getName()").await;
        assert!(matches!(&msgs[1], SinkMsg::Rows(r) if r[0][0] == Value::Text("outro".into())));
        s.use_database("loja").await.unwrap();
        assert_eq!(s.current_database(), Some("loja"));
        let (msgs, _) = run(&mut s, "db.getName()").await;
        assert!(matches!(&msgs[1], SinkMsg::Rows(r) if r[0][0] == Value::Text("loja".into())));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_runs_kill_ops_with_the_comment() {
        let server = register_fake_docs(
            FakeDocs::new("fake://sess-cancel")
                .collection("test", "c", vec![doc! {"a": 1}])
                .hold_reads(),
        );
        let mut s = open("fake://sess-cancel", false).await;
        let h = s.cancel_handle();
        let cancel = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            h.cancel().await.unwrap()
        });
        let (_, res) = run(&mut s, "db.c.find().toArray()").await;
        assert_eq!(res.err(), Some(DbError::Cancelled));
        // The statement ends at the interrupt; the `killOp` completes the cancel.
        cancel.await.unwrap();
        let killed = server.killed();
        assert_eq!(killed.len(), 1);
        assert_eq!(server.comments().last(), Some(&killed[0]));
        let (_, res) = run(&mut s, "1").await;
        assert!(res.is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_before_execute_counts() {
        register_fake_docs(FakeDocs::new("fake://sess-early"));
        let mut s = open("fake://sess-early", false).await;
        s.cancel_handle().cancel().await.unwrap();
        assert_eq!(
            run(&mut s, "while (true) {}").await.1.err(),
            Some(DbError::Cancelled)
        );
        assert!(run(&mut s, "1").await.1.is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cursor_read_by_the_session_stops_on_cancel() {
        let server = register_fake_docs(
            FakeDocs::new("fake://sess-cancel-cursor")
                .collection("test", "c", vec![doc! {"a": 1}])
                .hold_reads(),
        );
        let mut s = open("fake://sess-cancel-cursor", false).await;
        let h = s.cancel_handle();
        let cancel = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            h.cancel().await.unwrap()
        });
        // The script ends with the cursor unread: the session opens and reads it.
        let (_, res) = tokio::time::timeout(Duration::from_secs(5), run(&mut s, "db.c.find()"))
            .await
            .unwrap();
        assert_eq!(res.err(), Some(DbError::Cancelled));
        cancel.await.unwrap();
        assert_eq!(server.ops(), ["find test.c", "close test.c"]);
        assert_eq!(server.killed(), [server.comments()[0].clone()]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn kill_op_denied_is_a_cancel_failure() {
        register_fake_docs(FakeDocs::new("fake://sess-kill-denied").deny_kill_ops());
        let s = open("fake://sess-kill-denied", false).await;
        assert_eq!(
            s.cancel_handle().cancel().await,
            Err(DbError::CancelFailed(tr(Msg::MongoKillOpDenied).into()))
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_kill_op_failure_keeps_its_reason() {
        let lost = DbError::ConnectionLost("server gone".into());
        register_fake_docs(FakeDocs::new("fake://sess-kill-lost").fail_kill_ops(lost.clone()));
        let s = open("fake://sess-kill-lost", false).await;
        assert_eq!(
            s.cancel_handle().cancel().await,
            Err(DbError::CancelFailed(lost.localized()))
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_statement_that_swallows_the_cancel_loses_the_engine() {
        register_fake_docs(FakeDocs::new("fake://sess-watchdog"));
        let mut s = open("fake://sess-watchdog", false).await;
        assert!(run(&mut s, "use loja").await.1.is_ok());
        assert!(run(&mut s, "var kept = 1").await.1.is_ok());
        let h = s.cancel_handle();
        let cancel = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            h.cancel().await.unwrap()
        });
        // A job that queues itself again inside a loop that catches everything: QuickJS-ng
        // drops the interrupt in the job, and the loop starts it again forever.
        let js = "Promise.resolve().then(function f() { for (;;) { try { \
                  Promise.resolve().then(f); for (;;) {} } catch (e) {} } })";
        let started = Instant::now();
        let (_, res) = tokio::time::timeout(WATCHDOG * 4, run(&mut s, js))
            .await
            .unwrap();
        assert_eq!(res.err(), Some(DbError::Cancelled));
        // The engine did not stop by itself: the watchdog answered.
        assert!(started.elapsed() >= WATCHDOG);
        cancel.await.unwrap();
        // A fresh engine, on the database the session is on, says the context is gone.
        let (msgs, res) = run(&mut s, "typeof kept + ' ' + db.getName()").await;
        assert!(res.is_ok());
        assert!(matches!(&msgs[0], SinkMsg::Log(t) if t == tr(Msg::MongoContextLost)));
        assert!(
            matches!(&msgs[2], SinkMsg::Rows(r) if r[0][0] == Value::Text("undefined loja".into()))
        );
        let (msgs, _) = run(&mut s, "1").await;
        assert!(!matches!(&msgs[0], SinkMsg::Log(_)));
        // Cancel handles reach the new engine.
        let h = s.cancel_handle();
        let cancel = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            h.cancel().await.unwrap()
        });
        let started = Instant::now();
        assert_eq!(
            run(&mut s, "while (true) {}").await.1.err(),
            Some(DbError::Cancelled)
        );
        assert!(started.elapsed() < WATCHDOG);
        cancel.await.unwrap();
        assert!(run(&mut s, "2").await.1.is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn read_only_sessions_say_so() {
        register_fake_docs(FakeDocs::new("fake://sess-ro"));
        let mut s = open("fake://sess-ro", true).await;
        assert!(matches!(
            run(&mut s, "db.c.insertOne({})").await.1,
            Err(DbError::OpRefused {
                read_only: true,
                ..
            })
        ));
        let mut s = open("fake://sess-ro", false).await;
        assert!(matches!(
            run(&mut s, "db.c.insertOne({})").await.1,
            Err(DbError::OpRefused {
                read_only: false,
                ..
            })
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dropped_receiver_stops_reading() {
        let server = register_fake_docs(FakeDocs::new("fake://sess-drop").collection(
            "test",
            "c",
            (0..1000).map(|i| doc! {"_id": i}).collect(),
        ));
        let mut s = open("fake://sess-drop", false).await;
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        drop(rx);
        assert!(s.execute("db.c.find()", tx).await.is_ok());
        assert_eq!(server.ops(), ["find test.c", "close test.c"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn tree_metadata() {
        register_fake_docs(
            FakeDocs::new("fake://sess-meta")
                .collection("loja", "a", vec![])
                .view("loja", "v")
                .collection("loja", "system.views", vec![]),
        );
        let mut s = open("fake://sess-meta", false).await;
        assert_eq!(s.list_schemas().await.unwrap()[0].name, "loja");
        assert_eq!(s.list_databases().await.unwrap(), ["loja"]);
        let t = s.list_tables("loja").await.unwrap();
        assert_eq!(
            t.iter()
                .map(|t| (t.name.as_str(), t.kind))
                .collect::<Vec<_>>(),
            [("a", TableType::Table), ("v", TableType::View)]
        );
        assert!(s.search_path().await.unwrap().is_empty());
        assert!(s.foreign_keys("loja").await.unwrap().is_empty());
        assert!(s.schema_columns("loja").await.unwrap().is_empty());
        // Without permission for listDatabases: the connection's database (here, none: "test").
        register_fake_docs(
            FakeDocs::new("fake://sess-meta-deny")
                .collection("loja", "a", vec![])
                .deny_list_databases(),
        );
        let mut s = open("fake://sess-meta-deny", false).await;
        assert_eq!(
            s.list_schemas()
                .await
                .unwrap()
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["test"]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_session_contract() {
        register_fake_docs(FakeDocs::new("fake://sess-contract").version("6.0.12"));
        let mut s = open("fake://sess-contract", false).await;
        assert_eq!(s.server_version().product, Product::Mongodb);
        assert_eq!(s.server_version().version, "6.0.12");
        assert!(!s.has_database_level());
        assert!(s.writes_done_before_rows());
        assert_eq!(s.tx_state(), TxState::Idle);
        assert!(s.set_tx_mode(TxMode::Auto).await.is_ok());
        assert_eq!(
            s.set_tx_mode(TxMode::Manual).await,
            Err(DbError::Unsupported("transactions on MongoDB"))
        );
        assert!(s.commit().await.is_ok() && s.rollback().await.is_ok());
        assert!(matches!(
            s.explain("db.c.find()", false).await,
            Err(DbError::Unsupported("explain on MongoDB"))
        ));
        assert_eq!(
            crate::db::driver_for(DriverKind::Mongodb).unwrap().kind(),
            DriverKind::Mongodb
        );
        // A host with no fake goes to the official driver: here, to a port nothing listens on.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut cfg = config("127.0.0.1");
        if let ConnectionParams::Network { port, .. } = &mut cfg.params {
            *port = closed.local_addr().unwrap().port();
        }
        drop(closed);
        let opened = open_session(&cfg, None, &ctx(), Duration::from_secs(2), false).await;
        assert!(
            // The driver gives up (and says why) before the connect timeout.
            matches!(opened, Err(DbError::Connect(_))),
            "{:?}",
            opened.err()
        );
    }
}
