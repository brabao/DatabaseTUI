//! The writes of the shell API: the converted arguments of a call as a [`WriteOp`], its I/O
//! and count, and the server's answer as the document the shell shows.
//!
//! Nothing here runs JavaScript before the operation is sent: [`build`] reads the BSON the
//! barrier classified, and what it builds is what goes to the backend. The document of an
//! answer is marked by the prelude (`shell.reply`), so that a statement that ends with it
//! shows it in the log and not in the grid.

use bson::{doc, Bson, Document};
use rquickjs::{Ctx, Value};

use super::shell::{shell_fn, throw_error, Call, Method, Shape};
use super::Shared;
use crate::db::mongo::barrier::{OpClass, Verdict};
use crate::db::mongo::writes::{
    keys_of, options_of, Change, Ns, UpdateSpec, WriteError, WriteLog, WriteOp, WriteReply,
};
use crate::db::types::StatementKind;
use crate::db::DbError;
use crate::i18n::{trf, Msg};

impl Shared {
    /// Runs a write the barrier did not refuse: checks its arguments, asks when `verdict` is
    /// a question, then sends it. One with no path here yet is refused.
    pub(super) fn write<'js>(
        &self,
        ctx: &Ctx<'js>,
        method: Option<Method>,
        shape: Shape<'_>,
        call: &Call<'_>,
        verdict: Verdict,
    ) -> rquickjs::Result<Value<'js>> {
        let op = match method {
            Some(method) => {
                build(method, shape, call).map_err(|message| throw_error(ctx, true, &message))?
            }
            None => None,
        };
        self.confirm(ctx, &call.op, verdict)?;
        let Some(op) = op else {
            return Err(self.refuse(ctx, call));
        };
        let kind = kind_of(&op, call.class);
        let one_document = matches!(op, WriteOp::InsertOne { .. });
        let comment = self.comment();
        // Counted inside the future: an operation cancelled before its first poll was never
        // sent, and one cancelled later has no end.
        let answer = self.io(ctx, async {
            self.writes.start(kind);
            match self.backend.write(op, &comment).await {
                Ok(reply) => {
                    self.writes.done(affected(&reply));
                    Ok(reply)
                }
                Err(e) => Err(failed(&self.writes, one_document, e)),
            }
        })?;
        self.answer(ctx, answer)
    }

    /// What JavaScript gets for `reply`: a marked document, or the one a `findOneAnd*` found
    /// (`null` for none).
    fn answer<'js>(&self, ctx: &Ctx<'js>, reply: WriteReply) -> rquickjs::Result<Value<'js>> {
        let shown = match reply {
            WriteReply::InsertedOne(id) => doc! {"acknowledged": true, "insertedId": id},
            WriteReply::InsertedMany(ids) => {
                let ids: Document = ids
                    .into_iter()
                    .enumerate()
                    .map(|(i, id)| (i.to_string(), id))
                    .collect();
                doc! {"acknowledged": true, "insertedIds": ids}
            }
            WriteReply::Updated {
                matched,
                modified,
                upserted_id,
            } => {
                let upserted = u64::from(upserted_id.is_some());
                doc! {
                    "acknowledged": true,
                    "insertedId": upserted_id,
                    "matchedCount": number(matched),
                    "modifiedCount": number(modified),
                    "upsertedCount": number(upserted),
                }
            }
            WriteReply::Deleted(n) => doc! {"acknowledged": true, "deletedCount": number(n)},
            WriteReply::Found(found) => {
                return self.js(ctx, &found.map_or(Bson::Null, Bson::Document))
            }
            // No operation `build` makes is answered so.
            WriteReply::Ran | WriteReply::Dropped(_) | WriteReply::Command(_) => {
                return Ok(Value::new_undefined(ctx.clone()))
            }
        };
        let shown = self.js(ctx, &Bson::Document(shown))?;
        shell_fn(ctx, "reply")?.call((shown,))
    }
}

/// The operation of `method` from its converted arguments, or the message of what is wrong
/// with them; `None` for a method with no write path.
fn build(method: Method, shape: Shape<'_>, call: &Call<'_>) -> Result<Option<WriteOp>, String> {
    use Method::*;
    let ns = Ns {
        db: call.db.clone(),
        // `Method::parse` gives the methods below only with a collection.
        coll: call.coll.clone().unwrap_or_default(),
    };
    let op = match method {
        InsertOne => WriteOp::InsertOne {
            ns,
            doc: call.required_doc(0)?,
            options: options(call, 1)?,
        },
        InsertMany if !shape.whole_list => return Err(call.bad_arg(Msg::MongoArgDocuments, 0)),
        InsertMany => WriteOp::InsertMany {
            ns,
            docs: shape.list,
            options: options(call, 1)?,
        },
        UpdateOne | UpdateMany => WriteOp::Update {
            ns,
            filter: call.required_doc(0)?,
            update: update(call, 1)?,
            many: method == UpdateMany,
            options: options(call, 2)?,
        },
        ReplaceOne => WriteOp::Replace {
            ns,
            filter: call.required_doc(0)?,
            replacement: call.required_doc(1)?,
            options: options(call, 2)?,
        },
        DeleteOne | DeleteMany => WriteOp::Delete {
            ns,
            filter: call.required_doc(0)?,
            many: method == DeleteMany,
            options: options(call, 1)?,
        },
        FindOneAndUpdate => WriteOp::FindAndModify {
            ns,
            filter: call.required_doc(0)?,
            change: Change::Update(update(call, 1)?),
            options: options(call, 2)?,
        },
        FindOneAndReplace => WriteOp::FindAndModify {
            ns,
            filter: call.required_doc(0)?,
            change: Change::Replace(call.required_doc(1)?),
            options: options(call, 2)?,
        },
        FindOneAndDelete => WriteOp::FindAndModify {
            ns,
            filter: call.required_doc(0)?,
            change: Change::Delete,
            options: options(call, 1)?,
        },
        _ => return Ok(None),
    };
    check_options(&op, &call.op)?;
    Ok(Some(op))
}

/// Argument `i` as the change of an update: operators or a pipeline.
fn update(call: &Call<'_>, i: usize) -> Result<UpdateSpec, String> {
    let Some(Bson::Array(stages)) = call.get(i) else {
        return call.required_doc(i).map(UpdateSpec::Document);
    };
    stages
        .iter()
        .map(|stage| stage.as_document().cloned())
        .collect::<Option<Vec<_>>>()
        .map(UpdateSpec::Pipeline)
        .ok_or_else(|| call.bad_arg(Msg::MongoArgDocuments, i))
}

/// Argument `i` as options, without the user's `comment`: the session's takes its place.
fn options(call: &Call<'_>, i: usize) -> Result<Document, String> {
    let mut options = call.doc(i)?.unwrap_or_default();
    options.remove("comment");
    Ok(options)
}

/// Refuses an option `op` does not take, and a key its `writeConcern` or `collation` does
/// not: the driver would ignore both in silence. `shown` is the operation's name in the
/// message.
fn check_options(op: &WriteOp, shown: &str) -> Result<(), String> {
    let unknown = |name: &str, accepted: &[&str]| {
        trf(
            Msg::MongoUnknownOption,
            &[
                ("op", &shown),
                ("name", &name),
                ("list", &accepted.join(", ")),
            ],
        )
    };
    let accepted = options_of(op);
    for (name, value) in op.options().into_iter().flatten() {
        if !accepted.contains(&name.as_str()) {
            return Err(unknown(name, accepted));
        }
        let (Some(keys), Bson::Document(inner)) = (keys_of(name), value) else {
            continue;
        };
        if let Some(key) = inner.keys().find(|key| !keys.contains(&key.as_str())) {
            return Err(unknown(&format!("{name}.{key}"), keys));
        }
    }
    Ok(())
}

/// The kind of statement `op`, of class `class`, makes.
fn kind_of(op: &WriteOp, class: OpClass) -> StatementKind {
    match op {
        WriteOp::InsertOne { .. } | WriteOp::InsertMany { .. } | WriteOp::Aggregate { .. } => {
            StatementKind::Insert
        }
        WriteOp::Update { .. } | WriteOp::Replace { .. } => StatementKind::Update,
        WriteOp::Delete { .. } => StatementKind::Delete,
        WriteOp::FindAndModify { change, .. } => match change {
            Change::Update(_) | Change::Replace(_) => StatementKind::Update,
            Change::Delete => StatementKind::Delete,
        },
        WriteOp::Command { .. } if class == OpClass::Admin => StatementKind::Other,
        WriteOp::Drop { .. } | WriteOp::Command { .. } => StatementKind::Ddl,
    }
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

/// Counts a failed write in `log` and gives its error, with the documents that went in all
/// the same. One known to have changed data counts as done: the document of an `insertOne`
/// (`one_document`), those of an `insertMany`, and for the rest no number, which the server
/// did not say. One that ends the statement without the server's answer (a lost connection)
/// has no end: it may have been applied.
fn failed(log: &WriteLog, one_document: bool, e: WriteError) -> DbError {
    if e.applied {
        let inserted = if one_document { 1 } else { e.inserted };
        log.done((inserted > 0).then_some(inserted));
    } else if matches!(e.error, DbError::Query { .. }) {
        log.failed(e.inserted);
    }
    match e.error {
        DbError::Query { message, position } if e.inserted > 0 => DbError::Query {
            message: trf(
                Msg::MongoInsertManyFailed,
                &[("error", &message), ("n", &e.inserted)],
            ),
            position,
        },
        other => other,
    }
}

/// A count as the BSON of a JavaScript number.
fn number(n: u64) -> Bson {
    // Far below 2⁵³: the cast is exact.
    i32::try_from(n).map_or(Bson::Double(n as f64), Bson::Int32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::mongo::writes::WriteCounts;

    fn query(message: &str) -> DbError {
        DbError::Query {
            message: message.into(),
            position: None,
        }
    }

    #[test]
    fn a_failure_counts_what_it_changed() {
        let lost = DbError::ConnectionLost("gone".into());
        // error, applied, inserted, insertOne -> affected, done, ended
        for (error, applied, inserted, one, want) in [
            (query("no"), false, 0, true, (None, 0, 1)),
            // Only the write concern failed.
            (query("late"), true, 0, true, (Some(1), 1, 1)),
            (query("late"), true, 0, false, (None, 1, 1)),
            // An `insertMany` that stopped halfway.
            (query("dup"), true, 2, false, (Some(2), 1, 1)),
            // No answer.
            (lost, false, 0, false, (None, 0, 0)),
        ] {
            let log = WriteLog::default();
            log.start(StatementKind::Insert);
            let given = WriteError {
                error: error.clone(),
                applied,
                inserted,
            };
            let got = failed(&log, one, given.clone());
            let WriteCounts {
                affected,
                done,
                ended,
                ..
            } = log.take();
            assert_eq!((affected, done, ended), want, "{given:?}");
            let shown = match &error {
                DbError::Query { message, .. } if inserted > 0 => query(&trf(
                    Msg::MongoInsertManyFailed,
                    &[("error", message), ("n", &inserted)],
                )),
                _ => error,
            };
            assert_eq!(got, shown);
        }
    }

    #[test]
    fn a_large_count_is_still_a_number() {
        assert_eq!(number(7), Bson::Int32(7));
        assert_eq!(number(3_000_000_000), Bson::Double(3e9));
    }
}
