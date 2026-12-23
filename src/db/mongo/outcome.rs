//! What is known of a write once it was answered, for the log of the AI agent's statements
//! ([`WriteJournal`](crate::db::journal::WriteJournal)).
//!
//! An error is not all of it: the server answers a command with `ok: 1` and says in the reply
//! which documents failed, and the driver leaves a failed write concern there too. Whatever
//! this cannot read is never [`Outcome::Done`] nor [`Outcome::Failed`].

use bson::{Bson, Document};

use super::writes::{WriteError, WriteOp, WriteReply};
use crate::db::journal::Outcome;
use crate::db::DbError;

/// The commands that do all they say or, failing, nothing.
const ALL_OR_NOTHING: &[&str] = &[
    "collMod",
    "create",
    "createIndexes",
    "createRole",
    "createUser",
    "drop",
    "dropIndexes",
    "dropRole",
    "dropUser",
    "findAndModify",
    "findandmodify",
    "renameCollection",
    "updateRole",
    "updateUser",
];

/// The operation as this reads its answer: taken before it is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Sent {
    /// The name of a command; `None` for the other operations.
    command: Option<String>,
    /// How many documents an `insertMany` has; 1 for the others.
    documents: u64,
    /// [`WriteOp::may_fail_halfway`].
    halfway: bool,
}

impl Sent {
    pub(super) fn new(op: &WriteOp) -> Sent {
        Sent {
            command: matches!(op, WriteOp::Command { .. }).then(|| op.name().to_owned()),
            documents: match op {
                WriteOp::InsertMany { docs, .. } => docs.len() as u64,
                _ => 1,
            },
            halfway: op.may_fail_halfway(),
        }
    }

    /// What `answer` says of it, sent in a transaction (`tx`) or not; `None` when it is no
    /// answer. In a transaction an operation that fails leaves nothing.
    pub(super) fn outcome(
        &self,
        answer: &Result<WriteReply, WriteError>,
        tx: bool,
    ) -> Option<Outcome> {
        match answer {
            Ok(WriteReply::Command(reply)) => {
                Some(of_reply(self.command.as_deref().unwrap_or_default(), reply))
            }
            Ok(_) => Some(Outcome::Done),
            // Without an `insertMany` that stopped, only the write concern failed.
            Err(e) if e.applied => Some(if (1..self.documents).contains(&e.inserted) {
                Outcome::Partial
            } else {
                Outcome::Unconfirmed
            }),
            Err(e) if !matches!(e.error, DbError::Query { .. }) => None,
            Err(e) if tx || e.refused => Some(Outcome::Failed),
            Err(e) => {
                let command = self.command.as_deref();
                let unread = command.is_some_and(|name| !ALL_OR_NOTHING.contains(&name));
                Some(if self.halfway || e.uncounted || unread {
                    Outcome::Partial
                } else {
                    Outcome::Failed
                })
            }
        }
    }
}

/// What `reply`, with `ok: 1`, says of the command `name`.
fn of_reply(name: &str, reply: &Document) -> Outcome {
    let wrote = match name {
        "insert" | "update" | "delete" => {
            let upserted = reply.get_array("upserted").is_ok_and(|ids| !ids.is_empty());
            changed(reply, &["n"]).map(|some| some || upserted)
        }
        "bulkWrite" => changed(
            reply,
            &[
                "nInserted",
                "nMatched",
                "nModified",
                "nUpserted",
                "nDeleted",
            ],
        ),
        _ => None,
    };
    let mut rest = reply.clone();
    let concern = rest.remove("writeConcernError").is_some();
    if ["findAndModify", "findandmodify"].contains(&name) {
        // A document of the user.
        rest.remove("value");
    }
    match (has_error(&rest), wrote) {
        (true, Some(false)) => Outcome::Failed,
        (true, _) => Outcome::Partial,
        (false, _) if concern => Outcome::Unconfirmed,
        (false, _) => Outcome::Done,
    }
}

/// Whether any of the counts `names` of `reply` is over 0; `None` when one is missing.
fn changed(reply: &Document, names: &[&str]) -> Option<bool> {
    let counts: Option<Vec<f64>> = names.iter().map(|n| number(reply.get(n)?)).collect();
    counts.map(|counts| counts.iter().any(|n| *n > 0.0))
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
    use crate::db::mongo::writes::Ns;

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

    #[test]
    fn a_reply_says_what_failed() {
        use Outcome::{Done, Failed, Partial, Unconfirmed};
        let errors = || vec![doc! {"index": 0, "code": 11000, "errmsg": "E11000"}];
        let late = || doc! {"code": 64, "errmsg": "timed out"};
        let bulk = |errors: i32, inserted: i32| {
            doc! {"nErrors": errors, "nInserted": inserted, "nMatched": 0, "nModified": 0,
            "nUpserted": 0, "nDeleted": 0, "ok": 1.0}
        };
        let table = [
            ("insert", doc! {"n": 1, "ok": 1.0}, Done),
            // Nothing matched: it did what it says.
            ("update", doc! {"n": 0, "nModified": 0, "ok": 1.0}, Done),
            ("insert", doc! {"n": 0, "writeErrors": errors()}, Failed),
            (
                "insert",
                doc! {"n": 2_i64, "writeErrors": errors()},
                Partial,
            ),
            ("delete", doc! {"n": 0, "writeErrors": []}, Done),
            (
                "update",
                doc! {"n": 0, "writeErrors": errors(), "upserted": [{"_id": 1}]},
                Partial,
            ),
            ("update", doc! {"writeErrors": errors()}, Partial),
            (
                "insert",
                doc! {"n": 1, "writeConcernError": late()},
                Unconfirmed,
            ),
            (
                "insert",
                doc! {"n": 0, "writeErrors": errors(), "writeConcernError": late()},
                Failed,
            ),
            ("bulkWrite", bulk(0, 1), Done),
            ("bulkWrite", bulk(1, 0), Failed),
            ("bulkWrite", bulk(1, 1), Partial),
            ("bulkWrite", doc! {"nErrors": 1}, Partial),
            (
                "applyOps",
                doc! {"applied": 2, "results": [true, true]},
                Done,
            ),
            (
                "applyOps",
                doc! {"applied": 2, "results": [true, false]},
                Partial,
            ),
            (
                "any",
                doc! {"raw": {"shard0": {"ok": 0.0, "errmsg": "no"}}, "ok": 1.0},
                Partial,
            ),
            ("any", doc! {"items": [{"ok": 1}, {"ok": 0}]}, Partial),
            ("any", doc! {"writeConcernError": late()}, Unconfirmed),
            // The document that it found is the user's.
            (
                "findAndModify",
                doc! {"value": {"errmsg": "mine"}, "ok": 1.0},
                Done,
            ),
        ];
        for (name, reply, want) in table {
            let sent = command(doc! {name: 1});
            let answer = Ok(WriteReply::Command(reply.clone()));
            assert_eq!(sent.outcome(&answer, false), Some(want), "{name} {reply}");
        }
    }

    #[test]
    fn an_error_says_what_is_known() {
        use Outcome::{Failed, Partial, Unconfirmed};
        for (name, want) in [
            ("createIndexes", Failed),
            ("insert", Partial),
            ("applyOps", Partial),
        ] {
            let sent = command(doc! {name: 1});
            assert_eq!(sent.outcome(&Err(query()), false), Some(want), "{name}");
        }
        let ns = Ns {
            db: "test".into(),
            coll: "c".into(),
        };
        let many = Sent::new(&WriteOp::InsertMany {
            ns,
            docs: vec![doc! {}; 3],
            options: doc! {},
        });
        let stopped = |inserted: u64| {
            Err(WriteError {
                applied: true,
                inserted,
                ..query()
            })
        };
        let uncounted = Err(WriteError {
            uncounted: true,
            ..query()
        });
        assert_eq!(many.outcome(&stopped(2), false), Some(Partial));
        assert_eq!(many.outcome(&stopped(3), false), Some(Unconfirmed));
        assert_eq!(many.outcome(&Err(query()), false), Some(Failed));
        assert_eq!(many.outcome(&uncounted, false), Some(Partial));
        // The transaction leaves nothing of it.
        assert_eq!(many.outcome(&uncounted, true), Some(Failed));
        let lost = Err(DbError::ConnectionLost("gone".into()).into());
        assert_eq!(many.outcome(&lost, false), None);
    }
}
