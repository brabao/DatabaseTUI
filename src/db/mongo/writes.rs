//! The write operations of the MongoDB shell API, as data.
//!
//! The engine turns a shell call into one [`WriteOp`], asks the session's policy about it and
//! hands that same value to [`MongoBackend::write`](super::backend::MongoBackend::write), so
//! what was judged is what is sent. The `options` of an operation are the user's, under the
//! server's names; [`options_of`] is the closed list of the ones each operation takes.

use bson::{Bson, Document};

use crate::db::DbError;

/// A collection in its database.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// How many documents of an [`WriteOp::InsertMany`] were inserted; 0 for the others.
    pub inserted: u64,
}

impl From<DbError> for WriteError {
    /// An operation that changed nothing.
    fn from(error: DbError) -> WriteError {
        WriteError {
            error,
            applied: false,
            inserted: 0,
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
            "writeConcern",
        ],
        WriteOp::Drop { .. } | WriteOp::Command { .. } => &[],
    }
}
