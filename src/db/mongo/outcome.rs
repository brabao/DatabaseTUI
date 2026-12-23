//! What is known of a write once it was answered, for the log of the AI agent's statements
//! ([`WriteJournal`](crate::db::journal::WriteJournal)).
//!
//! It is [`Outcome::Failed`] only when it is known that nothing changed, and [`Outcome::Done`]
//! only when the server confirmed all of it. Outside a transaction these, and no others, are
//! known to have changed nothing:
//!
//! - what the driver refused to send;
//! - an operation that cannot be half done and failed for what it asked
//!   ([`nothing_changed`]);
//! - documents written one by one, when the server says which ones failed and counts none
//!   ([`Items::none_changed`]).
//!
//! An error is not all there is to read: the server answers a command with `ok: 1` and says in
//! the reply which documents failed, and the driver leaves a failed write concern there too.

use bson::{Bson, Document};

use super::writes::{WriteError, WriteOp, WriteReply};
use crate::db::journal::Outcome;
use crate::db::DbError;

/// The commands that do all they say or, failing, nothing. Not `createIndexes`, `dropIndexes` nor
/// `collMod`: in a sharded cluster each shard answers for itself, and one may have done it when
/// another fails. To repeat them does no harm.
const ALL_OR_NOTHING: &[&str] = &[
    "create",
    "createRole",
    "createUser",
    "drop",
    "dropRole",
    "dropUser",
    "findAndModify",
    "findandmodify",
    "renameCollection",
    "updateRole",
    "updateUser",
];

/// The codes of the errors that are about what was asked, never about the moment, by the names
/// of the server. After any other one (an interruption, a change of state, a time limit) the
/// write may be there.
const ABOUT_THE_REQUEST: &[i32] = &[
    2,     // BadValue
    9,     // FailedToParse
    11,    // UserNotFound
    14,    // TypeMismatch
    26,    // NamespaceNotFound
    27,    // IndexNotFound
    28,    // PathNotViable
    31,    // RoleNotFound
    40,    // ConflictingUpdateOperators
    48,    // NamespaceExists
    52,    // DollarPrefixedFieldName
    54,    // NotSingleValueField
    55,    // InvalidDBRef
    56,    // EmptyFieldName
    57,    // DottedFieldName
    59,    // CommandNotFound
    66,    // ImmutableField
    67,    // CannotCreateIndex
    68,    // IndexAlreadyExists
    72,    // InvalidOptions
    73,    // InvalidNamespace
    85,    // IndexOptionsConflict
    86,    // IndexKeySpecsConflict
    121,   // DocumentValidationFailure
    11000, // DuplicateKey
    51002, // A role that already exists.
    51003, // A user that already exists.
];

/// `Unauthorized`, which is about what was asked only when it was sent once: a permission can
/// be taken away between two tries.
const UNAUTHORIZED: i32 = 13;

/// How far an operation can get before it fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// On one document. The driver sends it again when its answer is lost.
    One,
    /// A command on one document, or that does all or nothing. It is sent once.
    Command,
    /// It can be half done, or that is not known.
    Parts,
}

/// Whether an operation of this `shape` that failed with the server's `code` surely changed
/// nothing.
fn nothing_changed(shape: Shape, code: Option<i32>) -> bool {
    let about_the_request = code.is_some_and(|code| ABOUT_THE_REQUEST.contains(&code));
    match shape {
        Shape::One => about_the_request,
        Shape::Command => about_the_request || code == Some(UNAUTHORIZED),
        Shape::Parts => false,
    }
}

/// The operation as this reads its answer: taken before it is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Sent {
    /// The name of a command; `None` for the other operations.
    command: Option<String>,
    /// How many documents an `insertMany` has; `None` for the others.
    inserts: Option<u64>,
    shape: Shape,
    /// The operations of a command that has a list of them.
    items: Option<Items>,
    /// Whether it asks the server for no answer (`w: 0`).
    unacknowledged: bool,
}

/// The operations in a command `insert`, `update`, `delete` or `bulkWrite`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Items {
    /// How many there are.
    count: usize,
    /// The first one that is not surely on one document: when it fails, the server does not
    /// count the documents that it had changed.
    first_many: Option<usize>,
    /// Whether the first that fails is the last to run.
    ordered: bool,
}

impl Items {
    /// The ones of the command `name`; `None` when it has none, or they cannot be read.
    fn of(name: &str, cmd: &Document) -> Option<Items> {
        let list = match name {
            "insert" => "documents",
            "update" => "updates",
            "delete" => "deletes",
            "bulkWrite" => "ops",
            _ => return None,
        };
        let items = cmd.get_array(list).ok()?;
        let on_one = |item: &Bson| match (name, item.as_document()) {
            ("insert", _) => true,
            (_, None) => false,
            ("delete", Some(item)) => item.get("limit").and_then(number) == Some(1.0),
            (_, Some(item)) => matches!(item.get("multi"), None | Some(Bson::Boolean(false))),
        };
        Some(Items {
            count: items.len(),
            first_many: items.iter().position(|item| !on_one(item)),
            ordered: matches!(cmd.get("ordered"), None | Some(Bson::Boolean(true))),
        })
    }

    /// Whether `reply`, which has an error, says that none of them changed anything: it counts
    /// none, and those that ran are on one document each, so that its count is right.
    fn none_changed(&self, reply: &Document) -> bool {
        let ran_one_each = match (self.first_many, first_failed(reply)) {
            (None, _) => true,
            (Some(many), Some(failed)) => self.ordered && failed < many as f64,
            (Some(_), None) => false,
        };
        ran_one_each && counts_none(reply)
    }
}

impl Sent {
    pub(super) fn new(op: &WriteOp) -> Sent {
        let command = match op {
            WriteOp::Command { cmd, .. } => Some((op.name(), cmd)),
            _ => None,
        };
        let items = command.and_then(|(name, cmd)| Items::of(name, cmd));
        let one_item = |items: &Items| items.count == 1 && items.first_many.is_none();
        let shape = match op {
            WriteOp::InsertOne { .. } | WriteOp::Replace { .. } | WriteOp::FindAndModify { .. } => {
                Shape::One
            }
            WriteOp::Update { many: false, .. } | WriteOp::Delete { many: false, .. } => Shape::One,
            WriteOp::InsertMany { docs, .. } if docs.len() == 1 => Shape::One,
            // The backend sends it as the command `drop`.
            WriteOp::Drop { .. } => Shape::Command,
            WriteOp::Command { .. }
                if ALL_OR_NOTHING.contains(&op.name()) || items.as_ref().is_some_and(one_item) =>
            {
                Shape::Command
            }
            _ => Shape::Parts,
        };
        let options = command.map(|(_, cmd)| cmd).or(op.options());
        let concern = options.and_then(|options| options.get_document("writeConcern").ok());
        Sent {
            command: command.map(|(name, _)| name.to_owned()),
            inserts: match op {
                WriteOp::InsertMany { docs, .. } => Some(docs.len() as u64),
                _ => None,
            },
            shape,
            items,
            unacknowledged: concern.and_then(|c| number(c.get("w")?)) == Some(0.0),
        }
    }

    /// What `answer` says of it, sent in a transaction (`tx`) or not; `None` when it is no
    /// answer. In a transaction an operation that fails leaves nothing.
    pub(super) fn outcome(
        &self,
        answer: &Result<WriteReply, WriteError>,
        tx: bool,
    ) -> Option<Outcome> {
        let error = match answer {
            // Its reply has no error, or not all of it.
            Ok(_) if self.unacknowledged => return Some(Outcome::Unconfirmed),
            Ok(WriteReply::Command(reply)) => return Some(self.of_reply(reply)),
            Ok(_) => return Some(Outcome::Done),
            Err(error) => error,
        };
        if error.applied {
            // Without an `insertMany` that stopped, only the write concern failed.
            let stopped = (1..self.inserts.unwrap_or(1)).contains(&error.inserted);
            return Some(if stopped {
                Outcome::Partial
            } else {
                Outcome::Unconfirmed
            });
        }
        if !matches!(error.error, DbError::Query { .. }) {
            return None;
        }
        // `counted`: the documents of an `insertMany`, one by one, and none went in.
        let nothing = error.refused || error.counted || nothing_changed(self.shape, error.code);
        Some(if tx || nothing {
            Outcome::Failed
        } else if self.shape == Shape::Parts {
            Outcome::Partial
        } else {
            Outcome::Unconfirmed
        })
    }

    /// What `reply`, with `ok: 1`, says of the command.
    fn of_reply(&self, reply: &Document) -> Outcome {
        let mut rest = reply.clone();
        let concern = rest.remove("writeConcernError").is_some();
        let name = self.command.as_deref().unwrap_or_default();
        if ["findAndModify", "findandmodify"].contains(&name) {
            // A document of the user.
            rest.remove("value");
        }
        let none_changed = |items: &Items| items.none_changed(reply);
        if has_error(&rest) {
            if self.items.as_ref().is_some_and(none_changed) {
                Outcome::Failed
            } else {
                Outcome::Partial
            }
        } else if concern {
            Outcome::Unconfirmed
        } else {
            Outcome::Done
        }
    }
}

/// Which operation of a command failed first, by the error that `reply` has for it: in
/// `writeErrors`, or in the cursor of a `bulkWrite`.
fn first_failed(reply: &Document) -> Option<f64> {
    if let Ok(errors) = reply.get_array("writeErrors") {
        return number(errors.first()?.as_document()?.get("index")?);
    }
    let results = reply.get_document("cursor").ok()?.get_array("firstBatch");
    let mut results = results.ok()?.iter().filter_map(Bson::as_document);
    let failed = results.find(|item| item.get("ok").and_then(number) == Some(0.0))?;
    number(failed.get("idx")?)
}

/// Whether `reply` has the counts of its command, and all are 0.
fn counts_none(reply: &Document) -> bool {
    const BULK: &[&str] = &[
        "nInserted",
        "nMatched",
        "nModified",
        "nUpserted",
        "nDeleted",
    ];
    let names = if reply.contains_key("n") {
        &["n"]
    } else {
        BULK
    };
    let zero = |name: &&str| reply.get(name).and_then(number) == Some(0.0);
    let upserted = reply.get_array("upserted").is_ok_and(|ids| !ids.is_empty());
    names.iter().all(zero) && !upserted
}

fn number(value: &Bson) -> Option<f64> {
    match value {
        Bson::Int32(n) => Some(f64::from(*n)),
        Bson::Int64(n) => Some(*n as f64),
        Bson::Double(n) => Some(*n),
        _ => None,
    }
}

/// Whether a reply, or a part of it, says that something failed, in any of the ways the
/// commands do.
fn has_error(reply: &Document) -> bool {
    reply.iter().any(|(name, value)| {
        let says = match (name.as_str(), value) {
            ("ok", Bson::Boolean(ok)) => !ok,
            ("ok", value) => number(value) == Some(0.0),
            ("errmsg" | "writeConcernError", value) => *value != Bson::Null,
            ("nErrors", value) => number(value) != Some(0.0),
            ("writeErrors" | "writeConcernErrors" | "errors", Bson::Array(items)) => {
                !items.is_empty()
            }
            // One for each operation, as `applyOps` answers.
            ("results", Bson::Array(items)) => items.contains(&Bson::Boolean(false)),
            _ => false,
        };
        says || match value {
            Bson::Document(part) => has_error(part),
            Bson::Array(parts) => parts.iter().filter_map(Bson::as_document).any(has_error),
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use bson::doc;

    use super::*;
    use crate::db::mongo::writes::{Change, Ns, UpdateSpec};

    fn command(cmd: Document) -> Sent {
        Sent::new(&WriteOp::Command {
            db: "test".into(),
            cmd,
        })
    }

    fn query() -> WriteError {
        let position = None;
        let message = "no".into();
        DbError::Query { message, position }.into()
    }

    /// An error of the operation as a whole, with the server's `code`.
    fn refused(code: i32) -> WriteError {
        WriteError {
            code: Some(code),
            ..query()
        }
    }

    fn ns() -> Ns {
        Ns {
            db: "test".into(),
            coll: "c".into(),
        }
    }

    fn insert_many(n: usize) -> WriteOp {
        WriteOp::InsertMany {
            ns: ns(),
            docs: vec![doc! {}; n],
            options: doc! {},
        }
    }

    fn update(many: bool) -> WriteOp {
        WriteOp::Update {
            ns: ns(),
            filter: doc! {},
            update: UpdateSpec::Document(doc! {"$inc": {"v": 1}}),
            many,
            options: doc! {},
        }
    }

    fn delete(many: bool) -> WriteOp {
        WriteOp::Delete {
            ns: ns(),
            filter: doc! {},
            many,
            options: doc! {},
        }
    }

    /// The replies of a server 8.0 to commands sent outside a transaction, next to what they
    /// had really done.
    #[test]
    fn a_reply_says_what_is_known() {
        use Outcome::{Done, Failed, Partial, Unconfirmed};
        let errors =
            |index: i32| vec![doc! {"index": index, "code": 11000, "errmsg": "E11000 duplicate"}];
        let late = || doc! {"code": 64, "codeName": "WriteConcernTimeout", "errmsg": "timed out"};
        let bulk = |errors: i32, inserted: i32, items: Vec<Document>| {
            doc! {
                "cursor": {"id": 0_i64, "firstBatch": items, "ns": "admin.$cmd.bulkWrite"},
                "nErrors": errors, "nInserted": inserted, "nMatched": 0, "nModified": 0,
                "nUpserted": 0, "nDeleted": 0, "ok": 1.0,
            }
        };
        let good = || doc! {"ok": 1.0, "idx": 0, "n": 1};
        let bad = |idx: i32| {
            doc! {"ok": 0.0, "idx": idx, "code": 11000, "errmsg": "E11000 duplicate", "n": 0}
        };
        let insert = || doc! {"insert": "c", "documents": [{"_id": 1}, {"_id": 2}]};
        let one = || doc! {"q": {"_id": 1}, "u": {"$inc": {"v": "s"}}};
        let many = || doc! {"q": {}, "u": {"$inc": {"v": 1}}, "multi": true};
        let nothing = |index: i32| doc! {"n": 0, "writeErrors": errors(index), "nModified": 0};
        let put = || doc! {"insert": 0, "document": {"_id": 1}};
        let change = || doc! {"update": 0, "filter": {}, "updateMods": {}, "multi": true};
        let remove = || doc! {"delete": 0, "filter": {}, "multi": true};
        let ops = |ops: Vec<Document>| doc! {"bulkWrite": 1, "ops": ops, "nsInfo": []};
        let with = |mut cmd: Document, name: &str, value: Bson| {
            cmd.insert(name, value);
            cmd
        };
        let table = [
            // Documents, one by one: the count is right.
            (insert(), doc! {"n": 2, "ok": 1.0}, Done),
            (insert(), doc! {"n": 0, "writeErrors": errors(0)}, Failed),
            (insert(), doc! {"n": 1, "writeErrors": errors(1)}, Partial),
            (insert(), doc! {"n": 2_i64, "writeErrors": []}, Done),
            (insert(), doc! {"writeErrors": errors(0)}, Partial),
            (
                insert(),
                doc! {"n": 1, "writeConcernError": late()},
                Unconfirmed,
            ),
            (
                insert(),
                doc! {"n": 0, "writeErrors": errors(0), "writeConcernError": late()},
                Failed,
            ),
            (
                with(insert(), "ordered", false.into()),
                doc! {"n": 0, "writeErrors": [errors(0).remove(0), errors(1).remove(0)]},
                Failed,
            ),
            (doc! {"update": "c", "updates": [one()]}, nothing(0), Failed),
            // Nothing matched: it did what it says.
            (
                doc! {"update": "c", "updates": [many()]},
                doc! {"n": 0, "nModified": 0, "ok": 1.0},
                Done,
            ),
            (
                doc! {"update": "c", "updates": [one(), one()]},
                doc! {"n": 0, "writeErrors": errors(1), "upserted": [{"index": 0, "_id": 1}]},
                Partial,
            ),
            // One that changes many and stops halfway counts none: 50 of 100 had changed.
            (
                doc! {"update": "c", "updates": [many()]},
                nothing(0),
                Partial,
            ),
            (
                doc! {"delete": "c", "deletes": [{"q": {}, "limit": 0}]},
                doc! {"n": 0, "writeErrors": errors(0), "ok": 1.0},
                Partial,
            ),
            (
                doc! {"delete": "c", "deletes": [{"q": {}, "limit": 1}]},
                doc! {"n": 0, "writeErrors": errors(0), "ok": 1.0},
                Failed,
            ),
            (ops(vec![change()]), bulk(1, 0, vec![bad(0)]), Partial),
            (ops(vec![remove()]), bulk(1, 0, vec![bad(0)]), Partial),
            // It never got to the one that changes many.
            (
                doc! {"update": "c", "updates": [one(), many()]},
                nothing(0),
                Failed,
            ),
            (
                doc! {"update": "c", "updates": [one(), many()], "ordered": false},
                nothing(0),
                Partial,
            ),
            (
                doc! {"update": "c", "updates": [many(), one()]},
                nothing(1),
                Partial,
            ),
            (ops(vec![put(), remove()]), bulk(1, 0, vec![bad(0)]), Failed),
            // The error is not where the reply can show it.
            (ops(vec![put(), remove()]), bulk(1, 0, vec![]), Partial),
            (ops(vec![put()]), bulk(0, 1, vec![good()]), Done),
            (ops(vec![put()]), bulk(1, 0, vec![bad(0)]), Failed),
            (
                ops(vec![put(), put()]),
                bulk(1, 1, vec![good(), bad(1)]),
                Partial,
            ),
            (ops(vec![put()]), doc! {"nErrors": 1}, Partial),
            // What it does cannot be read.
            (doc! {"update": "c"}, nothing(0), Partial),
            (doc! {"update": "c", "updates": [1]}, nothing(0), Partial),
            (
                doc! {"applyOps": []},
                doc! {"applied": 2, "results": [true, true]},
                Done,
            ),
            (
                doc! {"applyOps": []},
                doc! {"applied": 2, "results": [true, false]},
                Partial,
            ),
            (
                doc! {"any": 1},
                doc! {"raw": {"shard0": {"ok": 0.0, "errmsg": "no"}}, "ok": 1.0},
                Partial,
            ),
            (
                doc! {"any": 1},
                doc! {"items": [{"ok": 1}, {"ok": 0}]},
                Partial,
            ),
            (
                doc! {"create": "c"},
                doc! {"writeConcernError": late(), "ok": 1.0},
                Unconfirmed,
            ),
            // The document that it found is the user's.
            (
                doc! {"findAndModify": "c"},
                doc! {"value": {"errmsg": "mine"}, "ok": 1.0},
                Done,
            ),
            // Sent without waiting for an answer: the reply counts nothing and has no error,
            // or no more than their number.
            (
                with(insert(), "writeConcern", doc! {"w": 0}.into()),
                doc! {"n": 0, "ok": 1.0},
                Unconfirmed,
            ),
            (
                with(ops(vec![put()]), "writeConcern", doc! {"w": 0_i64}.into()),
                bulk(1, 0, vec![]),
                Unconfirmed,
            ),
            (
                with(insert(), "writeConcern", doc! {"w": 0.0, "j": false}.into()),
                doc! {"n": 0, "ok": 1.0},
                Unconfirmed,
            ),
            (
                with(insert(), "writeConcern", doc! {"w": 1}.into()),
                doc! {"n": 2, "ok": 1.0},
                Done,
            ),
        ];
        for (cmd, reply, want) in table {
            let sent = command(cmd.clone());
            let answer = Ok(WriteReply::Command(reply.clone()));
            assert_eq!(sent.outcome(&answer, false), Some(want), "{cmd} {reply}");
        }
    }

    /// The errors of a server 8.0 for operations sent outside a transaction.
    #[test]
    fn an_error_says_what_is_known() {
        use Outcome::{Failed, Partial, Unconfirmed};
        const INTERRUPTED: i32 = 11601;
        const STATE_CHANGE: i32 = 11602;
        const OUT_OF_TIME: i32 = 50;
        let cmd = |cmd: Document| WriteOp::Command {
            db: "test".into(),
            cmd,
        };
        let insert_one = || WriteOp::InsertOne {
            ns: ns(),
            doc: doc! {},
            options: doc! {},
        };
        let one = || cmd(doc! {"insert": "c", "documents": [{}]});
        let two = || cmd(doc! {"insert": "c", "documents": [{}, {}]});
        let merge = || cmd(doc! {"aggregate": "c", "pipeline": [{"$merge": "copy"}], "cursor": {}});
        let apply = || cmd(doc! {"applyOps": []});
        let index = || cmd(doc! {"createIndexes": "c"});
        let create = || cmd(doc! {"create": "c"});
        let drop = || WriteOp::Drop { ns: ns() };
        let change = |change| WriteOp::FindAndModify {
            ns: ns(),
            filter: doc! {},
            change,
            options: doc! {},
        };
        let out = || WriteOp::Aggregate {
            db: "test".into(),
            coll: Some("c".into()),
            pipeline: vec![doc! {"$out": "copy"}],
            options: doc! {},
        };
        let inserted = |counted: bool, inserted: u64| WriteError {
            counted,
            inserted,
            applied: inserted > 0,
            ..query()
        };
        let table = [
            // On one document, or all or nothing, and the error is about what was asked.
            (insert_one(), refused(11000), Failed),
            (insert_one(), refused(121), Failed),
            (update(false), refused(14), Failed),
            (delete(false), refused(2), Failed),
            (change(Change::Delete), refused(2), Failed),
            (change(Change::Replace(doc! {})), refused(66), Failed),
            (insert_many(1), refused(73), Failed),
            (one(), refused(14), Failed),
            (cmd(doc! {"findAndModify": "c"}), refused(11000), Failed),
            (create(), refused(48), Failed),
            (cmd(doc! {"createUser": "a"}), refused(51003), Failed),
            // The driver sends a method again when its answer is lost: this can be the error of
            // the second try, with the first one saved.
            (insert_one(), refused(INTERRUPTED), Unconfirmed),
            (insert_one(), refused(STATE_CHANGE), Unconfirmed),
            (insert_one(), refused(OUT_OF_TIME), Unconfirmed),
            (insert_one(), refused(13), Unconfirmed),
            (insert_many(1), refused(INTERRUPTED), Unconfirmed),
            (change(Change::Delete), refused(13), Unconfirmed),
            // It sends a command once.
            (one(), refused(13), Failed),
            (create(), refused(13), Failed),
            (drop(), refused(13), Failed),
            (create(), refused(STATE_CHANGE), Unconfirmed),
            (drop(), refused(INTERRUPTED), Unconfirmed),
            // A code that is not on the list, or none.
            (one(), refused(40415), Unconfirmed),
            (update(false), query(), Unconfirmed),
            // On many: 50 of 100 had changed.
            (update(true), refused(14), Partial),
            (delete(true), refused(2), Partial),
            (out(), refused(2), Partial),
            (merge(), refused(2), Partial),
            (merge(), refused(14), Partial),
            // Sent to several shards: one of them had done it.
            (index(), refused(86), Partial),
            (index(), refused(STATE_CHANGE), Partial),
            (cmd(doc! {"dropIndexes": "c"}), refused(27), Partial),
            (cmd(doc! {"collMod": "c"}), refused(27), Partial),
            // Stopped by another client (`killOp`): 6,500 and 4,500 documents were in.
            (insert_many(3), refused(INTERRUPTED), Partial),
            (two(), refused(INTERRUPTED), Partial),
            // The permission was taken away after the first batch: 100,000 documents were in.
            (insert_many(3), refused(13), Partial),
            // The driver says which documents of an `insertMany` failed.
            (insert_many(3), inserted(true, 0), Failed),
            (insert_many(3), inserted(true, 2), Partial),
            (insert_many(1), inserted(true, 0), Failed),
            // What can be half done is never judged by the code: `applyOps` had done its first
            // operation.
            (apply(), refused(2), Partial),
            (apply(), refused(9), Partial),
            (apply(), refused(14), Partial),
            (apply(), refused(73), Partial),
            (apply(), refused(40415), Partial),
            (merge(), refused(13), Partial),
            (cmd(doc! {"nope": 1}), refused(59), Partial),
            // The driver never sent it.
            (
                update(true),
                WriteError {
                    refused: true,
                    ..query()
                },
                Failed,
            ),
        ];
        for (op, error, want) in table {
            let answer = Err(error);
            let sent = Sent::new(&op);
            let got = sent.outcome(&answer, false);
            assert_eq!(got, Some(want), "{op:?} {answer:?}");
            // The transaction leaves nothing of one that failed.
            if !answer.as_ref().is_err_and(|e| e.applied) {
                assert_eq!(sent.outcome(&answer, true), Some(Failed), "{op:?}");
            }
        }
        let lost = Err(DbError::ConnectionLost("gone".into()).into());
        assert_eq!(Sent::new(&update(false)).outcome(&lost, false), None);
    }

    /// Only the write concern failed: they are in, and may not stay.
    #[test]
    fn a_write_concern_that_failed_confirms_nothing() {
        let sent = Sent::new(&insert_many(3));
        let late = |inserted: u64| {
            Err(WriteError {
                applied: true,
                counted: true,
                inserted,
                ..query()
            })
        };
        assert_eq!(sent.outcome(&late(3), false), Some(Outcome::Unconfirmed));
        assert_eq!(sent.outcome(&late(2), false), Some(Outcome::Partial));
        let one = Sent::new(&update(false));
        assert_eq!(one.outcome(&late(0), false), Some(Outcome::Unconfirmed));
    }

    #[test]
    fn a_method_that_asks_for_no_answer_is_never_confirmed() {
        let options = doc! {"writeConcern": {"w": 0}};
        let sent = Sent::new(&WriteOp::InsertOne {
            ns: ns(),
            doc: doc! {},
            options,
        });
        let answer = Ok(WriteReply::InsertedOne(Bson::Int32(1)));
        assert_eq!(sent.outcome(&answer, false), Some(Outcome::Unconfirmed));
    }
}
