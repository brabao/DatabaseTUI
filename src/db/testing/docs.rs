//! The fake document server (the "document mode" of the parent module).

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use bson::oid::ObjectId;
use bson::{doc, Bson, Document};
use tokio::task::AbortHandle;

use super::lock;
use crate::config::connections::{
    ConnectionConfig, ConnectionParams, PasswordMode, TlsMode, TxDefault,
};
use crate::db::mongo::backend::{
    CommitError, CursorRequest, DatabaseEntry, DocStream, FindSpec, MongoBackend, TxSupport,
    TxWrites, Verbosity, DEFAULT_TX_LIFETIME,
};
use crate::db::mongo::tx::{interrupted, names_in_tx, reads_in_tx};
use crate::db::mongo::writes::{
    options_of, Change, Ns, UpdateSpec, WriteError, WriteOp, WriteReply,
};
use crate::db::types::DriverKind;
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};

// ---------------------------------------------------------------------------
// Fake document server (the "document mode")
// ---------------------------------------------------------------------------

/// One collection (or view) of a [`FakeDocs`] server.
#[derive(Clone)]
struct DocColl {
    db: String,
    name: String,
    docs: Vec<Document>,
    view: bool,
    /// A view made by a command, whose pipeline the fake cannot answer: reading it fails.
    unreadable: bool,
    /// What `listCollections` reports as its options.
    options: Document,
}

impl DocColl {
    fn new(db: &str, name: &str, docs: Vec<Document>) -> DocColl {
        DocColl {
            db: db.to_owned(),
            name: name.to_owned(),
            docs,
            view: false,
            unreadable: false,
            options: Document::new(),
        }
    }

    /// The most bytes it holds, when it is capped.
    fn cap(&self) -> Option<f64> {
        self.options.get("size").and_then(as_f64)
    }
}

/// What a fake document server holds: all that a write changes, in one value.
#[derive(Clone, Default)]
struct DocsData {
    colls: Vec<DocColl>,
    /// What `list_indexes` answers per `(database, collection)`; `_id_` alone elsewhere.
    indexes: Vec<(String, String, Vec<Document>)>,
    /// Goes up with every write outside a transaction and every commit.
    revision: u64,
}

/// What goes wrong with the nth write on a collection.
#[derive(Clone)]
struct WriteFault {
    db: String,
    coll: String,
    nth: usize,
    fault: Fault,
}

#[derive(Clone)]
enum Fault {
    /// It fails with this error, changing nothing.
    Fail(WriteError),
    /// It stays pending forever, changing nothing.
    Hold,
    /// It runs, and then its write concern fails.
    WriteConcern,
}

/// What goes wrong with the nth commit.
#[derive(Clone)]
enum CommitFault {
    /// It fails with this error, keeping nothing.
    Fail(DbError),
    /// It gets no definite answer, keeping nothing.
    Lose,
    /// It stays pending forever, keeping nothing.
    Hold,
}

/// A fake document server (see the module docs). Build it, then
/// [`register_fake_docs`] it.
///
/// # Writes
///
/// Every [`WriteOp`] is recorded in the operations when it starts, and changes all of what it
/// says or nothing (an `insertMany` apart). Anything not listed here is an error that says
/// `fake: unsupported ...`.
///
/// - `insertOne` and `insertMany` (`ordered`): a document without an `_id` gets an `ObjectId`,
///   and a repeated `_id` is the server's `E11000`.
/// - `updateOne`, `updateMany` and `findOneAndUpdate`: `$set`, `$inc` and `$unset` on plain
///   first-level keys; `upsert`.
/// - `replaceOne` and `findOneAndReplace`: `upsert`.
/// - `deleteOne`, `deleteMany`, `findOneAndDelete` and `drop`.
/// - `findOneAnd*`: a one-key `sort` over numbers or strings, `projection`, `returnDocument`
///   and `returnNewDocument`.
/// - `aggregate` ending in `$out`, after the stages reads take; no `$merge`.
/// - Commands: `create` (also a view, which the fake cannot read: every read of it is
///   `fake: unsupported view read`, unlike a view declared with [`FakeDocs::view`], which is
///   empty; and with `capped` and `size`, which `listCollections` reports: a write that would
///   make the server delete the oldest documents is unsupported), `createIndexes`,
///   `dropIndexes`, `renameCollection` (on `admin`, `dropTarget`), `dropDatabase`, and any
///   `fakeAdmin...`, which does nothing; each answers `{ok: 1.0}`, with a `writeConcernError`
///   when its write concern fails ([`FakeDocs::fail_write_concern`]).
///
/// Filters are the ones reads take. An `explain` runs nothing, and leaves the command the driver
/// backend would send ([`FakeDocs::explained`]). The options `hint`, `maxTimeMS`, `writeConcern`,
/// `bypassDocumentValidation`, `allowDiskUse`, `batchSize`, `comment`, `readConcern`,
/// `noCursorTimeout` and `allowPartialResults` change nothing here; `arrayFilters`, `collation`
/// and `let` are unsupported. A unique index other than `_id_` is
/// not enforced: documents cannot be written to its collection, nor can it be created over
/// documents.
///
/// # Transactions
///
/// A server is standalone, with none, unless it is a [`FakeDocs::replica_set`] or
/// [`FakeDocs::sharded`]. Each backend has its own: it works on a copy of the data, which the
/// commit puts in place. What a real server refuses in one fails here too: `$out`, `drop` and
/// the commands, the reads of `reads_in_tx`, `distinct` on a cluster, writes to a capped
/// collection and the option `writeConcern`. An operation that fails in it aborts it, and the next
/// one and the commit fail with `Transaction was aborted`; but not one refused before the server
/// looks at the transaction ([`FakeDocs::reject_aggregate`]) nor a failed batch
/// ([`FakeDocs::fail_batch`]): the others still run, and the commit keeps them. One dropped halfway leaves it as
/// [`MongoBackend`] says. A commit after somebody else wrote is unsupported.
///
/// No transaction ends for its age, whatever [`FakeDocs::tx_lifetime`] says, but when
/// [`FakeDocsServer::expire_tx`] does it.
///
/// A check goes on when nobody waits for it, as the driver backend's does: what comes next in
/// the transaction waits for its end, and only an abort stops it. While one runs another is not
/// sent. Killing its operation, or [`FakeDocsServer::expire_tx`], ends it with the transaction.
#[derive(Clone)]
pub struct FakeDocs {
    host: String,
    version: String,
    /// The data the server starts with.
    data: DocsData,
    write_faults: Vec<WriteFault>,
    command_replies: Vec<(String, Document)>,
    tx_support: TxSupport,
    commit_faults: Vec<(usize, CommitFault)>,
    begin_failure: Option<DbError>,
    abort_failure: Option<DbError>,
    lookup_failures: Vec<(String, String, DbError)>,
    held_lookups: Vec<(String, String)>,
    rejections: Vec<(String, String, DbError)>,
    batch_faults: Vec<(String, usize, DbError)>,
    held_batches: Vec<(String, usize)>,
    hold_reads: bool,
    deny_list_databases: bool,
    /// What `kill_ops` fails with, if anything.
    kill_ops_error: Option<DbError>,
    /// The operation `kill_ops` waits for before it answers, if any.
    kill_ops_after: Option<String>,
    hold_tx_support: bool,
    tx_support_failure: Option<DbError>,
    hold_abort: bool,
    tx_lifetime: Duration,
    hold_tx_lifetime: bool,
    hold_tx_checks: bool,
    tx_check_failure: Option<DbError>,
    /// The error every `aggregate` cursor of a `(database, collection)` opens with.
    aggregate_failures: Vec<(String, String, DbError)>,
    /// What every `aggregate` cursor of a `(database, collection)` gives.
    aggregate_answers: Vec<(String, String, Vec<Document>)>,
    /// The error `list_indexes` fails with per `(database, collection)`.
    list_indexes_failures: Vec<(String, String, DbError)>,
    /// Whether `$sample` answers every document, whatever its `size`.
    oversample: bool,
    /// What `explain` answers.
    explained: Document,
    /// The server's code of the error of every cursor that does not open.
    cursor_error_code: Option<i32>,
}

impl FakeDocs {
    /// A server at `host` (by convention `fake://<test-name>`) with no collections, version
    /// `8.0.4`.
    pub fn new(host: &str) -> Self {
        Self {
            host: host.to_owned(),
            version: "8.0.4".to_owned(),
            data: DocsData::default(),
            write_faults: Vec::new(),
            command_replies: Vec::new(),
            tx_support: TxSupport::None,
            commit_faults: Vec::new(),
            begin_failure: None,
            abort_failure: None,
            lookup_failures: Vec::new(),
            held_lookups: Vec::new(),
            rejections: Vec::new(),
            batch_faults: Vec::new(),
            held_batches: Vec::new(),
            hold_reads: false,
            deny_list_databases: false,
            kill_ops_error: None,
            kill_ops_after: None,
            hold_tx_support: false,
            tx_support_failure: None,
            hold_abort: false,
            tx_lifetime: DEFAULT_TX_LIFETIME,
            hold_tx_lifetime: false,
            hold_tx_checks: false,
            tx_check_failure: None,
            aggregate_failures: Vec::new(),
            aggregate_answers: Vec::new(),
            list_indexes_failures: Vec::new(),
            oversample: false,
            explained: doc! {"queryPlanner": {}, "ok": 1.0},
            cursor_error_code: None,
        }
    }

    /// The host it answers at.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The version `server_version` reports.
    pub fn version(mut self, version: &str) -> Self {
        self.version = version.to_owned();
        self
    }

    /// Adds a collection holding `docs`; collections list in the order they were added.
    pub fn collection(mut self, db: &str, name: &str, docs: Vec<Document>) -> Self {
        self.data.colls.push(DocColl::new(db, name, docs));
        self
    }

    /// Adds an empty view, which `listCollections` reports with type `view`.
    pub fn view(mut self, db: &str, name: &str) -> Self {
        self.data.colls.push(DocColl {
            view: true,
            ..DocColl::new(db, name, Vec::new())
        });
        self
    }

    /// Makes `db.name` a capped collection of 1 MiB, adding it when it is not there.
    pub fn capped(self, db: &str, name: &str) -> Self {
        self.with_options(db, name, doc! {"capped": true, "size": 1 << 20})
    }

    /// Makes `db.name` a time series over the field `t`, adding it when it is not there: no
    /// transaction takes its writes. Any other difference from a plain collection is left out.
    pub fn time_series(self, db: &str, name: &str) -> Self {
        self.with_options(db, name, doc! {"timeseries": {"timeField": "t"}})
    }

    fn with_options(mut self, db: &str, name: &str, options: Document) -> Self {
        self.data.docs_mut(db, name);
        for c in &mut self.data.colls {
            if c.db == db && c.name == name {
                c.options = options.clone();
            }
        }
        self
    }

    /// Makes the server a replica set, which has transactions.
    pub fn replica_set(mut self) -> Self {
        self.tx_support = TxSupport::ReplicaSet;
        self
    }

    /// Makes the server a sharded cluster, which has transactions without `distinct` and does
    /// not say whether the collection of a `drop` existed.
    pub fn sharded(mut self) -> Self {
        self.tx_support = TxSupport::Sharded;
        self
    }

    /// Makes the `nth` commit (from 1) fail with `error`, keeping nothing.
    pub fn fail_commit(mut self, nth: usize, error: DbError) -> Self {
        self.commit_faults.push((nth, CommitFault::Fail(error)));
        self
    }

    /// Makes the `nth` commit (from 1) end without a definite answer, keeping nothing. The
    /// transaction is still there for `abort_tx`.
    pub fn lose_commit(mut self, nth: usize) -> Self {
        self.commit_faults.push((nth, CommitFault::Lose));
        self
    }

    /// Makes the first `begin_tx` fail with `error`.
    pub fn fail_begin(mut self, error: DbError) -> Self {
        self.begin_failure = Some(error);
        self
    }

    /// Makes the first `abort_tx` of an open transaction fail with `error`, leaving it open.
    pub fn fail_abort(mut self, error: DbError) -> Self {
        self.abort_failure = Some(error);
        self
    }

    /// Makes `takes_tx_writes` on `db.coll` fail with `error`.
    pub fn fail_tx_lookup(mut self, db: &str, coll: &str, error: DbError) -> Self {
        self.lookup_failures
            .push((db.to_owned(), coll.to_owned(), error));
        self
    }

    /// Makes `takes_tx_writes` on `db.coll` stay pending forever.
    pub fn hold_tx_lookup(mut self, db: &str, coll: &str) -> Self {
        self.held_lookups.push((db.to_owned(), coll.to_owned()));
        self
    }

    /// Makes every `aggregate` cursor on `db.coll` fail with `error` as a server that refuses
    /// the command before it looks at its transaction (an unknown stage): an open one goes on,
    /// and is not started when this was its first operation.
    pub fn reject_aggregate(mut self, db: &str, coll: &str, error: DbError) -> Self {
        self.rejections
            .push((db.to_owned(), coll.to_owned(), error));
        self
    }

    /// Makes the `nth` batch (from 1) read of `db.coll` fail with `error`; the transaction it
    /// is read in, if any, goes on.
    pub fn fail_batch(mut self, db: &str, coll: &str, nth: usize, error: DbError) -> Self {
        self.batch_faults.push((format!("{db}.{coll}"), nth, error));
        self
    }

    /// Makes the `nth` batch (from 1) read of `db.coll` wait for
    /// [`FakeDocsServer::answer_batches`], as a `getMore` that takes long.
    pub fn hold_batch(mut self, db: &str, coll: &str, nth: usize) -> Self {
        self.held_batches.push((format!("{db}.{coll}"), nth));
        self
    }

    /// Makes the `nth` commit (from 1) stay pending, keeping nothing: forever, or until
    /// [`FakeDocsServer::break_commits`].
    pub fn hold_commit(mut self, nth: usize) -> Self {
        self.commit_faults.push((nth, CommitFault::Hold));
        self
    }

    /// What every `explain` answers (by default an empty `queryPlanner`), whatever it is about.
    pub fn explained(mut self, reply: Document) -> Self {
        self.explained = reply;
        self
    }

    /// Makes every `next_batch`, `count_documents`, `distinct` and `explain` stay pending
    /// forever (a server operation that runs until it is killed).
    pub fn hold_reads(mut self) -> Self {
        self.hold_reads = true;
        self
    }

    /// Makes `listDatabases` fail with a permission error.
    pub fn deny_list_databases(mut self) -> Self {
        self.deny_list_databases = true;
        self
    }

    /// Makes `kill_ops` fail with a permission error (it still records the comment), as a
    /// backend reports the server's refusal (see `MongoBackend::kill_ops`).
    pub fn deny_kill_ops(self) -> Self {
        let denied =
            DbError::CancelFailed(crate::i18n::tr(crate::i18n::Msg::MongoKillOpDenied).to_owned());
        self.fail_kill_ops(denied)
    }

    /// Makes `kill_ops` fail with `error` (it still records the comment).
    pub fn fail_kill_ops(mut self, error: DbError) -> Self {
        self.kill_ops_error = Some(error);
        self
    }

    /// Makes `kill_ops` answer only once `op` is in [`FakeDocsServer::ops`], as when the only
    /// connection is busy until then. With an operation that never comes, it never answers.
    pub fn kill_ops_after(mut self, op: &str) -> Self {
        self.kill_ops_after = Some(op.to_owned());
        self
    }

    /// Makes `tx_support` stay pending forever.
    pub fn hold_tx_support(mut self) -> Self {
        self.hold_tx_support = true;
        self
    }

    /// Makes `tx_support` fail with `error`.
    pub fn fail_tx_support(mut self, error: DbError) -> Self {
        self.tx_support_failure = Some(error);
        self
    }

    /// Makes every `abort_tx` of an open transaction stay pending forever, leaving it open.
    pub fn hold_abort(mut self) -> Self {
        self.hold_abort = true;
        self
    }

    /// How long the server says that a transaction stays open.
    pub fn tx_lifetime(mut self, lifetime: Duration) -> Self {
        self.tx_lifetime = lifetime;
        self
    }

    /// Makes the question about that time wait forever.
    pub fn hold_tx_lifetime(mut self) -> Self {
        self.hold_tx_lifetime = true;
        self
    }

    /// Makes every `check_tx` of an open transaction wait for
    /// [`FakeDocsServer::answer_tx_checks`].
    pub fn hold_tx_checks(mut self) -> Self {
        self.hold_tx_checks = true;
        self
    }

    /// Makes every `check_tx` of an open transaction fail with `error`.
    pub fn fail_tx_checks(mut self, error: DbError) -> Self {
        self.tx_check_failure = Some(error);
        self
    }

    /// What `list_indexes` answers for `db.coll`; without a call it answers the `_id_` index
    /// alone.
    pub fn indexes(mut self, db: &str, coll: &str, docs: Vec<Document>) -> Self {
        self.data.set_indexes(db, coll, docs);
        self
    }

    /// Makes the `nth` write on `db.coll` (from 1) fail with `error`, changing nothing. The
    /// writes on a collection are the operations on its documents, its `drop`, the `$out`
    /// into it and the commands that name it.
    pub fn fail_write(mut self, db: &str, coll: &str, nth: usize, error: DbError) -> Self {
        self.write_faults.push(WriteFault {
            db: db.to_owned(),
            coll: coll.to_owned(),
            nth,
            fault: Fault::Fail(error.into()),
        });
        self
    }

    /// Makes the `nth` write on `db.coll` (from 1, as in [`FakeDocs::fail_write`]) fail with an
    /// error of the server that has this `code`, changing nothing.
    pub fn refuse_write(
        mut self,
        db: &str,
        coll: &str,
        nth: usize,
        code: i32,
        message: &str,
    ) -> Self {
        self.write_faults.push(WriteFault {
            db: db.to_owned(),
            coll: coll.to_owned(),
            nth,
            fault: Fault::Fail(WriteError {
                code: Some(code),
                ..fake_query(message).into()
            }),
        });
        self
    }

    /// Makes the user's command `name`, when it writes, answer `reply` and change nothing: the
    /// server says there what failed.
    pub fn command_reply(mut self, name: &str, reply: Document) -> Self {
        self.command_replies.push((name.to_owned(), reply));
        self
    }

    /// Makes the `nth` write on `db.coll` (from 1, as in [`FakeDocs::fail_write`]) stay
    /// pending forever, changing nothing.
    pub fn hold_write(mut self, db: &str, coll: &str, nth: usize) -> Self {
        self.write_faults.push(WriteFault {
            db: db.to_owned(),
            coll: coll.to_owned(),
            nth,
            fault: Fault::Hold,
        });
        self
    }

    /// Makes the `nth` write on `db.coll` (from 1, as in [`FakeDocs::fail_write`]) run and then
    /// fail its write concern, as a server that does not replicate it in time.
    pub fn fail_write_concern(mut self, db: &str, coll: &str, nth: usize) -> Self {
        self.write_faults.push(WriteFault {
            db: db.to_owned(),
            coll: coll.to_owned(),
            nth,
            fault: Fault::WriteConcern,
        });
        self
    }

    /// Makes every `aggregate` cursor on `db.coll` fail with `error` (the operation is
    /// recorded first).
    pub fn fail_aggregate(mut self, db: &str, coll: &str, error: DbError) -> Self {
        self.aggregate_failures
            .push((db.to_owned(), coll.to_owned(), error));
        self
    }

    /// Makes `code` the server's code of the error of every cursor that does not open.
    pub fn cursor_error_code(mut self, code: i32) -> Self {
        self.cursor_error_code = Some(code);
        self
    }

    /// Makes every `aggregate` cursor on `db.coll` give `docs`, whatever its pipeline is: the
    /// stages the fake does not run too.
    pub fn answer_aggregate(mut self, db: &str, coll: &str, docs: Vec<Document>) -> Self {
        self.aggregate_answers
            .push((db.to_owned(), coll.to_owned(), docs));
        self
    }

    /// Makes `list_indexes` on `db.coll` fail with `error` (the operation is recorded
    /// first).
    pub fn fail_list_indexes(mut self, db: &str, coll: &str, error: DbError) -> Self {
        self.list_indexes_failures
            .push((db.to_owned(), coll.to_owned(), error));
        self
    }

    /// Makes `$sample` answer every document of the collection, whatever its `size` (a
    /// broken server).
    pub fn oversample(mut self) -> Self {
        self.oversample = true;
        self
    }
}

#[derive(Default)]
struct DocsLog {
    ops: Vec<String>,
    comments: Vec<String>,
    killed: Vec<String>,
    cursors: Vec<CursorRequest>,
    /// Batches with at least one document served, per namespace (`db.coll`); kept apart
    /// from `ops` because tests assert its exact lists.
    batches: HashMap<String, usize>,
    /// Writes started, per `(database, collection)`.
    writes: HashMap<(String, String), usize>,
    /// The commands received, with their database.
    commands: Vec<(String, Document)>,
    /// Commits started.
    commits: usize,
    /// Calls to `begin_tx`.
    begins: usize,
    /// Calls to `abort_tx` with a transaction open.
    aborts: usize,
    /// The options of each `count_documents`, `estimated_count` and `distinct`.
    read_options: Vec<Document>,
    /// Batches asked of the cursors, per `db.coll`.
    batches_asked: HashMap<String, usize>,
    /// What was asked to decide about transactions.
    tx_lookups: Vec<String>,
}

struct DocsState {
    spec: FakeDocs,
    data: Mutex<DocsData>,
    log: Mutex<DocsLog>,
    /// Calls to [`FakeDocsServer::expire_tx`].
    expiries: Arc<AtomicU64>,
    /// [`FakeDocsServer::answer_tx_checks`] was called.
    checks_answered: AtomicBool,
    /// [`FakeDocsServer::answer_batches`] was called.
    batches_answered: AtomicBool,
    /// [`FakeDocsServer::break_commits`] was called.
    commits_broken: AtomicBool,
}

impl DocsState {
    /// Records an operation; an empty `comment` records none.
    fn record(&self, op: String, comment: &str) {
        let mut log = lock(&self.log);
        log.ops.push(op);
        if !comment.is_empty() {
            log.comments.push(comment.to_owned());
        }
    }

    /// Keeps `cmd` as it came, but its comment.
    fn record_command(&self, db: &str, cmd: &Document) {
        let mut cmd = cmd.clone();
        cmd.remove("comment");
        lock(&self.log).commands.push((db.to_owned(), cmd));
    }

    fn docs_of(&self, db: &str, coll: &str) -> Vec<Document> {
        lock(&self.data).docs_of(db, coll)
    }

    /// Pends forever when the server holds reads.
    async fn maybe_hold(&self) {
        if self.spec.hold_reads {
            std::future::pending::<()>().await;
        }
    }
}

/// Observer of a registered [`FakeDocs`] server.
#[derive(Clone)]
pub struct FakeDocsServer(Arc<DocsState>);

impl FakeDocsServer {
    /// The documents `db.coll` holds now.
    pub fn docs(&self, db: &str, coll: &str) -> Vec<Document> {
        self.0.docs_of(db, coll)
    }

    /// Every operation the server ran, in order: `find db.coll`, `aggregate db.coll`
    /// (`aggregate db` for a database-level one), `count db.coll`, `distinct db.coll`,
    /// `listIndexes db.coll`, `listCollections db`, `listDatabases`, `command db name`
    /// (`command db explain` for an `explain`),
    /// `close db.coll` when a cursor is dropped, and for writes `insertOne db.coll` (likewise
    /// `insertMany`, `updateOne`, `updateMany`, `replaceOne`, `deleteOne`, `deleteMany`,
    /// `findOneAndUpdate`, `findOneAndReplace`, `findOneAndDelete`, `drop`), `out db.coll`
    /// (the target of a `$out`) and `command db name`. A transaction leaves `begin`, `commit`
    /// and `abort`; an operation refused because it already ended leaves nothing, but a
    /// `check_tx` that is sent leaves `check db.coll`.
    pub fn ops(&self) -> Vec<String> {
        lock(&self.0.log).ops.clone()
    }

    /// Ends the transactions open now, as the server does by itself with the ones it finds too
    /// old: what comes next in them is a [`DbError::TxExpired`].
    pub fn expire_tx(&self) {
        self.0.expiries.fetch_add(1, Ordering::SeqCst);
    }

    /// Lets the checks [`FakeDocs::hold_tx_checks`] holds, and the later ones, answer.
    pub fn answer_tx_checks(&self) {
        self.0.checks_answered.store(true, Ordering::SeqCst);
    }

    /// Lets the batches [`FakeDocs::hold_batch`] holds, and the later ones, answer.
    pub fn answer_batches(&self) {
        self.0.batches_answered.store(true, Ordering::SeqCst);
    }

    /// The driver panics in the commits that [`FakeDocs::hold_commit`] holds: the session dies.
    pub fn break_commits(&self) {
        self.0.commits_broken.store(true, Ordering::SeqCst);
    }

    /// How many batches the cursors over `ns` (`db.coll`) were asked for, answered or not.
    pub fn batches_asked(&self, ns: &str) -> usize {
        let log = lock(&self.0.log);
        log.batches_asked.get(ns).copied().unwrap_or(0)
    }

    /// What the server was asked to decide what runs in a transaction, in order: `hello` (once
    /// per backend), `listCollections db.coll` for the type of a collection, and `getParameter`
    /// for the time a transaction may stay open. Kept apart
    /// from [`FakeDocsServer::ops`].
    pub fn tx_lookups(&self) -> Vec<String> {
        lock(&self.0.log).tx_lookups.clone()
    }

    /// The comment of each operation that carried one, in order.
    pub fn comments(&self) -> Vec<String> {
        lock(&self.0.log).comments.clone()
    }

    /// Every command the server received, in order, with its database: the ones of
    /// `run_command`, the [`WriteOp::Command`]s and each `explain`, as they came but for the
    /// `comment`.
    pub fn commands(&self) -> Vec<(String, Document)> {
        lock(&self.0.log).commands.clone()
    }

    /// Every [`CursorRequest`] `open_cursor` received, in order (refused ones included).
    pub fn cursor_requests(&self) -> Vec<CursorRequest> {
        lock(&self.0.log).cursors.clone()
    }

    /// The options every `count_documents`, `estimated_count` and `distinct` received, in order
    /// (refused ones included).
    pub fn read_options(&self) -> Vec<Document> {
        lock(&self.0.log).read_options.clone()
    }

    /// How many times `next_batch` of a cursor over `ns` (`db.coll`) returned at least one
    /// document.
    pub fn batches(&self, ns: &str) -> usize {
        lock(&self.0.log).batches.get(ns).copied().unwrap_or(0)
    }

    /// The comments `kill_ops` was asked to kill, in order.
    pub fn killed(&self) -> Vec<String> {
        lock(&self.0.log).killed.clone()
    }
}

fn docs_registry() -> &'static Mutex<HashMap<String, Arc<DocsState>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Arc<DocsState>>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// Registers `docs` under its host (process-global, like [`register_fake`]); a later
/// registration of the same host replaces it. Returns its observer.
pub fn register_fake_docs(docs: FakeDocs) -> FakeDocsServer {
    let state = Arc::new(DocsState {
        data: Mutex::new(docs.data.clone()),
        spec: docs,
        log: Mutex::default(),
        expiries: Arc::default(),
        checks_answered: AtomicBool::new(false),
        batches_answered: AtomicBool::new(false),
        commits_broken: AtomicBool::new(false),
    });
    lock(docs_registry()).insert(state.spec.host.clone(), state.clone());
    FakeDocsServer(state)
}

/// The backend of the document server registered at `host`, if any.
pub fn fake_docs_backend(host: &str) -> Option<Arc<dyn MongoBackend>> {
    let state = lock(docs_registry()).get(host)?.clone();
    Some(Arc::new(FakeDocsBackend {
        state,
        tx: Arc::default(),
        support: OnceLock::new(),
        cursor_error_code: Mutex::new(None),
    }))
}

/// A MongoDB connection to the fake document server at `host`, without a password or a
/// database (its home database is the default one).
pub fn fake_mongo_config(host: &str) -> ConnectionConfig {
    ConnectionConfig {
        id: host.into(),
        name: "mongo".into(),
        group: None,
        kind: DriverKind::Mongodb,
        production: false,
        transactions: TxDefault::Default,
        ai_notice_accepted: false,
        ai_notice_accepted_for: Vec::new(),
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

fn fake_query(message: &str) -> DbError {
    DbError::Query {
        message: message.to_owned(),
        position: None,
    }
}

fn as_f64(b: &Bson) -> Option<f64> {
    match b {
        Bson::Int32(n) => Some(f64::from(*n)),
        Bson::Int64(n) => Some(*n as f64),
        Bson::Double(n) => Some(*n),
        _ => None,
    }
}

/// Refuses what the fake cannot answer: only equality on first-level keys without `.` or
/// `$`, against values that are not `null`, a regex, an array nor an operator document.
fn check_filter(filter: &Document) -> Result<(), DbError> {
    let supported = filter.iter().all(|(k, v)| {
        !k.contains('.')
            && !k.starts_with('$')
            && match v {
                Bson::Null | Bson::RegularExpression(_) | Bson::Array(_) => false,
                Bson::Document(d) => d.keys().next().is_none_or(|first| !first.starts_with('$')),
                _ => true,
            }
    });
    if supported {
        Ok(())
    } else {
        Err(fake_query("fake: unsupported filter"))
    }
}

/// Refuses a filter key whose field is an array in any of `docs`: the server matches
/// equality against array elements, which the fake does not model.
fn check_array_equality(filter: &Document, docs: &[Document]) -> Result<(), DbError> {
    let on_array = docs.iter().any(|d| {
        filter
            .keys()
            .any(|k| matches!(d.get(k), Some(Bson::Array(_))))
    });
    if on_array {
        Err(fake_query("fake: unsupported filter"))
    } else {
        Ok(())
    }
}

/// The whole strict filter check, for the documents the filter is about to run over.
fn check_filter_over(filter: &Document, docs: &[Document]) -> Result<(), DbError> {
    check_filter(filter)?;
    check_array_equality(filter, docs)
}

/// Refuses projections other than first-level keys without `.` or `$` set to a number or
/// a boolean.
fn check_projection(projection: &Document) -> Result<(), DbError> {
    let supported = projection.iter().all(|(k, v)| {
        !k.contains('.')
            && !k.starts_with('$')
            && matches!(
                v,
                Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Boolean(_)
            )
    });
    if supported {
        Ok(())
    } else {
        Err(fake_query("fake: unsupported projection"))
    }
}

/// Whether two documents are the same down to the order of their fields, which `==` ignores
/// and the server does not.
fn same_doc(a: &Document, b: &Document) -> bool {
    matches!(
        (bson::serialize_to_vec(a), bson::serialize_to_vec(b)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// Whether two values are the same, type included.
fn same_value(a: &Bson, b: &Bson) -> bool {
    same_doc(&doc! {"v": a.clone()}, &doc! {"v": b.clone()})
}

/// Equality as the server sees it: numbers compare by value across types, and the order of
/// the fields of a subdocument counts.
fn bson_eq(a: &Bson, b: &Bson) -> bool {
    match (as_f64(a), as_f64(b)) {
        (Some(x), Some(y)) => x == y,
        _ => same_value(a, b),
    }
}

/// Whether two index keys are the same: the same fields, in order, with equal values.
fn same_key(a: &Document, b: &Document) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|((k, v), (j, w))| k == j && bson_eq(v, w))
}

fn matches_filter(doc: &Document, filter: &Document) -> bool {
    filter
        .iter()
        .all(|(k, want)| doc.get(k).is_some_and(|have| bson_eq(have, want)))
}

fn sort_cmp(a: Option<&Bson>, b: Option<&Bson>) -> std::cmp::Ordering {
    use std::cmp::Ordering::{Equal, Greater, Less};
    match (a, b) {
        (None, None) => Equal,
        (None, Some(_)) => Less,
        (Some(_), None) => Greater,
        (Some(x), Some(y)) => match (as_f64(x), as_f64(y)) {
            (Some(p), Some(q)) => p.partial_cmp(&q).unwrap_or(Equal),
            _ => match (x, y) {
                (Bson::String(p), Bson::String(q)) => p.cmp(q),
                _ => Equal,
            },
        },
    }
}

fn truthy(b: &Bson) -> bool {
    as_f64(b).map_or(!matches!(b, Bson::Boolean(false) | Bson::Null), |n| {
        n != 0.0
    })
}

fn project(doc: Document, projection: &Document) -> Document {
    let id_kept = projection.get("_id").is_none_or(truthy);
    let others: Vec<_> = projection.iter().filter(|(k, _)| *k != "_id").collect();
    // `{_id: 1}` alone is an inclusion of `_id` only.
    let inclusion = others.iter().any(|(_, v)| truthy(v))
        || (others.is_empty() && projection.get("_id").is_some_and(truthy));
    let mut out = Document::new();
    for (k, v) in doc {
        let keep = if k == "_id" {
            id_kept
        } else if inclusion {
            others.iter().any(|(pk, pv)| *pk == &k && truthy(pv))
        } else {
            !others.iter().any(|(pk, _)| *pk == &k)
        };
        if keep {
            out.insert(k, v);
        }
    }
    out
}

fn run_find(mut docs: Vec<Document>, spec: &FindSpec) -> Result<Vec<Document>, DbError> {
    check_filter_over(&spec.filter, &docs)?;
    if let Some(p) = &spec.projection {
        check_projection(p)?;
    }
    docs.retain(|d| matches_filter(d, &spec.filter));
    if let Some((key, dir)) = spec.sort.as_ref().and_then(|s| s.iter().next()) {
        let desc = as_f64(dir).is_some_and(|n| n < 0.0);
        docs.sort_by(|a, b| {
            let o = sort_cmp(a.get(key), b.get(key));
            if desc {
                o.reverse()
            } else {
                o
            }
        });
    }
    let skip = usize::try_from(spec.skip.unwrap_or(0)).unwrap_or(usize::MAX);
    let mut docs: Vec<Document> = docs.into_iter().skip(skip).collect();
    if let Some(limit) = spec.limit.filter(|n| *n != 0) {
        docs.truncate(usize::try_from(limit.unsigned_abs()).unwrap_or(usize::MAX));
    }
    Ok(match &spec.projection {
        Some(p) => docs.into_iter().map(|d| project(d, p)).collect(),
        None => docs,
    })
}

/// `pipeline` over `docs`; with `oversample`, `$sample` keeps every document.
fn run_pipeline(
    mut docs: Vec<Document>,
    pipeline: &[Document],
    oversample: bool,
) -> Result<Vec<Document>, DbError> {
    for stage in pipeline {
        let mut it = stage.iter();
        match (it.next(), it.next()) {
            (Some((name, Bson::Document(f))), None) if name == "$match" => {
                check_filter_over(f, &docs)?;
                docs.retain(|d| matches_filter(d, f));
            }
            (Some((name, n)), None) if name == "$limit" => {
                let n = as_f64(n).unwrap_or(0.0).max(0.0) as usize;
                docs.truncate(n);
            }
            (Some((name, Bson::Document(f))), None) if name == "$sample" => {
                let size = f.get("size").filter(|_| f.len() == 1).and_then(as_f64);
                match size {
                    Some(_) if oversample => {}
                    Some(n) if n >= 1.0 && n.fract() == 0.0 => docs.truncate(n as usize),
                    _ => return Err(fake_query("fake: unsupported stage")),
                }
            }
            _ => return Err(fake_query("fake: unsupported stage")),
        }
    }
    Ok(docs)
}

/// What `all` holds for `db.coll`, if anything.
fn of_collection<'f, T>(all: &'f [(String, String, T)], db: &str, coll: &str) -> Option<&'f T> {
    all.iter()
        .find(|(d, c, _)| d == db && c == coll)
        .map(|(_, _, held)| held)
}

/// The transaction of a [`FakeDocsBackend`].
struct FakeTx {
    /// Tells it from the backend's other transactions, for its cursors.
    number: u64,
    /// What the operations in it see and change.
    data: DocsData,
    /// An operation failed in it.
    aborted: bool,
    /// The server knows of it: an operation reached it.
    started: bool,
    /// The failure of the operation that is ending leaves it alone.
    spared: bool,
    /// An operation was sent and nobody waited for its end.
    interrupted: bool,
    /// [`DocsState::expiries`], and how many there were when it opened.
    expiries: (Arc<AtomicU64>, u64),
    /// Its check was killed on the server, which ends it.
    killed: bool,
}

impl FakeTx {
    /// Whether the server ended it by itself.
    fn expired(&self) -> bool {
        let (expiries, before) = &self.expiries;
        self.killed || expiries.load(Ordering::SeqCst) != *before
    }
}

#[derive(Default)]
struct TxSlot {
    begun: u64,
    open: Option<FakeTx>,
    /// Held by the check that runs.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// The last check: its comment, and its task.
    check: Option<(String, AbortHandle)>,
}

/// Waits for the check that runs in the transaction, if there is one.
async fn wait_turn(slot: &Mutex<TxSlot>) {
    let turn = lock(slot).turn.clone();
    drop(turn.lock().await);
}

impl TxSlot {
    /// Keeps the failure of the running operation from aborting the transaction.
    fn spare(&mut self) {
        if let Some(tx) = &mut self.open {
            tx.spared = true;
        }
    }

    /// The open transaction, for one more operation or the commit.
    fn usable(&mut self) -> Result<&mut FakeTx, DbError> {
        match &mut self.open {
            None => Err(fake_query("fake: no transaction is open")),
            Some(tx) if tx.interrupted => Err(interrupted()),
            Some(tx) if tx.expired() => {
                let message =
                    "Given transaction number does not match any in-progress transactions.";
                Err(DbError::TxExpired(message.to_owned()))
            }
            Some(tx) if tx.aborted => Err(tx_aborted()),
            Some(tx) => Ok(tx),
        }
    }
}

fn tx_aborted() -> DbError {
    fake_query("Transaction was aborted")
}

/// Runs `op`, with the rules of the open transaction when `tx`: dropped halfway, it leaves the
/// transaction interrupted; failing, aborted, unless it was spared.
async fn in_tx<T, E: From<DbError>>(
    slot: &Mutex<TxSlot>,
    tx: bool,
    op: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    if !tx {
        return op.await;
    }
    wait_turn(slot).await;
    lock(slot).usable()?.interrupted = true;
    let answer = op.await;
    if let Some(tx) = &mut lock(slot).open {
        tx.interrupted = false;
        if std::mem::take(&mut tx.spared) {
            // As the first operation it leaves the server with no transaction to go on with.
            tx.aborted = !tx.started;
        } else {
            tx.started = true;
            tx.aborted = answer.is_err();
        }
    }
    answer
}

struct FakeDocsBackend {
    state: Arc<DocsState>,
    tx: Arc<Mutex<TxSlot>>,
    support: OnceLock<TxSupport>,
    /// The code of the last cursor that did not open.
    cursor_error_code: Mutex<Option<i32>>,
}

impl FakeDocsBackend {
    /// Runs `f` over the data an operation sees: the transaction's when `tx`.
    fn with_data<T>(&self, tx: bool, f: impl FnOnce(&mut DocsData) -> T) -> T {
        match &mut lock(&self.tx).open {
            Some(open) if tx => f(&mut open.data),
            _ => f(&mut lock(&self.state.data)),
        }
    }

    /// The documents a read of `db.coll` answers from.
    fn read(&self, tx: bool, db: &str, coll: &str) -> Result<Vec<Document>, DbError> {
        self.with_data(tx, |data| data.read(db, coll))
    }

    /// Refuses in a transaction (`tx`) what the server does.
    fn check_in_tx(&self, tx: bool, allowed: bool) -> Result<(), DbError> {
        if tx && !allowed {
            return Err(fake_query("Operation not permitted in transaction"));
        }
        Ok(())
    }

    /// Undoes the open transaction, if there is one.
    fn abort(&self) {
        if lock(&self.tx).open.take().is_some() {
            self.state.record("abort".into(), "");
        }
    }

    async fn cursor(
        &self,
        req: &CursorRequest,
        tx: bool,
        comment: &str,
    ) -> Result<Box<dyn DocStream>, DbError> {
        lock(&self.state.log).cursors.push(req.clone());
        let (ns, docs) = match req {
            CursorRequest::Find { db, coll, spec } => {
                self.state.record(format!("find {db}.{coll}"), comment);
                check_option_values(&spec.options)?;
                self.check_in_tx(tx, reads_in_tx(req) && !has_concern(&spec.options))?;
                (
                    format!("{db}.{coll}"),
                    run_find(self.read(tx, db, coll)?, spec)?,
                )
            }
            CursorRequest::Aggregate {
                db,
                coll,
                pipeline,
                options,
                ..
            } => {
                check_option_values(options)?;
                let (ns, docs) = match coll {
                    Some(c) => (format!("{db}.{c}"), self.read(tx, db, c)),
                    None => (db.clone(), Ok(Vec::new())),
                };
                self.state.record(format!("aggregate {ns}"), comment);
                let rejections = &self.state.spec.rejections;
                if let Some(error) = coll.as_ref().and_then(|c| of_collection(rejections, db, c)) {
                    lock(&self.tx).spare();
                    return Err(error.clone());
                }
                self.check_in_tx(tx, reads_in_tx(req) && !has_concern(options))?;
                let docs = docs?;
                if let Some(error) = coll
                    .as_ref()
                    .and_then(|c| of_collection(&self.state.spec.aggregate_failures, db, c))
                {
                    return Err(error.clone());
                }
                let answers = &self.state.spec.aggregate_answers;
                let answer = coll.as_ref().and_then(|c| of_collection(answers, db, c));
                let docs = match answer {
                    Some(docs) => docs.clone(),
                    None => run_pipeline(docs, pipeline, self.state.spec.oversample)?,
                };
                (ns, docs)
            }
        };
        let tx = tx.then(|| (self.tx.clone(), lock(&self.tx).begun));
        Ok(Box::new(FakeDocStream::new(&self.state, ns, docs, tx)))
    }

    async fn count(
        &self,
        ns: (&str, &str),
        spec: FindSpec,
        tx: bool,
        comment: &str,
    ) -> Result<u64, DbError> {
        let (db, coll) = ns;
        self.state.record(format!("count {db}.{coll}"), comment);
        check_option_values(&spec.options)?;
        self.check_in_tx(tx, names_in_tx(db, coll) && !has_concern(&spec.options))?;
        self.state.maybe_hold().await;
        Ok(run_find(self.read(tx, db, coll)?, &spec)?.len() as u64)
    }

    async fn distinct_values(
        &self,
        ns: (&str, &str),
        key: &str,
        filter: Document,
        options: &Document,
        tx: bool,
        comment: &str,
    ) -> Result<Vec<Bson>, DbError> {
        let (db, coll) = ns;
        self.state.record(format!("distinct {db}.{coll}"), comment);
        let cluster = self.state.spec.tx_support == TxSupport::Sharded;
        check_option_values(options)?;
        self.check_in_tx(
            tx,
            names_in_tx(db, coll) && !cluster && !has_concern(options),
        )?;
        self.state.maybe_hold().await;
        let docs = self.read(tx, db, coll)?;
        check_filter_over(&filter, &docs)?;
        let mut out: Vec<Bson> = Vec::new();
        for d in docs {
            if !matches_filter(&d, &filter) {
                continue;
            }
            if let Some(v) = d.get(key) {
                if !out.iter().any(|o| bson_eq(o, v)) {
                    out.push(v.clone());
                }
            }
        }
        Ok(out)
    }

    async fn run_write(
        &self,
        op: WriteOp,
        tx: bool,
        comment: &str,
    ) -> Result<WriteReply, WriteError> {
        check_options(&op)?;
        let mut concern_fails = false;
        let (record, target) = describe_write(&op)?;
        self.state.record(record, comment);
        if let WriteOp::Command { db, cmd } = &op {
            self.state.record_command(db, cmd);
            let mut replies = self.state.spec.command_replies.iter();
            if let Some((_, reply)) = replies.find(|(name, _)| name == op.name()) {
                return Ok(WriteReply::Command(reply.clone()));
            }
        }
        if let Some(target) = target {
            let nth = {
                let mut log = lock(&self.state.log);
                let n = log.writes.entry(target.clone()).or_default();
                *n += 1;
                *n
            };
            let fault = self
                .state
                .spec
                .write_faults
                .iter()
                .find(|f| (&f.db, &f.coll) == (&target.0, &target.1) && f.nth == nth);
            match fault.map(|f| &f.fault) {
                Some(Fault::Fail(error)) => return Err(error.clone()),
                Some(Fault::Hold) => std::future::pending::<()>().await,
                Some(Fault::WriteConcern) => concern_fails = true,
                None => {}
            }
        }
        let concern_in_tx = tx && op.options().is_some_and(|o| o.contains_key("writeConcern"));
        self.check_in_tx(tx, op.in_tx() && !concern_in_tx && !concern_fails)?;
        let oversample = self.state.spec.oversample;
        let reply = self.with_data(tx, |data| {
            if let Some(ns) = op.documents_of().filter(|_| tx) {
                if data
                    .coll(&ns.db, &ns.coll)
                    .is_some_and(|c| c.cap().is_some())
                {
                    return Err(fake_query(
                        "Writes in transactions are not allowed on capped collections.",
                    )
                    .into());
                }
            }
            data.revision += u64::from(!tx);
            data.write(op, oversample)
        })?;
        let reply = match reply {
            // A mongos does not say that there was none.
            WriteReply::Dropped(false) => {
                WriteReply::Dropped(self.state.spec.tx_support == TxSupport::Sharded)
            }
            reply => reply,
        };
        if concern_fails {
            let late = "waiting for replication timed out";
            // The driver reads the reply of a command to nobody: the error stays in it.
            if let WriteReply::Command(mut reply) = reply {
                reply.insert("writeConcernError", doc! {"code": 64, "errmsg": late});
                return Ok(WriteReply::Command(reply));
            }
            return Err(WriteError {
                error: fake_query(&trf(Msg::MongoWriteConcernFailed, &[("error", &late)])),
                applied: true,
                refused: false,
                inserted: match reply {
                    WriteReply::InsertedMany(ids) => ids.len() as u64,
                    _ => 0,
                },
                counted: true,
                code: None,
            });
        }
        Ok(reply)
    }
}

#[async_trait]
impl MongoBackend for FakeDocsBackend {
    async fn server_version(&self) -> Result<String, DbError> {
        Ok(self.state.spec.version.clone())
    }

    async fn list_databases(&self, comment: &str) -> Result<Vec<DatabaseEntry>, DbError> {
        self.state.record("listDatabases".into(), comment);
        if self.state.spec.deny_list_databases {
            return Err(fake_query(
                "not authorized on admin to execute command { listDatabases: 1 }",
            ));
        }
        let mut out: Vec<DatabaseEntry> = Vec::new();
        for c in &lock(&self.state.data).colls {
            match out.iter_mut().find(|e| e.name == c.db) {
                Some(e) => e.empty &= c.docs.is_empty(),
                None => out.push(DatabaseEntry {
                    name: c.db.clone(),
                    size_on_disk: 8192,
                    empty: c.docs.is_empty(),
                }),
            }
        }
        Ok(out)
    }

    async fn list_collections(&self, db: &str, comment: &str) -> Result<Vec<Document>, DbError> {
        self.state.record(format!("listCollections {db}"), comment);
        Ok(lock(&self.state.data)
            .colls
            .iter()
            .filter(|c| c.db == db)
            .map(|c| {
                doc! {
                    "name": c.name.clone(),
                    "type": if c.view { "view" } else { "collection" },
                    "options": c.options.clone(),
                }
            })
            .collect())
    }

    async fn open_cursor(
        &self,
        req: &CursorRequest,
        tx: bool,
        comment: &str,
    ) -> Result<Box<dyn DocStream>, DbError> {
        let opened = in_tx(&self.tx, tx, self.cursor(req, tx, comment)).await;
        if opened.is_err() {
            *lock(&self.cursor_error_code) = self.state.spec.cursor_error_code;
        }
        opened
    }

    fn take_cursor_error_code(&self) -> Option<i32> {
        lock(&self.cursor_error_code).take()
    }

    async fn explain(
        &self,
        req: &CursorRequest,
        verbosity: Verbosity,
        comment: &str,
    ) -> Result<Document, DbError> {
        let cmd = req.explain_command(verbosity, comment);
        // As `kill_ops` sees it: the one beside `explain`.
        let comment = cmd.get_str("comment").unwrap_or_default();
        let db = req.db();
        self.state.record(format!("command {db} explain"), comment);
        self.state.record_command(db, &cmd);
        self.state.maybe_hold().await;
        Ok(self.state.spec.explained.clone())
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
        lock(&self.state.log).read_options.push(options.clone());
        let spec = FindSpec {
            filter,
            skip,
            limit: limit.map(|n| i64::try_from(n).unwrap_or(i64::MAX)),
            options: options.clone(),
            ..Default::default()
        };
        in_tx(&self.tx, tx, self.count((db, coll), spec, tx, comment)).await
    }

    async fn estimated_count(
        &self,
        db: &str,
        coll: &str,
        options: &Document,
        comment: &str,
    ) -> Result<u64, DbError> {
        lock(&self.state.log).read_options.push(options.clone());
        self.state.record(format!("count {db}.{coll}"), comment);
        check_option_values(options)?;
        Ok(self.read(false, db, coll)?.len() as u64)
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
        lock(&self.state.log).read_options.push(options.clone());
        let values = self.distinct_values((db, coll), key, filter, options, tx, comment);
        in_tx(&self.tx, tx, values).await
    }

    async fn list_indexes(
        &self,
        db: &str,
        coll: &str,
        comment: &str,
    ) -> Result<Vec<Document>, DbError> {
        self.state
            .record(format!("listIndexes {db}.{coll}"), comment);
        if let Some(error) = of_collection(&self.state.spec.list_indexes_failures, db, coll) {
            return Err(error.clone());
        }
        let data = lock(&self.state.data);
        data.read(db, coll)?;
        Ok(data.indexes_of(db, coll))
    }

    async fn run_command(&self, db: &str, cmd: Document) -> Result<Document, DbError> {
        let name = cmd.keys().next().cloned().unwrap_or_default();
        let comment = cmd.get_str("comment").unwrap_or_default().to_owned();
        self.state.record(format!("command {db} {name}"), &comment);
        self.state.record_command(db, &cmd);
        let target = cmd.get_str(&name).unwrap_or_default().to_owned();
        match name.as_str() {
            // `ok` is an Int32 here: the plan wants `runCommand({ping: 1}).ok` to round-trip so.
            "ping" => Ok(doc! {"ok": 1}),
            "buildInfo" => Ok(doc! {"version": self.state.spec.version.clone(), "ok": 1.0}),
            "hello" => Ok(doc! {"isWritablePrimary": true, "maxWireVersion": 25, "ok": 1.0}),
            "dbStats" => {
                let data = lock(&self.state.data);
                let colls = data.colls.iter().filter(|c| c.db == db);
                let (n, objects) = colls.fold((0, 0), |(n, o), c| (n + 1, o + c.docs.len() as i64));
                Ok(doc! {"db": db, "collections": n, "objects": objects, "ok": 1.0})
            }
            "collStats" => Ok(doc! {
                "ns": format!("{db}.{target}"),
                "count": self.read(false, db, &target)?.len() as i64,
                "ok": 1.0,
            }),
            _ => Err(fake_query("fake: unsupported command")),
        }
    }

    async fn write(&self, op: WriteOp, tx: bool, comment: &str) -> Result<WriteReply, WriteError> {
        in_tx(&self.tx, tx, self.run_write(op, tx, comment)).await
    }

    async fn tx_support(&self) -> Result<TxSupport, DbError> {
        if self.state.spec.hold_tx_support {
            std::future::pending::<()>().await;
        }
        if let Some(error) = &self.state.spec.tx_support_failure {
            return Err(error.clone());
        }
        Ok(*self.support.get_or_init(|| {
            lock(&self.state.log).tx_lookups.push("hello".into());
            self.state.spec.tx_support
        }))
    }

    async fn takes_tx_writes(&self, ns: &Ns, _comment: &str) -> Result<TxWrites, DbError> {
        let lookup = format!("listCollections {}.{}", ns.db, ns.coll);
        lock(&self.state.log).tx_lookups.push(lookup);
        let mut held = self.state.spec.held_lookups.iter();
        if held.any(|(db, coll)| (db, coll) == (&ns.db, &ns.coll)) {
            std::future::pending::<()>().await;
        }
        if let Some(error) = of_collection(&self.state.spec.lookup_failures, &ns.db, &ns.coll) {
            return Err(error.clone());
        }
        let data = lock(&self.state.data);
        Ok(match data.coll(&ns.db, &ns.coll) {
            Some(c) if c.cap().is_some() => TxWrites::Capped,
            Some(c) if c.options.contains_key("timeseries") => TxWrites::TimeSeries,
            _ => TxWrites::Taken,
        })
    }

    async fn tx_lifetime(&self) -> Duration {
        lock(&self.state.log).tx_lookups.push("getParameter".into());
        if self.state.spec.hold_tx_lifetime {
            std::future::pending::<()>().await;
        }
        self.state.spec.tx_lifetime
    }

    async fn check_tx(&self, ns: &Ns, comment: &str) -> Result<(), DbError> {
        if lock(&self.tx).open.is_none() {
            return Ok(());
        }
        let turn = lock(&self.tx).turn.clone();
        let Ok(turn) = turn.try_lock_owned() else {
            return Ok(());
        };
        let check = format!("check {}.{}", ns.db, ns.coll);
        self.state.record(check, comment);
        let (state, slot) = (self.state.clone(), self.tx.clone());
        let read = tokio::spawn(async move {
            let _turn = turn;
            let ended = || lock(&slot).open.as_ref().is_none_or(FakeTx::expired);
            let answered = || state.checks_answered.load(Ordering::SeqCst);
            while state.spec.hold_tx_checks && !answered() && !ended() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let mut slot = lock(&slot);
            let tx = slot.usable()?;
            if let Some(error) = &state.spec.tx_check_failure {
                tx.aborted = true;
                return Err(error.clone());
            }
            Ok(())
        });
        lock(&self.tx).check = Some((comment.to_owned(), read.abort_handle()));
        // One that was stopped says nothing.
        read.await.unwrap_or(Ok(()))
    }

    async fn tx_free(&self) {
        wait_turn(&self.tx).await;
    }

    async fn begin_tx(&self) -> Result<(), DbError> {
        if self.state.spec.tx_support == TxSupport::None {
            return Err(fake_query("fake: a standalone server has no transactions"));
        }
        wait_turn(&self.tx).await;
        self.abort();
        let nth = {
            let mut log = lock(&self.state.log);
            log.begins += 1;
            log.begins
        };
        if let Some(error) = self.state.spec.begin_failure.as_ref().filter(|_| nth == 1) {
            return Err(error.clone());
        }
        self.state.record("begin".into(), "");
        let data = lock(&self.state.data).clone();
        let mut slot = lock(&self.tx);
        slot.begun += 1;
        slot.open = Some(FakeTx {
            number: slot.begun,
            data,
            aborted: false,
            started: false,
            spared: false,
            interrupted: false,
            expiries: (
                self.state.expiries.clone(),
                self.state.expiries.load(Ordering::SeqCst),
            ),
            killed: false,
        });
        Ok(())
    }

    async fn commit_tx(&self) -> Result<(), CommitError> {
        wait_turn(&self.tx).await;
        let nth = {
            let mut slot = lock(&self.tx);
            if slot.open.is_none() {
                return Ok(());
            }
            if let Err(e) = slot.usable() {
                drop(slot);
                self.abort();
                return Err(CommitError::Refused(e));
            }
            // What stands if nobody waits for the end.
            if let Some(tx) = &mut slot.open {
                tx.interrupted = true;
            }
            self.state.record("commit".into(), "");
            let mut log = lock(&self.state.log);
            log.commits += 1;
            log.commits
        };
        let mut faults = self.state.spec.commit_faults.iter();
        match faults.find(|(n, _)| *n == nth).map(|(_, fault)| fault) {
            Some(CommitFault::Hold) => {
                while !self.state.commits_broken.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                panic!("fake server broken in a commit");
            }
            Some(CommitFault::Fail(error)) => {
                lock(&self.tx).open = None;
                return Err(CommitError::Refused(error.clone()));
            }
            Some(CommitFault::Lose) => return Err(CommitError::Unknown),
            None => {}
        }
        let Some(tx) = lock(&self.tx).open.take() else {
            return Err(CommitError::Refused(tx_aborted()));
        };
        let mut data = lock(&self.state.data);
        if data.revision != tx.data.revision {
            return Err(CommitError::Refused(fake_query(
                "fake: unsupported commit after a write from outside",
            )));
        }
        *data = tx.data;
        data.revision += 1;
        Ok(())
    }

    async fn abort_tx(&self) -> Result<(), DbError> {
        if let Some((_, check)) = lock(&self.tx).check.take() {
            check.abort();
        }
        if lock(&self.tx).open.is_none() {
            return Ok(());
        }
        let nth = {
            let mut log = lock(&self.state.log);
            log.aborts += 1;
            log.aborts
        };
        if let Some(error) = self.state.spec.abort_failure.as_ref().filter(|_| nth == 1) {
            return Err(error.clone());
        }
        if self.state.spec.hold_abort {
            std::future::pending::<()>().await;
        }
        self.abort();
        Ok(())
    }

    async fn kill_ops(&self, comment: &str) -> Result<usize, DbError> {
        lock(&self.state.log).killed.push(comment.to_owned());
        {
            let mut slot = lock(&self.tx);
            let running = slot.turn.try_lock().is_err();
            let its = slot.check.as_ref().is_some_and(|(c, _)| c == comment);
            if let Some(tx) = slot.open.as_mut().filter(|_| running && its) {
                tx.killed = true;
            }
        }
        if let Some(op) = &self.state.spec.kill_ops_after {
            while !lock(&self.state.log).ops.contains(op) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        if let Some(e) = &self.state.spec.kill_ops_error {
            return Err(e.clone());
        }
        Ok(0)
    }
}

/// A cursor over documents computed when it opened; dropping it records `close <ns>`.
struct FakeDocStream {
    state: Arc<DocsState>,
    ns: String,
    docs: std::vec::IntoIter<Document>,
    /// The transaction it reads in, by its number, if it does.
    tx: Option<(Arc<Mutex<TxSlot>>, u64)>,
}

impl FakeDocStream {
    fn new(
        state: &Arc<DocsState>,
        ns: String,
        docs: Vec<Document>,
        tx: Option<(Arc<Mutex<TxSlot>>, u64)>,
    ) -> Self {
        Self {
            state: state.clone(),
            ns,
            docs: docs.into_iter(),
            tx,
        }
    }

    async fn batch(&mut self, max: usize) -> Result<Vec<Document>, DbError> {
        self.state.maybe_hold().await;
        let nth = {
            let mut log = lock(&self.state.log);
            let asked = log.batches_asked.entry(self.ns.clone()).or_default();
            *asked += 1;
            *asked
        };
        let mut faults = self.state.spec.batch_faults.iter();
        if let Some((_, _, error)) = faults.find(|(ns, n, _)| *ns == self.ns && *n == nth) {
            if let Some((slot, _)) = &self.tx {
                lock(slot).spare();
            }
            return Err(error.clone());
        }
        let mut held = self.state.spec.held_batches.iter();
        if held.any(|(ns, n)| *ns == self.ns && *n == nth) {
            while !self.state.batches_answered.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        let batch: Vec<Document> = self.docs.by_ref().take(max).collect();
        if !batch.is_empty() {
            *lock(&self.state.log)
                .batches
                .entry(self.ns.clone())
                .or_default() += 1;
        }
        Ok(batch)
    }
}

#[async_trait]
impl DocStream for FakeDocStream {
    async fn next_batch(&mut self, max: usize) -> Result<Vec<Document>, DbError> {
        let Some((slot, number)) = self.tx.clone() else {
            return self.batch(max).await;
        };
        if lock(&slot)
            .open
            .as_ref()
            .is_none_or(|tx| tx.number != number)
        {
            return Err(fake_query(tr(Msg::MongoCursorTxEnded)));
        }
        in_tx(&slot, true, self.batch(max)).await
    }
}

impl Drop for FakeDocStream {
    fn drop(&mut self) {
        self.state.record(format!("close {}", self.ns), "");
    }
}

// ---------------------------------------------------------------------------
// Writes of the fake document server
// ---------------------------------------------------------------------------

/// Refuses an option `op` does not take, as the driver backend does, and one the fake cannot
/// honor.
fn check_options(op: &WriteOp) -> Result<(), DbError> {
    let accepted = options_of(op);
    for name in op.options().into_iter().flat_map(Document::keys) {
        if !accepted.contains(&name.as_str()) {
            return Err(fake_query(&trf(
                Msg::MongoUnknownOption,
                &[
                    ("op", &op.name()),
                    ("name", name),
                    ("list", &accepted.join(", ")),
                ],
            )));
        }
    }
    let Some(options) = op.options() else {
        return Ok(());
    };
    check_option_values(options)?;
    let new = options.get_bool("returnNewDocument").ok();
    let named = options.get_str("returnDocument").ok();
    if new.zip(named).is_some_and(|(n, d)| n != (d == "after")) {
        return Err(fake_query(tr(Msg::MongoReturnDocumentConflict)));
    }
    Ok(())
}

/// Whether `options` have a `readConcern`, which no operation of a transaction takes.
fn has_concern(options: &Document) -> bool {
    options.contains_key("readConcern")
}

/// Refuses an option the fake cannot honor, or of a type the driver does not take.
fn check_option_values(options: &Document) -> Result<(), DbError> {
    for (name, value) in options {
        let supported = match name.as_str() {
            "comment" => true,
            "upsert"
            | "ordered"
            | "returnNewDocument"
            | "bypassDocumentValidation"
            | "allowDiskUse"
            | "allowPartialResults"
            | "noCursorTimeout" => matches!(value, Bson::Boolean(_)),
            "maxTimeMS" | "batchSize" => as_f64(value).is_some_and(|n| n >= 0.0),
            "hint" => matches!(value, Bson::String(_) | Bson::Document(_)),
            "writeConcern" | "readConcern" | "sort" | "projection" => {
                matches!(value, Bson::Document(_))
            }
            "returnDocument" => matches!(value.as_str(), Some("before" | "after")),
            _ => false,
        };
        if !supported {
            return Err(fake_query(&format!("fake: unsupported option {name}")));
        }
    }
    Ok(())
}

/// The database and collection a `$out` stage names, run from `db`.
fn out_target(db: &str, stage: Option<&Document>) -> Result<(String, String), DbError> {
    let target = stage.filter(|s| s.len() == 1).and_then(|s| s.get("$out"));
    match target {
        Some(Bson::String(coll)) => Ok((db.to_owned(), coll.clone())),
        Some(Bson::Document(d)) if d.len() == 2 => match (d.get_str("db"), d.get_str("coll")) {
            (Ok(db), Ok(coll)) => Ok((db.to_owned(), coll.to_owned())),
            _ => Err(fake_query("fake: unsupported stage")),
        },
        _ => Err(fake_query("fake: unsupported stage")),
    }
}

/// The line `op` leaves in the operations, and the collection it writes to, if it names one.
#[allow(clippy::type_complexity)]
fn describe_write(op: &WriteOp) -> Result<(String, Option<(String, String)>), DbError> {
    let target = match op {
        WriteOp::InsertOne { ns, .. }
        | WriteOp::InsertMany { ns, .. }
        | WriteOp::Update { ns, .. }
        | WriteOp::Replace { ns, .. }
        | WriteOp::Delete { ns, .. }
        | WriteOp::FindAndModify { ns, .. }
        | WriteOp::Drop { ns } => (ns.db.clone(), ns.coll.clone()),
        WriteOp::Aggregate { db, pipeline, .. } => {
            let (db, coll) = out_target(db, pipeline.last())?;
            let line = format!("out {db}.{coll}");
            return Ok((line, Some((db, coll))));
        }
        WriteOp::Command { db, cmd } => {
            let name = op.name();
            let target = match name {
                "create" | "createIndexes" | "dropIndexes" => {
                    cmd.get_str(name).ok().map(|c| (db.clone(), c.to_owned()))
                }
                "renameCollection" => cmd
                    .get_str(name)
                    .ok()
                    .and_then(|ns| ns.split_once('.'))
                    .map(|(d, c)| (d.to_owned(), c.to_owned())),
                _ => None,
            };
            return Ok((format!("command {db} {name}"), target));
        }
    };
    let line = format!("{} {}.{}", op.name(), target.0, target.1);
    Ok((line, Some(target)))
}

/// What changes a document: update operators or a whole replacement.
#[derive(Clone, Copy)]
enum Modify<'a> {
    Operators(&'a Document),
    Replacement(&'a Document),
}

fn plain_key(key: &str) -> bool {
    !key.contains('.') && !key.starts_with('$')
}

fn immutable_id() -> DbError {
    fake_query("Performing an update on the path '_id' would modify the immutable field '_id'")
}

impl<'a> Modify<'a> {
    fn update(update: &'a UpdateSpec) -> Result<Self, DbError> {
        match update {
            UpdateSpec::Document(d) => {
                let mut seen: Vec<&str> = Vec::new();
                let supported = !d.is_empty()
                    && d.iter().all(|(op, fields)| {
                        matches!(op.as_str(), "$set" | "$inc" | "$unset")
                            && fields.as_document().is_some_and(|fields| {
                                fields.iter().all(|(k, v)| {
                                    let new = !seen.contains(&k.as_str());
                                    seen.push(k);
                                    new && plain_key(k) && (op != "$inc" || as_f64(v).is_some())
                                })
                            })
                    });
                if supported {
                    Ok(Modify::Operators(d))
                } else {
                    Err(fake_query("fake: unsupported update"))
                }
            }
            UpdateSpec::Pipeline(_) => Err(fake_query("fake: unsupported update")),
        }
    }

    fn replacement(replacement: &'a Document) -> Result<Self, DbError> {
        if replacement.keys().any(|k| k.starts_with('$')) {
            return Err(fake_query("fake: unsupported replacement"));
        }
        Ok(Modify::Replacement(replacement))
    }

    /// `doc` as it is after the change; its `_id`, if it has one, stays.
    fn apply(self, doc: &Document) -> Result<Document, DbError> {
        let old_id = doc.get("_id");
        let new = match self {
            Modify::Replacement(r) => {
                let mut new = Document::new();
                if let Some(id) = old_id.or_else(|| r.get("_id")) {
                    new.insert("_id", id.clone());
                }
                if old_id
                    .zip(r.get("_id"))
                    .is_some_and(|(a, b)| !bson_eq(a, b))
                {
                    return Err(immutable_id());
                }
                for (k, v) in r.iter().filter(|(k, _)| *k != "_id") {
                    new.insert(k, v.clone());
                }
                new
            }
            Modify::Operators(update) => {
                let mut new = doc.clone();
                for (op, fields) in update {
                    for (k, v) in fields.as_document().into_iter().flatten() {
                        match op.as_str() {
                            "$set" => {
                                new.insert(k, v.clone());
                            }
                            "$inc" => {
                                let sum = add(new.get(k), v)?;
                                new.insert(k, sum);
                            }
                            _ => {
                                new.remove(k);
                            }
                        }
                    }
                }
                // Unlike a replacement, operators may not even change the type of a number.
                if old_id.is_some_and(|old| new.get("_id").is_none_or(|id| !same_value(old, id))) {
                    return Err(immutable_id());
                }
                new
            }
        };
        Ok(new)
    }
}

/// `$inc`: the wider of the two number types, as the server keeps it.
fn add(old: Option<&Bson>, by: &Bson) -> Result<Bson, DbError> {
    let int = |b: &Bson| match b {
        Bson::Int32(n) => Some(i64::from(*n)),
        Bson::Int64(n) => Some(*n),
        _ => None,
    };
    let Some(old) = old else {
        return Ok(by.clone());
    };
    let (Some(x), Some(y)) = (as_f64(old), as_f64(by)) else {
        return Err(fake_query("fake: unsupported update: $inc of a non-number"));
    };
    Ok(match (int(old), int(by)) {
        (Some(a), Some(b)) => {
            let sum = a
                .checked_add(b)
                .ok_or_else(|| fake_query("fake: unsupported update: $inc overflows"))?;
            match (old, by, i32::try_from(sum)) {
                (Bson::Int32(_), Bson::Int32(_), Ok(small)) => Bson::Int32(small),
                _ => Bson::Int64(sum),
            }
        }
        _ => Bson::Double(x + y),
    })
}

/// `doc` with `_id` first, as the server stores it, and a new one when it has none.
fn with_id(doc: Document) -> Result<Document, DbError> {
    let id = match doc.get("_id") {
        Some(Bson::Array(_) | Bson::RegularExpression(_) | Bson::Undefined) => {
            return Err(fake_query("fake: unsupported _id"))
        }
        Some(id) => id.clone(),
        None => Bson::ObjectId(ObjectId::new()),
    };
    let mut out = doc! {"_id": id};
    out.extend(doc.into_iter().filter(|(k, _)| k != "_id"));
    Ok(out)
}

/// The document an upsert inserts: the filter's equalities (only its `_id` for a
/// replacement), then the change.
fn upserted(filter: &Document, change: Modify<'_>) -> Result<Document, DbError> {
    let seed = match change {
        Modify::Operators(_) => filter.clone(),
        Modify::Replacement(_) => filter
            .iter()
            .filter(|(k, _)| *k == "_id")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    };
    with_id(change.apply(&seed)?)
}

fn duplicate_key(db: &str, coll: &str, id: &Bson) -> DbError {
    fake_query(&format!(
        "E11000 duplicate key error collection: {db}.{coll} index: _id_ dup key: {{ _id: {id} }}"
    ))
}

fn default_index() -> Document {
    doc! {"v": 2, "key": {"_id": 1}, "name": "_id_"}
}

fn is_unique(index: &Document) -> bool {
    index.get("unique").is_some_and(truthy)
}

impl DocsData {
    fn coll(&self, db: &str, coll: &str) -> Option<&DocColl> {
        self.colls.iter().find(|c| c.db == db && c.name == coll)
    }

    fn docs_of(&self, db: &str, coll: &str) -> Vec<Document> {
        self.coll(db, coll)
            .map(|c| c.docs.clone())
            .unwrap_or_default()
    }

    /// Like [`DocsData::docs_of`], for a read: a view made by a command has no answer.
    fn read(&self, db: &str, coll: &str) -> Result<Vec<Document>, DbError> {
        if self.coll(db, coll).is_some_and(|c| c.unreadable) {
            return Err(fake_query("fake: unsupported view read"));
        }
        Ok(self.docs_of(db, coll))
    }

    /// The documents of `db.coll`, which is created when it is not there.
    fn docs_mut(&mut self, db: &str, coll: &str) -> &mut Vec<Document> {
        let found = self.colls.iter().position(|c| c.db == db && c.name == coll);
        let at = found.unwrap_or_else(|| {
            self.colls.push(DocColl::new(db, coll, Vec::new()));
            self.colls.len() - 1
        });
        &mut self.colls[at].docs
    }

    fn indexes_of(&self, db: &str, coll: &str) -> Vec<Document> {
        self.indexes
            .iter()
            .find(|(d, c, _)| d == db && c == coll)
            .map_or_else(|| vec![default_index()], |(_, _, docs)| docs.clone())
    }

    fn set_indexes(&mut self, db: &str, coll: &str, docs: Vec<Document>) {
        self.indexes.retain(|(d, c, _)| !(d == db && c == coll));
        self.indexes.push((db.to_owned(), coll.to_owned(), docs));
    }

    /// Removes `db.coll` and its indexes; whether it existed.
    fn remove(&mut self, db: &str, coll: &str) -> bool {
        let existed = self.coll(db, coll).is_some();
        self.colls.retain(|c| !(c.db == db && c.name == coll));
        self.indexes.retain(|(d, c, _)| !(d == db && c == coll));
        existed
    }

    fn check_not_view(&self, db: &str, coll: &str) -> Result<(), DbError> {
        if self.coll(db, coll).is_some_and(|c| c.view) {
            return Err(fake_query("fake: unsupported write to a view"));
        }
        Ok(())
    }

    /// Refuses to write documents to a view or under a unique index the fake would not
    /// enforce.
    fn check_writable(&self, db: &str, coll: &str) -> Result<(), DbError> {
        self.check_not_view(db, coll)?;
        let unique = self
            .indexes_of(db, coll)
            .iter()
            .any(|i| is_unique(i) && i.get_str("name").ok() != Some("_id_"));
        if unique {
            return Err(fake_query("fake: unsupported unique index"));
        }
        Ok(())
    }

    /// Where the documents `filter` matches are, in the order of `sort`.
    fn matching(
        &self,
        db: &str,
        coll: &str,
        filter: &Document,
        sort: Option<&Document>,
    ) -> Result<Vec<usize>, DbError> {
        let docs = self.coll(db, coll).map_or(&[][..], |c| &c.docs);
        check_filter_over(filter, docs)?;
        let mut found: Vec<usize> = (0..docs.len())
            .filter(|i| matches_filter(&docs[*i], filter))
            .collect();
        let Some(sort) = sort.filter(|s| !s.is_empty()) else {
            return Ok(found);
        };
        let unsupported = || fake_query("fake: unsupported sort");
        let (key, dir) = sort.iter().next().ok_or_else(unsupported)?;
        let dir = as_f64(dir).filter(|n| n.abs() == 1.0);
        let values = || found.iter().filter_map(|i| docs[*i].get(key));
        let comparable =
            values().all(|v| as_f64(v).is_some()) || values().all(|v| matches!(v, Bson::String(_)));
        if sort.len() != 1 || !plain_key(key) || dir.is_none() || !comparable {
            return Err(unsupported());
        }
        found.sort_by(|a, b| {
            let order = sort_cmp(docs[*a].get(key), docs[*b].get(key));
            if dir == Some(-1.0) {
                order.reverse()
            } else {
                order
            }
        });
        Ok(found)
    }

    /// Inserts a document that has its `_id`.
    fn insert(&mut self, db: &str, coll: &str, doc: Document) -> Result<Bson, DbError> {
        let id = doc.get("_id").cloned().unwrap_or(Bson::Null);
        let docs = self.docs_mut(db, coll);
        if docs
            .iter()
            .any(|d| d.get("_id").is_some_and(|have| bson_eq(have, &id)))
        {
            return Err(duplicate_key(db, coll, &id));
        }
        docs.push(doc);
        if self.overflows(db, coll) {
            self.docs_mut(db, coll).pop();
            return Err(fake_query("fake: unsupported write past a capped size"));
        }
        Ok(id)
    }

    /// Whether `db.coll` is capped and holds more than its size.
    fn overflows(&self, db: &str, coll: &str) -> bool {
        let size = |d: &Document| bson::serialize_to_vec(d).map_or(f64::MAX, |b| b.len() as f64);
        self.coll(db, coll).is_some_and(|c| {
            c.cap()
                .is_some_and(|cap| c.docs.iter().map(size).sum::<f64>() > cap)
        })
    }

    /// Refuses to change the documents of a capped collection, which may outgrow it.
    fn check_not_capped(&self, db: &str, coll: &str) -> Result<(), DbError> {
        if self.coll(db, coll).is_some_and(|c| c.cap().is_some()) {
            return Err(fake_query(
                "fake: unsupported change in a capped collection",
            ));
        }
        Ok(())
    }

    /// `updateOne`, `updateMany` and `replaceOne`.
    fn modify(
        &mut self,
        db: &str,
        coll: &str,
        filter: &Document,
        change: Modify<'_>,
        many: bool,
        upsert: bool,
    ) -> Result<WriteReply, DbError> {
        self.check_writable(db, coll)?;
        self.check_not_capped(db, coll)?;
        let mut found = self.matching(db, coll, filter, None)?;
        if !many {
            found.truncate(1);
        }
        let mut upserted_id = None;
        let mut modified = 0;
        if found.is_empty() {
            if upsert {
                upserted_id = Some(self.insert(db, coll, upserted(filter, change)?)?);
            }
        } else {
            let docs = self.docs_mut(db, coll);
            let changed = found
                .iter()
                .map(|i| Ok((*i, change.apply(&docs[*i])?)))
                .collect::<Result<Vec<_>, DbError>>()?;
            for (i, new) in changed {
                if !same_doc(&docs[i], &new) {
                    docs[i] = new;
                    modified += 1;
                }
            }
        }
        Ok(WriteReply::Updated {
            matched: found.len() as u64,
            modified,
            upserted_id,
        })
    }

    /// `findOneAnd*`.
    fn find_and_modify(
        &mut self,
        db: &str,
        coll: &str,
        filter: &Document,
        change: &Change,
        options: &Document,
    ) -> Result<Option<Document>, DbError> {
        let change = match change {
            Change::Update(update) => Some(Modify::update(update)?),
            Change::Replace(replacement) => Some(Modify::replacement(replacement)?),
            Change::Delete => None,
        };
        let projection = options.get_document("projection").ok();
        if let Some(p) = projection {
            check_projection(p)?;
        }
        match change {
            Some(_) => {
                self.check_writable(db, coll)?;
                self.check_not_capped(db, coll)?;
            }
            None => self.check_not_view(db, coll)?,
        }
        let sort = options.get_document("sort").ok();
        let found = self.matching(db, coll, filter, sort)?.first().copied();
        let after = options.get_str("returnDocument").ok() == Some("after")
            || options.get_bool("returnNewDocument").ok() == Some(true);
        let upsert = options.get_bool("upsert").ok() == Some(true);
        let returned = match (found, change) {
            (Some(i), None) => Some(self.docs_mut(db, coll).remove(i)),
            (Some(i), Some(change)) => {
                let docs = self.docs_mut(db, coll);
                let new = change.apply(&docs[i])?;
                let old = std::mem::replace(&mut docs[i], new.clone());
                Some(if after { new } else { old })
            }
            (None, Some(change)) if upsert => {
                let new = upserted(filter, change)?;
                self.insert(db, coll, new.clone())?;
                after.then_some(new)
            }
            (None, _) => None,
        };
        Ok(match projection {
            Some(p) => returned.map(|d| project(d, p)),
            None => returned,
        })
    }

    fn insert_many(
        &mut self,
        db: &str,
        coll: &str,
        docs: Vec<Document>,
        ordered: bool,
    ) -> Result<WriteReply, WriteError> {
        self.check_writable(db, coll)?;
        if docs.is_empty() {
            return Err(fake_query("fake: unsupported insertMany of no documents").into());
        }
        let docs = docs
            .into_iter()
            .map(with_id)
            .collect::<Result<Vec<_>, _>>()?;
        let mut ids = Vec::new();
        let mut failed = None;
        for doc in docs {
            match self.insert(db, coll, doc) {
                Ok(id) => ids.push(id),
                Err(e) => {
                    failed.get_or_insert(e);
                    if ordered {
                        break;
                    }
                }
            }
        }
        match failed {
            None => Ok(WriteReply::InsertedMany(ids)),
            Some(error) => Err(WriteError {
                error,
                applied: !ids.is_empty(),
                refused: false,
                inserted: ids.len() as u64,
                counted: true,
                code: None,
            }),
        }
    }

    /// Runs a write whose options [`check_options`] took.
    fn write(&mut self, op: WriteOp, oversample: bool) -> Result<WriteReply, WriteError> {
        let reply = match op {
            WriteOp::InsertOne { ns, doc, .. } => {
                self.check_writable(&ns.db, &ns.coll)?;
                let id = self.insert(&ns.db, &ns.coll, with_id(doc)?)?;
                WriteReply::InsertedOne(id)
            }
            WriteOp::InsertMany { ns, docs, options } => {
                let ordered = options.get_bool("ordered").ok() != Some(false);
                return self.insert_many(&ns.db, &ns.coll, docs, ordered);
            }
            WriteOp::Update {
                ns,
                filter,
                update,
                many,
                options,
            } => {
                let change = Modify::update(&update)?;
                let upsert = options.get_bool("upsert").ok() == Some(true);
                self.modify(&ns.db, &ns.coll, &filter, change, many, upsert)?
            }
            WriteOp::Replace {
                ns,
                filter,
                replacement,
                options,
            } => {
                let change = Modify::replacement(&replacement)?;
                let upsert = options.get_bool("upsert").ok() == Some(true);
                self.modify(&ns.db, &ns.coll, &filter, change, false, upsert)?
            }
            WriteOp::Delete {
                ns, filter, many, ..
            } => {
                self.check_not_view(&ns.db, &ns.coll)?;
                let mut found = self.matching(&ns.db, &ns.coll, &filter, None)?;
                if !many {
                    found.truncate(1);
                }
                for i in found.iter().rev() {
                    self.docs_mut(&ns.db, &ns.coll).remove(*i);
                }
                WriteReply::Deleted(found.len() as u64)
            }
            WriteOp::FindAndModify {
                ns,
                filter,
                change,
                options,
            } => WriteReply::Found(
                self.find_and_modify(&ns.db, &ns.coll, &filter, &change, &options)?,
            ),
            WriteOp::Aggregate {
                db,
                coll,
                mut pipeline,
                ..
            } => {
                let (to_db, to_coll) = out_target(&db, pipeline.pop().as_ref())?;
                let Some(from) = coll else {
                    return Err(fake_query("fake: unsupported stage").into());
                };
                self.check_writable(&to_db, &to_coll)?;
                self.check_not_capped(&to_db, &to_coll)?;
                let docs = run_pipeline(self.read(&db, &from)?, &pipeline, oversample)?
                    .into_iter()
                    .map(with_id)
                    .collect::<Result<Vec<_>, _>>()?;
                *self.docs_mut(&to_db, &to_coll) = docs;
                WriteReply::Ran
            }
            WriteOp::Drop { ns } => WriteReply::Dropped(self.remove(&ns.db, &ns.coll)),
            WriteOp::Command { db, cmd } => {
                self.command(&db, &cmd)?;
                WriteReply::Command(doc! {"ok": 1.0})
            }
        };
        Ok(reply)
    }

    /// The effect of a command on the collections and indexes.
    fn command(&mut self, db: &str, cmd: &Document) -> Result<(), DbError> {
        let unsupported = || fake_query("fake: unsupported command");
        let name = cmd.keys().next().ok_or_else(unsupported)?.as_str();
        if name.starts_with("fakeAdmin") {
            return Ok(());
        }
        let takes: &[&str] = match name {
            "create" => &["viewOn", "pipeline", "capped", "size"],
            "createIndexes" => &["indexes"],
            "dropIndexes" => &["index"],
            "renameCollection" => &["to", "dropTarget"],
            "dropDatabase" => &[],
            _ => return Err(unsupported()),
        };
        if let Some(key) = cmd
            .keys()
            .skip(1)
            .find(|k| !takes.contains(&k.as_str()) && *k != "comment" && *k != "writeConcern")
        {
            return Err(fake_query(&format!(
                "fake: unsupported command option {key}"
            )));
        }
        match name {
            "create" => {
                let coll = cmd.get_str(name).map_err(|_| unsupported())?;
                if cmd.contains_key("pipeline") && !cmd.contains_key("viewOn") {
                    return Err(unsupported());
                }
                let size = cmd.get("size").and_then(as_f64).filter(|n| *n > 0.0);
                let options = match (cmd.get("capped"), cmd.get("size"), size) {
                    (None, None, _) => Document::new(),
                    (Some(Bson::Boolean(true)), Some(size), Some(_))
                        if !cmd.contains_key("viewOn") =>
                    {
                        doc! {"capped": true, "size": size.clone()}
                    }
                    _ => return Err(fake_query("fake: unsupported create options")),
                };
                if self.coll(db, coll).is_some() {
                    return Err(fake_query(&format!(
                        "Collection {db}.{coll} already exists."
                    )));
                }
                self.docs_mut(db, coll);
                if let Some(c) = self.colls.last_mut() {
                    c.options = options;
                    c.view = cmd.contains_key("viewOn");
                    c.unreadable = c.view;
                }
            }
            "createIndexes" => {
                let coll = cmd.get_str(name).map_err(|_| unsupported())?;
                self.create_indexes(db, coll, cmd.get_array("indexes").ok())?;
            }
            "dropIndexes" => {
                let coll = cmd.get_str(name).map_err(|_| unsupported())?;
                self.drop_indexes(db, coll, cmd.get("index").ok_or_else(unsupported)?)?;
            }
            "renameCollection" => self.rename(db, cmd)?,
            _ => {
                self.colls.retain(|c| c.db != db);
                self.indexes.retain(|(d, _, _)| d != db);
            }
        }
        Ok(())
    }

    fn create_indexes(
        &mut self,
        db: &str,
        coll: &str,
        specs: Option<&Vec<Bson>>,
    ) -> Result<(), DbError> {
        let unsupported = || fake_query("fake: unsupported index");
        self.check_not_view(db, coll)?;
        let mut indexes = self.indexes_of(db, coll);
        for spec in specs.filter(|s| !s.is_empty()).ok_or_else(unsupported)? {
            let spec = spec.as_document().ok_or_else(unsupported)?;
            let (Ok(key), Ok(name)) = (spec.get_document("key"), spec.get_str("name")) else {
                return Err(unsupported());
            };
            let same_keys = |i: &Document| i.get_document("key").is_ok_and(|k| same_key(k, key));
            let clash = indexes
                .iter()
                .find(|i| i.get_str("name").ok() == Some(name) || same_keys(i));
            if let Some(old) = clash {
                // Asking again for the very index that is there changes nothing.
                let options = |d: &Document| d.keys().filter(|k| *k != "v").count();
                let same = options(old) == options(spec)
                    && same_keys(old)
                    && spec
                        .iter()
                        .filter(|(k, _)| *k != "v" && *k != "key")
                        .all(|(k, v)| old.get(k).is_some_and(|have| bson_eq(have, v)));
                if !same {
                    return Err(fake_query("fake: unsupported index conflict"));
                }
                continue;
            }
            if is_unique(spec) && !self.docs_of(db, coll).is_empty() {
                return Err(fake_query("fake: unsupported unique index"));
            }
            let mut index = doc! {"v": 2};
            index.extend(spec.clone());
            indexes.push(index);
        }
        self.docs_mut(db, coll);
        self.set_indexes(db, coll, indexes);
        Ok(())
    }

    /// `index` is a name, a key, a list of names or `"*"` (every index but `_id_`).
    fn drop_indexes(&mut self, db: &str, coll: &str, index: &Bson) -> Result<(), DbError> {
        if self.coll(db, coll).is_none() {
            return Err(fake_query(&format!("ns not found {db}.{coll}")));
        }
        self.check_not_view(db, coll)?;
        let mut indexes = self.indexes_of(db, coll);
        let wanted = match index {
            Bson::Array(names) => names.clone(),
            one => vec![one.clone()],
        };
        for want in wanted {
            if want.as_str() == Some("*") {
                indexes.retain(|i| i.get_str("name").ok() == Some("_id_"));
                continue;
            }
            let at = indexes
                .iter()
                .position(|i| match &want {
                    Bson::String(name) => i.get_str("name").ok() == Some(name.as_str()),
                    Bson::Document(key) => i.get_document("key").is_ok_and(|k| same_key(k, key)),
                    _ => false,
                })
                .ok_or_else(|| fake_query(&format!("index not found with name [{want}]")))?;
            if indexes[at].get_str("name").ok() == Some("_id_") {
                return Err(fake_query("cannot drop _id index"));
            }
            indexes.remove(at);
        }
        self.set_indexes(db, coll, indexes);
        Ok(())
    }

    fn rename(&mut self, db: &str, cmd: &Document) -> Result<(), DbError> {
        let unsupported = || fake_query("fake: unsupported command");
        let ns = |key: &str| cmd.get_str(key).ok().and_then(|ns| ns.split_once('.'));
        let (Some(from), Some(to), "admin") = (ns("renameCollection"), ns("to"), db) else {
            return Err(unsupported());
        };
        if self.coll(from.0, from.1).is_none() {
            return Err(fake_query("source namespace does not exist"));
        }
        if from == to || self.coll(from.0, from.1).is_some_and(|c| c.view) {
            return Err(unsupported());
        }
        if self.coll(to.0, to.1).is_some() {
            if cmd.get_bool("dropTarget").ok() != Some(true) {
                return Err(fake_query("target namespace exists"));
            }
            self.remove(to.0, to.1);
        }
        for c in &mut self.colls {
            if c.db == from.0 && c.name == from.1 {
                (c.db, c.name) = (to.0.to_owned(), to.1.to_owned());
            }
        }
        for (d, c, _) in &mut self.indexes {
            if d == from.0 && c == from.1 {
                (*d, *c) = (to.0.to_owned(), to.1.to_owned());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::mongo::writes::Ns;
    use std::time::Duration;

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_find_filters_sorts_and_pages() {
        let server = register_fake_docs(
            FakeDocs::new("fake://docs-find").collection(
                "loja",
                "p",
                (1..=5)
                    .map(|n| doc! {"_id": n, "par": n % 2 == 0})
                    .collect(),
            ),
        );
        let b = fake_docs_backend("fake://docs-find").unwrap();
        let spec = FindSpec {
            filter: doc! {"par": false},
            sort: Some(doc! {"_id": -1}),
            skip: Some(1),
            limit: Some(5),
            ..Default::default()
        };
        let req = CursorRequest::Find {
            db: "loja".into(),
            coll: "p".into(),
            spec,
        };
        let mut cur = b.open_cursor(&req, false, "dbtui:t:1").await.unwrap();
        assert_eq!(
            cur.next_batch(1).await.unwrap(),
            vec![doc! {"_id": 3, "par": false}]
        );
        assert_eq!(
            cur.next_batch(10).await.unwrap(),
            vec![doc! {"_id": 1, "par": false}]
        );
        assert!(cur.next_batch(10).await.unwrap().is_empty());
        drop(cur);
        assert_eq!(server.ops(), ["find loja.p", "close loja.p"]);
        assert_eq!(server.comments(), ["dbtui:t:1"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_counts_lists_and_kills() {
        let server = register_fake_docs(
            FakeDocs::new("fake://docs-misc")
                .collection(
                    "loja",
                    "a",
                    vec![doc! {"k": 1}, doc! {"k": 1}, doc! {"k": 2}],
                )
                .view("loja", "v"),
        );
        let b = fake_docs_backend("fake://docs-misc").unwrap();
        assert_eq!(
            b.count_documents("loja", "a", doc! {"k": 1}, None, None, &doc! {}, false, "c")
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            b.distinct("loja", "a", "k", doc! {}, &doc! {}, false, "c")
                .await
                .unwrap(),
            vec![Bson::Int32(1), Bson::Int32(2)]
        );
        let names: Vec<_> = b
            .list_collections("loja", "c")
            .await
            .unwrap()
            .iter()
            .map(|d| d.get_str("name").unwrap().to_string())
            .collect();
        assert_eq!(names, ["a", "v"]);
        assert_eq!(b.list_databases("c").await.unwrap()[0].name, "loja");
        assert_eq!(b.kill_ops("dbtui:t:9").await.unwrap(), 0);
        assert_eq!(server.killed(), ["dbtui:t:9"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_pipeline_projection_commands_and_denials() {
        let server = register_fake_docs(
            FakeDocs::new("fake://docs-pipe")
                .version("7.0.1")
                .collection(
                    "d",
                    "c",
                    (1..=4)
                        .map(|n| doc! {"_id": n, "x": n * 10, "y": "z"})
                        .collect(),
                )
                .deny_list_databases(),
        );
        let b = fake_docs_backend("fake://docs-pipe").unwrap();
        assert_eq!(b.server_version().await.unwrap(), "7.0.1");
        let agg = CursorRequest::Aggregate {
            db: "d".into(),
            coll: Some("c".into()),
            pipeline: vec![doc! {"$match": {"y": "z"}}, doc! {"$limit": 2}],
            batch_size: None,
            max_time_ms: None,
            hint: None,
            options: doc! {},
        };
        let mut cur = b.open_cursor(&agg, false, "k").await.unwrap();
        assert_eq!(cur.next_batch(10).await.unwrap().len(), 2);
        let bad = CursorRequest::Aggregate {
            db: "d".into(),
            coll: Some("c".into()),
            pipeline: vec![doc! {"$group": {"_id": 1}}],
            batch_size: None,
            max_time_ms: None,
            hint: None,
            options: doc! {},
        };
        let err = b.open_cursor(&bad, false, "k").await.err().unwrap();
        assert!(err.to_string().contains("fake: unsupported stage"), "{err}");
        let spec = FindSpec {
            projection: Some(doc! {"x": 1, "_id": 0}),
            limit: Some(1),
            ..Default::default()
        };
        let find = CursorRequest::Find {
            db: "d".into(),
            coll: "c".into(),
            spec,
        };
        let mut cur = b.open_cursor(&find, false, "k").await.unwrap();
        assert_eq!(cur.next_batch(10).await.unwrap(), vec![doc! {"x": 10}]);
        let ping = b.run_command("d", doc! {"ping": 1}).await.unwrap();
        assert_eq!(ping.get("ok"), Some(&Bson::Int32(1)));
        assert!(b.run_command("d", doc! {"drop": "c"}).await.is_err());
        assert!(b.list_databases("k").await.is_err());
        assert!(server.ops().contains(&"command d ping".to_string()));
        assert!(server.ops().contains(&"listDatabases".to_string()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_equality_on_an_array_field() {
        register_fake_docs(FakeDocs::new("fake://docs-array").collection(
            "loja",
            "p",
            vec![
                doc! {"_id": 1, "tags": ["x", "y"]},
                doc! {"_id": 2, "tags": "x"},
            ],
        ));
        let b = fake_docs_backend("fake://docs-array").unwrap();
        let err = b
            .count_documents(
                "loja",
                "p",
                doc! {"tags": "x"},
                None,
                None,
                &doc! {},
                false,
                "c",
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("fake: unsupported filter"),
            "{err}"
        );
        // A field that is never an array still filters.
        assert_eq!(
            b.count_documents(
                "loja",
                "p",
                doc! {"_id": 2},
                None,
                None,
                &doc! {},
                false,
                "c"
            )
            .await
            .unwrap(),
            1
        );
        let err = b
            .distinct("loja", "p", "_id", doc! {"tags": "x"}, &doc! {}, false, "c")
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("fake: unsupported filter"),
            "{err}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_counts_batches_per_namespace() {
        let docs: Vec<Document> = (0..250).map(|i| doc! {"_id": i}).collect();
        let srv =
            register_fake_docs(FakeDocs::new("fake://docs-batches").collection("loja", "p", docs));
        let b = fake_docs_backend("fake://docs-batches").unwrap();
        let req = CursorRequest::Find {
            db: "loja".into(),
            coll: "p".into(),
            spec: FindSpec::default(),
        };
        let mut stream = b.open_cursor(&req, false, "c").await.unwrap();
        assert_eq!(stream.next_batch(100).await.unwrap().len(), 100);
        assert_eq!(stream.next_batch(100).await.unwrap().len(), 100);
        assert_eq!(srv.batches("loja.p"), 2);
        assert_eq!(srv.batches("loja.q"), 0);
        drop(stream);
        assert_eq!(srv.ops(), ["find loja.p", "close loja.p"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_what_it_cannot_answer() {
        register_fake_docs(FakeDocs::new("fake://docs-strict").collection(
            "loja",
            "p",
            vec![doc! {"_id": 1, "a": {"b": 1}}],
        ));
        let b = fake_docs_backend("fake://docs-strict").unwrap();
        for filter in [
            doc! {"a": {"$gt": 1}},
            doc! {"$or": [{"a": 1}]},
            doc! {"a.b": 1},
            doc! {"a": null},
            doc! {"a": Bson::RegularExpression(bson::Regex {
                pattern: "^x".try_into().unwrap(),
                options: "".try_into().unwrap(),
            })},
            doc! {"a": [1, 2]},
        ] {
            let spec = FindSpec {
                filter: filter.clone(),
                ..Default::default()
            };
            let req = CursorRequest::Find {
                db: "loja".into(),
                coll: "p".into(),
                spec,
            };
            let err = b
                .open_cursor(&req, false, "c")
                .await
                .err()
                .expect("refused");
            assert!(
                err.to_string().contains("fake: unsupported filter"),
                "{filter}: {err}"
            );
            let err = b
                .count_documents(
                    "loja",
                    "p",
                    filter.clone(),
                    None,
                    None,
                    &doc! {},
                    false,
                    "c",
                )
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("fake: unsupported filter"),
                "{filter}: {err}"
            );
        }
        for projection in [doc! {"a.b": 1}, doc! {"a": {"$slice": 1}}] {
            let spec = FindSpec {
                projection: Some(projection.clone()),
                ..Default::default()
            };
            let req = CursorRequest::Find {
                db: "loja".into(),
                coll: "p".into(),
                spec,
            };
            let err = b
                .open_cursor(&req, false, "c")
                .await
                .err()
                .expect("refused");
            assert!(
                err.to_string().contains("fake: unsupported projection"),
                "{projection}"
            );
        }
        // Equality on a plain subdocument is still understood.
        let spec = FindSpec {
            filter: doc! {"a": {"b": 1}},
            ..Default::default()
        };
        let req = CursorRequest::Find {
            db: "loja".into(),
            coll: "p".into(),
            spec,
        };
        assert_eq!(
            b.open_cursor(&req, false, "c")
                .await
                .unwrap()
                .next_batch(9)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_sample_indexes_and_failures() {
        let server = register_fake_docs(
            FakeDocs::new("fake://docs-sample")
                .collection(
                    "loja",
                    "p",
                    (1..=5).map(|n| doc! {"_id": n, "k": n}).collect(),
                )
                .indexes(
                    "loja",
                    "p",
                    vec![doc! {"v": 2, "key": {"k": 1}, "name": "k_1", "unique": true}],
                )
                .collection("loja", "q", vec![doc! {"_id": 1}])
                .fail_aggregate(
                    "loja",
                    "q",
                    DbError::Query {
                        message: "boom".into(),
                        position: None,
                    },
                ),
        );
        let b = fake_docs_backend("fake://docs-sample").unwrap();
        let sample = CursorRequest::Aggregate {
            db: "loja".into(),
            coll: Some("p".into()),
            pipeline: vec![doc! {"$sample": {"size": 2}}],
            batch_size: Some(2),
            max_time_ms: Some(15_000),
            hint: None,
            options: doc! {},
        };
        let docs = b
            .open_cursor(&sample, false, "c")
            .await
            .unwrap()
            .next_batch(10)
            .await
            .unwrap();
        assert_eq!(docs, vec![doc! {"_id": 1, "k": 1}, doc! {"_id": 2, "k": 2}]);
        assert_eq!(
            b.list_indexes("loja", "p", "c").await.unwrap()[0]
                .get_str("name")
                .unwrap(),
            "k_1"
        );
        let failing = CursorRequest::Aggregate {
            db: "loja".into(),
            coll: Some("q".into()),
            pipeline: vec![doc! {"$sample": {"size": 2}}],
            batch_size: None,
            max_time_ms: None,
            hint: None,
            options: doc! {},
        };
        assert!(b
            .open_cursor(&failing, false, "c")
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("boom"));
        assert_eq!(server.cursor_requests(), vec![sample, failing]);
        let only_id = FindSpec {
            projection: Some(doc! {"_id": 1}),
            ..Default::default()
        };
        let req = CursorRequest::Find {
            db: "loja".into(),
            coll: "p".into(),
            spec: only_id,
        };
        assert_eq!(
            b.open_cursor(&req, false, "c")
                .await
                .unwrap()
                .next_batch(1)
                .await
                .unwrap(),
            vec![doc! {"_id": 1}]
        );
        // A collection without `indexes(..)` keeps the default `_id_` index; a malformed
        // `$sample` is an unsupported stage.
        assert_eq!(
            b.list_indexes("loja", "q", "c").await.unwrap(),
            vec![doc! {"v": 2, "key": {"_id": 1}, "name": "_id_"}]
        );
        let bad = CursorRequest::Aggregate {
            db: "loja".into(),
            coll: Some("p".into()),
            pipeline: vec![doc! {"$sample": {"size": 0}}],
            batch_size: None,
            max_time_ms: None,
            hint: None,
            options: doc! {},
        };
        let err = b.open_cursor(&bad, false, "c").await.err().unwrap();
        assert!(err.to_string().contains("fake: unsupported stage"), "{err}");
    }

    fn ns(coll: &str) -> Ns {
        Ns {
            db: "loja".into(),
            coll: coll.into(),
        }
    }

    fn insert_one(coll: &str, doc: Document) -> WriteOp {
        WriteOp::InsertOne {
            ns: ns(coll),
            doc,
            options: Document::new(),
        }
    }

    fn insert_many(coll: &str, docs: Vec<Document>, options: Document) -> WriteOp {
        WriteOp::InsertMany {
            ns: ns(coll),
            docs,
            options,
        }
    }

    fn update(filter: Document, update: Document, many: bool, options: Document) -> WriteOp {
        WriteOp::Update {
            ns: ns("p"),
            filter,
            update: UpdateSpec::Document(update),
            many,
            options,
        }
    }

    fn find_and(filter: Document, change: Change, options: Document) -> WriteOp {
        WriteOp::FindAndModify {
            ns: ns("p"),
            filter,
            change,
            options,
        }
    }

    fn command(db: &str, cmd: Document) -> WriteOp {
        WriteOp::Command { db: db.into(), cmd }
    }

    fn updated(matched: u64, modified: u64, upserted_id: Option<Bson>) -> WriteReply {
        WriteReply::Updated {
            matched,
            modified,
            upserted_id,
        }
    }

    /// The error of a write that changed nothing, as text.
    async fn refused(b: &Arc<dyn MongoBackend>, op: WriteOp) -> String {
        let name = op.name().to_owned();
        let e = b.write(op, false, "c").await.expect_err(&name);
        assert!(!e.applied && e.inserted == 0, "{name}: {e:?}");
        e.error.to_string()
    }

    fn fake(host: &str, docs: Vec<Document>) -> (FakeDocsServer, Arc<dyn MongoBackend>) {
        let server = register_fake_docs(FakeDocs::new(host).collection("loja", "p", docs));
        (server, fake_docs_backend(host).unwrap())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_write_and_read_back() {
        let (server, b) = fake(
            "fake://docs-write",
            vec![
                doc! {"_id": 1, "k": "a", "n": 1, "x": 1},
                doc! {"_id": 2, "k": "a", "n": 5},
            ],
        );
        let reply = b
            .write(insert_one("p", doc! {"k": "b"}), false, "c1")
            .await
            .unwrap();
        let WriteReply::InsertedOne(Bson::ObjectId(id)) = reply else {
            panic!("{reply:?}")
        };
        assert_eq!(server.docs("loja", "p")[2], doc! {"_id": id, "k": "b"});

        let change = doc! {"$set": {"n": 5}, "$unset": {"x": ""}};
        let op = update(doc! {"k": "a"}, change, true, doc! {});
        // The second document already is as asked.
        assert_eq!(b.write(op, false, "c").await.unwrap(), updated(2, 1, None));
        let op = update(
            doc! {"k": "a"},
            doc! {"$inc": {"n": 2, "m": 1}},
            true,
            doc! {},
        );
        assert_eq!(b.write(op, false, "c").await.unwrap(), updated(2, 2, None));
        assert_eq!(
            server.docs("loja", "p")[..2],
            [
                doc! {"_id": 1, "k": "a", "n": 7, "m": 1},
                doc! {"_id": 2, "k": "a", "n": 7, "m": 1},
            ]
        );

        let op = update(
            doc! {"_id": 9},
            doc! {"$set": {"k": "u"}},
            false,
            doc! {"upsert": true},
        );
        assert_eq!(
            b.write(op, false, "c").await.unwrap(),
            updated(0, 0, Some(Bson::Int32(9)))
        );
        assert_eq!(server.docs("loja", "p")[3], doc! {"_id": 9, "k": "u"});

        let op = WriteOp::Replace {
            ns: ns("p"),
            filter: doc! {"_id": 9},
            replacement: doc! {"z": 1},
            options: doc! {},
        };
        assert_eq!(b.write(op, false, "c").await.unwrap(), updated(1, 1, None));
        assert_eq!(server.docs("loja", "p")[3], doc! {"_id": 9, "z": 1});

        let op = WriteOp::Delete {
            ns: ns("p"),
            filter: doc! {"k": "a"},
            many: false,
            options: doc! {},
        };
        assert_eq!(
            b.write(op, false, "c").await.unwrap(),
            WriteReply::Deleted(1)
        );
        assert_eq!(server.docs("loja", "p")[0].get_i32("_id").ok(), Some(2));

        let op = find_and(
            doc! {"_id": 2},
            Change::Update(UpdateSpec::Document(doc! {"$set": {"n": 0}})),
            doc! {"returnDocument": "after", "projection": {"n": 1}},
        );
        assert_eq!(
            b.write(op, false, "c").await.unwrap(),
            WriteReply::Found(Some(doc! {"_id": 2, "n": 0}))
        );
        let op = find_and(
            doc! {},
            Change::Replace(doc! {"r": true}),
            doc! {"sort": {"_id": -1}, "returnNewDocument": false, "upsert": true},
        );
        // The ObjectId inserted above cannot be ordered against the numbers.
        assert!(refused(&b, op).await.contains("fake: unsupported sort"));
        let op = find_and(doc! {"_id": 9}, Change::Delete, doc! {});
        assert_eq!(
            b.write(op, false, "c").await.unwrap(),
            WriteReply::Found(Some(doc! {"_id": 9, "z": 1}))
        );
        let op = find_and(doc! {"_id": 9}, Change::Delete, doc! {});
        assert_eq!(
            b.write(op, false, "c").await.unwrap(),
            WriteReply::Found(None)
        );

        let out = WriteOp::Aggregate {
            db: "loja".into(),
            coll: Some("p".into()),
            pipeline: vec![doc! {"$match": {"_id": 2}}, doc! {"$out": "q"}],
            options: doc! {},
        };
        assert_eq!(b.write(out, false, "c").await.unwrap(), WriteReply::Ran);
        assert_eq!(
            server.docs("loja", "q"),
            [doc! {"_id": 2, "k": "a", "n": 0, "m": 1}]
        );
        // Reads see what was written.
        assert_eq!(
            b.estimated_count("loja", "q", &doc! {}, "c").await.unwrap(),
            1
        );

        let drop = || WriteOp::Drop { ns: ns("q") };
        assert_eq!(
            b.write(drop(), false, "c").await.unwrap(),
            WriteReply::Dropped(true)
        );
        assert_eq!(
            b.write(drop(), false, "c").await.unwrap(),
            WriteReply::Dropped(false)
        );
        assert!(server.docs("loja", "q").is_empty());

        assert_eq!(server.comments()[0], "c1");
        let ops = server.ops();
        for op in [
            "insertOne loja.p",
            "updateMany loja.p",
            "updateOne loja.p",
            "replaceOne loja.p",
            "deleteOne loja.p",
            "findOneAndUpdate loja.p",
            "findOneAndReplace loja.p",
            "findOneAndDelete loja.p",
            "out loja.q",
            "drop loja.q",
        ] {
            assert!(ops.iter().any(|o| o == op), "{op}: {ops:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_a_duplicate_id() {
        let (server, b) = fake("fake://docs-duplicate", vec![doc! {"_id": 1}]);
        let message = refused(&b, insert_one("p", doc! {"_id": 1.0})).await;
        assert!(message.starts_with("E11000"), "{message}");

        let docs = vec![doc! {"_id": 2}, doc! {"_id": 1}, doc! {"_id": 3}];
        let e = b
            .write(insert_many("p", docs, doc! {}), false, "c")
            .await
            .unwrap_err();
        assert!(matches!(&e.error, DbError::Query { message, .. } if message.contains("E11000")));
        assert_eq!((e.applied, e.inserted), (true, 1));
        assert_eq!(server.docs("loja", "p"), [doc! {"_id": 1}, doc! {"_id": 2}]);

        let docs = vec![doc! {"_id": 1}, doc! {"_id": 3}, doc! {"v": 1, "_id": 4}];
        let e = b
            .write(insert_many("p", docs, doc! {"ordered": false}), false, "c")
            .await
            .unwrap_err();
        assert_eq!((e.applied, e.inserted), (true, 2));
        assert_eq!(server.docs("loja", "p").len(), 4);
        // `_id` goes first, as the server stores it.
        assert_eq!(server.docs("loja", "p")[3].keys().next().unwrap(), "_id");
        let reply = b
            .write(
                insert_many("new", vec![doc! {"_id": 7}], doc! {}),
                false,
                "c",
            )
            .await
            .unwrap();
        assert_eq!(reply, WriteReply::InsertedMany(vec![Bson::Int32(7)]));
        assert_eq!(server.docs("loja", "new"), [doc! {"_id": 7}]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_an_unknown_operator() {
        let seed = vec![doc! {"_id": 1, "a": [1], "s": "x"}];
        let (server, b) = fake("fake://docs-operator", seed.clone());
        for change in [
            doc! {"$push": {"a": 2}},
            doc! {"a": 2},
            doc! {},
            doc! {"$set": {"a.0": 2}},
            doc! {"$set": {"s": 1}, "$unset": {"s": ""}},
            doc! {"$inc": {"s": 1}},
        ] {
            for filter in [doc! {"_id": 1}, doc! {"_id": 8}] {
                // A non-number is only found out on a document.
                if change.contains_key("$inc") && filter == doc! {"_id": 8} {
                    continue;
                }
                let op = update(filter, change.clone(), false, doc! {});
                let message = refused(&b, op).await;
                assert!(message.contains("fake: unsupported update"), "{message}");
            }
        }
        // As the server: the same number of another type is another `_id`.
        for id in [Bson::Int32(2), Bson::Double(1.0), Bson::Int64(1)] {
            let op = update(doc! {}, doc! {"$set": {"_id": id}}, false, doc! {});
            assert!(refused(&b, op).await.contains("immutable field '_id'"));
        }
        let op = update(doc! {}, doc! {"$set": {"_id": 1}}, false, doc! {});
        assert_eq!(b.write(op, false, "c").await.unwrap(), updated(1, 0, None));
        let op = WriteOp::Update {
            ns: ns("p"),
            filter: doc! {},
            update: UpdateSpec::Pipeline(vec![doc! {"$set": {"s": 1}}]),
            many: false,
            options: doc! {},
        };
        assert!(refused(&b, op).await.contains("fake: unsupported update"));
        let op = find_and(doc! {}, Change::Replace(doc! {"$set": {"s": 1}}), doc! {});
        assert!(refused(&b, op)
            .await
            .contains("fake: unsupported replacement"));
        let op = update(
            doc! {"a": {"$gt": 1}},
            doc! {"$set": {"s": 1}},
            true,
            doc! {},
        );
        assert!(refused(&b, op).await.contains("fake: unsupported filter"));
        let op = find_and(doc! {}, Change::Delete, doc! {"sort": {"a.b": 1}});
        assert!(refused(&b, op).await.contains("fake: unsupported sort"));
        let op = update(
            doc! {},
            doc! {"$set": {"s": 1}},
            false,
            doc! {"collation": {}},
        );
        assert!(refused(&b, op).await.contains("fake: unsupported option"));
        let merge = WriteOp::Aggregate {
            db: "loja".into(),
            coll: Some("p".into()),
            pipeline: vec![doc! {"$merge": "q"}],
            options: doc! {},
        };
        assert!(refused(&b, merge).await.contains("fake: unsupported stage"));
        assert_eq!(server.docs("loja", "p"), seed);

        let ran = server.ops().len();
        let op = update(
            doc! {},
            doc! {"$set": {"s": 1}},
            false,
            doc! {"upsret": true},
        );
        let list = options_of(&op).join(", ");
        assert_eq!(
            refused(&b, op).await,
            trf(
                Msg::MongoUnknownOption,
                &[("op", &"updateOne"), ("name", &"upsret"), ("list", &list)]
            )
        );
        assert_eq!(server.ops().len(), ran, "nothing was sent");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_commands_change_collections_and_indexes() {
        let (server, b) = fake("fake://docs-ddl", vec![doc! {"_id": 1}]);
        let ok = WriteReply::Command(doc! {"ok": 1.0});
        let names = || async {
            b.list_collections("loja", "c")
                .await
                .unwrap()
                .iter()
                .map(|d| {
                    let name = d.get_str("name").unwrap();
                    format!("{name}:{}", d.get_str("type").unwrap())
                })
                .collect::<Vec<_>>()
        };
        let indexes = |coll: &'static str| {
            let b = b.clone();
            async move {
                b.list_indexes("loja", coll, "c")
                    .await
                    .unwrap()
                    .iter()
                    .map(|d| d.get_str("name").unwrap().to_owned())
                    .collect::<Vec<_>>()
            }
        };
        for cmd in [
            doc! {"create": "a"},
            doc! {"create": "v", "viewOn": "p", "pipeline": []},
            doc! {"createIndexes": "p", "indexes": [
                {"key": {"k": 1}, "name": "k_1"},
                {"key": {"j": -1}, "name": "j_-1"},
                {"key": {"h": 1}, "name": "h_1"},
            ]},
        ] {
            assert_eq!(b.write(command("loja", cmd), false, "c").await.unwrap(), ok);
        }
        assert_eq!(names().await, ["p:collection", "a:collection", "v:view"]);
        assert_eq!(indexes("p").await, ["_id_", "k_1", "j_-1", "h_1"]);
        for index in [Bson::from("k_1"), Bson::from(doc! {"j": -1})] {
            let cmd = doc! {"dropIndexes": "p", "index": index};
            assert_eq!(b.write(command("loja", cmd), false, "c").await.unwrap(), ok);
        }
        assert_eq!(indexes("p").await, ["_id_", "h_1"]);
        let cmd = doc! {"dropIndexes": "p", "index": "*"};
        assert_eq!(b.write(command("loja", cmd), false, "c").await.unwrap(), ok);
        assert_eq!(indexes("p").await, ["_id_"]);

        let rename = doc! {"renameCollection": "loja.p", "to": "loja.a"};
        assert!(refused(&b, command("admin", rename.clone()))
            .await
            .contains("target namespace exists"));
        let mut rename = rename;
        rename.insert("dropTarget", true);
        assert_eq!(
            b.write(command("admin", rename), false, "c").await.unwrap(),
            ok
        );
        assert_eq!(names().await, ["a:collection", "v:view"]);
        assert_eq!(server.docs("loja", "a"), [doc! {"_id": 1}]);

        for (cmd, why) in [
            (doc! {"create": "a"}, "already exists"),
            (doc! {"create": "b", "capped": true}, "fake: unsupported"),
            (doc! {"create": "b", "size": 4096}, "fake: unsupported"),
            (doc! {"create": "b", "max": 5}, "fake: unsupported"),
            (
                doc! {"dropIndexes": "a", "index": "nope"},
                "index not found",
            ),
            (doc! {"compact": "a"}, "fake: unsupported command"),
        ] {
            let message = refused(&b, command("loja", cmd)).await;
            assert!(message.contains(why), "{message}");
        }
        let delete = WriteOp::FindAndModify {
            ns: ns("v"),
            filter: doc! {},
            change: Change::Delete,
            options: doc! {},
        };
        for op in [insert_one("v", doc! {}), delete] {
            assert!(refused(&b, op)
                .await
                .contains("fake: unsupported write to a view"));
        }

        let unique = doc! {"createIndexes": "u", "indexes": [
            {"key": {"k": 1}, "name": "k_1", "unique": true},
        ]};
        assert_eq!(
            b.write(command("loja", unique), false, "c").await.unwrap(),
            ok
        );
        assert!(refused(&b, insert_one("u", doc! {"k": 1}))
            .await
            .contains("fake: unsupported unique index"));

        let admin = doc! {"fakeAdminThing": 1};
        assert_eq!(
            b.write(command("admin", admin), false, "c").await.unwrap(),
            ok
        );
        let drop_db = doc! {"dropDatabase": 1};
        assert_eq!(
            b.write(command("loja", drop_db), false, "c").await.unwrap(),
            ok
        );
        assert!(b.list_databases("c").await.unwrap().is_empty());
        for op in ["command loja create", "command admin renameCollection"] {
            assert!(server.ops().iter().any(|o| o == op), "{op}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_creates_a_capped_collection() {
        let (server, b) = fake("fake://docs-capped", vec![]);
        let create = doc! {"create": "log", "capped": true, "size": 60};
        b.write(command("loja", create.clone()), false, "c1")
            .await
            .unwrap();
        b.run_command("loja", doc! {"ping": 1, "comment": "c2"})
            .await
            .unwrap();
        assert_eq!(
            server.commands(),
            [
                ("loja".to_string(), create),
                ("loja".to_string(), doc! {"ping": 1})
            ]
        );
        let listed = b.list_collections("loja", "c").await.unwrap();
        assert_eq!(
            listed[1].get_document("options").unwrap(),
            &doc! {"capped": true, "size": 60}
        );
        let insert = |id: i32| insert_one("log", doc! {"_id": id, "s": "0123456789"});
        b.write(insert(1), false, "c").await.unwrap();
        let message = refused(&b, insert(2)).await;
        assert!(message.contains("fake: unsupported"), "{message}");
        assert_eq!(server.docs("loja", "log").len(), 1);
        let out = WriteOp::Aggregate {
            db: "loja".into(),
            coll: Some("p".into()),
            pipeline: vec![doc! {"$out": "log"}],
            options: doc! {},
        };
        assert!(refused(&b, out).await.contains("capped"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_fails_and_holds_the_nth_write() {
        let server = register_fake_docs(
            FakeDocs::new("fake://docs-nth")
                .fail_write("loja", "p", 2, fake_query("boom"))
                .hold_write("loja", "p", 3),
        );
        let b = fake_docs_backend("fake://docs-nth").unwrap();
        b.write(insert_one("p", doc! {"_id": 1}), false, "c")
            .await
            .unwrap();
        // Another collection has its own count.
        b.write(insert_one("q", doc! {"_id": 1}), false, "c")
            .await
            .unwrap();
        assert_eq!(refused(&b, insert_one("p", doc! {"_id": 2})).await, "boom");
        let held = b.write(insert_one("p", doc! {"_id": 3}), false, "c");
        assert!(tokio::time::timeout(Duration::from_millis(50), held)
            .await
            .is_err());
        assert_eq!(server.docs("loja", "p"), [doc! {"_id": 1}]);
        assert_eq!(server.ops().len(), 4);
        b.write(insert_one("p", doc! {"_id": 4}), false, "c")
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_keeps_field_order() {
        let (server, b) = fake(
            "fake://docs-order",
            vec![doc! {"_id": 1, "s": {"a": 1, "b": 2}}],
        );
        let order = || {
            let doc = server.docs("loja", "p").remove(0);
            let sub = doc.get_document("s").unwrap();
            sub.keys().cloned().collect::<Vec<_>>()
        };
        let set = doc! {"$set": {"s": {"b": 2, "a": 1}}};
        let op = update(doc! {}, set, false, doc! {});
        assert_eq!(b.write(op, false, "c").await.unwrap(), updated(1, 1, None));
        assert_eq!(order(), ["b", "a"]);
        let op = WriteOp::Replace {
            ns: ns("p"),
            filter: doc! {},
            replacement: doc! {"s": {"a": 1, "b": 2}},
            options: doc! {},
        };
        assert_eq!(b.write(op, false, "c").await.unwrap(), updated(1, 1, None));
        assert_eq!(order(), ["a", "b"]);
        // Equality of subdocuments minds the order too.
        let filter = doc! {"s": {"b": 2, "a": 1}};
        let none = doc! {};
        let count = b.count_documents("loja", "p", filter, None, None, &none, false, "c");
        assert_eq!(count.await.unwrap(), 0);

        let create = doc! {"createIndexes": "p", "indexes": [
            {"key": {"a": 1, "b": 1}, "name": "ab"},
        ]};
        b.write(command("loja", create), false, "c").await.unwrap();
        let reordered = doc! {"createIndexes": "p", "indexes": [
            {"key": {"b": 1, "a": 1}, "name": "ab"},
        ]};
        assert!(refused(&b, command("loja", reordered))
            .await
            .contains("fake: unsupported index conflict"));
        let drop = doc! {"dropIndexes": "p", "index": {"b": 1, "a": 1}};
        assert!(refused(&b, command("loja", drop))
            .await
            .contains("index not found"));
        let drop = doc! {"dropIndexes": "p", "index": {"a": 1, "b": 1}};
        b.write(command("loja", drop), false, "c").await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_to_recreate_an_index_without_its_options() {
        let (_, b) = fake("fake://docs-index-options", vec![]);
        for option in [
            doc! {"unique": true},
            doc! {"sparse": true},
            doc! {"expireAfterSeconds": 60},
        ] {
            let mut index = doc! {"key": {"k": 1}, "name": "k_1"};
            let plain = doc! {"createIndexes": "p", "indexes": [index.clone()]};
            index.extend(option.clone());
            let full = doc! {"createIndexes": "p", "indexes": [index]};
            b.write(command("loja", full.clone()), false, "c")
                .await
                .unwrap();
            // The same index again changes nothing.
            b.write(command("loja", full), false, "c").await.unwrap();
            let message = refused(&b, command("loja", plain)).await;
            assert!(
                message.contains("fake: unsupported index conflict"),
                "{option}: {message}"
            );
            let drop = doc! {"dropIndexes": "p", "index": "*"};
            b.write(command("loja", drop), false, "c").await.unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_to_read_a_created_view() {
        register_fake_docs(
            FakeDocs::new("fake://docs-made-view")
                .collection("loja", "p", vec![doc! {"_id": 1}])
                .view("loja", "declared"),
        );
        let b = fake_docs_backend("fake://docs-made-view").unwrap();
        let create = doc! {"create": "v", "viewOn": "p", "pipeline": []};
        b.write(command("loja", create), false, "c").await.unwrap();
        let find = |coll: &str| CursorRequest::Find {
            db: "loja".into(),
            coll: coll.into(),
            spec: FindSpec::default(),
        };
        let aggregate = CursorRequest::Aggregate {
            db: "loja".into(),
            coll: Some("v".into()),
            pipeline: vec![],
            batch_size: None,
            max_time_ms: None,
            hint: None,
            options: doc! {},
        };
        let out = WriteOp::Aggregate {
            db: "loja".into(),
            coll: Some("v".into()),
            pipeline: vec![doc! {"$out": "q"}],
            options: doc! {},
        };
        let errors = [
            b.open_cursor(&find("v"), false, "c").await.err().unwrap(),
            b.open_cursor(&aggregate, false, "c").await.err().unwrap(),
            b.count_documents("loja", "v", doc! {}, None, None, &doc! {}, false, "c")
                .await
                .unwrap_err(),
            b.estimated_count("loja", "v", &Document::new(), "c")
                .await
                .unwrap_err(),
            b.distinct("loja", "v", "_id", doc! {}, &doc! {}, false, "c")
                .await
                .unwrap_err(),
            b.list_indexes("loja", "v", "c").await.unwrap_err(),
            b.run_command("loja", doc! {"collStats": "v"})
                .await
                .unwrap_err(),
            b.write(out, false, "c").await.unwrap_err().error,
        ];
        for e in errors {
            assert!(e.to_string().contains("fake: unsupported view read"), "{e}");
        }
        // A view the test declared stays an empty one.
        assert!(b.open_cursor(&find("declared"), false, "c").await.is_ok());
        for coll in ["v", "declared"] {
            let drop = doc! {"dropIndexes": coll, "index": "*"};
            assert!(refused(&b, command("loja", drop))
                .await
                .contains("fake: unsupported write to a view"));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_find_one_and_picks_by_sort_and_returns_as_asked() {
        let (server, b) = fake(
            "fake://docs-find-and",
            vec![
                doc! {"_id": 1, "n": 2},
                doc! {"_id": 2, "n": 3},
                doc! {"_id": 3, "n": 1},
            ],
        );
        let inc = || Change::Update(UpdateSpec::Document(doc! {"$inc": {"n": 10}}));
        let found = |doc: Document| WriteReply::Found(Some(doc));
        let op = find_and(doc! {}, inc(), doc! {"sort": {"n": -1}});
        assert_eq!(
            b.write(op, false, "c").await.unwrap(),
            found(doc! {"_id": 2, "n": 3})
        );
        let op = find_and(
            doc! {},
            inc(),
            doc! {"sort": {"n": 1}, "returnNewDocument": true},
        );
        assert_eq!(
            b.write(op, false, "c").await.unwrap(),
            found(doc! {"_id": 3, "n": 11})
        );
        let op = find_and(doc! {}, Change::Delete, doc! {"sort": {"n": 1}});
        assert_eq!(
            b.write(op, false, "c").await.unwrap(),
            found(doc! {"_id": 1, "n": 2})
        );
        assert_eq!(server.docs("loja", "p").len(), 2);

        let upsert = |id: i32, returned: &str| {
            find_and(
                doc! {"_id": id},
                inc(),
                doc! {"upsert": true, "returnDocument": returned},
            )
        };
        assert_eq!(
            b.write(upsert(8, "before"), false, "c").await.unwrap(),
            WriteReply::Found(None)
        );
        assert_eq!(
            b.write(upsert(9, "after"), false, "c").await.unwrap(),
            found(doc! {"_id": 9, "n": 10})
        );
        assert_eq!(server.docs("loja", "p").len(), 4);
    }
}
