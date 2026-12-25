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
//! **Current database.** `use`, [`Session::use_database`] and a script that assigns `db` all
//! change it ([`Session::current_database`]): after each statement, one that failed or was
//! cancelled included, the engine says which database the global `db` is on
//! ([`Evaluated::database`]). With a `db` that is not a database it stays where it was. A
//! rollback does not take it back, as it takes back no variable. The sink hears of the new one
//! ([`SinkMsg::Database`]) as soon as the statement may wait for a person: before a question, and
//! once the script (or `use`) ended, before its rows.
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
//! process but does not kill that `getMore` on the server, which ends by itself. The check of
//! the transaction ([`Session::check_tx`]) has a comment that no cancel looks for
//! ([`check_comment`]): the server may still run it while a later statement is cancelled, and
//! killing it would end the transaction.
//!
//! **Writes.** What a statement may write is the session's [`Policy`], chosen when it opens
//! ([`Policy::for_target`]). The engine counts the write operations in a log the session
//! shares, so the counts survive an engine the watchdog gave up, and a statement that wrote
//! says so however it ends: its summary has the kind of the strongest operation and the
//! documents written (a grid it also shows changes nothing), a cancel is
//! [`DbError::CancelledAfterWrites`], and any other error gets a last log line, which also
//! mentions a write the server never answered. Both count only what stays: in autocommit, all
//! of it.
//!
//! **SQL.** A `SELECT` ([`crate::mongo::sql`]) is translated here, and its `aggregate` runs in
//! the engine as one somebody typed: under the same policy, in the same transaction and with
//! the same cancel and limits. Its columns are the ones it names, in that order and known before
//! the documents, and its notes go to the log after the rows. Another
//! statement of SQL is an error that says what to use, and sends nothing.
//!
//! **Transactions.** [`Session::set_tx_mode`] takes the manual mode when the server has
//! transactions and the session may write ([`Session::manual_tx`]). [`TxControl`] then sends
//! the statements' operations in one transaction, whatever the statement, until
//! [`Session::commit`] or [`Session::rollback`], or an operation that commits it by itself. In
//! the session of an editor tab or of the AI agent the first write opens it, and a statement
//! that fails, a cancel included, undoes the transaction it opened; in any other the first
//! operation does, and only the caller ends it ([`OpensOn`]). One that something failed in, a
//! cancelled operation included, or that a cancelled statement of a tab or of the agent wrote
//! in, is [`TxState::Failed`] until then. So with one open a pending result is released
//! without a cancel ([`Release::DrainOnly`]), even when its own statement opened it
//! ([`Session::release_handle`]). The session's own operations (the listings and the sample)
//! are never in it, but for the read that asks whether it is still there
//! ([`Session::check_tx`]): the server ends one by itself after a time ([`Session::tx_limit`]),
//! and a tab or the agent may leave it open for longer.
//!
//! **Questions.** On a production connection somebody attends, the engine asks before a
//! destructive or administrative operation, and before any that would save what the open
//! transaction holds, and waits for the answer. For the AI agent's Free mode
//! it does so on any connection, before an administrative operation and any write that would run
//! outside the transaction, which nobody could undo; on production before a destructive one in it
//! too ([`Policy::Agent`]). While a statement runs
//! the session passes each question on as [`SinkMsg::Confirm`]; a sink that is gone drops it,
//! which is a no. However long the answer takes, only a cancel starts the watchdog.
//!
//! **Explain.** [`Session::explain`] runs the statement in the engine under
//! [`Policy::Explain`], which only lets reads through, takes the request of the cursor it ends
//! with, which nothing may have read, and sends the server that request inside `explain`. All of
//! it goes outside the transaction, the reads before the cursor included: the server takes no
//! `explain` in one, and a read that failed there would end it.
//!
//! **Structure.** `describe_table` and `schema_columns` infer a collection's fields from a
//! sample of its documents (`aggregate` with a single `$sample` stage, under `maxTimeMS`),
//! read 16 documents at a time; `schema_columns` samples at most four collections at once,
//! and a collection whose sample fails with a query error (a broken view) has no fields there
//! rather than failing the database (plan decisions 2 to 5). Every operation the session
//! makes by itself (the listings and the sample) goes through the barrier first.
//!
//! **Watchdog.** QuickJS-ng drops the interrupt in a few shapes of code (a job that queues
//! itself again inside a loop that catches everything, see the engine's documentation). When
//! the engine has not answered three seconds after a cancel, the session answers that the
//! statement was cancelled and gives the engine up: its thread keeps running, detached, until
//! the script ends by itself, which it may never do (a core stays busy until the app
//! exits). Its clone of the backend keeps the backend's SOCKS5 front, and so an SSH tunnel,
//! open for as long (plan decision 18). The next statement starts a fresh engine, with a
//! fresh interrupter (an engine's interrupter is spent once the engine is dropped) and the
//! database the session is on, and says first that the variables of earlier statements are
//! gone. [`Session::reset_context`] drops the engine the same way, back on the connection's
//! database and without that notice (the CLI and the MCP server want a fresh context).

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bson::{doc, Bson, Document};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{channel, unbounded_channel, UnboundedReceiver};
use tokio::task::JoinSet;

use self::select::Select;
use super::backend::{
    CursorRequest, DatabaseEntry, DocStream, MongoBackend, TxSupport, Verbosity,
    DEFAULT_TX_LIFETIME,
};
use super::barrier::{class_of, Op, OpClass, Policy, Verdict};
use super::convert::{scalar_rows, Shape};
use super::engine::{
    check_comment, op_comment, pretty, CursorSource, Engine, EngineConfig, EngineLimits, Evaluated,
    Final, Interrupter, PendingCursor,
};
use super::structure::{self, sample_pipeline, Inference};
use super::tx::{OpensOn, TxControl};
use super::writes::WriteLog;
use super::DEFAULT_DATABASE;
use crate::config::connections::ConnectionParams;
use crate::db::journal::WriteJournal;
use crate::db::net::READ_ONLY_MANUAL;
use crate::db::types::{
    ColumnInfo, ExecSummary, ForeignKey, OpQuestion, Product, RowSink, SchemaInfo, ServerVersion,
    SinkMsg, StatementKind, TableColumns, TableDetail, TableInfo, TableType, TxMode, TxState,
    Value, WriteCounts,
};
use crate::db::{
    CancelHandle, ConnectTarget, DbError, Release, ReleaseHandle, SavedHandle, Session,
};
use crate::i18n::{tr, trf, Msg};
use crate::mongo::{parse, ShellCommand};
use crate::plan::{PlanFormat, PlanNote, RawPlan};

mod select;

/// How long the session waits for the server to say how long a transaction lasts: whether there
/// is a manual mode is already known, and does not wait for more.
const LIFETIME_LIMIT: Duration = Duration::from_secs(2);

/// The most documents (or values) in one batch sent to the worker.
const BATCH: usize = 100;

/// How long after a cancel the session waits for the engine's answer before it gives the
/// engine up. The engine stops a statement well under a second after a cancel in every
/// shape known to keep the interrupt; three seconds leaves room for a loaded machine and
/// still gives the tab back quickly.
pub const WATCHDOG: Duration = Duration::from_secs(3);

/// The most collections `schema_columns` samples at the same time (spec §7.7).
const SAMPLE_PARALLEL: usize = 4;

/// The server-side time limit of one sample, in milliseconds: a heavy view cannot hold the
/// metadata worker longer.
const SAMPLE_TIME_MS: u64 = 15_000;

/// The sampled documents read (and added to the inference) at a time.
const SAMPLE_BATCH: usize = 16;

/// Why the agent's Free mode does not open on a standalone server: without a transaction, what it
/// writes would not wait for a person.
pub(crate) const AGENT_STANDALONE: &str =
    "writes by the AI agent on a standalone MongoDB server, which has \
                                no transactions; use its read-only mode";

/// A session on a MongoDB server (see the module documentation).
pub struct MongoSession {
    /// Where every operation goes.
    backend: Arc<dyn MongoBackend>,
    version: ServerVersion,
    /// What the barrier does with each class of operation ([`Policy::for_target`]).
    policy: Policy,
    /// Whether it was opened to only read ([`ConnectTarget::read_only`]).
    read_only: bool,
    /// The session's random tag in operation comments.
    tag: String,
    /// The connection's database: the only one listed when the user may not list them.
    home: String,
    /// The database `db` points at: the last one it did, when a script made it something else.
    database: String,
    /// The generation of the next (or running) `execute`.
    generation: u64,
    /// The interrupter of the current engine (or of the next one), shared with every cancel
    /// handle; replaced when the engine is given up.
    interrupter: Arc<Mutex<Interrupter>>,
    /// The JavaScript engine, started by the first statement that needs it, and the questions
    /// it asks: they go with it, so one it asks after it was given up is a no.
    engine: Option<(Engine, UnboundedReceiver<OpQuestion>)>,
    /// The engine was given up: the next statement says the context is gone.
    context_lost: bool,
    /// Counts the running statement's writes; shared with the engine, and replaced with it.
    writes: WriteLog,
    /// Sends the statements' operations, in the session's transaction when there is one;
    /// counts the writes in `writes`.
    tx: TxControl,
    /// What the running statement wrote on an engine it lost.
    lost_writes: WriteCounts,
    /// What the statements that ended wrote, since [`Session::reset_context`].
    written: WriteCounts,
    /// The JavaScript engine's heap and stack limits (`[mongodb]`).
    limits: EngineLimits,
    /// The documents sampled per collection to infer its fields (`[mongodb]`).
    sample_size: usize,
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
        let writes = WriteLog::default();
        // Somebody, or the agent, runs statements one at a time and leaves the transaction open.
        let opens_on = if target.attended || target.agent {
            OpensOn::Write
        } else {
            OpensOn::AnyOperation
        };
        MongoSession {
            tx: TxControl::new(backend.clone(), writes.clone(), opens_on),
            backend,
            version: ServerVersion::new(Product::Mongodb, version),
            policy: Policy::for_target(target),
            read_only: target.read_only,
            tag: session_tag(),
            database: home.clone(),
            home,
            generation: 1,
            interrupter: Arc::default(),
            engine: None,
            context_lost: false,
            writes,
            lost_writes: WriteCounts::default(),
            written: WriteCounts::default(),
            limits: EngineLimits::from(&target.mongo),
            sample_size: usize::try_from(target.mongo.sample_size).unwrap_or(usize::MAX),
        }
    }

    /// Why the session has no manual mode; `None` when it has one. A read-only session asks the
    /// server nothing.
    async fn no_manual_tx(&self) -> Result<Option<&'static str>, DbError> {
        if self.read_only {
            return Ok(Some(READ_ONLY_MANUAL));
        }
        let standalone = self.backend.tx_support().await? == TxSupport::None;
        Ok(standalone.then_some(if self.policy.is_free_agent() {
            AGENT_STANDALONE
        } else {
            "transactions on a standalone MongoDB server"
        }))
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
                let mut told = self.database.clone();
                self.switch(&name).await?;
                out.moved_to(&name, &mut told).await;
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
                let dbs = race(&stop, generation, self.databases(&comment)).await?;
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
                send_docs(
                    out,
                    Docs::new(docs),
                    Columns::OfDocs("name"),
                    &stop,
                    generation,
                )
                .await?;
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
                send_docs(
                    out,
                    Docs::new(docs),
                    Columns::OfDocs("name"),
                    &stop,
                    generation,
                )
                .await?;
                Ok(summary(StatementKind::Select))
            }
            None => self.javascript(sql, out, &stop, generation).await,
        }
    }

    /// Runs statement `sql`, JavaScript or a `SELECT`, in the engine and sends its log and
    /// final value (plan decision 23).
    async fn javascript(
        &mut self,
        sql: &str,
        out: &mut Out,
        stop: &Interrupter,
        generation: u64,
    ) -> Result<ExecSummary, DbError> {
        if let Some(select) = select::read(sql)? {
            return self.select(&select, out, stop, generation).await;
        }
        let evaluated = self.eval(sql, None, out, stop, generation).await?;
        let Evaluated { log, result, .. } = evaluated;
        for line in log {
            out.send(SinkMsg::Log(line)).await;
        }
        let docs = match result.map_err(|e| select::with_hint(e, sql))? {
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
        send_docs(out, docs, Columns::OfDocs("_id"), stop, generation).await?;
        Ok(summary(StatementKind::Select))
    }

    /// Runs `select` as the `aggregate` it is, under the session's policy and in its
    /// transaction, and logs its notes after the rows.
    async fn select(
        &mut self,
        select: &Select,
        out: &mut Out,
        stop: &Interrupter,
        generation: u64,
    ) -> Result<ExecSummary, DbError> {
        let evaluated = self.eval(&select.js, None, out, stop, generation).await?;
        let Final::Cursor(cursor) = evaluated.result.map_err(select::not_run)? else {
            return Err(select::not_a_cursor());
        };
        let columns = match &select.columns {
            Some(names) => Columns::Known(names),
            None => Columns::OfDocs("_id"),
        };
        // The code of an earlier cursor says nothing of this one, which may never reach the server.
        self.backend.take_cursor_error_code();
        let sent = match self.open(cursor, stop, generation).await {
            Ok(docs) => send_docs(out, docs, columns, stop, generation).await,
            Err(e) => Err(e),
        };
        let sent = sent.map_err(|e| select::failed(e, self.backend.take_cursor_error_code()))?;
        for line in select.notes(sent.rows, sent.first.as_deref()) {
            out.send(SinkMsg::Log(line)).await;
        }
        Ok(summary(StatementKind::Select))
    }

    /// The server's plan for the cursor statement `sql` ends with, of generation `generation`,
    /// measured when `analyze`. The rest of the statement runs, under [`Policy::Explain`]; what
    /// it prints goes nowhere.
    async fn plan(
        &mut self,
        sql: &str,
        analyze: bool,
        generation: u64,
    ) -> Result<RawPlan, DbError> {
        let stop = self.interrupter();
        if stop.is_interrupted(generation) {
            return Err(DbError::Cancelled);
        }
        if parse(sql).is_some() {
            return Err(needs_cursor());
        }
        // Nobody is asked anything: what is not a read is refused.
        let mut out = Out {
            sink: channel(1).0,
            open: false,
        };
        let policy = Some(Policy::Explain);
        let select = select::read(sql)?;
        let js = select.as_ref().map_or(sql, |select| &select.js);
        let evaluated = self.eval(js, policy, &mut out, &stop, generation).await?;
        let result = evaluated.result.map_err(|error| match select {
            Some(_) => select::not_run(error),
            None => select::with_hint(error, sql),
        })?;
        let Final::Cursor(PendingCursor {
            source: CursorSource::Unopened(req),
            ..
        }) = result
        else {
            return Err(match select {
                Some(_) => select::not_a_cursor(),
                None => needs_cursor(),
            });
        };
        let verbosity = if analyze {
            Verbosity::ExecutionStats
        } else {
            Verbosity::QueryPlanner
        };
        let comment = self.comment();
        let explained = self.backend.explain(&req, verbosity, &comment);
        let mut reply = race(&stop, generation, explained).await?;
        if let Some(error) = failed_execution(&reply) {
            return Err(error);
        }
        // About the server's clock, not the plan.
        reply.remove("$clusterTime");
        reply.remove("operationTime");
        Ok(RawPlan {
            format: PlanFormat::MongoJson,
            text: pretty(&Bson::Document(reply)),
            analyzed: analyze,
            notes: match self.tx.state() {
                TxState::Open => vec![PlanNote::OutsideTx],
                _ => Vec::new(),
            },
        })
    }

    /// Evaluates `sql` in the engine (started if there is none), under `policy` or the
    /// session's own, passing its questions on to `out`, and gives the engine up when it has
    /// not answered [`WATCHDOG`] after a cancel.
    async fn eval(
        &mut self,
        sql: &str,
        policy: Option<Policy>,
        out: &mut Out,
        stop: &Interrupter,
        generation: u64,
    ) -> Result<Evaluated, DbError> {
        // The database `out` knows that the statement is on.
        let mut told = self.database.clone();
        let (engine, questions) = self.engine().await?;
        // One that a cancelled statement left unread: nobody waits for its answer.
        while questions.try_recv().is_ok() {}
        let reply = {
            let evaluated = async {
                match policy {
                    Some(policy) => engine.eval_with(sql, generation, policy).await,
                    None => engine.eval(sql, generation).await,
                }
            };
            let given_up = watchdog(stop, generation);
            tokio::pin!(evaluated, given_up);
            loop {
                tokio::select! {
                    evaluated = &mut evaluated => break Some(evaluated),
                    () = &mut given_up => break None,
                    Some(question) = questions.recv() => {
                        let ask = async {
                            if let Some(database) = &question.database {
                                out.moved_to(database, &mut told).await;
                            }
                            out.send(SinkMsg::Confirm(question)).await
                        };
                        // A full sink must not keep a cancel (and the watchdog) waiting.
                        tokio::select! {
                            biased;
                            () = stop.interrupted(generation) => {}
                            _ = ask => {}
                        }
                    }
                }
            }
        };
        match reply {
            Some(evaluated) => {
                // However it ended: the script may have moved `db` before it failed.
                if let Some(database) = &evaluated.database {
                    self.database.clone_from(database);
                }
                // Before the rows: with a page unread, the statement does not end.
                out.moved_to(&self.database, &mut told).await;
                Ok(evaluated)
            }
            None => {
                self.lose_engine();
                Err(DbError::Cancelled)
            }
        }
    }

    /// The engine, started on the first call (plan decision 17).
    async fn engine(&mut self) -> Result<&mut (Engine, UnboundedReceiver<OpQuestion>), DbError> {
        let running = match self.engine.take() {
            Some(running) => running,
            None => {
                let (questions, asked) = unbounded_channel();
                let cfg = EngineConfig {
                    backend: self.backend.clone(),
                    policy: self.policy,
                    database: self.database.clone(),
                    tag: self.tag.clone(),
                    runtime: Handle::current(),
                    interrupter: self.interrupter(),
                    limits: self.limits,
                    tx: self.tx.clone(),
                    questions,
                };
                // `Engine::start` waits for the thread to have the prelude ready.
                let engine = tokio::task::spawn_blocking(move || Engine::start(cfg))
                    .await
                    .map_err(|e| DbError::ConnectionLost(e.to_string()))??;
                (engine, asked)
            }
        };
        Ok(self.engine.insert(running))
    }

    /// Ends a statement's counts: what it wrote, which the session's counts now include.
    fn settle(&mut self) -> WriteCounts {
        let mut counts = std::mem::take(&mut self.lost_writes);
        counts.add(self.writes.take());
        self.written.add(counts);
        counts
    }

    /// Gives the engine up after it ignored a cancel (see the module documentation).
    fn lose_engine(&mut self) {
        // The engine's drop spends its interrupter: cancels go to a fresh one from now on.
        *lock(&self.interrupter) = Interrupter::new();
        self.engine = None;
        self.context_lost = true;
        // The abandoned engine keeps its log: the next one counts in another.
        self.lost_writes.add(self.writes.take());
        self.writes = WriteLog::default();
        self.tx = self.tx.counting_in(self.writes.clone());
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
                let opened = self.tx.open_cursor(&req, &comment);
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
        if let Some((engine, _)) = &self.engine {
            engine.set_database(db).await?;
        }
        self.database = db.to_string();
        Ok(())
    }

    /// The databases the user may see (`listDatabases`).
    async fn databases(&self, comment: &str) -> Result<Vec<DatabaseEntry>, DbError> {
        allow(self.policy, "listDatabases", class_of(Op::ListDatabases))?;
        self.backend.list_databases(comment).await
    }

    /// The collections and views of `db` by name, without the `system.*` ones.
    async fn collections(
        &self,
        db: &str,
        comment: &str,
    ) -> Result<Vec<(String, TableType)>, DbError> {
        allow(
            self.policy,
            "listCollections",
            class_of(Op::ListCollections),
        )?;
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
        // What a call dropped midway wrote is not this statement's.
        self.settle();
        let generation = self.generation;
        let mut out = Out { sink, open: true };
        self.tx.begin_statement();
        let result = self.statement(sql, &mut out, generation).await;
        // First: what it undoes is not among what the statement leaves.
        let result = self.tx.end_statement(result).await;
        self.generation = generation + 1;
        let writes = self.settle();
        match result {
            Ok(summary) if writes.done > 0 => Ok(ExecSummary {
                kind: writes.kind.unwrap_or(summary.kind),
                rows_affected: writes.affected,
                ..summary
            }),
            // What an open transaction holds is not written yet, and is not mentioned.
            Err(DbError::Cancelled) if writes.kept > 0 || writes.in_flight() => {
                Err(DbError::CancelledAfterWrites {
                    done: writes.kept,
                    in_flight: writes.in_flight(),
                    kind: writes.kind.unwrap_or(StatementKind::Other),
                    // The count is of all the operations, with no part for the ones kept.
                    affected: writes.affected.filter(|_| writes.outside == writes.started),
                })
            }
            Err(e) if !e.is_cancelled() => {
                let stays = writes.kept > 0 || writes.in_flight();
                // The agent and its user are told of each write, from its log.
                if self.policy.is_free_agent() {
                    return Err(e);
                }
                if stays || writes.may_be_partial || writes.commit_unknown {
                    let kind = writes.kind.unwrap_or(StatementKind::Other);
                    out.send(SinkMsg::Wrote(kind)).await;
                }
                // Last, after every line of the engine's own log (`is_cut_line` counts them),
                // and in this order (`Collector::held`).
                if stays {
                    let msg = if writes.in_flight() {
                        Msg::MongoWritesKeptInFlight
                    } else {
                        Msg::MongoWritesKept
                    };
                    let kept = trf(msg, &[("n", &writes.kept)]);
                    out.send(SinkMsg::Log(kept)).await;
                }
                if writes.may_be_partial {
                    let partial = tr(Msg::MongoMayBePartial).to_owned();
                    out.send(SinkMsg::Log(partial)).await;
                }
                Err(e)
            }
            result => result,
        }
    }

    /// The transaction does not see it: neither a statement of its own nor an error of its.
    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError> {
        let generation = self.generation;
        let plan = self.plan(sql, analyze, generation).await;
        self.generation = generation + 1;
        plan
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

    /// Without a transaction open, the policy of a read outside one: nobody can tell from the
    /// text of a script that it opens one. [`Session::release_handle`] is the one asked at the
    /// release, when it is known.
    fn release_policy(&self, sql: &str) -> Release {
        self.release_handle(sql).now()
    }

    fn release_handle(&self, _sql: &str) -> ReleaseHandle {
        let tx = self.tx.clone();
        ReleaseHandle::new(move || {
            if tx.is_open() {
                // A cancel may find a batch being read, which would end the transaction.
                // `send_docs` stops once nobody takes the rows, after reading at most the
                // [`BATCH`] documents it is on, which may take the server several `getMore`.
                Release::DrainOnly
            } else {
                Release::CancelThenDrain
            }
        })
    }

    /// Only in the AI agent's Free mode, whose model and user are told what became of each write.
    fn write_journal(&mut self) -> Option<WriteJournal> {
        let told = self.policy.is_free_agent();
        told.then(|| self.tx.journal_statement())
    }

    fn server_version(&self) -> &ServerVersion {
        &self.version
    }

    fn has_database_level(&self) -> bool {
        false
    }

    fn tx_state(&self) -> TxState {
        self.tx.state()
    }

    async fn manual_tx(&mut self) -> Result<bool, DbError> {
        let has = self.no_manual_tx().await?.is_none();
        if has && self.tx.lifetime().is_none() {
            let asked = tokio::time::timeout(LIFETIME_LIMIT, self.backend.tx_lifetime()).await;
            self.tx.set_lifetime(asked.unwrap_or(DEFAULT_TX_LIFETIME));
        }
        Ok(has)
    }

    fn tx_limit(&self) -> Option<Duration> {
        self.tx.lifetime()
    }

    fn saved_by(&self) -> SavedHandle {
        // The agent's user said yes to each.
        if self.policy.is_free_agent() {
            return SavedHandle::new(|| None);
        }
        let tx = self.tx.clone();
        SavedHandle::new(move || tx.saved_by())
    }

    fn tx_check_at(&self) -> Option<Instant> {
        self.tx.check_at()
    }

    async fn check_tx(&mut self) -> Result<(), DbError> {
        self.tx.check(&check_comment(&self.tag)).await
    }

    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError> {
        if mode == TxMode::Manual {
            if let Some(why) = self.no_manual_tx().await? {
                return Err(DbError::Unsupported(why));
            }
        }
        self.tx.set_manual(mode == TxMode::Manual);
        Ok(())
    }

    /// Fails when anything in the transaction failed, caught by the script or not, and undoes
    /// it; or once, without a transaction, when the last statement undid its own. A commit whose
    /// outcome is not known, dropped midway included, says so in [`Session::write_counts`]; the
    /// transaction is still open then, for a rollback to close what may be left of it on the
    /// server.
    async fn commit(&mut self) -> Result<(), DbError> {
        let committed = self.tx.commit().await;
        self.settle();
        committed
    }

    /// One that fails can be called again: the transaction is still open.
    async fn rollback(&mut self) -> Result<(), DbError> {
        self.tx.rollback().await
    }

    async fn use_database(&mut self, db: &str) -> Result<(), DbError> {
        self.switch(db).await
    }

    fn current_database(&self) -> Option<&str> {
        Some(&self.database)
    }

    fn reset_context(&mut self) {
        // The next statement starts a fresh engine on the home database, and says nothing:
        // the caller asked for the fresh context.
        self.lose_engine();
        self.context_lost = false;
        self.tx.reset();
        self.database = self.home.clone();
        self.lost_writes = WriteCounts::default();
        self.written = WriteCounts::default();
    }

    fn write_counts(&self) -> WriteCounts {
        let mut counts = self.written;
        // What a call dropped midway counted and nobody settled.
        counts.add(self.lost_writes);
        counts.add(self.writes.counts());
        counts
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
        match self.databases(&self.comment()).await {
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
        let comment = self.comment();
        let colls = self.collections(schema, &comment).await?;
        let Some(kind) = colls.into_iter().find(|(n, _)| n == table).map(|(_, k)| k) else {
            return Err(DbError::Query {
                message: trf(Msg::MongoNoCollection, &[("name", &table), ("db", &schema)]),
                position: None,
            });
        };
        let columns = sample(
            self.backend.clone(),
            self.policy,
            schema.to_string(),
            table.to_string(),
            self.sample_size,
            comment.clone(),
        )
        .await?;
        // The server refuses `listIndexes` on a view (code 166): a view has none.
        let indexes = if kind == TableType::View {
            Vec::new()
        } else {
            let op = format!("db.{table}.getIndexes");
            allow(self.policy, &op, class_of(Op::ListIndexes))?;
            structure::indexes(&self.backend.list_indexes(schema, table, &comment).await?)
        };
        Ok(TableDetail {
            table: TableInfo {
                schema: schema.to_string(),
                name: table.to_string(),
                kind,
                partition_of: None,
            },
            columns,
            indexes,
            foreign_keys: Vec::new(),
        })
    }

    async fn foreign_keys(&mut self, _schema: &str) -> Result<Vec<ForeignKey>, DbError> {
        Ok(Vec::new())
    }

    async fn search_path(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    async fn schema_columns(&mut self, schema: &str) -> Result<Vec<TableColumns>, DbError> {
        let comment = self.comment();
        let colls = self.collections(schema, &comment).await?;
        let mut out: Vec<TableColumns> = colls
            .iter()
            .map(|(name, _)| TableColumns {
                table: name.clone(),
                columns: Vec::new(),
            })
            .collect();
        let mut pending = colls.into_iter().map(|(name, _)| name).enumerate();
        let mut running = JoinSet::new();
        loop {
            while running.len() < SAMPLE_PARALLEL {
                let Some((index, coll)) = pending.next() else {
                    break;
                };
                let sampled = sample(
                    self.backend.clone(),
                    self.policy,
                    schema.to_string(),
                    coll,
                    self.sample_size,
                    comment.clone(),
                );
                running.spawn(async move { (index, sampled.await) });
            }
            let Some(joined) = running.join_next().await else {
                break;
            };
            let (index, sampled) = joined.map_err(|e| DbError::ConnectionLost(e.to_string()))?;
            match sampled {
                Ok(columns) => out[index].columns = columns,
                // A broken view: no fields, the rest of the database still listed.
                Err(DbError::Query { .. }) => {}
                Err(e) => {
                    running.abort_all();
                    return Err(e);
                }
            }
        }
        Ok(out)
    }
}

/// `Ok` when `policy` lets the session's own operation `op`, of class `class`, through (plan
/// decision 3). They are all reads, which no policy asks about: a question counts as a no.
fn allow(policy: Policy, op: &str, class: OpClass) -> Result<(), DbError> {
    match policy.check(op, class, true)? {
        Verdict::Run => Ok(()),
        Verdict::Ask | Verdict::Refuse => Err(DbError::OpDeclined { op: op.to_string() }),
    }
}

/// The fields of `db.coll` inferred from a sample of `size` documents (plan decision 2): the
/// barrier first, then an `aggregate` with a single `$sample` stage under [`SAMPLE_TIME_MS`],
/// read [`SAMPLE_BATCH`] documents at a time, each batch added to the inference and let go,
/// until the cursor ends or `size` documents are read.
async fn sample(
    backend: Arc<dyn MongoBackend>,
    policy: Policy,
    db: String,
    coll: String,
    size: usize,
    comment: String,
) -> Result<Vec<ColumnInfo>, DbError> {
    let pipeline = sample_pipeline(size);
    let op = format!("db.{coll}.aggregate");
    allow(policy, &op, class_of(Op::Aggregate(&pipeline)))?;
    let req = CursorRequest::Aggregate {
        db,
        coll: Some(coll),
        pipeline,
        batch_size: Some(u32::try_from(size.min(1000)).unwrap_or(1000)),
        max_time_ms: Some(SAMPLE_TIME_MS),
        hint: None,
        options: Document::new(),
    };
    let mut stream = backend.open_cursor(&req, false, &comment).await?;
    let mut inference = Inference::new();
    // At most `size` documents, even from a server that answers more.
    let mut left = size;
    while left > 0 {
        let batch = stream.next_batch(SAMPLE_BATCH.min(left)).await?;
        if batch.is_empty() {
            break;
        }
        for doc in batch.iter().take(left) {
            inference.add(doc);
        }
        left = left.saturating_sub(batch.len());
    }
    Ok(inference.columns())
}

/// The error of a statement to explain that does not end with a cursor nothing read.
fn needs_cursor() -> DbError {
    DbError::Query {
        message: tr(Msg::MongoExplainNeedsCursor).to_owned(),
        position: None,
    }
}

/// Why the query of an explained `reply` failed while the server measured it, which the server
/// answers as a success: the plan of a `find`, the ones inside the stages of an `aggregate`, and
/// the ones of each shard of a cluster and of what it does with their results.
fn failed_execution(reply: &Document) -> Option<DbError> {
    let own = reply.get_document("executionStats").ok();
    own.and_then(failed_plan)
        .or_else(|| failed_stages(reply.get_array("stages").ok()?))
        .or_else(|| {
            let split = reply.get_document("splitPipeline").ok()?;
            let parts = ["shardsPart", "mergerPart"].into_iter();
            let mut parts = parts.filter_map(|part| split.get_array(part).ok());
            parts.find_map(|stages| failed_stages(stages))
        })
        .or_else(|| {
            let shards = reply.get_document("shards").ok()?;
            let mut plans = shards.values().filter_map(Bson::as_document);
            plans.find_map(failed_execution)
        })
}

/// [`failed_execution`] of one plan's `executionStats`: its own, or a shard's.
fn failed_plan(stats: &Document) -> Option<DbError> {
    if !stats.get_bool("executionSuccess").unwrap_or(true) {
        let message = stats.get_str("errorMessage");
        return Some(DbError::Query {
            message: message.unwrap_or("executionSuccess: false").to_owned(),
            position: None,
        });
    }
    let stages = stats.get_document("executionStages").ok()?;
    let shards = stages.get_array("shards").ok()?;
    shards
        .iter()
        .filter_map(Bson::as_document)
        .find_map(failed_plan)
}

/// [`failed_execution`] of the stages of a pipeline that have a plan: the `$cursor` it reads,
/// and each `$unionWith`, whose own pipeline is a whole reply or a list of stages. The ones in
/// the pipelines of a `$facet` count too.
fn failed_stages(stages: &[Bson]) -> Option<DbError> {
    let failed = |stage: &Document| {
        if let Ok(cursor) = stage.get_document("$cursor") {
            return failed_execution(cursor);
        }
        if let Ok(facets) = stage.get_document("$facet") {
            let mut pipelines = facets.values().filter_map(Bson::as_array);
            return pipelines.find_map(|stages| failed_stages(stages));
        }
        match stage.get_document("$unionWith").ok()?.get("pipeline")? {
            Bson::Document(reply) => failed_execution(reply),
            Bson::Array(stages) => failed_stages(stages),
            _ => None,
        }
    };
    stages.iter().filter_map(Bson::as_document).find_map(failed)
}

/// The summary of a statement that changed nothing (`execute` adds what one wrote).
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

    /// Says that the statement is on `database` now, unless that is the one already `told`.
    async fn moved_to(&mut self, database: &str, told: &mut String) {
        if database != told {
            database.clone_into(told);
            self.send(SinkMsg::Database(database.to_owned())).await;
        }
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

/// The columns of a grid of documents.
enum Columns<'a> {
    /// The keys of the first batch, or this one alone when it has none, as an empty cursor has.
    OfDocs(&'a str),
    /// These ones, whatever the documents have.
    Known(&'a [String]),
}

/// What [`send_docs`] sent.
#[derive(Default)]
struct Sent {
    /// How many rows.
    rows: usize,
    /// The first of them.
    first: Option<Vec<Value>>,
}

/// Sends documents as a grid: its `columns`, then each batch's new columns and rows.
/// Stops once the receiver is gone; dropping `docs` then closes its cursor (decision 16).
async fn send_docs(
    out: &mut Out,
    mut docs: Docs,
    columns: Columns<'_>,
    stop: &Interrupter,
    generation: u64,
) -> Result<Sent, DbError> {
    let mut sent = Sent::default();
    let mut batch = docs.batch(stop, generation).await?;
    let mut shape = match columns {
        Columns::Known(names) => Shape::known(names, &batch),
        Columns::OfDocs(empty) => match Shape::from_first_batch(&batch) {
            shape if shape.columns().is_empty() => {
                let mut key = Document::new();
                key.insert(empty, Bson::Null);
                Shape::from_first_batch(&[key])
            }
            shape => shape,
        },
    };
    if !out.send(SinkMsg::Columns(shape.columns().to_vec())).await {
        return Ok(sent);
    }
    while !batch.is_empty() {
        let more: Vec<_> = batch.iter().flat_map(|d| shape.admit(d)).collect();
        if !more.is_empty() && !out.send(SinkMsg::MoreColumns(more)).await {
            return Ok(sent);
        }
        let rows: Vec<_> = batch.iter().map(|d| shape.row(d)).collect();
        sent.rows += rows.len();
        if sent.first.is_none() {
            sent.first = rows.first().cloned();
        }
        if !out.send(SinkMsg::Rows(rows)).await {
            return Ok(sent);
        }
        batch = docs.batch(stop, generation).await?;
    }
    Ok(sent)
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
mod agent_tests;

#[cfg(test)]
mod database_tests;

#[cfg(test)]
mod explain_tests;

#[cfg(test)]
mod select_tests;

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use bson::doc;

    use super::*;
    use crate::config::connections::{ConnectionConfig, ConnectionParams};
    use crate::config::settings::MongoSettings;
    use crate::db::mongo::backend::CommitError;
    use crate::db::mongo::writes::{Ns, WriteError, WriteOp, WriteReply};
    use crate::db::testing::{
        fake_docs_backend, fake_mongo_config, register_fake_docs, FakeDocs, FakeDocsServer,
    };
    use crate::db::types::{DriverKind, Value};
    use crate::db::{open_session, ConnectContext};
    use crate::secrets::{MemorySecretStore, Secrets};
    use crate::ssh::{SshEnv, Tunnels};

    /// A MongoDB connection to the fake document server at `host`, without a password.
    fn config(host: &str) -> ConnectionConfig {
        fake_mongo_config(host)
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

    /// The connect target of [`config`]`(host)`, with the default `[mongodb]` settings.
    fn target(host: &str) -> ConnectTarget {
        ConnectTarget {
            config: config(host),
            database: None,
            password: None,
            timeout: Duration::from_secs(10),
            via: None,
            read_only: false,
            agent: false,
            attended: false,
            mongo: MongoSettings::default(),
        }
    }

    /// A backend that delegates to another, sleeps `delay` before each batch and counts the
    /// cursors open at the same time.
    struct CountingBackend {
        inner: Arc<dyn MongoBackend>,
        delay: Duration,
        open: Arc<AtomicUsize>,
        max: Arc<AtomicUsize>,
    }

    impl CountingBackend {
        fn new(inner: Arc<dyn MongoBackend>, delay: Duration) -> CountingBackend {
            CountingBackend {
                inner,
                delay,
                open: Arc::default(),
                max: Arc::default(),
            }
        }

        /// The most cursors that were open at the same time.
        fn max_in_flight(&self) -> usize {
            self.max.load(Ordering::SeqCst)
        }
    }

    /// A cursor of [`CountingBackend`]: slow, and counted until dropped.
    struct CountingStream {
        inner: Box<dyn DocStream>,
        delay: Duration,
        open: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl DocStream for CountingStream {
        async fn next_batch(&mut self, max: usize) -> Result<Vec<Document>, DbError> {
            tokio::time::sleep(self.delay).await;
            self.inner.next_batch(max).await
        }
    }

    impl Drop for CountingStream {
        fn drop(&mut self) {
            self.open.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl MongoBackend for CountingBackend {
        async fn server_version(&self) -> Result<String, DbError> {
            self.inner.server_version().await
        }

        async fn list_databases(&self, comment: &str) -> Result<Vec<DatabaseEntry>, DbError> {
            self.inner.list_databases(comment).await
        }

        async fn list_collections(
            &self,
            db: &str,
            comment: &str,
        ) -> Result<Vec<Document>, DbError> {
            self.inner.list_collections(db, comment).await
        }

        async fn open_cursor(
            &self,
            req: &CursorRequest,
            tx: bool,
            comment: &str,
        ) -> Result<Box<dyn DocStream>, DbError> {
            let inner = self.inner.open_cursor(req, tx, comment).await?;
            let now = self.open.fetch_add(1, Ordering::SeqCst) + 1;
            self.max.fetch_max(now, Ordering::SeqCst);
            Ok(Box::new(CountingStream {
                inner,
                delay: self.delay,
                open: self.open.clone(),
            }))
        }

        async fn explain(
            &self,
            req: &CursorRequest,
            verbosity: Verbosity,
            comment: &str,
        ) -> Result<Document, DbError> {
            self.inner.explain(req, verbosity, comment).await
        }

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
        ) -> Result<u64, DbError> {
            self.inner
                .count_documents(db, coll, filter, skip, limit, options, tx, comment)
                .await
        }

        async fn estimated_count(
            &self,
            db: &str,
            coll: &str,
            options: &Document,
            comment: &str,
        ) -> Result<u64, DbError> {
            self.inner.estimated_count(db, coll, options, comment).await
        }

        async fn distinct(
            &self,
            db: &str,
            coll: &str,
            key: &str,
            filter: Document,
            options: &Document,
            tx: bool,
            comment: &str,
        ) -> Result<Vec<Bson>, DbError> {
            self.inner
                .distinct(db, coll, key, filter, options, tx, comment)
                .await
        }

        async fn list_indexes(
            &self,
            db: &str,
            coll: &str,
            comment: &str,
        ) -> Result<Vec<Document>, DbError> {
            self.inner.list_indexes(db, coll, comment).await
        }

        async fn run_command(&self, db: &str, cmd: Document) -> Result<Document, DbError> {
            self.inner.run_command(db, cmd).await
        }

        async fn write(
            &self,
            op: WriteOp,
            tx: bool,
            comment: &str,
        ) -> Result<WriteReply, WriteError> {
            self.inner.write(op, tx, comment).await
        }

        async fn tx_support(&self) -> Result<TxSupport, DbError> {
            self.inner.tx_support().await
        }

        async fn takes_tx_writes(
            &self,
            ns: &Ns,
            comment: &str,
        ) -> Result<crate::db::mongo::backend::TxWrites, DbError> {
            self.inner.takes_tx_writes(ns, comment).await
        }

        async fn tx_lifetime(&self) -> Duration {
            self.inner.tx_lifetime().await
        }

        async fn check_tx(&self, ns: &Ns, comment: &str) -> Result<(), DbError> {
            self.inner.check_tx(ns, comment).await
        }

        async fn tx_free(&self) {
            self.inner.tx_free().await
        }

        async fn begin_tx(&self) -> Result<(), DbError> {
            self.inner.begin_tx().await
        }

        async fn commit_tx(&self) -> Result<(), CommitError> {
            self.inner.commit_tx().await
        }

        async fn abort_tx(&self) -> Result<(), DbError> {
            self.inner.abort_tx().await
        }

        async fn kill_ops(&self, comment: &str) -> Result<usize, DbError> {
            self.inner.kill_ops(comment).await
        }
    }

    /// Runs `js`, collecting the sink in a task of its own while `execute` runs (a channel
    /// read only afterwards would block `execute` past its capacity). Nobody answers its
    /// questions: they are dropped.
    async fn run(
        s: &mut Box<dyn Session>,
        js: &str,
    ) -> (Vec<SinkMsg>, Result<ExecSummary, DbError>) {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let collect = tokio::spawn(async move {
            let mut msgs = Vec::new();
            while let Some(m) = rx.recv().await {
                if !matches!(m, SinkMsg::Confirm(_)) {
                    msgs.push(m);
                }
            }
            msgs
        });
        let res = s.execute(js, tx).await;
        (collect.await.unwrap(), res)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_session_takes_the_engine_limits_from_the_target() {
        register_fake_docs(FakeDocs::new("fake://sess-limits"));
        let mut ctx = ctx();
        ctx.mongo.memory_limit_mb = 16;
        let mut s = open_session(
            &config("fake://sess-limits"),
            None,
            &ctx,
            Duration::from_secs(10),
            false,
        )
        .await
        .unwrap();
        let (_, res) = run(&mut s, "'x'.repeat(32 << 20).length").await;
        assert!(res.unwrap_err().to_string().contains("16"));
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
                SinkMsg::Confirm(q) => format!("confirm {}", q.op),
                SinkMsg::Wrote(kind) => format!("wrote {kind:?}"),
                SinkMsg::Database(name) => format!("database {name}"),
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
            matches!(&msgs[1], SinkMsg::Log(t) if t == &trf(Msg::MongoSwitchedDb, &[("name", &"loja")]))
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
    async fn read_only_sessions_say_so() {
        register_fake_docs(FakeDocs::new("fake://sess-ro"));
        let mut s = open("fake://sess-ro", true).await;
        assert!(matches!(
            run(&mut s, "db.c.insertOne({})").await.1,
            Err(DbError::OpRefused {
                policy: Policy::ReadOnly,
                ..
            })
        ));
        // Refused, so nothing was written to say anything about.
        assert_eq!(s.write_counts(), WriteCounts::default());
        // The same write on a session that may write.
        let mut s = open("fake://sess-ro", false).await;
        assert!(run(&mut s, "db.c.insertOne({})").await.1.is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_write_has_its_summary() {
        let server = register_fake_docs(FakeDocs::new("fake://sess-write"));
        let mut s = open("fake://sess-write", false).await;
        let (msgs, res) = run(&mut s, "db.c.insertOne({_id: 1})").await;
        let of = |kind, rows_affected| ExecSummary {
            kind,
            rows_affected,
            extra_results: 0,
        };
        assert_eq!(res.unwrap(), of(StatementKind::Insert, Some(1)));
        assert!(
            matches!(&msgs[..], [SinkMsg::Log(t)] if t.contains("insertedId")),
            "{msgs:?}"
        );
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
        // The rows of a statement that also wrote are shown, and it is a write all the same.
        let (msgs, res) = run(&mut s, "db.c.insertMany([{_id: 2}, {_id: 3}]); db.c.find()").await;
        assert_eq!(res.unwrap(), of(StatementKind::Insert, Some(2)));
        assert!(
            matches!(&msgs[..], [SinkMsg::Columns(_), SinkMsg::Rows(r)] if r.len() == 3),
            "{msgs:?}"
        );
        // The strongest kind, and no count for what does not count documents.
        let (_, res) = run(&mut s, "db.c.updateOne({_id: 9}, {$set: {a: 1}})").await;
        assert_eq!(res.unwrap(), of(StatementKind::Update, Some(0)));
        let (_, res) = run(&mut s, "db.createCollection('d')").await;
        assert_eq!(res.unwrap(), of(StatementKind::Ddl, None));
        // A write that failed and was caught wrote nothing: what is left is a read.
        let js = "try { db.c.insertOne({_id: 1}) } catch (e) {} db.c.countDocuments()";
        let (_, res) = run(&mut s, js).await;
        assert_eq!(res.unwrap(), of(StatementKind::Select, None));
        // The next statement starts from nothing; the session adds them all up until it
        // is asked for a fresh context.
        assert_eq!(
            run(&mut s, "1").await.1,
            Ok(of(StatementKind::Select, None))
        );
        let all = s.write_counts();
        assert_eq!((all.started, all.done, all.ended), (5, 4, 5));
        assert_eq!(
            (all.kind, all.affected),
            (Some(StatementKind::Ddl), Some(3))
        );
        s.reset_context();
        assert_eq!(s.write_counts(), WriteCounts::default());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_error_after_writes_says_what_stays() {
        register_fake_docs(FakeDocs::new("fake://sess-kept"));
        let mut s = open("fake://sess-kept", false).await;
        let kept = |n: u64| trf(Msg::MongoWritesKept, &[("n", &n)]);
        let (msgs, res) = run(&mut s, "db.c.insertOne({_id: 1}); print('a'); nope").await;
        assert!(
            matches!(&res, Err(DbError::Query { message, .. }) if message.contains("nope")),
            "{res:?}"
        );
        // The line of the session goes after the engine's own.
        assert!(
            matches!(&msgs[..], [SinkMsg::Log(a), SinkMsg::Wrote(StatementKind::Insert), SinkMsg::Log(b)]
                if a == "a" && *b == kept(1)),
            "{msgs:?}"
        );
        // A refusal by the server is not a write; the one before it is.
        let (msgs, res) = run(&mut s, "db.c.insertOne({_id: 2}); db.c.insertOne({_id: 1})").await;
        assert!(matches!(res, Err(DbError::Query { .. })), "{res:?}");
        assert!(
            matches!(&msgs[..], [SinkMsg::Wrote(StatementKind::Insert), SinkMsg::Log(t)]
                if *t == kept(1)),
            "{msgs:?}"
        );
        // Nothing written, nothing said.
        let (msgs, res) = run(&mut s, "db.c.insertOne({_id: 1})").await;
        assert!(res.is_err());
        assert!(msgs.is_empty(), "{msgs:?}");
    }

    /// The error of a write to many documents does not say how many it had changed: the
    /// statement says that there may be some, even with nothing else kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_write_to_many_documents_may_have_changed_some() {
        let boom = DbError::Query {
            message: "boom".into(),
            position: None,
        };
        let count = |n: u64| trf(Msg::MongoWritesKept, &[("n", &n)]);
        let partial = || tr(Msg::MongoMayBePartial).to_owned();
        for (i, (js, want)) in [
            ("$c.updateMany({}, {$set: {a: 1}})", vec![partial()]),
            ("$c.deleteMany({})", vec![partial()]),
            ("db.a.aggregate([{$merge: 'c'}])", vec![partial()]),
            ("db.a.aggregate([{$out: 'c'}])", vec![partial()]),
            // The count of a `bulkWrite` is of whole operations.
            (
                "$c.bulkWrite([{updateMany: {filter: {}, update: {$set: {a: 1}}}}])",
                vec![partial()],
            ),
            (
                "db.b.insertOne({}); $c.deleteMany({})",
                vec![count(1), partial()],
            ),
            (
                "try { $c.deleteMany({}) } catch (e) {} nope()",
                vec![partial()],
            ),
            // One document, or a message with the count.
            ("$c.updateOne({}, {$set: {a: 1}})", vec![]),
            ("$c.replaceOne({}, {a: 1})", vec![]),
            ("$c.deleteOne({})", vec![]),
            ("$c.findOneAndDelete({})", vec![]),
            ("$c.insertOne({})", vec![]),
            ("$c.insertMany([{}, {}])", vec![]),
            (
                "$c.bulkWrite([{insertOne: {document: {}}}, {insertOne: {document: {}}}])",
                vec![],
            ),
            ("$c.bulkWrite([{deleteOne: {filter: {}}}])", vec![]),
            // Nothing was sent.
            ("$c.updateMany({}, {a: 1})", vec![]),
            ("$c.deleteMany({}, {nope: 1})", vec![]),
        ]
        .into_iter()
        .enumerate()
        {
            for manual in [false, true] {
                let host = format!("fake://sess-partial-{i}-{manual}");
                let mut docs = FakeDocs::new(&host)
                    .collection("test", "a", vec![doc! {"_id": 1}])
                    .fail_write("test", "c", 1, boom.clone());
                if manual {
                    docs = docs.replica_set();
                }
                register_fake_docs(docs);
                let mut s = open(&host, false).await;
                if manual {
                    s.set_tx_mode(TxMode::Manual).await.unwrap();
                }
                let (msgs, res) = run(&mut s, &js.replace("$c", "db.c")).await;
                assert!(matches!(res, Err(DbError::Query { .. })), "{js}: {res:?}");
                let wrote = msgs.iter().any(|m| matches!(m, SinkMsg::Wrote(_)));
                let log: Vec<String> = msgs
                    .into_iter()
                    .filter_map(|m| match m {
                        SinkMsg::Log(line) => Some(line),
                        _ => None,
                    })
                    .collect();
                assert_eq!(wrote, !log.is_empty(), "{js} {manual}");
                // A transaction undoes it all; `$merge` and `$out` never run in one.
                let undone = manual && !js.contains("aggregate");
                assert_eq!(
                    log,
                    if undone { vec![] } else { want.clone() },
                    "{js} {manual}"
                );
            }
        }
    }

    /// A write that got no answer may have been applied, the only one too.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_write_lost_with_the_connection_is_mentioned() {
        let lost = DbError::ConnectionLost("gone".into());
        for (nth, done) in [(2, 1), (1, 0)] {
            let host = format!("fake://sess-lost-write-{nth}");
            register_fake_docs(FakeDocs::new(&host).fail_write("test", "c", nth, lost.clone()));
            let mut s = open(&host, false).await;
            let (msgs, res) = run(&mut s, "db.c.insertOne({}); db.c.insertOne({})").await;
            assert_eq!(res, Err(lost.clone()), "write {nth}");
            let line = trf(Msg::MongoWritesKeptInFlight, &[("n", &done)]);
            assert!(
                matches!(&msgs[..], [SinkMsg::Wrote(StatementKind::Insert), SinkMsg::Log(t)]
                    if *t == line),
                "write {nth}: {msgs:?}"
            );
        }
    }

    /// Runs `js`, cancelled once `server` has started `writes` operations.
    async fn cancelled_after(
        s: &mut Box<dyn Session>,
        server: &FakeDocsServer,
        writes: usize,
        js: &str,
    ) -> DbError {
        let h = s.cancel_handle();
        let server = server.clone();
        let cancel = tokio::spawn(async move {
            // Bounded: without the writes the checks fail instead of this waiting.
            for _ in 0..1000 {
                if server.ops().len() >= writes {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            h.cancel().await.unwrap()
        });
        let (_, res) = run(s, js).await;
        cancel.await.unwrap();
        res.unwrap_err()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_cancel_after_writes_says_how_many() {
        let host = "fake://sess-cancel-writes";
        let server = register_fake_docs(FakeDocs::new(host).hold_write("test", "c", 2));
        let mut s = open(host, false).await;
        let js = "db.c.insertOne({_id: 1}); db.c.deleteOne({_id: 1})";
        let e = cancelled_after(&mut s, &server, 2, js).await;
        let want = |done, in_flight, kind, affected| DbError::CancelledAfterWrites {
            done,
            in_flight,
            kind,
            affected,
        };
        assert_eq!(e, want(1, true, StatementKind::Delete, Some(1)));
        assert_eq!(
            e.localized(),
            trf(Msg::MongoCancelledInFlight, &[("n", &1)])
        );
        // The session goes on, and nothing of that statement is left in the next one.
        let e = cancelled_after(&mut s, &server, 0, "while (true) {}").await;
        assert_eq!(e, DbError::Cancelled);
        // Every write answered: none may have been applied behind its back.
        let js = "db.c.insertOne({_id: 2}); while (true) {}";
        let e = cancelled_after(&mut s, &server, 3, js).await;
        assert_eq!(e, want(1, false, StatementKind::Insert, Some(1)));
        assert_eq!(
            e.localized(),
            trf(Msg::MongoCancelledAfterWrites, &[("n", &1)])
        );
        // The first one in flight: none completed, but one may have been applied.
        let host = "fake://sess-cancel-first-write";
        let server = register_fake_docs(FakeDocs::new(host).hold_write("test", "c", 1));
        let mut s = open(host, false).await;
        let e = cancelled_after(&mut s, &server, 1, "db.c.insertOne({})").await;
        assert_eq!(e, want(0, true, StatementKind::Insert, None));
    }

    /// The engine the watchdog gives up keeps the log it counts in: what it did counts for
    /// the statement, and nothing it does later counts for anyone.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_abandoned_engine_cannot_touch_the_next_counts() {
        let host = "fake://sess-abandoned";
        register_fake_docs(FakeDocs::new(host));
        let backend = fake_docs_backend(host).unwrap();
        let mut m = MongoSession::new(backend, &target(host), "8.0.4".into());
        let abandoned = m.writes.clone();
        abandoned.start(StatementKind::Insert, false);
        abandoned.done(Some(1), false);
        abandoned.start(StatementKind::Insert, false);
        m.lose_engine();
        abandoned.done(Some(1), false);
        let counts = m.settle();
        assert_eq!((counts.started, counts.done), (2, 1));
        assert!(counts.in_flight());
        assert_eq!(m.settle(), WriteCounts::default());
        assert_eq!(m.write_counts(), counts);
    }

    /// Whose statements open a transaction only when they write: a tab's and the agent's.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_read_opens_a_transaction_only_for_a_script() {
        let host = "fake://sess-opens-on";
        register_fake_docs(FakeDocs::new(host).replica_set());
        for (attended, agent, read) in [
            (false, false, TxState::Open),
            (true, false, TxState::Idle),
            (false, true, TxState::Idle),
        ] {
            let target = ConnectTarget {
                attended,
                agent,
                ..target(host)
            };
            let backend = fake_docs_backend(host).unwrap();
            let mut m = MongoSession::new(backend, &target, "8.0.4".into());
            m.set_tx_mode(TxMode::Manual).await.unwrap();
            let mut s: Box<dyn Session> = Box::new(m);
            assert!(run(&mut s, "db.c.findOne()").await.1.is_ok());
            assert_eq!(s.tx_state(), read, "{attended} {agent}");
            assert!(run(&mut s, "db.c.insertOne({})").await.1.is_ok());
            assert_eq!(s.tx_state(), TxState::Open, "{attended} {agent}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn production_asks_and_metadata_does_not() {
        let host = "fake://sess-production";
        let server = register_fake_docs(FakeDocs::new(host).collection(
            "test",
            "c",
            vec![doc! {"_id": 1, "a": 1}],
        ));
        let ctx = ConnectContext {
            attended: true,
            ..ctx()
        };
        let mut cfg = config(host);
        cfg.production = true;
        let timeout = Duration::from_secs(10);
        let mut s = open_session(&cfg, None, &ctx, timeout, false)
            .await
            .unwrap();
        // What the session reads by itself is never asked about.
        let detail = s.describe_table("test", "c").await.unwrap();
        assert_eq!(detail.columns.len(), 2);
        assert_eq!(s.schema_columns("test").await.unwrap().len(), 1);
        // A common write runs; a destructive one is a question, a no until someone answers.
        assert!(run(&mut s, "db.c.insertOne({_id: 2})").await.1.is_ok());
        assert_eq!(
            run(&mut s, "db.c.drop()").await.1,
            Err(DbError::OpDeclined {
                op: "db.c.drop".into()
            })
        );
        assert_eq!(server.docs("test", "c").len(), 2);
        // Outside production the same tab runs it.
        cfg.production = false;
        let mut s = open_session(&cfg, None, &ctx, timeout, false)
            .await
            .unwrap();
        assert!(run(&mut s, "db.c.drop()").await.1.is_ok());
    }

    /// A session on the production connection to the fake at `host`, with somebody to answer.
    async fn open_attended(host: &str) -> Box<dyn Session> {
        let ctx = ConnectContext {
            attended: true,
            ..ctx()
        };
        let mut cfg = config(host);
        cfg.production = true;
        open_session(&cfg, None, &ctx, Duration::from_secs(10), false)
            .await
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn production_questions_go_through_the_sink() {
        let host = "fake://sess-ask";
        let server = register_fake_docs(FakeDocs::new(host));
        let mut s = open_attended(host).await;
        let js = "print('x'); db.a.drop(); db.b.drop(); db.c.drop(); db.d.drop()";
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let person = async {
            let (mut details, mut log) = (Vec::new(), Vec::new());
            while let Some(msg) = rx.recv().await {
                match msg {
                    SinkMsg::Confirm(q) => {
                        assert_eq!(q.class, OpClass::Destructive);
                        q.answer(details.len() < 2);
                        details.push(q.detail);
                    }
                    SinkMsg::Log(line) => log.push(line),
                    SinkMsg::Wrote(kind) => assert_eq!(kind, StatementKind::Ddl),
                    other => panic!("{other:?}"),
                }
            }
            (details, log)
        };
        let (res, (details, log)) = tokio::join!(s.execute(js, tx), person);
        let declined = |op: &str| Err(DbError::OpDeclined { op: op.into() });
        assert_eq!(res, declined("db.c.drop"));
        assert_eq!(details, ["test.a.drop()", "test.b.drop()", "test.c.drop()"]);
        // What was confirmed and ran is counted.
        assert_eq!(log, ["x".into(), trf(Msg::MongoWritesKept, &[("n", &2)])]);
        assert_eq!(server.ops(), ["drop test.a", "drop test.b"]);
        // A sink that is gone, or that goes with the question unread, is a no.
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        drop(rx);
        assert_eq!(s.execute("db.a.drop()", tx).await, declined("db.a.drop"));
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let leave = async {
            while rx.is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            drop(rx);
        };
        let (res, ()) = tokio::join!(s.execute("db.a.drop()", tx), leave);
        assert_eq!(res, declined("db.a.drop"));
        assert_eq!(server.ops().len(), 2);
    }

    /// The question waits for room in the sink: the cancel does not, and what is left of the
    /// question is not asked by the next statement.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancel_reaches_a_question_nobody_reads() {
        let host = "fake://sess-ask-full";
        let server = register_fake_docs(FakeDocs::new(host));
        let mut s = open_attended(host).await;
        for full in [true, false] {
            let (tx, mut rx) = tokio::sync::mpsc::channel(1);
            if full {
                tx.send(SinkMsg::Log("full".into())).await.unwrap();
            }
            let h = s.cancel_handle();
            let cancel = async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                h.cancel().await.unwrap();
            };
            let started = std::time::Instant::now();
            let (res, ()) = tokio::join!(s.execute("db.a.drop()", tx), cancel);
            assert_eq!(res, Err(DbError::Cancelled));
            assert!(started.elapsed() < WATCHDOG, "the engine stopped by itself");
            let left = rx.recv().await.unwrap();
            assert_eq!(matches!(left, SinkMsg::Log(_)), full, "{left:?}");
            if let SinkMsg::Confirm(q) = left {
                q.answer(true); // too late
            }
            let (msgs, res) = run(&mut s, "1").await;
            assert!(res.is_ok());
            assert!(
                matches!(&msgs[..], [SinkMsg::Columns(_), SinkMsg::Rows(_)]),
                "{msgs:?}"
            );
        }
        assert!(server.ops().is_empty(), "{:?}", server.ops());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_question_left_behind_is_not_asked_by_the_next_statement() {
        let host = "fake://sess-ask-left";
        register_fake_docs(FakeDocs::new(host));
        let backend = fake_docs_backend(host).unwrap();
        let mut m = MongoSession::new(backend, &target(host), "8.0.4".into());
        let (asks, asked) = unbounded_channel();
        m.engine().await.unwrap().1 = asked;
        let (question, answer) = OpQuestion::new("x".into(), OpClass::Admin, "x()".into());
        assert!(asks.send(question).is_ok());
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        assert!(m.execute("1", tx).await.is_ok());
        assert!(matches!(rx.recv().await, Some(SinkMsg::Columns(_))));
        assert!(answer.await.is_err(), "a no");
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
        // Every collection and view, by name, `system.*` left out; nothing in them to sample.
        let empty = |table: &str| TableColumns {
            table: table.into(),
            columns: Vec::new(),
        };
        assert_eq!(
            s.schema_columns("loja").await.unwrap(),
            [empty("a"), empty("v")]
        );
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
    async fn describe_samples_fields_and_lists_indexes() {
        let docs: Vec<Document> = (0..8)
            .map(|i| {
                if i == 6 {
                    doc! {"_id": i, "email": "x", "tarde": true}
                } else {
                    doc! {"_id": i, "email": "x"}
                }
            })
            .collect();
        let server = register_fake_docs(
            FakeDocs::new("fake://sess-describe")
                .collection("loja", "c", docs)
                .indexes(
                    "loja",
                    "c",
                    vec![
                        doc! {"v": 2, "key": {"_id": 1}, "name": "_id_"},
                        doc! {"v": 2, "key": {"email": 1}, "name": "email_1", "unique": true},
                    ],
                ),
        );
        let mut ctx = ctx();
        ctx.mongo.sample_size = 5; // the fake samples the first five: `tarde` is not seen
        let mut s = open_session(
            &config("fake://sess-describe"),
            None,
            &ctx,
            Duration::from_secs(10),
            true,
        )
        .await
        .unwrap();
        let d = s.describe_table("loja", "c").await.unwrap();
        assert_eq!(d.table.kind, TableType::Table);
        let names: Vec<&str> = d.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["_id", "email"]);
        assert!(d.columns[0].primary_key);
        assert_eq!(
            d.indexes
                .iter()
                .map(|i| (i.name.as_str(), i.unique))
                .collect::<Vec<_>>(),
            [("_id_", true), ("email_1", true)]
        );
        assert!(d.foreign_keys.is_empty());
        assert_eq!(
            server.cursor_requests(),
            vec![CursorRequest::Aggregate {
                db: "loja".into(),
                coll: Some("c".into()),
                pipeline: sample_pipeline(5),
                batch_size: Some(5),
                max_time_ms: Some(15_000),
                hint: None,
                options: Document::new(),
            }]
        );
        let ops = server.ops();
        for op in [
            "listCollections loja",
            "aggregate loja.c",
            "close loja.c",
            "listIndexes loja.c",
        ] {
            assert!(ops.contains(&op.to_string()), "{op}: {ops:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_sample_stops_at_its_size() {
        // A broken server that answers more than `$sample` asked for: what is past the size
        // (`tarde`) is not read.
        let docs: Vec<Document> = (0..6)
            .map(|i| match i {
                5 => doc! {"_id": i, "tarde": true},
                _ => doc! {"_id": i},
            })
            .collect();
        register_fake_docs(
            FakeDocs::new("fake://sess-oversample")
                .collection("loja", "c", docs)
                .oversample(),
        );
        let mut ctx = ctx();
        ctx.mongo.sample_size = 3;
        let mut s = open_session(
            &config("fake://sess-oversample"),
            None,
            &ctx,
            Duration::from_secs(10),
            true,
        )
        .await
        .unwrap();
        let d = s.describe_table("loja", "c").await.unwrap();
        let names: Vec<&str> = d.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["_id"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn describe_fails_with_the_sample_or_the_index_listing() {
        let bad = |message: &str| DbError::Query {
            message: message.into(),
            position: None,
        };
        let server = register_fake_docs(
            FakeDocs::new("fake://sess-describe-fails")
                .collection("loja", "a", vec![doc! {"_id": 1}])
                .collection("loja", "b", vec![doc! {"_id": 1}])
                .fail_aggregate("loja", "a", bad("bad sample"))
                .fail_list_indexes("loja", "b", bad("no listIndexes")),
        );
        let mut s = open("fake://sess-describe-fails", false).await;
        assert_eq!(
            s.describe_table("loja", "a").await.unwrap_err(),
            bad("bad sample")
        );
        assert!(
            !server.ops().contains(&"listIndexes loja.a".to_string()),
            "{:?}",
            server.ops()
        );
        assert_eq!(
            s.describe_table("loja", "b").await.unwrap_err(),
            bad("no listIndexes")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn describe_a_view_skips_indexes_and_a_missing_collection_errs() {
        let server = register_fake_docs(
            FakeDocs::new("fake://sess-view")
                .collection("loja", "c", vec![doc! {"_id": 1}])
                .view("loja", "v"),
        );
        let mut s = open("fake://sess-view", false).await;
        let v = s.describe_table("loja", "v").await.unwrap();
        assert_eq!((v.table.kind, v.indexes.len()), (TableType::View, 0));
        assert!(!server.ops().contains(&"listIndexes loja.v".to_string()));
        let err = s.describe_table("loja", "nope").await.unwrap_err();
        assert_eq!(
            err.to_string(),
            trf(
                Msg::MongoNoCollection,
                &[("name", &"nope"), ("db", &"loja")]
            )
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn schema_columns_samples_every_collection_four_at_a_time() {
        // Ten collections, `c3` fails like a broken view, every batch takes 30 ms; a wrapper
        // backend counts the cursors open at once.
        let mut fake = FakeDocs::new("fake://sess-schema");
        for i in 0..10 {
            fake = fake.collection(
                "loja",
                &format!("c{i}"),
                vec![doc! {"_id": 1, format!("f{i}"): i}],
            );
        }
        fake = fake.fail_aggregate(
            "loja",
            "c3",
            DbError::Query {
                message: "bad view".into(),
                position: None,
            },
        );
        // A system collection: listed by the server, neither shown nor sampled.
        fake = fake.collection("loja", "system.views", vec![doc! {"_id": "loja.v"}]);
        let server = register_fake_docs(fake);
        let counting = Arc::new(CountingBackend::new(
            fake_docs_backend("fake://sess-schema").unwrap(),
            Duration::from_millis(30),
        ));
        let mut s = MongoSession::new(
            counting.clone(),
            &target("fake://sess-schema"),
            "8.0.4".into(),
        );
        let cols = s.schema_columns("loja").await.unwrap();
        assert_eq!(
            cols.iter().map(|t| t.table.as_str()).collect::<Vec<_>>(),
            (0..10).map(|i| format!("c{i}")).collect::<Vec<_>>()
        );
        assert!(cols[3].columns.is_empty());
        assert_eq!(cols[4].columns[1].name, "f4");
        // One sample per collection shown, none of `system.views`.
        assert_eq!(server.cursor_requests().len(), 10);
        assert!(
            (2..=4).contains(&counting.max_in_flight()),
            "{}",
            counting.max_in_flight()
        );
        // Anything but a query error stops the whole schema.
        register_fake_docs(
            FakeDocs::new("fake://sess-schema-lost")
                .collection("loja", "a", vec![])
                .collection("loja", "b", vec![])
                .fail_aggregate("loja", "b", DbError::ConnectionLost("gone".into())),
        );
        let mut s = open("fake://sess-schema-lost", false).await;
        assert!(matches!(
            s.schema_columns("loja").await,
            Err(DbError::ConnectionLost(_))
        ));
    }

    /// Runs `scripts` as the runs 1, 2, ... of a tab in manual mode on a replica set at `host`
    /// that takes 100 ms per batch, each as soon as the one before ended or filled its page:
    /// then the server is reading the next batch of `test.big`, of 1200 documents. Commits right
    /// after the last; the answer to that, and the server.
    fn commit_after_pages(host: &str, scripts: &[&str]) -> (Result<(), DbError>, FakeDocsServer) {
        use crate::db::worker::{
            spawn_session_with, OpenFuture, SessionCommand, SessionEvent, Start, TxOp, PAGE_SIZE,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let big = (0..1200).map(|i| doc! {"_id": i}).collect();
        let docs = FakeDocs::new(host).replica_set();
        let server = register_fake_docs(docs.collection("test", "big", big));
        let slow = Arc::new(CountingBackend::new(
            fake_docs_backend(host).unwrap(),
            Duration::from_millis(100),
        ));
        let target = ConnectTarget {
            attended: true,
            ..target(host)
        };
        let open = move || -> OpenFuture {
            let session = MongoSession::new(slow, &target, "8.0.4".into());
            Box::pin(async move { Ok(Box::new(session) as Box<dyn Session>) })
        };
        let (tx, events) = std::sync::mpsc::channel();
        let start = Start {
            mode: TxMode::Manual,
            agent: false,
            timeout: Duration::from_secs(10),
        };
        let handle = spawn_session_with(rt.handle(), 1, open, start, tx);
        let next = || events.recv_timeout(Duration::from_secs(10)).unwrap().1;
        for (run, script) in (1..).zip(scripts) {
            handle.send(SessionCommand::Execute {
                run_id: run,
                statements: vec![script.to_string()],
            });
            let (mut page, mut done) = (0, false);
            while page < PAGE_SIZE && !done {
                match next() {
                    SessionEvent::Rows { run_id, rows, .. } if run_id == run => page += rows.len(),
                    SessionEvent::Done { run_id, .. } => done = run_id == run,
                    SessionEvent::Failed { run_id, error, .. } if run_id == run => {
                        panic!("{error:?}")
                    }
                    _ => {}
                }
            }
        }
        handle.send(SessionCommand::Commit);
        let result = loop {
            if let SessionEvent::TxDone { op, result } = next() {
                assert_eq!(op, TxOp::Commit);
                break result;
            }
        };
        (result, server)
    }

    /// Stopping the read of the batch after the page would end the transaction.
    #[test]
    fn a_commit_during_the_batch_after_a_page_commits() {
        // An earlier statement opened the transaction, or the one with the page did.
        let scripts: [&[&str]; 2] = [
            &["db.c.insertOne({_id: 1})", "db.big.find()"],
            &["db.c.insertOne({_id: 1}); db.big.find()"],
        ];
        for (i, scripts) in scripts.into_iter().enumerate() {
            let host = format!("fake://sess-page-commit-{i}");
            let (result, server) = commit_after_pages(&host, scripts);
            assert_eq!(result, Ok(()), "{scripts:?}");
            assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
            assert!(server.killed().is_empty());
        }
    }

    /// The read outside a transaction is stopped, and that does not reach the one opened next.
    #[test]
    fn a_cancelled_page_outside_leaves_the_next_transaction_alone() {
        let scripts = ["db.big.find()", "db.c.insertOne({_id: 1})"];
        let (result, server) = commit_after_pages("fake://sess-page-outside", &scripts);
        assert_eq!(result, Ok(()));
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
        // The insert has another comment.
        assert_eq!(server.killed(), server.comments()[..1]);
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
            Err(DbError::Unsupported(
                "transactions on a standalone MongoDB server"
            ))
        );
        assert!(s.commit().await.is_ok() && s.rollback().await.is_ok());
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

    #[tokio::test(flavor = "multi_thread")]
    async fn reset_context_forgets_variables_and_use() {
        register_fake_docs(FakeDocs::new("fake://sess-reset"));
        let mut s = open("fake://sess-reset", true).await;
        assert!(run(&mut s, "var x = 1").await.1.is_ok());
        assert!(run(&mut s, "use outro").await.1.is_ok());
        assert_eq!(s.current_database(), Some("outro"));
        s.reset_context();
        assert_eq!(s.current_database(), Some(DEFAULT_DATABASE));
        let (_, res) = run(&mut s, "x").await;
        assert!(
            matches!(&res, Err(DbError::Query { message, .. }) if message.contains("x is not defined")),
            "{res:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reset_context_after_a_lost_engine_shows_no_notice() {
        register_fake_docs(FakeDocs::new("fake://sess-reset-lost"));
        let mut m = MongoSession::new(
            fake_docs_backend("fake://sess-reset-lost").unwrap(),
            &target("fake://sess-reset-lost"),
            "8.0.4".into(),
        );
        m.lose_engine(); // private: reachable only on the concrete type
        m.reset_context();
        let mut s: Box<dyn Session> = Box::new(m);
        let (msgs, res) = run(&mut s, "1").await;
        assert!(res.is_ok(), "{res:?}");
        assert!(
            !msgs.iter().any(|m| matches!(m, SinkMsg::Log(_))),
            "{msgs:?}"
        );
    }
}
