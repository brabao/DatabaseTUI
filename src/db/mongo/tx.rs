//! Whether each operation of a session runs in a transaction (plan decisions 11 to 16).
//!
//! In autocommit, where every session starts, [`TxControl`] sends each operation as it is. In
//! manual mode ([`TxControl::set_manual`]) the first operation that a transaction takes opens
//! one, and the others run in it until the caller commits or rolls back:
//!
//! - A write that a transaction does not take (DDL, `$out`, a capped or time-series
//!   collection: [`WriteOp::in_tx`] and [`MongoBackend::takes_tx_writes`]) commits what came
//!   before and runs outside. When that commit fails, it does not run.
//! - A read that a transaction does not take ([`reads_in_tx`]) runs outside, commits nothing
//!   and may not see what the transaction wrote.
//! - The transaction ends, for good, when anything that is or would be in it fails: a write or
//!   a read it takes (each batch of a cursor included), the lookup of a collection's type, its
//!   opening, or the commit before a write from outside. That is decided here, not left to the
//!   server, which ends it after most errors but not all. Every later operation it would take,
//!   and every write, fails with the reason, and so does the commit: a script that catches the
//!   error and goes on never keeps half of what it wrote. It holds from the first operation,
//!   even when no transaction was open yet.
//! - An operation outside that fails ends nothing: catching the error of a `dropIndex` is
//!   common, and it changes nothing inside. Nor does an argument refused before anything is
//!   sent.
//!
//! It counts the writes as it sends them, in the session's [`WriteLog`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use bson::{Bson, Document};
use tokio::runtime::Handle;
use tokio::sync::watch;

use super::backend::{CommitError, CursorRequest, DocStream, MongoBackend, TxSupport};
use super::barrier::is_reserved;
use super::client::validate_read;
use super::writes::{Ns, WriteError, WriteLog, WriteOp, WriteReply};
use crate::db::types::StatementKind;
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};

/// Sends a session's operations, in a transaction or outside it (see the module
/// documentation). The clones share the transaction.
#[derive(Clone)]
pub struct TxControl {
    backend: Arc<dyn MongoBackend>,
    writes: WriteLog,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// Whether the next operation opens a transaction.
    manual: bool,
    /// Whether the backend has a transaction open.
    open: bool,
    /// Why nothing else runs in the script's transaction, which may not have been opened yet.
    over: Option<End>,
    /// The writes completed in the open transaction.
    completed: u64,
    /// What [`MongoBackend::takes_tx_writes`] answered.
    takes_writes: HashMap<Ns, bool>,
    /// Closes once the transaction [`TxControl::reset`] left behind is undone.
    leftover: Option<watch::Receiver<()>>,
}

/// How a script's transaction ended before the caller ended it.
#[derive(Clone)]
enum End {
    /// Something in it failed.
    Failed(DbError),
    /// A commit was sent, and nobody knows what became of it.
    CommitUnknown,
}

impl End {
    /// What the operations after it get.
    fn error(&self) -> DbError {
        match self {
            End::Failed(why) => because(Msg::MongoTxFailed, why),
            End::CommitUnknown => commit_unknown(),
        }
    }
}

impl State {
    /// The transaction is no more.
    fn close(&mut self) {
        self.open = false;
        self.over = None;
        self.completed = 0;
    }

    /// Ends the transaction, unless it already had: the first reason counts.
    fn end(&mut self, end: End) {
        self.completed = 0;
        self.over.get_or_insert(end);
    }

    /// Whether there is a transaction to commit or roll back.
    fn is_open(&self) -> bool {
        self.open || self.over.is_some()
    }
}

impl TxControl {
    /// Sends the operations to `backend`, in autocommit, and counts the writes in `writes`.
    pub fn new(backend: Arc<dyn MongoBackend>, writes: WriteLog) -> TxControl {
        TxControl {
            backend,
            writes,
            state: Arc::default(),
        }
    }

    /// The same transaction, with the writes counted in `writes`.
    pub fn counting_in(&self, writes: WriteLog) -> TxControl {
        TxControl {
            writes,
            ..self.clone()
        }
    }

    /// Turns manual mode on or off. An open transaction stays open.
    pub fn set_manual(&self, manual: bool) {
        self.lock().manual = manual;
    }

    /// Whether there is a transaction for the caller to commit or roll back, one that failed
    /// included, even as it was being opened.
    pub fn is_open(&self) -> bool {
        self.lock().is_open()
    }

    /// Opens the cursor of `req`, in the transaction when it goes there.
    pub async fn open_cursor(
        &self,
        req: &CursorRequest,
        comment: &str,
    ) -> Result<Box<dyn DocStream>, DbError> {
        if self.is_active() {
            validate_read(req)?;
        }
        let tx = self.read(reads_in_tx(req)).await?;
        let opened = self.backend.open_cursor(req, tx, comment).await;
        if !tx {
            return opened;
        }
        Ok(Box::new(TxStream {
            stream: self.inside(opened)?,
            tx: self.clone(),
        }))
    }

    /// `countDocuments`, in the transaction when it goes there.
    pub async fn count_documents(
        &self,
        ns: &Ns,
        filter: Document,
        skip: Option<u64>,
        limit: Option<u64>,
        comment: &str,
    ) -> Result<u64, DbError> {
        let Ns { db, coll } = ns;
        let tx = self.read(names_in_tx(db, coll)).await?;
        let counted = self
            .backend
            .count_documents(db, coll, filter, skip, limit, tx, comment)
            .await;
        if tx {
            self.inside(counted)
        } else {
            counted
        }
    }

    /// `distinct`, in the transaction when it goes there: a cluster never takes one.
    pub async fn distinct(
        &self,
        ns: &Ns,
        key: &str,
        filter: Document,
        comment: &str,
    ) -> Result<Vec<Bson>, DbError> {
        let Ns { db, coll } = ns;
        let mut in_tx = names_in_tx(db, coll);
        if in_tx && self.is_active() {
            in_tx = self.inside(self.backend.tx_support().await)? != TxSupport::Sharded;
        }
        let tx = self.read(in_tx).await?;
        let values = self.backend.distinct(db, coll, key, filter, tx, comment);
        if tx {
            self.inside(values.await)
        } else {
            values.await
        }
    }

    /// Sends one write of `kind` where it goes, and counts it. The counting is in this future:
    /// an operation cancelled before its first poll was never sent, and one cancelled later
    /// has no end.
    pub async fn write(
        &self,
        op: WriteOp,
        kind: StatementKind,
        comment: &str,
    ) -> Result<WriteReply, WriteError> {
        let tx = self.inside(self.place(&op, comment).await)?;
        let one_document = matches!(op, WriteOp::InsertOne { .. });
        let halfway = op.may_fail_halfway();
        self.writes.start(kind, tx);
        let mut answer = self.backend.write(op, tx, comment).await;
        if kind == StatementKind::Ddl {
            answer = answer.and_then(check_concern);
        }
        if tx {
            // The transaction goes as a whole: nothing of an operation that failed stays.
            answer = self.inside(answer.map_err(|e| e.error)).map_err(Into::into);
            self.lock().completed += u64::from(answer.is_ok());
        }
        match &answer {
            Ok(reply) => self.writes.done(affected(reply), tx),
            Err(e) => count_failure(&self.writes, one_document, halfway, e, tx),
        }
        answer
    }

    /// Commits the open transaction; without one, talks to nobody. One that failed is undone,
    /// and the error says why. When nobody knows whether it was committed, the error is
    /// [`Msg::MongoCommitUnknown`] and it is still open, for [`TxControl::rollback`] to close
    /// what may be left of it on the server.
    pub async fn commit(&self) -> Result<(), DbError> {
        self.leftover_undone().await;
        if !self.is_open() {
            return Ok(());
        }
        let over = self.lock().over.clone();
        let end = match over {
            Some(end) => end,
            None => match self.send_commit().await {
                Ok(()) => return Ok(()),
                Err(End::CommitUnknown) => return Err(commit_unknown()),
                Err(end) => end,
            },
        };
        let undone = self.rollback().await;
        Err(match end {
            End::Failed(why) if undone.is_ok() => because(Msg::MongoTxUndone, &why),
            // It is still open, for a rollback to try again.
            end => end.error(),
        })
    }

    /// Undoes the open transaction; without one, talks to nobody. When it fails the
    /// transaction is still open, over, and this can be called again.
    pub async fn rollback(&self) -> Result<(), DbError> {
        self.leftover_undone().await;
        if !self.is_open() {
            return Ok(());
        }
        // What stands if it fails, or if nobody waits for it.
        self.lock().end(End::Failed(interrupted()));
        self.backend.abort_tx().await?;
        self.lock().close();
        Ok(())
    }

    /// Goes back to autocommit, as new. A transaction left open is undone in the background;
    /// the next operation waits for that.
    pub fn reset(&self) {
        let mut state = self.lock();
        let was = std::mem::take(&mut *state);
        let open = was.is_open();
        state.leftover = was.leftover;
        // Without a runtime the next `begin_tx` undoes it.
        let Some(runtime) = Handle::try_current().ok().filter(|_| open) else {
            return;
        };
        let (undone, leftover) = watch::channel(());
        state.leftover = Some(leftover);
        let backend = self.backend.clone();
        runtime.spawn(async move {
            let _ = backend.abort_tx().await;
            drop(undone);
        });
    }

    /// Waits for the transaction [`TxControl::reset`] left to be undone, if there is one.
    async fn leftover_undone(&self) {
        let leftover = self.lock().leftover.clone();
        if let Some(mut leftover) = leftover {
            // Nothing is ever sent: it ends when the sender is dropped.
            while leftover.changed().await.is_ok() {}
            self.lock().leftover = None;
        }
    }

    /// Whether operations go in a transaction: in manual mode, or while one is open.
    fn is_active(&self) -> bool {
        let state = self.lock();
        state.manual || state.is_open()
    }

    /// The answer to something in the transaction, or to placing something there: an error
    /// ends it.
    fn inside<T>(&self, answer: Result<T, DbError>) -> Result<T, DbError> {
        if let Err(e) = &answer {
            if self.is_active() {
                self.lock().end(End::Failed(e.clone()));
            }
        }
        answer
    }

    /// Whether a read goes in the transaction, which is then open. `in_tx` is whether the
    /// server takes it there.
    async fn read(&self, in_tx: bool) -> Result<bool, DbError> {
        self.leftover_undone().await;
        if !in_tx || !self.is_active() {
            return Ok(false);
        }
        self.inside(self.join().await)?;
        Ok(true)
    }

    /// Whether `op` goes in the transaction, which is then open. Before one that does not, the
    /// transaction is committed.
    async fn place(&self, op: &WriteOp, comment: &str) -> Result<bool, DbError> {
        self.leftover_undone().await;
        if !self.is_active() {
            return Ok(false);
        }
        self.check_not_over()?;
        if let Some(ns) = op.documents_of().filter(|_| op.in_tx()) {
            if self.takes_writes(ns, comment).await? {
                self.join().await?;
                return Ok(true);
            }
        }
        if self.lock().open {
            self.send_commit().await.map_err(|end| end.error())?;
        }
        if op.documents_of().is_none() {
            // It may change the type of a collection.
            self.lock().takes_writes.clear();
        }
        Ok(false)
    }

    /// Opens the transaction if there is none.
    async fn join(&self) -> Result<(), DbError> {
        self.check_not_over()?;
        let open = self.lock().open;
        if !open {
            self.backend.begin_tx().await?;
            self.lock().open = true;
        }
        Ok(())
    }

    fn check_not_over(&self) -> Result<(), DbError> {
        self.lock()
            .over
            .as_ref()
            .map_or(Ok(()), |end| Err(end.error()))
    }

    /// Commits the open transaction and counts what it kept. When it fails the transaction
    /// stays, over: a script that catches the error must not start another one.
    async fn send_commit(&self) -> Result<(), End> {
        let completed = {
            let mut state = self.lock();
            let completed = state.completed;
            // What stands if nobody waits for the answer.
            state.end(End::CommitUnknown);
            completed
        };
        self.writes.committing();
        let answer = self.backend.commit_tx().await;
        let mut state = self.lock();
        match answer {
            Ok(()) => {
                state.close();
                self.writes.committed(completed);
                Ok(())
            }
            Err(CommitError::Unknown) => Err(End::CommitUnknown),
            Err(CommitError::Refused(why)) => {
                self.writes.not_committed();
                let end = End::Failed(why);
                state.over = Some(end.clone());
                Err(end)
            }
        }
    }

    /// Whether a transaction takes writes to `ns`, asked once for each collection.
    async fn takes_writes(&self, ns: &Ns, comment: &str) -> Result<bool, DbError> {
        let known = self.lock().takes_writes.get(ns).copied();
        if let Some(takes) = known {
            return Ok(takes);
        }
        let takes = self.backend.takes_tx_writes(ns, comment).await?;
        self.lock().takes_writes.insert(ns.clone(), takes);
        Ok(takes)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Each change is one step: valid after any panic.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A cursor that reads in the transaction: a batch that fails ends it.
struct TxStream {
    stream: Box<dyn DocStream>,
    tx: TxControl,
}

#[async_trait]
impl DocStream for TxStream {
    async fn next_batch(&mut self, max: usize) -> Result<Vec<Document>, DbError> {
        // The server would only say that there is no transaction, not what ended it.
        self.tx.check_not_over()?;
        let batch = self.stream.next_batch(max).await;
        self.tx.inside(batch)
    }
}

/// The error of a commit that got no definite answer.
fn commit_unknown() -> DbError {
    DbError::Query {
        message: tr(Msg::MongoCommitUnknown).to_owned(),
        position: None,
    }
}

/// The error of an operation in a transaction where an earlier one was dropped halfway, and of
/// its commit.
pub(crate) fn interrupted() -> DbError {
    DbError::Query {
        message: tr(Msg::MongoTxInterrupted).to_owned(),
        position: None,
    }
}

/// `msg`, which says what became of the transaction, with `why`.
fn because(msg: Msg, why: &DbError) -> DbError {
    let error = match why {
        DbError::Query { message, .. } => message.clone(),
        other => other.localized(),
    };
    DbError::Query {
        message: trf(msg, &[("error", &error)]),
        position: None,
    }
}

/// The stages the server refuses in a transaction, sorted. `$out` and `$merge` are writes.
const STAGES_OUTSIDE: &[&str] = &[
    "$changeStream",
    "$collStats",
    "$currentOp",
    "$indexStats",
    "$listCatalog",
    "$listClusterCatalog",
    "$listLocalSessions",
    "$listSampledQueries",
    "$listSearchIndexes",
    "$listSessions",
    "$planCacheStats",
    "$querySettings",
    "$queryStats",
    "$rankFusion",
    "$scoreFusion",
    "$search",
    "$searchMeta",
    "$shardedDataDistribution",
    "$unionWith",
    "$vectorSearch",
];

/// Whether the server takes this read in a transaction: not on its own databases and
/// collections, nor an `aggregate` of a whole database or with one of the stages it refuses
/// there, the pipelines inside `$lookup` and `$facet` included. A view that has one of them is
/// not told apart.
pub fn reads_in_tx(req: &CursorRequest) -> bool {
    match req {
        CursorRequest::Find { db, coll, .. } => names_in_tx(db, coll),
        CursorRequest::Aggregate {
            db, coll, pipeline, ..
        } => {
            coll.as_ref().is_some_and(|coll| names_in_tx(db, coll))
                && pipeline.iter().all(stage_in_tx)
        }
    }
}

/// Whether the server takes operations on `db.coll` in a transaction, by the name.
pub(crate) fn names_in_tx(db: &str, coll: &str) -> bool {
    !is_reserved(db, coll)
}

fn stage_in_tx(stage: &Document) -> bool {
    let pipeline = |b: &Bson| {
        let stages = b.as_array().into_iter().flatten();
        stages.filter_map(Bson::as_document).all(stage_in_tx)
    };
    stage.iter().all(|(name, body)| {
        !STAGES_OUTSIDE.contains(&name.as_str())
            && match (name.as_str(), body) {
                ("$lookup", Bson::Document(lookup)) => lookup.get("pipeline").is_none_or(pipeline),
                ("$facet", Bson::Document(facets)) => facets.values().all(pipeline),
                _ => true,
            }
    })
}

/// The reply to a command the engine wrote, as an error when its write concern failed: the
/// driver leaves that in the reply, and the user would see a plain success.
fn check_concern(reply: WriteReply) -> Result<WriteReply, WriteError> {
    let failed = match &reply {
        WriteReply::Command(reply) => reply.get("writeConcernError"),
        _ => None,
    };
    let Some(failed) = failed else {
        return Ok(reply);
    };
    let text = failed.as_document().and_then(|d| d.get_str("errmsg").ok());
    let text = text.map_or_else(|| failed.to_string(), str::to_string);
    Err(WriteError {
        error: DbError::Query {
            message: trf(Msg::MongoWriteConcernFailed, &[("error", &text)]),
            position: None,
        },
        applied: true,
        refused: false,
        inserted: 0,
    })
}

/// How many documents `reply` says were inserted, modified, upserted or deleted; `None` when
/// it does not count them.
fn affected(reply: &WriteReply) -> Option<u64> {
    match reply {
        WriteReply::InsertedOne(_) => Some(1),
        WriteReply::InsertedMany(ids) => Some(ids.len() as u64),
        WriteReply::Updated {
            modified,
            upserted_id,
            ..
        } => Some(modified + u64::from(upserted_id.is_some())),
        WriteReply::Deleted(n) => Some(*n),
        WriteReply::Found(found) => Some(u64::from(found.is_some())),
        WriteReply::Ran | WriteReply::Dropped(_) | WriteReply::Command(_) => None,
    }
}

/// Counts a failed write in `log`. One known to have changed data counts as done: the
/// document of an `insertOne` (`one_document`), those of an `insertMany`, and for the rest no
/// number, which the server did not say. One the server failed may have changed some documents
/// if it writes to many (`halfway`, [`WriteOp::may_fail_halfway`]); one that was never sent
/// ([`WriteError::refused`]) changed none. One that ends the statement without the server's
/// answer (a lost connection) has no end: it may have been applied.
fn count_failure(log: &WriteLog, one_document: bool, halfway: bool, e: &WriteError, tx: bool) {
    if e.applied {
        let inserted = if one_document { 1 } else { e.inserted };
        log.done((inserted > 0).then_some(inserted), tx);
    } else if matches!(e.error, DbError::Query { .. }) {
        log.failed(e.inserted, halfway && !e.refused, tx);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use bson::doc;

    use super::*;
    use crate::db::testing::{
        fake_docs_backend, fake_mongo_config, register_fake_docs, FakeDocs, FakeDocsServer,
    };
    use crate::db::types::{ExecSummary, SinkMsg, TxMode, TxState, WriteCounts};
    use crate::db::{open_session, ConnectContext, Session};
    use crate::secrets::{MemorySecretStore, Secrets};
    use crate::ssh::{SshEnv, Tunnels};

    fn query(message: &str) -> DbError {
        DbError::Query {
            message: message.into(),
            position: None,
        }
    }

    /// The error of the commit of a transaction that `why` ended.
    fn undone(why: &str) -> DbError {
        query(&trf(Msg::MongoTxUndone, &[("error", &why)]))
    }

    async fn connect(host: &str, read_only: bool) -> Box<dyn Session> {
        let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
        let env = SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
        let ctx = ConnectContext::headless(secrets, Tunnels::new(env));
        let config = fake_mongo_config(host);
        open_session(&config, None, &ctx, Duration::from_secs(10), read_only)
            .await
            .unwrap()
    }

    /// The fake server of `docs` and a session on it in manual mode.
    async fn manual(host: &str, docs: FakeDocs) -> (FakeDocsServer, Box<dyn Session>) {
        let server = register_fake_docs(docs);
        let mut s = connect(host, false).await;
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        (server, s)
    }

    /// The operations `server` got, without the closing of the cursors.
    fn sent(server: &FakeDocsServer) -> Vec<String> {
        let mut ops = server.ops();
        ops.retain(|op| !op.starts_with("close "));
        ops
    }

    /// The message of the error a script ended with.
    fn message(ended: Result<ExecSummary, DbError>) -> String {
        match ended.unwrap_err() {
            DbError::Query { message, .. } => message,
            other => panic!("{other:?}"),
        }
    }

    /// Runs `js`; what it printed (with the lines of the session) and how it ended.
    async fn run(
        s: &mut Box<dyn Session>,
        js: &str,
    ) -> (Vec<String>, Result<ExecSummary, DbError>) {
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let lines = tokio::spawn(async move {
            let mut lines = Vec::new();
            while let Some(m) = rx.recv().await {
                if let SinkMsg::Log(line) = m {
                    lines.push(line);
                }
            }
            lines
        });
        let ended = s.execute(js, tx).await;
        (lines.await.unwrap(), ended)
    }

    /// Runs `js`, cancelled once `server` saw `ops` operations; its error.
    async fn cancelled(
        s: &mut Box<dyn Session>,
        server: &FakeDocsServer,
        ops: usize,
        js: &str,
    ) -> DbError {
        let handle = s.cancel_handle();
        let server = server.clone();
        let cancel = tokio::spawn(async move {
            // Bounded: without the operations the checks fail instead of this waiting.
            for _ in 0..1000 {
                if sent(&server).len() >= ops {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            handle.cancel().await.unwrap();
        });
        let (_, ended) = run(s, js).await;
        cancel.await.unwrap();
        ended.unwrap_err()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_commits_once() {
        let host = "fake://tx-once";
        let docs = FakeDocs::new(host).replica_set();
        let (server, mut s) =
            manual(host, docs.collection("test", "c", vec![doc! {"_id": 1}])).await;
        let (_, ended) = run(
            &mut s,
            "const n = db.c.find().toArray().length; \
             db.c.insertOne({_id: n + 1}); db.c.updateOne({_id: 2}, {$set: {k: 1}})",
        )
        .await;
        ended.unwrap();
        assert_eq!(s.tx_state(), TxState::Open);
        assert_eq!(server.docs("test", "c").len(), 1, "nobody else sees it yet");
        assert_eq!(s.write_counts().kept, 0);
        s.commit().await.unwrap();
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(
            sent(&server),
            [
                "begin",
                "find test.c",
                "insertOne test.c",
                "updateOne test.c",
                "commit"
            ]
        );
        assert_eq!(server.docs("test", "c")[1], doc! {"_id": 2, "k": 1});
        let counts = s.write_counts();
        assert_eq!((counts.started, counts.done), (2, 2));
        assert_eq!((counts.outside, counts.kept), (0, 2));
        assert!(!counts.commit_unknown);
        assert_eq!(server.tx_lookups(), ["hello", "listCollections test.c"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rollback_undoes_everything() {
        let host = "fake://tx-rollback";
        let docs = vec![doc! {"_id": 1}, doc! {"_id": 2}];
        let fake = FakeDocs::new(host).replica_set();
        let (server, mut s) = manual(host, fake.collection("test", "c", docs.clone())).await;
        let js = "db.c.deleteMany({}); db.c.insertOne({_id: 9}); db.c.countDocuments()";
        run(&mut s, js).await.1.unwrap();
        // The next statement is in the same transaction.
        let (lines, _) = run(&mut s, "print(db.c.countDocuments(), db.c.distinct('_id'))").await;
        assert_eq!(lines, ["1 [9]"]);
        s.rollback().await.unwrap();
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(server.docs("test", "c"), docs);
        assert_eq!(s.write_counts().kept, 0);
        let ops = sent(&server);
        assert_eq!(
            (ops[0].as_str(), ops[ops.len() - 1].as_str()),
            ("begin", "abort")
        );
        assert_eq!(ops.iter().filter(|op| *op == "begin").count(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ddl_commits_what_came_before() {
        let host = "fake://tx-ddl";
        let fake = FakeDocs::new(host).replica_set();
        let (server, mut s) = manual(host, fake.collection("test", "old", vec![doc! {}])).await;
        let js = "db.c.insertOne({_id: 1}); db.old.drop(); db.c.insertOne({_id: 2})";
        run(&mut s, js).await.1.unwrap();
        let ops = ["begin", "insertOne test.c", "commit", "drop test.old"];
        assert_eq!(sent(&server)[..4], ops);
        assert_eq!(sent(&server)[4..], ["begin", "insertOne test.c"]);
        let counts = s.write_counts();
        assert_eq!((counts.started, counts.outside, counts.kept), (3, 1, 2));
        s.rollback().await.unwrap();
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
        assert_eq!(s.write_counts().kept, 2);
    }

    #[test]
    fn reads_the_server_refuses_go_outside() {
        let find = |db: &str, coll: &str| CursorRequest::Find {
            db: db.into(),
            coll: coll.into(),
            spec: Default::default(),
        };
        let aggregate = |coll: Option<&str>, pipeline: Vec<Document>| CursorRequest::Aggregate {
            db: "loja".into(),
            coll: coll.map(str::to_owned),
            pipeline,
            batch_size: None,
            max_time_ms: None,
            hint: None,
            options: Document::new(),
        };
        let on_c = |stage: Document| aggregate(Some("c"), vec![doc! {"$match": {}}, stage]);
        for (req, want) in [
            (find("loja", "c"), true),
            (find("admin", "x"), false),
            (find("config", "x"), false),
            (find("local", "x"), false),
            (find("loja", "system.views"), false),
            (aggregate(Some("c"), vec![]), true),
            (aggregate(Some("system.views"), vec![]), false),
            (
                aggregate(None, vec![doc! {"$documents": [{"a": 1}]}]),
                false,
            ),
            (aggregate(Some("c"), vec![doc! {"$collStats": {}}]), false),
            (aggregate(Some("c"), vec![doc! {"$indexStats": {}}]), false),
            (on_c(doc! {"$group": {"_id": 1}}), true),
            // A name in a filter is no stage.
            (on_c(doc! {"$match": {"$text": {"$search": "a"}}}), true),
            (on_c(doc! {"$unionWith": "d"}), false),
            (on_c(doc! {"$lookup": {"from": "d", "as": "d"}}), true),
            (
                on_c(doc! {"$lookup": {"from": "d", "pipeline": [{"$unionWith": "e"}], "as": "d"}}),
                false,
            ),
            (on_c(doc! {"$facet": {"a": [{"$count": "n"}]}}), true),
            (
                on_c(doc! {"$facet": {"a": [{"$lookup": {"pipeline": [{"$search": {}}]}}]}}),
                false,
            ),
        ] {
            assert_eq!(reads_in_tx(&req), want, "{req:?}");
        }
        assert!(STAGES_OUTSIDE.is_sorted());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_read_from_outside_commits_nothing() {
        let host = "fake://tx-read-outside";
        let (server, mut s) = manual(host, FakeDocs::new(host).replica_set()).await;
        let js = "db.c.insertOne({_id: 1}); db.getSiblingDB('admin').x.find().toArray(); \
                  db.c.estimatedDocumentCount(); db.c.insertOne({_id: 2})";
        run(&mut s, js).await.1.unwrap();
        let ops = sent(&server);
        assert_eq!(ops[..3], ["begin", "insertOne test.c", "find admin.x"]);
        assert_eq!(ops.last().unwrap(), "insertOne test.c");
        assert!(!ops.contains(&"commit".to_string()));
        s.commit().await.unwrap();
        assert_eq!(server.docs("test", "c").len(), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn distinct_goes_outside_on_a_cluster() {
        for (host, cluster) in [
            ("fake://tx-distinct-rs", false),
            ("fake://tx-distinct-sh", true),
        ] {
            let fake = FakeDocs::new(host).collection("test", "c", vec![doc! {"k": 1}]);
            let fake = if cluster {
                fake.sharded()
            } else {
                fake.replica_set()
            };
            let (server, mut s) = manual(host, fake).await;
            let js = "db.c.insertOne({k: 2}); print(db.c.distinct('k').length)";
            let (lines, ended) = run(&mut s, js).await;
            ended.unwrap();
            // From outside, it does not see what the transaction wrote.
            assert_eq!(lines, [if cluster { "1" } else { "2" }]);
            s.commit().await.unwrap();
            assert_eq!(server.docs("test", "c").len(), 2);
            let hellos = server.tx_lookups();
            assert_eq!(hellos.iter().filter(|l| *l == "hello").count(), 1);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_capped_collection_is_written_outside() {
        let host = "fake://tx-capped";
        let fake = FakeDocs::new(host).replica_set().capped("test", "log");
        let (server, mut s) = manual(host, fake).await;
        let js = "db.c.insertOne({_id: 1}); db.log.insertOne({_id: 1}); \
                  db.log.insertOne({_id: 2}); db.c.insertOne({_id: 2})";
        run(&mut s, js).await.1.unwrap();
        assert_eq!(
            sent(&server),
            [
                "begin",
                "insertOne test.c",
                "commit",
                "insertOne test.log",
                "insertOne test.log",
                "begin",
                "insertOne test.c"
            ]
        );
        assert_eq!(
            server.tx_lookups(),
            [
                "hello",
                "listCollections test.c",
                "listCollections test.log"
            ]
        );
        let counts = s.write_counts();
        assert_eq!((counts.outside, counts.kept), (2, 3));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cursor_ends_with_its_transaction() {
        let host = "fake://tx-cursor";
        let docs = (0..1000).map(|i| doc! {"_id": i}).collect();
        let fake = FakeDocs::new(host).replica_set();
        let (server, mut s) = manual(host, fake.collection("test", "c", docs)).await;
        let js = "let n = 0; const c = db.c.find().batchSize(10); c.next(); db.d.drop(); \
                  while (c.hasNext()) { c.next(); n++ } n";
        let (_, ended) = run(&mut s, js).await;
        assert!(message(ended).contains(tr(Msg::MongoCursorTxEnded)));
        s.rollback().await.unwrap();
        // Nor does it read in the next transaction, which it was to be in: it ends that one.
        let js = "const d = db.c.find().batchSize(10); d.next(); db.d.drop(); \
                  db.c.insertOne({}); while (d.hasNext()) d.next()";
        let (_, ended) = run(&mut s, js).await;
        assert!(message(ended).contains(tr(Msg::MongoCursorTxEnded)));
        assert_eq!(sent(&server).last().unwrap(), "insertOne test.c");
        s.commit().await.unwrap_err();
        assert_eq!(server.docs("test", "c").len(), 1000);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_implicit_commit_keeps_nothing() {
        let host = "fake://tx-commit-fails";
        let fake = FakeDocs::new(host)
            .replica_set()
            .collection("test", "old", vec![doc! {"_id": 1}])
            .fail_commit(1, query("WriteConflict"));
        let (server, mut s) = manual(host, fake).await;
        // Caught or not, nothing else is written.
        let js = "db.c.insertOne({_id: 1}); \
                  for (const f of [() => db.old.drop(), () => db.c.insertOne({_id: 2})]) \
                    { try { f() } catch (e) { print(e.message) } }";
        let (lines, ended) = run(&mut s, js).await;
        ended.unwrap();
        let failed = trf(Msg::MongoTxFailed, &[("error", &"WriteConflict")]);
        assert_eq!(lines, [failed.clone(), failed]);
        assert_eq!(s.commit().await, Err(undone("WriteConflict")));
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(server.docs("test", "old").len(), 1);
        assert!(server.docs("test", "c").is_empty());
        assert_eq!(sent(&server), ["begin", "insertOne test.c", "commit"]);
        let counts = s.write_counts();
        assert_eq!((counts.outside, counts.kept), (0, 0));
        assert!(!counts.commit_unknown);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unanswered_implicit_commit_is_unknown() {
        let host = "fake://tx-commit-held";
        let fake = FakeDocs::new(host).replica_set().hold_commit(1);
        let (server, mut s) = manual(host, fake).await;
        let js = "db.c.insertOne({_id: 1}); db.old.drop()";
        assert_eq!(cancelled(&mut s, &server, 3, js).await, DbError::Cancelled);
        let counts = s.write_counts();
        assert!(counts.commit_unknown);
        assert_eq!((counts.started, counts.outside, counts.kept), (1, 0, 0));
        // It still is one after the rollback, which closes what the server may have left.
        s.rollback().await.unwrap();
        assert!(s.write_counts().commit_unknown);
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(
            sent(&server),
            ["begin", "insertOne test.c", "commit", "abort"]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_commit_without_an_answer_says_so() {
        let host = "fake://tx-unknown";
        let fake = FakeDocs::new(host).replica_set().lose_commit(1);
        let (server, mut s) = manual(host, fake).await;
        run(&mut s, "db.c.insertOne({_id: 1})").await.1.unwrap();
        assert_eq!(s.commit().await, Err(commit_unknown()));
        assert!(s.write_counts().commit_unknown);
        assert_eq!(s.tx_state(), TxState::Open);
        // Another one is not sent.
        assert_eq!(s.commit().await, Err(commit_unknown()));
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(sent(&server)[2..], ["commit", "abort"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_commit_dropped_midway_is_unknown() {
        let host = "fake://tx-commit-dropped";
        let fake = FakeDocs::new(host).replica_set().hold_commit(1);
        let (server, mut s) = manual(host, fake).await;
        run(&mut s, "db.c.insertOne({_id: 1})").await.1.unwrap();
        let late = tokio::time::timeout(Duration::from_millis(50), s.commit()).await;
        assert!(late.is_err(), "{late:?}");
        assert_eq!(s.tx_state(), TxState::Open);
        assert!(s.write_counts().commit_unknown);
        s.rollback().await.unwrap();
        assert_eq!(s.tx_state(), TxState::Idle);
        let counts = s.write_counts();
        assert_eq!((counts.commit_unknown, counts.kept), (true, 0));
        assert_eq!(sent(&server)[2..], ["commit", "abort"]);
        // The session is as good as before, and the counts still say so.
        run(&mut s, "db.c.insertOne({_id: 2})").await.1.unwrap();
        s.commit().await.unwrap();
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 2}]);
        let counts = s.write_counts();
        assert_eq!((counts.commit_unknown, counts.kept), (true, 1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_commit_keeps_nothing() {
        let host = "fake://tx-refused";
        let fake = FakeDocs::new(host).replica_set();
        let (server, mut s) = manual(host, fake.fail_commit(1, query("no"))).await;
        run(&mut s, "db.c.insertOne({_id: 1})").await.1.unwrap();
        assert_eq!(s.commit().await, Err(undone("no")));
        assert_eq!(s.tx_state(), TxState::Idle);
        let counts = s.write_counts();
        assert_eq!((counts.kept, counts.commit_unknown), (0, false));
        // The next script starts another.
        run(&mut s, "db.c.insertOne({_id: 2})").await.1.unwrap();
        s.commit().await.unwrap();
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 2}]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ddl_after_an_insert_keeps_both() {
        let host = "fake://tx-kept";
        let (server, mut s) = manual(host, FakeDocs::new(host).replica_set()).await;
        let js = "db.c.insertOne({_id: 1}); db.old.drop(); \
                  db.c.insertOne({_id: 2}); throw new Error('x')";
        let (lines, ended) = run(&mut s, js).await;
        assert!(ended.is_err());
        s.rollback().await.unwrap();
        assert_eq!(s.write_counts().kept, 2);
        // The insert the rollback undoes is not among them.
        assert_eq!(
            *lines.last().unwrap(),
            trf(Msg::MongoWritesKept, &[("n", &2)])
        );
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
        // With nothing kept, no line says so.
        let (lines, ended) = run(&mut s, "db.c.insertOne({_id: 3}); throw new Error('x')").await;
        assert!(ended.is_err());
        let kept = [1, 0].map(|n| trf(Msg::MongoWritesKept, &[("n", &n)]));
        assert!(!lines.iter().any(|l| kept.contains(l)), "{lines:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_standalone_has_no_manual_mode() {
        let host = "fake://tx-standalone";
        let server = register_fake_docs(FakeDocs::new(host));
        let mut s = connect(host, false).await;
        let message = "transactions on a standalone MongoDB server";
        assert_eq!(
            s.set_tx_mode(TxMode::Manual).await,
            Err(DbError::Unsupported(message))
        );
        // The session goes on without.
        run(&mut s, "db.c.insertOne({_id: 1})").await.1.unwrap();
        assert_eq!(sent(&server), ["insertOne test.c"]);
        let counts = s.write_counts();
        assert_eq!((counts.outside, counts.kept), (1, 1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn read_only_has_no_manual_mode() {
        let host = "fake://tx-read-only";
        let server = register_fake_docs(FakeDocs::new(host).replica_set());
        let mut s = connect(host, true).await;
        assert_eq!(
            s.set_tx_mode(TxMode::Manual).await,
            Err(DbError::Unsupported(crate::db::net::READ_ONLY_MANUAL))
        );
        assert!(s.set_tx_mode(TxMode::Auto).await.is_ok());
        run(&mut s, "db.c.find()").await.1.unwrap();
        assert_eq!(sent(&server), ["find test.c"]);
        assert!(server.tx_lookups().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn autocommit_asks_the_server_nothing_more() {
        let host = "fake://tx-auto";
        let server = register_fake_docs(FakeDocs::new(host).replica_set());
        let mut s = connect(host, false).await;
        let js = "db.c.insertOne({_id: 1}); db.c.distinct('_id'); db.c.countDocuments(); \
                  db.c.find().toArray(); db.c.drop()";
        run(&mut s, js).await.1.unwrap();
        s.commit().await.unwrap();
        let ops =
            ["insertOne", "distinct", "count", "find", "drop"].map(|op| format!("{op} test.c"));
        assert_eq!(sent(&server), ops);
        assert!(server.tx_lookups().is_empty());
        let counts = s.write_counts();
        assert_eq!((counts.outside, counts.kept), (2, 2));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_leaves_the_transaction_to_the_caller() {
        let host = "fake://tx-cancel";
        let fake = FakeDocs::new(host).replica_set().hold_write("test", "c", 2);
        let (server, mut s) = manual(host, fake).await;
        let js = "db.c.insertOne({_id: 1}); db.c.insertOne({_id: 2})";
        // Nothing stays, so it is a plain cancel.
        assert_eq!(cancelled(&mut s, &server, 3, js).await, DbError::Cancelled);
        assert_eq!(s.tx_state(), TxState::Open);
        assert_eq!(sent(&server).len(), 3, "nothing ended it");
        s.rollback().await.unwrap();
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(sent(&server).last().unwrap(), "abort");
        assert!(server.docs("test", "c").is_empty());
        // The session is as good as before.
        run(&mut s, "db.c.insertOne({_id: 3})").await.1.unwrap();
        s.commit().await.unwrap();
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 3}]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_commit_after_a_cancel_fails() {
        let host = "fake://tx-cancel-commit";
        let fake = FakeDocs::new(host).replica_set().hold_write("test", "c", 2);
        let (server, mut s) = manual(host, fake).await;
        let js = "db.c.insertOne({_id: 1}); db.c.insertOne({_id: 2})";
        cancelled(&mut s, &server, 3, js).await;
        let interrupted = undone(tr(Msg::MongoTxInterrupted));
        assert_eq!(s.commit().await, Err(interrupted));
        assert!(!s.write_counts().commit_unknown);
        assert_eq!(sent(&server).last().unwrap(), "abort");
        assert!(server.docs("test", "c").is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_caught_failure_does_not_save_the_transaction() {
        let host = "fake://tx-caught";
        let fake = FakeDocs::new(host).replica_set();
        let fake = fake.collection("test", "c", vec![doc! {"_id": 1}]);
        let (server, mut s) = manual(host, fake).await;
        let js = "db.d.insertOne({_id: 1}); \
                  try { db.c.insertMany([{_id: 5}, {_id: 1}]) } catch (e) { print(e.message) } \
                  try { db.d.drop() } catch (e) { print(e.message) } \
                  db.d.insertOne({_id: 2})";
        let (lines, ended) = run(&mut s, js).await;
        assert!(lines[0].contains("E11000"), "{lines:?}");
        // The server's error alone: the `5` it inserted does not stay.
        let failed = trf(Msg::MongoTxFailed, &[("error", &lines[0])]);
        assert_eq!(lines[1..], [&*failed]);
        assert!(message(ended).contains(&failed));
        assert_eq!(s.commit().await, Err(undone(&lines[0])));
        assert_eq!(sent(&server).last().unwrap(), "abort");
        assert!(server.docs("test", "d").is_empty());
        assert_eq!(server.docs("test", "c").len(), 1);
        assert_eq!(s.write_counts().kept, 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_caught_failed_read_does_not_save_it_either() {
        let host = "fake://tx-caught-read";
        let fake =
            FakeDocs::new(host)
                .replica_set()
                .fail_aggregate("test", "v", query("broken view"));
        let (server, mut s) = manual(host, fake).await;
        let js = "db.c.insertOne({_id: 1}); \
                  try { db.v.aggregate([]).toArray() } catch (e) { print(e.message) }";
        let (lines, ended) = run(&mut s, js).await;
        ended.unwrap();
        assert_eq!(lines[0], "broken view");
        assert!(s.commit().await.is_err());
        assert!(server.docs("test", "c").is_empty());
    }

    /// Runs `js` in manual mode on `docs` and commits, which must fail with `why` and keep
    /// nothing in `test.c`; the lines printed.
    async fn commit_refused(host: &str, docs: FakeDocs, js: &str, why: &str) -> Vec<String> {
        let (server, mut s) = manual(host, docs.replica_set()).await;
        let (lines, ended) = run(&mut s, js).await;
        ended.unwrap();
        assert_eq!(s.tx_state(), TxState::Open, "{js}");
        assert_eq!(s.commit().await, Err(undone(why)), "{js}");
        assert_eq!(s.tx_state(), TxState::Idle, "{js}");
        assert!(server.docs("test", "c").is_empty(), "{js}");
        assert!(!sent(&server).contains(&"commit".to_string()), "{js}");
        assert_eq!(s.write_counts().kept, 0, "{js}");
        // The caller ended it: the next one is as good as new.
        run(&mut s, "db.fine.insertOne({_id: 1})").await.1.unwrap();
        s.commit().await.unwrap();
        assert_eq!(server.docs("test", "fine").len(), 1, "{js}");
        lines
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_read_refused_before_the_transaction_ends_it_too() {
        // The server goes on with the transaction: only this side can refuse the commit.
        let why = "Unrecognized pipeline stage name: '$nope'";
        let fake = |host: &str| FakeDocs::new(host).reject_aggregate("test", "v", query(why));
        let read = "try { db.v.aggregate([]).toArray() } catch (e) { print(e.message) }";
        let host = "fake://tx-rejected";
        let js = format!("db.c.insertOne({{_id: 1}}); {read}");
        assert_eq!(commit_refused(host, fake(host), &js, why).await, [why]);
        // The first operation, with a write after it.
        let host = "fake://tx-rejected-first";
        let js = format!(
            "{read}; try {{ db.c.insertOne({{_id: 1}}) }} catch (e) {{ print(e.message) }}"
        );
        let failed = trf(Msg::MongoTxFailed, &[("error", &why)]);
        assert_eq!(
            commit_refused(host, fake(host), &js, why).await,
            [why, &failed]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_read_that_fails_ends_it() {
        let host = "fake://tx-reads-fail";
        let why = "fake: unsupported filter";
        for read in [
            "countDocuments({$bad: 1})",
            "distinct('k', {$bad: 1})",
            "findOne({$bad: 1})",
        ] {
            let (server, mut s) = manual(host, FakeDocs::new(host).replica_set()).await;
            let js = format!(
                "db.c.insertOne({{_id: 1}}); try {{ db.c.{read} }} catch (e) {{ print(e.message) }}"
            );
            let (lines, ended) = run(&mut s, &js).await;
            ended.unwrap();
            assert_eq!(lines, [why], "{read}");
            assert_eq!(s.commit().await, Err(undone(why)), "{read}");
            assert!(!sent(&server).contains(&"commit".to_string()), "{read}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_batch_ends_it() {
        let host = "fake://tx-batch";
        let docs = (0..1000).map(|i| doc! {"_id": i}).collect();
        let fake = FakeDocs::new(host).collection("test", "many", docs);
        let js = "db.c.insertOne({_id: 1}); const q = db.many.find().batchSize(10); let n = 0; \
                  try { while (q.hasNext()) { q.next(); n++ } } catch (e) { print(n > 0, e.message) }";
        let fake = fake.fail_batch("test", "many", 30, query("CursorNotFound"));
        let lines = commit_refused(host, fake, js, "CursorNotFound").await;
        assert_eq!(lines, ["true CursorNotFound"]);
    }

    /// A cursor opened before something else ended the transaction says what ended it, and
    /// asks the server nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_open_cursor_says_what_ended_the_transaction() {
        let host = "fake://tx-cursor-after";
        let docs = (0..1000).map(|i| doc! {"_id": i}).collect();
        let fake = FakeDocs::new(host)
            .collection("test", "many", docs)
            .fail_write("test", "d", 1, query("too big"));
        let js = "const q = db.many.find().batchSize(10); q.next(); db.c.insertOne({_id: 1}); \
                  try { db.d.insertOne({}) } catch (e) { print(e.message) } \
                  let n = 0; try { while (q.hasNext()) { q.next(); n++ } } \
                  catch (e) { print(n < 1000, e.message) }";
        let lines = commit_refused(host, fake, js, "too big").await;
        let failed = trf(Msg::MongoTxFailed, &[("error", &"too big")]);
        assert_eq!(lines, ["too big".to_owned(), format!("true {failed}")]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_lookup_ends_it() {
        let fake = |host: &str| FakeDocs::new(host).fail_tx_lookup("test", "bad", query("no name"));
        let bad = "try { db.bad.insertOne({}) } catch (e) { print(e.message) }";
        let host = "fake://tx-lookup";
        let js = format!("db.c.insertOne({{_id: 1}}); {bad}");
        assert_eq!(
            commit_refused(host, fake(host), &js, "no name").await,
            ["no name"]
        );
        // Before there is a transaction.
        let host = "fake://tx-lookup-first";
        let js = format!(
            "{bad}; for (const f of [() => db.c.insertOne({{_id: 1}}), () => db.c.drop(), \
             () => db.c.find().toArray()]) try {{ f() }} catch (e) {{ print(e.message) }}"
        );
        let failed = trf(Msg::MongoTxFailed, &[("error", &"no name")]);
        let lines = commit_refused(host, fake(host), &js, "no name").await;
        assert_eq!(lines, ["no name", &failed, &failed, &failed]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_opening_ends_it() {
        let first = ["db.c.insertOne({_id: 1})", "db.c.find().toArray()"];
        for (host, first) in ["fake://tx-begin-w", "fake://tx-begin-r"]
            .into_iter()
            .zip(first)
        {
            let fake = FakeDocs::new(host).fail_begin(query("no session"));
            let js = format!(
                "try {{ {first} }} catch (e) {{ print(e.message) }} \
                 try {{ db.c.insertOne({{_id: 2}}) }} catch (e) {{}}"
            );
            assert_eq!(
                commit_refused(host, fake, &js, "no session").await,
                ["no session"]
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_caught_failure_outside_ends_nothing() {
        let host = "fake://tx-outside-fails";
        let fake = FakeDocs::new(host)
            .replica_set()
            .capped("test", "log")
            .fail_list_indexes("test", "c", query("not authorized"))
            .fail_write("test", "old", 1, query("index not found"))
            .fail_write("test", "log", 1, query("too big"));
        let (server, mut s) = manual(host, fake).await;
        let js = "db.c.insertOne({_id: 1}); \
                  for (const f of [() => db.c.getIndexes(), () => db.old.dropIndex('x'), \
                                   () => db.log.insertOne({}), () => db.c.updateOne({}, {}), \
                                   () => db.c.find().hint(3).toArray(), \
                                   () => db.c.aggregate([], {hint: 3}).toArray()]) \
                    { db.c.insertOne({}); try { f() } catch (e) { print('caught') } } \
                  db.c.insertOne({_id: 2})";
        let (lines, ended) = run(&mut s, js).await;
        ended.unwrap();
        assert_eq!(lines[..6], ["caught"; 6]);
        s.commit().await.unwrap();
        assert_eq!(server.docs("test", "c").len(), 8);
        // In a transaction of its own, the first thing that fails.
        run(
            &mut s,
            "try { db.c.getIndexes() } catch (e) {} db.c.insertOne({_id: 3})",
        )
        .await
        .1
        .unwrap();
        s.commit().await.unwrap();
        assert_eq!(server.docs("test", "c").len(), 9);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_rollback_can_be_repeated() {
        let host = "fake://tx-abort-fails";
        let lost = DbError::ConnectionLost("gone".into());
        let fake = || FakeDocs::new(host).replica_set().fail_abort(lost.clone());
        let (server, mut s) = manual(host, fake()).await;
        run(&mut s, "db.c.insertOne({_id: 1})").await.1.unwrap();
        assert_eq!(s.rollback().await, Err(lost.clone()));
        assert_eq!(s.tx_state(), TxState::Open);
        // Nothing else goes in it.
        assert!(run(&mut s, "db.c.insertOne({_id: 2})").await.1.is_err());
        s.rollback().await.unwrap();
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(sent(&server), ["begin", "insertOne test.c", "abort"]);

        // A commit that could not undo it does not say it did.
        let (server, mut s) = manual(host, fake()).await;
        let js = "db.c.insertOne({_id: 1}); try { db.c.insertOne({_id: 1}) } catch (e) { print(e.message) }";
        let (lines, _) = run(&mut s, js).await;
        let failed = trf(Msg::MongoTxFailed, &[("error", &lines[0])]);
        assert_eq!(s.commit().await, Err(query(&failed)));
        assert_eq!(s.tx_state(), TxState::Open);
        assert_eq!(s.commit().await, Err(undone(&lines[0])));
        assert_eq!(s.tx_state(), TxState::Idle);
        assert!(server.docs("test", "c").is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bulk_write_stops_at_its_first_failure() {
        let host = "fake://tx-bulk";
        let fake = FakeDocs::new(host).replica_set();
        let fake = fake.collection("test", "c", vec![doc! {"_id": 1}]);
        let (server, mut s) = manual(host, fake).await;
        let js = "db.c.bulkWrite([{insertOne: {document: {_id: 1}}}, \
                  {deleteOne: {filter: {_id: 1}}}], {ordered: false})";
        let (_, ended) = run(&mut s, js).await;
        let message = message(ended);
        assert!(message.starts_with("Error: E11000"), "{message}");
        assert_eq!(sent(&server).len(), 2, "begin and the insert");
        s.rollback().await.unwrap();
        assert_eq!(server.docs("test", "c").len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn commit_without_operations_talks_to_nobody() {
        let host = "fake://tx-empty";
        let (server, mut s) = manual(host, FakeDocs::new(host).replica_set()).await;
        run(&mut s, "1 + 1").await.1.unwrap();
        s.commit().await.unwrap();
        s.rollback().await.unwrap();
        assert_eq!(s.tx_state(), TxState::Idle);
        assert!(sent(&server).is_empty());
        assert_eq!(server.tx_lookups(), ["hello"]);
        assert_eq!(s.write_counts(), WriteCounts::default());
        // DDL first has nothing to commit.
        run(&mut s, "db.c.drop()").await.1.unwrap();
        assert_eq!(sent(&server), ["drop test.c"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_cursor_a_script_ends_with_is_in_its_transaction() {
        let host = "fake://tx-final";
        let (server, mut s) = manual(host, FakeDocs::new(host).replica_set()).await;
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        s.execute("db.c.insertOne({_id: 1}); db.c.find()", tx)
            .await
            .unwrap();
        let mut rows = 0;
        while let Some(m) = rx.recv().await {
            if let SinkMsg::Rows(batch) = m {
                rows += batch.len();
            }
        }
        assert_eq!(rows, 1);
        assert!(server.docs("test", "c").is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reset_context_drops_a_forgotten_transaction() {
        let host = "fake://tx-reset";
        let (server, mut s) = manual(host, FakeDocs::new(host).replica_set()).await;
        run(&mut s, "db.c.insertOne({_id: 1})").await.1.unwrap();
        s.reset_context();
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(s.write_counts(), WriteCounts::default());
        // Back in autocommit, once the old one is undone.
        run(&mut s, "db.c.insertOne({_id: 2})").await.1.unwrap();
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 2}]);
        let ops = ["begin", "insertOne test.c", "abort", "insertOne test.c"];
        assert_eq!(sent(&server), ops);
        // The type of a collection is asked again.
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        run(&mut s, "db.c.insertOne({_id: 3})").await.1.unwrap();
        let lookups = server.tx_lookups();
        assert_eq!(lookups.iter().filter(|l| *l != "hello").count(), 2);
    }

    #[test]
    fn a_failure_counts_what_it_changed() {
        let lost = DbError::ConnectionLost("gone".into());
        // error, applied, inserted, insertOne -> affected, done, ended, may be partial
        for (error, applied, inserted, one, want) in [
            (query("no"), false, 0, true, (None, 0, 1, false)),
            // One that writes to many documents.
            (query("dup"), false, 0, false, (None, 0, 1, true)),
            // Only the write concern failed.
            (query("late"), true, 0, true, (Some(1), 1, 1, false)),
            (query("late"), true, 0, false, (None, 1, 1, false)),
            // An `insertMany` that stopped halfway.
            (query("dup"), true, 2, false, (Some(2), 1, 1, false)),
            // No answer.
            (lost, false, 0, false, (None, 0, 0, false)),
        ] {
            let log = WriteLog::default();
            log.start(StatementKind::Insert, false);
            let given = WriteError {
                error,
                applied,
                refused: false,
                inserted,
            };
            count_failure(&log, one, !one, &given, false);
            let counts = log.take();
            let got = (
                counts.affected,
                counts.done,
                counts.ended,
                counts.may_be_partial,
            );
            assert_eq!(got, want, "{given:?}");
            assert_eq!(counts.kept, counts.done);
        }
        // The driver did not send it: an `updateMany` changed no document.
        let log = WriteLog::default();
        log.start(StatementKind::Update, false);
        let refused = WriteError {
            refused: true,
            ..query("no").into()
        };
        count_failure(&log, false, true, &refused, false);
        let counts = log.take();
        assert_eq!((counts.ended, counts.may_be_partial), (1, false));
    }

    #[tokio::test]
    async fn the_backend_has_one_transaction_at_a_time() {
        let host = "fake://tx-backend";
        let server = register_fake_docs(FakeDocs::new(host).replica_set());
        let b = fake_docs_backend(host).unwrap();
        let insert = |id: i32| WriteOp::InsertOne {
            ns: Ns {
                db: "loja".into(),
                coll: "c".into(),
            },
            doc: doc! {"_id": id},
            options: Document::new(),
        };
        // Without one, committing and undoing are nothing, and an operation in it an error.
        assert!(b.commit_tx().await.is_ok() && b.abort_tx().await.is_ok());
        assert!(b.write(insert(1), true, "c").await.is_err());
        assert!(sent(&server).is_empty());
        b.begin_tx().await.unwrap();
        b.write(insert(1), true, "c").await.unwrap();
        // Opening another undoes it.
        b.begin_tx().await.unwrap();
        b.write(insert(2), true, "c").await.unwrap();
        b.write(insert(2), true, "c").await.unwrap_err();
        let aborted = query("Transaction was aborted");
        assert_eq!(
            b.write(insert(3), true, "c").await.unwrap_err().error,
            aborted
        );
        assert_eq!(b.commit_tx().await, Err(CommitError::Refused(aborted)));
        assert!(b.commit_tx().await.is_ok(), "there is none left");
        assert!(server.docs("loja", "c").is_empty());
    }
}
