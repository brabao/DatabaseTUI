//! The write operations of the MongoDB shell API, as data.
//!
//! The engine turns a shell call into one [`WriteOp`], asks the session's policy about it and
//! hands that same value to [`MongoBackend::write`](super::backend::MongoBackend::write), so
//! what was judged is what is sent. The `options` of an operation are the user's, under the
//! server's names; [`options_of`] is the closed list of the ones each operation takes, and
//! [`keys_of`] the one of the keys inside an option. [`WriteLog`] counts what the writes of a
//! statement did.

use std::sync::{Arc, Mutex, MutexGuard};

use bson::{Bson, Document};

use super::barrier::is_reserved;
use crate::db::journal::WriteName;
use crate::db::types::StatementKind;
use crate::db::DbError;

/// A collection in its database.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ns {
    /// The database.
    pub db: String,
    /// The collection.
    pub coll: String,
}

/// What an update does to the documents it matches.
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateSpec {
    /// Update operators (`{$set: ...}`).
    Document(Document),
    /// An aggregation pipeline.
    Pipeline(Vec<Document>),
}

/// What a `findOneAnd*` does to the document it finds.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// `findOneAndUpdate`.
    Update(UpdateSpec),
    /// `findOneAndReplace`.
    Replace(Document),
    /// `findOneAndDelete`.
    Delete,
}

/// One operation that changes the server.
#[derive(Debug, Clone, PartialEq)]
pub enum WriteOp {
    /// `insertOne`.
    InsertOne {
        /// The collection.
        ns: Ns,
        /// The document; without an `_id` it gets one.
        doc: Document,
        /// The user's options.
        options: Document,
    },
    /// `insertMany`.
    InsertMany {
        /// The collection.
        ns: Ns,
        /// The documents; the ones without an `_id` get one.
        docs: Vec<Document>,
        /// The user's options.
        options: Document,
    },
    /// `updateOne` and `updateMany`.
    Update {
        /// The collection.
        ns: Ns,
        /// The documents to update.
        filter: Document,
        /// The change.
        update: UpdateSpec,
        /// Whether every match is updated (`updateMany`), not only the first.
        many: bool,
        /// The user's options.
        options: Document,
    },
    /// `replaceOne`.
    Replace {
        /// The collection.
        ns: Ns,
        /// The document to replace.
        filter: Document,
        /// The new document.
        replacement: Document,
        /// The user's options.
        options: Document,
    },
    /// `deleteOne` and `deleteMany`.
    Delete {
        /// The collection.
        ns: Ns,
        /// The documents to delete.
        filter: Document,
        /// Whether every match is deleted (`deleteMany`), not only the first.
        many: bool,
        /// The user's options.
        options: Document,
    },
    /// `findOneAndUpdate`, `findOneAndReplace` and `findOneAndDelete`.
    FindAndModify {
        /// The collection.
        ns: Ns,
        /// The document to find.
        filter: Document,
        /// What happens to it.
        change: Change,
        /// The user's options.
        options: Document,
    },
    /// A pipeline that ends in `$out` or `$merge`; `coll: None` is `db.aggregate`.
    Aggregate {
        /// The database.
        db: String,
        /// The collection, or `None` for a database-level aggregate.
        coll: Option<String>,
        /// The pipeline stages.
        pipeline: Vec<Document>,
        /// The user's options.
        options: Document,
    },
    /// `drop`.
    Drop {
        /// The collection.
        ns: Ns,
    },
    /// DDL and administrative commands, sent as they are plus the comment.
    Command {
        /// The database.
        db: String,
        /// The command.
        cmd: Document,
    },
}

/// The commands that write to many documents.
const MANY_DOCUMENTS_COMMANDS: &[&str] = &[
    "aggregate",
    "bulkWrite",
    "delete",
    "insert",
    "mapReduce",
    "mapreduce",
    "update",
];

/// The last `$out` or `$merge` of a pipeline run on `db`, which is where the server takes it,
/// and the database and the collection it writes to, when they can be read.
fn stage_target<'a>(
    stages: impl DoubleEndedIterator<Item = &'a Document>,
    db: &'a str,
) -> Option<(&'static str, &'a str, &'a str)> {
    let (stage, spec) = stages.rev().flatten().find_map(|(name, spec)| {
        let stage = ["$out", "$merge"].into_iter().find(|s| s == name)?;
        Some((stage, spec))
    })?;
    // Both also take only the name.
    let into = match spec {
        Bson::Document(merge) if stage == "$merge" => merge.get("into")?,
        spec => spec,
    };
    match into {
        Bson::String(coll) => Some((stage, db, coll)),
        Bson::Document(to) => {
            let db = to.get("db").map_or(Some(db), Bson::as_str)?;
            Some((stage, db, to.get_str("coll").ok()?))
        }
        _ => None,
    }
}

impl WriteOp {
    /// The name of the operation in the shell, or of the command.
    pub fn name(&self) -> &str {
        match self {
            WriteOp::InsertOne { .. } => "insertOne",
            WriteOp::InsertMany { .. } => "insertMany",
            WriteOp::Update { many: false, .. } => "updateOne",
            WriteOp::Update { many: true, .. } => "updateMany",
            WriteOp::Replace { .. } => "replaceOne",
            WriteOp::Delete { many: false, .. } => "deleteOne",
            WriteOp::Delete { many: true, .. } => "deleteMany",
            WriteOp::FindAndModify { change, .. } => match change {
                Change::Update(_) => "findOneAndUpdate",
                Change::Replace(_) => "findOneAndReplace",
                Change::Delete => "findOneAndDelete",
            },
            WriteOp::Aggregate { .. } => "aggregate",
            WriteOp::Drop { .. } => "drop",
            WriteOp::Command { cmd, .. } => cmd.keys().next().map_or("", String::as_str),
        }
    }

    /// The collection whose documents it changes; `None` for the operations that change more
    /// than documents (`$out`, `drop`, commands).
    pub fn documents_of(&self) -> Option<&Ns> {
        match self {
            WriteOp::InsertOne { ns, .. }
            | WriteOp::InsertMany { ns, .. }
            | WriteOp::Update { ns, .. }
            | WriteOp::Replace { ns, .. }
            | WriteOp::Delete { ns, .. }
            | WriteOp::FindAndModify { ns, .. } => Some(ns),
            WriteOp::Aggregate { .. } | WriteOp::Drop { .. } | WriteOp::Command { .. } => None,
        }
    }

    /// What it is and where it writes, for whoever tells what it did. `method` is what the
    /// script called.
    pub fn written(&self, method: &str) -> WriteName {
        let own = matches!(method, "runCommand" | "adminCommand");
        let name = |stage, db: &str, coll: Option<&str>| WriteName {
            method: method.to_owned(),
            command: own.then(|| self.name().to_owned()),
            stage,
            db: db.to_owned(),
            coll: coll.map(str::to_owned),
        };
        if let Some(Ns { db, coll }) = self.documents_of() {
            return name(None, db, Some(coll));
        }
        match self {
            WriteOp::Aggregate {
                db, coll, pipeline, ..
            } => match stage_target(pipeline.iter(), db) {
                Some((stage, db, coll)) => name(Some(stage), db, Some(coll)),
                None => name(None, db, coll.as_deref()),
            },
            WriteOp::Drop { ns } => name(None, &ns.db, Some(&ns.coll)),
            WriteOp::Command { db, cmd } => {
                let named = cmd.values().next().and_then(Bson::as_str);
                let whole = match self.name() {
                    "aggregate" => {
                        let stages = cmd.get_array("pipeline").into_iter().flatten();
                        let stages = stages.filter_map(Bson::as_document);
                        if let Some((stage, db, coll)) = stage_target(stages, db) {
                            return name(Some(stage), db, Some(coll));
                        }
                        None
                    }
                    // These are sent to `admin` and name `db.coll`.
                    "renameCollection" => named,
                    "bulkWrite" => match cmd.get_array("nsInfo").map(Vec::as_slice) {
                        Ok([Bson::Document(only)]) => only.get_str("ns").ok(),
                        _ => None,
                    },
                    _ => None,
                };
                match whole.and_then(|ns| ns.split_once('.')) {
                    Some((db, coll)) => name(None, db, Some(coll)),
                    None => name(None, db, named),
                }
            }
            // The ones that change documents, answered above.
            _ => name(None, "", None),
        }
    }

    /// Whether the server takes it in a transaction, by the operation and the name it writes
    /// to: not `$out`, `$merge`, `drop` nor any command, and nothing in a database or a
    /// collection of the server's own. The type of the collection may still forbid it
    /// ([`takes_tx_writes`](super::backend::MongoBackend::takes_tx_writes)).
    pub fn in_tx(&self) -> bool {
        self.documents_of()
            .is_some_and(|ns| !is_reserved(&ns.db, &ns.coll))
    }

    /// Whether it changes documents one by one and, when the server fails it, may have changed
    /// some without its error saying so: a write to many documents, `$merge` and `$out`, or a user's
    /// command that is one of those. The error of an [`WriteOp::InsertMany`] has the count.
    pub fn may_fail_halfway(&self) -> bool {
        match self {
            WriteOp::Update { many, .. } | WriteOp::Delete { many, .. } => *many,
            WriteOp::Aggregate { .. } => true,
            WriteOp::Command { .. } => MANY_DOCUMENTS_COMMANDS.contains(&self.name()),
            WriteOp::InsertOne { .. }
            | WriteOp::InsertMany { .. }
            | WriteOp::Replace { .. }
            | WriteOp::FindAndModify { .. }
            | WriteOp::Drop { .. } => false,
        }
    }

    /// The user's options; `None` for the operations that take none.
    pub fn options(&self) -> Option<&Document> {
        match self {
            WriteOp::InsertOne { options, .. }
            | WriteOp::InsertMany { options, .. }
            | WriteOp::Update { options, .. }
            | WriteOp::Replace { options, .. }
            | WriteOp::Delete { options, .. }
            | WriteOp::FindAndModify { options, .. }
            | WriteOp::Aggregate { options, .. } => Some(options),
            WriteOp::Drop { .. } | WriteOp::Command { .. } => None,
        }
    }

    /// The user's options, to change them; `None` for the operations that take none.
    pub fn options_mut(&mut self) -> Option<&mut Document> {
        match self {
            WriteOp::InsertOne { options, .. }
            | WriteOp::InsertMany { options, .. }
            | WriteOp::Update { options, .. }
            | WriteOp::Replace { options, .. }
            | WriteOp::Delete { options, .. }
            | WriteOp::FindAndModify { options, .. }
            | WriteOp::Aggregate { options, .. } => Some(options),
            WriteOp::Drop { .. } | WriteOp::Command { .. } => None,
        }
    }
}

/// What the server answered to a [`WriteOp`].
#[derive(Debug, Clone, PartialEq)]
pub enum WriteReply {
    /// The `_id` of the document of an [`WriteOp::InsertOne`].
    InsertedOne(Bson),
    /// The `_id`s of an [`WriteOp::InsertMany`], in the order of its documents.
    InsertedMany(Vec<Bson>),
    /// The answer to an [`WriteOp::Update`] or [`WriteOp::Replace`].
    Updated {
        /// How many documents matched the filter; 0 when one was upserted.
        matched: u64,
        /// How many documents changed.
        modified: u64,
        /// The `_id` of the upserted document, if there was one.
        upserted_id: Option<Bson>,
    },
    /// How many documents an [`WriteOp::Delete`] deleted.
    Deleted(u64),
    /// The document of an [`WriteOp::FindAndModify`], or `None` when nothing matched.
    Found(Option<Document>),
    /// An [`WriteOp::Aggregate`] ran to its end.
    Ran,
    /// Whether the collection of an [`WriteOp::Drop`] existed.
    Dropped(bool),
    /// The server's reply to an [`WriteOp::Command`].
    Command(Document),
}

/// A [`WriteOp`] that failed, and what is known of the changes it made all the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteError {
    /// What went wrong, in the server's words. How many documents went in is only in
    /// [`inserted`](WriteError::inserted): the text for it depends on the transaction.
    pub error: DbError,
    /// Whether the operation is known to have changed data: its write concern failed, or an
    /// `insertMany` stopped halfway. The driver says nothing of an `updateMany`, a
    /// `deleteMany` or a `$merge` that fails halfway, nor of a connection lost meanwhile:
    /// they are `false` here.
    pub applied: bool,
    /// Whether the driver refused the operation without sending it: it changed nothing.
    pub refused: bool,
    /// How many documents of an [`WriteOp::InsertMany`] were inserted; 0 for the others.
    ///
    /// The driver splits an `insertMany` over 100,000 documents, or past the message size, in
    /// batches, and does not say which one failed. The count is then a guess: too high when an
    /// ordered batch fails only its write concern (the batches after it were never sent), and
    /// too low when a batch after the first fails with another kind of error (the ones before
    /// it went in).
    pub inserted: u64,
    /// Whether the server said which documents of an [`WriteOp::InsertMany`] failed. Without
    /// that, as when somebody stops it (`killOp`), any of them may have gone in, whatever the
    /// count says.
    pub counted: bool,
    /// The server's code when it failed the operation as a whole, and not one of its documents
    /// or its write concern.
    pub code: Option<i32>,
    /// Whether the driver sends the operation again after an error like this one, and may have
    /// done it: this can be the error of the second try, with the first one saved and its answer
    /// lost.
    pub retried: bool,
}

impl From<DbError> for WriteError {
    /// An operation that changed nothing.
    fn from(error: DbError) -> WriteError {
        WriteError {
            error,
            applied: false,
            refused: false,
            inserted: 0,
            counted: false,
            code: None,
            retried: false,
        }
    }
}

/// The options `op` takes, sorted. `comment` is one of them, but the session's replaces it.
pub fn options_of(op: &WriteOp) -> &'static [&'static str] {
    match op {
        WriteOp::InsertOne { .. } => &["bypassDocumentValidation", "comment", "writeConcern"],
        WriteOp::InsertMany { .. } => &[
            "bypassDocumentValidation",
            "comment",
            "ordered",
            "writeConcern",
        ],
        WriteOp::Update { .. } => &[
            "arrayFilters",
            "bypassDocumentValidation",
            "collation",
            "comment",
            "hint",
            "let",
            "upsert",
            "writeConcern",
        ],
        WriteOp::Replace { .. } => &[
            "bypassDocumentValidation",
            "collation",
            "comment",
            "hint",
            "let",
            "upsert",
            "writeConcern",
        ],
        WriteOp::Delete { .. } => &["collation", "comment", "hint", "let", "writeConcern"],
        WriteOp::FindAndModify { change, .. } => match change {
            Change::Update(_) => &[
                "arrayFilters",
                "bypassDocumentValidation",
                "collation",
                "comment",
                "hint",
                "let",
                "maxTimeMS",
                "projection",
                "returnDocument",
                "returnNewDocument",
                "sort",
                "upsert",
                "writeConcern",
            ],
            Change::Replace(_) => &[
                "bypassDocumentValidation",
                "collation",
                "comment",
                "hint",
                "let",
                "maxTimeMS",
                "projection",
                "returnDocument",
                "returnNewDocument",
                "sort",
                "upsert",
                "writeConcern",
            ],
            Change::Delete => &[
                "collation",
                "comment",
                "hint",
                "let",
                "maxTimeMS",
                "projection",
                "sort",
                "writeConcern",
            ],
        },
        WriteOp::Aggregate { .. } => &[
            "allowDiskUse",
            "batchSize",
            "bypassDocumentValidation",
            "collation",
            "comment",
            "hint",
            "let",
            "maxTimeMS",
            "readConcern",
            "writeConcern",
        ],
        WriteOp::Drop { .. } | WriteOp::Command { .. } => &[],
    }
}

/// The options `bulkWrite` takes, sorted. Each goes to the operations that take it too, but
/// `comment`, which the session's replaces.
pub const BULK_OPTIONS: &[&str] = &[
    "bypassDocumentValidation",
    "comment",
    "let",
    "ordered",
    "writeConcern",
];

/// The operations an item of `bulkWrite` may be, sorted.
pub const BULK_OPERATIONS: &[&str] = &[
    "deleteMany",
    "deleteOne",
    "insertOne",
    "replaceOne",
    "updateMany",
    "updateOne",
];

/// The keys the document of a `bulkWrite` item takes, sorted, by the item's operation; `None`
/// for a name outside [`BULK_OPERATIONS`].
pub fn bulk_keys_of(operation: &str) -> Option<&'static [&'static str]> {
    match operation {
        "insertOne" => Some(&["document"]),
        "updateOne" | "updateMany" => Some(&[
            "arrayFilters",
            "collation",
            "filter",
            "hint",
            "update",
            "upsert",
        ]),
        "replaceOne" => Some(&["collation", "filter", "hint", "replacement", "upsert"]),
        "deleteOne" | "deleteMany" => Some(&["collation", "filter", "hint"]),
        _ => None,
    }
}

/// The keys the document of option `name` takes, sorted, for the options whose unknown keys
/// the driver would ignore in silence; `None` for any other option.
pub fn keys_of(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "readConcern" => Some(&["level"]),
        "writeConcern" => Some(&["j", "w", "wtimeout", "wtimeoutMS"]),
        "collation" => Some(&[
            "alternate",
            "backwards",
            "caseFirst",
            "caseLevel",
            "locale",
            "maxVariable",
            "normalization",
            "numericOrdering",
            "strength",
        ]),
        _ => None,
    }
}

/// What the writes of a statement did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteCounts {
    /// The strongest kind among the operations started: `Ddl`, then `Delete`, `Update`,
    /// `Insert` and any other.
    pub kind: Option<StatementKind>,
    /// The documents inserted, modified, upserted and deleted; `None` until an operation that
    /// counts documents.
    pub affected: Option<u64>,
    /// The operations sent.
    pub started: u64,
    /// The operations known to have changed the server, or to have run to their end. The ones
    /// in a transaction count too, whatever becomes of it.
    pub done: u64,
    /// The operations sent outside a transaction that got an answer, good or bad.
    pub ended: u64,
    /// The operations sent outside a transaction: all of them in autocommit.
    pub outside: u64,
    /// The operations done for good: the ones outside a transaction, and the ones of each
    /// transaction whose commit succeeded, counted when it does.
    pub kept: u64,
    /// Whether a commit was sent and its outcome is not known: what the transaction wrote may
    /// be there, and is not in `kept`.
    pub commit_unknown: bool,
    /// Whether the server failed an operation outside a transaction that may have changed some
    /// documents before that ([`WriteOp::may_fail_halfway`]): nobody knows, and it is not in
    /// `kept`.
    pub may_be_partial: bool,
}

impl WriteCounts {
    /// Whether an operation was sent outside a transaction and never answered: it may have
    /// been applied. One in a transaction goes with it.
    pub fn in_flight(&self) -> bool {
        self.outside > self.ended
    }

    /// Adds the counts of `other`.
    pub fn add(&mut self, other: WriteCounts) {
        if let Some(kind) = other.kind {
            self.note(kind);
        }
        self.count(other.affected);
        self.started += other.started;
        self.done += other.done;
        self.ended += other.ended;
        self.outside += other.outside;
        self.kept += other.kept;
        self.commit_unknown |= other.commit_unknown;
        self.may_be_partial |= other.may_be_partial;
    }

    /// Keeps `kind` if it is stronger than the one there.
    fn note(&mut self, kind: StatementKind) {
        if self.kind.is_none_or(|k| strength(kind) > strength(k)) {
            self.kind = Some(kind);
        }
    }

    fn count(&mut self, affected: Option<u64>) {
        if let Some(n) = affected {
            *self.affected.get_or_insert(0) += n;
        }
    }
}

/// How strong a kind of write is, for [`WriteCounts::kind`].
fn strength(kind: StatementKind) -> u8 {
    match kind {
        StatementKind::Ddl => 4,
        StatementKind::Delete => 3,
        StatementKind::Update => 2,
        StatementKind::Insert => 1,
        StatementKind::Select
        | StatementKind::Transaction
        | StatementKind::Explain
        | StatementKind::Other => 0,
    }
}

/// What the writes of the running statement did, shared by the engine and its session: it
/// survives an engine the watchdog gave up.
#[derive(Debug, Clone, Default)]
pub struct WriteLog(Arc<Mutex<WriteCounts>>);

impl WriteLog {
    /// An operation of `kind` is about to be sent, in a transaction (`tx`) or outside one.
    pub fn start(&self, kind: StatementKind, tx: bool) {
        let mut counts = self.lock();
        counts.note(kind);
        counts.started += 1;
        counts.outside += u64::from(!tx);
    }

    /// The operation sent last, in a transaction (`tx`) or not, changed the server; `affected`
    /// is how many documents, `None` when it does not count them.
    pub fn done(&self, affected: Option<u64>, tx: bool) {
        let mut counts = self.lock();
        counts.count(affected);
        counts.done += 1;
        if !tx {
            counts.ended += 1;
            counts.kept += 1;
        }
    }

    /// The operation sent last, in a transaction (`tx`) or not, failed, having changed
    /// `affected` documents. `halfway` is whether it may have changed others
    /// ([`WriteOp::may_fail_halfway`]).
    pub fn failed(&self, affected: u64, halfway: bool, tx: bool) {
        let mut counts = self.lock();
        counts.count((affected > 0).then_some(affected));
        counts.ended += u64::from(!tx);
        counts.may_be_partial |= halfway && !tx;
    }

    /// A commit is about to be sent: until one of the next two is called, nobody knows whether
    /// it was applied.
    pub fn committing(&self) {
        self.lock().commit_unknown = true;
    }

    /// The commit sent last kept the `writes` operations of its transaction.
    pub fn committed(&self, writes: u64) {
        let mut counts = self.lock();
        counts.commit_unknown = false;
        counts.kept += writes;
    }

    /// The commit sent last kept nothing.
    pub fn not_committed(&self) {
        self.lock().commit_unknown = false;
    }

    /// The counts so far.
    pub fn counts(&self) -> WriteCounts {
        *self.lock()
    }

    /// The counts so far, which start again from nothing.
    pub fn take(&self) -> WriteCounts {
        std::mem::take(&mut *self.lock())
    }

    fn lock(&self) -> MutexGuard<'_, WriteCounts> {
        // Plain counters: valid after any panic.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_counts_what_was_sent_and_answered() {
        let log = WriteLog::default();
        assert_eq!(log.take(), WriteCounts::default());
        log.start(StatementKind::Other, false);
        log.done(None, false);
        log.start(StatementKind::Delete, false);
        log.failed(0, false, false);
        let shared = log.clone();
        let counts = shared.take();
        assert_eq!(
            counts,
            WriteCounts {
                kind: Some(StatementKind::Delete),
                affected: None,
                started: 2,
                done: 1,
                ended: 2,
                outside: 2,
                kept: 1,
                commit_unknown: false,
                may_be_partial: false,
            }
        );
        assert!(!counts.in_flight());
        assert_eq!(log.take(), WriteCounts::default(), "taken");
        log.start(StatementKind::Insert, false);
        assert!(log.take().in_flight());
    }

    #[test]
    fn counts_add_and_keep_the_strongest_kind() {
        use StatementKind::*;
        let of = |kind, affected| WriteCounts {
            kind,
            affected,
            started: 2,
            done: 1,
            ended: 1,
            outside: 2,
            kept: 1,
            commit_unknown: false,
            may_be_partial: false,
        };
        let mut sum = WriteCounts::default();
        for (more, kind, affected) in [
            (of(None, None), None, None),
            (of(Some(Other), Some(0)), Some(Other), Some(0)),
            (of(Some(Insert), Some(3)), Some(Insert), Some(3)),
            (of(Some(Delete), None), Some(Delete), Some(3)),
            (of(Some(Update), Some(2)), Some(Delete), Some(5)),
            (of(Some(Ddl), None), Some(Ddl), Some(5)),
            (of(Some(Delete), Some(1)), Some(Ddl), Some(6)),
        ] {
            sum.add(more);
            assert_eq!((sum.kind, sum.affected), (kind, affected), "{more:?}");
        }
        assert_eq!((sum.started, sum.done, sum.ended), (14, 7, 7));
        assert_eq!((sum.outside, sum.kept), (14, 7));
        // Unknown once, unknown for good.
        for unknown in [true, false] {
            sum.add(WriteCounts {
                commit_unknown: unknown,
                ..WriteCounts::default()
            });
            assert!(sum.commit_unknown);
        }
        for partial in [true, false] {
            sum.add(WriteCounts {
                may_be_partial: partial,
                ..WriteCounts::default()
            });
            assert!(sum.may_be_partial);
        }
    }

    #[test]
    fn what_a_transaction_wrote_is_kept_by_its_commit() {
        let log = WriteLog::default();
        log.start(StatementKind::Insert, true);
        assert!(!log.counts().in_flight(), "it goes with its transaction");
        log.done(Some(1), true);
        log.start(StatementKind::Insert, true);
        log.failed(0, true, true);
        let counts = log.counts();
        assert!(!counts.may_be_partial, "all of it is undone");
        assert_eq!((counts.started, counts.done), (2, 1));
        assert_eq!((counts.outside, counts.kept), (0, 0));
        log.committing();
        assert!(log.counts().commit_unknown);
        log.not_committed();
        assert!(!log.counts().commit_unknown);
        assert_eq!(log.counts().kept, 0);
        log.committing();
        log.committed(1);
        assert!(!log.counts().commit_unknown);
        assert_eq!(log.take().kept, 1);
    }

    /// The commands of the engine's own (`createIndexes`, `renameCollection`) change no
    /// document; the user's may.
    #[test]
    fn commands_that_write_to_many_documents_may_fail_halfway() {
        for (name, may) in [
            ("aggregate", true),
            ("mapReduce", true),
            ("update", true),
            ("findAndModify", false),
            ("createIndexes", false),
            ("explain", false),
        ] {
            let op = WriteOp::Command {
                db: "loja".into(),
                cmd: bson::doc! {name: "c"},
            };
            assert_eq!(op.may_fail_halfway(), may, "{name}");
        }
    }

    #[test]
    fn a_transaction_takes_writes_to_documents_only() {
        let ns = |db: &str, coll: &str| Ns {
            db: db.into(),
            coll: coll.into(),
        };
        let insert = |db, coll| WriteOp::InsertOne {
            ns: ns(db, coll),
            doc: Document::new(),
            options: Document::new(),
        };
        assert!(insert("loja", "c").in_tx());
        for (db, coll) in [
            ("admin", "c"),
            ("config", "c"),
            ("local", "c"),
            ("loja", "system.js"),
        ] {
            assert!(!insert(db, coll).in_tx(), "{db}.{coll}");
        }
        assert!(!WriteOp::Drop {
            ns: ns("loja", "c")
        }
        .in_tx());
        let cmd = Document::new();
        assert!(!WriteOp::Command {
            db: "loja".into(),
            cmd
        }
        .in_tx());
    }
}
