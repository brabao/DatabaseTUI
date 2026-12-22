//! The writes of the shell API: the converted arguments of a call as a [`WriteOp`] (or, for
//! `bulkWrite`, as several: `engine/bulk.rs`; the indexes and collections are in
//! `engine/ddl.rs`), its I/O and count, and the server's answer as what the shell shows.
//!
//! [`plan`] reads the BSON the barrier classified, checks the whole call (the backend's
//! `validate` included), and what it builds is what goes to the backend. From there to the
//! sending no user code runs. The one JavaScript that does is the prelude's, which makes the
//! cursor an `$out` or `$merge` answers; it comes before the question, and an error kept
//! meanwhile ends the call there. So nothing at all runs between the question and the
//! sending. The document of an answer is marked by the prelude (`shell.reply`), so that a
//! statement that ends with it shows it in the log and not in the grid.

use bson::{doc, Bson, Document};
use rquickjs::{Ctx, Value};

use super::bulk::{bulk, Bulk};
use super::convert::{undefined_in, undefined_within};
use super::ddl::{change_collections, create_indexes, index_to_drop};
use super::shell::{shell_fn, throw_error, Call, Method, Shape};
use super::Shared;
use crate::db::mongo::barrier::Verdict;
use crate::db::mongo::client::validate;
use crate::db::mongo::writes::{Change, Ns, UpdateSpec, WriteError, WriteLog, WriteOp, WriteReply};
use crate::db::types::StatementKind;
use crate::db::DbError;
use crate::i18n::{trf, Msg};

/// What a call sends once it is checked.
#[allow(clippy::large_enum_variant)] // One per call, moved once; boxing buys nothing.
enum Plan {
    /// One operation, and what JavaScript gets for it.
    One(WriteOp, Answer),
    /// `bulkWrite`.
    Bulk(Bulk),
}

/// What JavaScript gets for an operation that ran.
pub(super) enum Answer {
    /// The server's answer, in the shell's form.
    Server,
    /// This value, as it is.
    Value(Bson),
    /// This value, marked as a reply.
    Reply(Bson),
}

impl Shared {
    /// Runs a write the barrier did not refuse: checks its arguments, asks when `verdict` is
    /// a question, then sends it. No JavaScript may run from [`Shared::confirm`] on until it
    /// is sent.
    pub(super) fn write<'js>(
        &self,
        ctx: &Ctx<'js>,
        method: Method,
        shape: Shape<'_>,
        call: &Call<'_>,
        verdict: Verdict,
    ) -> rquickjs::Result<Value<'js>> {
        let plan = plan(method, shape, call).map_err(|message| throw_error(ctx, true, &message))?;
        // Made first: past the limit of cursors nothing is asked or sent.
        let cursor = match &plan {
            Plan::One(WriteOp::Aggregate { .. }, _) => Some(self.spent_cursor(ctx)?),
            _ => None,
        };
        self.rethrow_kept(ctx)?;
        self.confirm(ctx, &call.op, verdict)?;
        let (op, answer) = match plan {
            Plan::One(op, answer) => (op, answer),
            Plan::Bulk(bulk) => return self.write_bulk(ctx, bulk),
        };
        let kind = kind_of(&op, method);
        let comment = self.comment();
        let reply = self.raced(self.send(op, kind, &comment));
        let reply = reply.map_err(|e| self.throw_db(ctx, error_of(e)))?;
        match cursor {
            Some(cursor) => Ok(cursor),
            None => self.answer(ctx, answer, reply),
        }
    }

    /// Sends one operation and counts it. The counting is inside the future: an operation
    /// cancelled before its first poll was never sent, and one cancelled later has no end.
    pub(super) async fn send(
        &self,
        op: WriteOp,
        kind: StatementKind,
        comment: &str,
    ) -> Result<WriteReply, WriteError> {
        let one_document = matches!(op, WriteOp::InsertOne { .. });
        self.writes.start(kind);
        let mut answer = self.backend.write(op, comment).await;
        if kind == StatementKind::Ddl {
            answer = answer.and_then(check_concern);
        }
        match &answer {
            Ok(reply) => self.writes.done(affected(reply)),
            Err(e) => count_failure(&self.writes, one_document, e),
        }
        answer
    }

    /// What JavaScript gets for `reply`: what `answer` says or, for [`Answer::Server`], a
    /// marked document, the one a `findOneAnd*` found (`null` for none) or whether a `drop`
    /// found its collection.
    fn answer<'js>(
        &self,
        ctx: &Ctx<'js>,
        answer: Answer,
        reply: WriteReply,
    ) -> rquickjs::Result<Value<'js>> {
        match answer {
            Answer::Server => {}
            Answer::Value(value) => return self.js(ctx, &value),
            Answer::Reply(value) => return self.reply(ctx, &value),
        }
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
            WriteReply::Dropped(existed) => return Ok(Value::new_bool(ctx.clone(), existed)),
            WriteReply::Command(reply) => reply,
            // An aggregate is answered by its cursor.
            WriteReply::Ran => return Ok(Value::new_undefined(ctx.clone())),
        };
        self.reply(ctx, &Bson::Document(shown))
    }

    /// A value as JavaScript, marked as the reply of a write.
    pub(super) fn reply<'js>(&self, ctx: &Ctx<'js>, shown: &Bson) -> rquickjs::Result<Value<'js>> {
        let shown = self.js(ctx, shown)?;
        shell_fn(ctx, "reply")?.call((shown,))
    }
}

/// Where `args`, the arguments of `method`, hold an `undefined` that must not be sent as
/// `null`, if they do: in the filter of a write, in its `arrayFilters`, in those of an item of
/// `bulkWrite` (`[2].updateOne.filter.a`), and anywhere in a command, which counts only when
/// it is not a read.
pub(super) fn undefined_at(method: Method, args: &[Option<Bson>]) -> Option<String> {
    use Method::*;
    let arg = |i: usize| args.get(i).and_then(Option::as_ref);
    let document = |i: usize| arg(i).and_then(Bson::as_document);
    let under = |d: &Document, key: &str| d.get(key).and_then(|b| undefined_within(key, b));
    match method {
        RunCommand | AdminCommand => document(0).and_then(undefined_in),
        UpdateOne | UpdateMany | FindOneAndUpdate => document(0)
            .and_then(undefined_in)
            .or_else(|| document(2).and_then(|options| under(options, "arrayFilters"))),
        ReplaceOne | DeleteOne | DeleteMany | FindOneAndReplace | FindOneAndDelete => {
            document(0).and_then(undefined_in)
        }
        BulkWrite => {
            let items = arg(0).and_then(Bson::as_array).into_iter().flatten();
            items.enumerate().find_map(|(i, item)| {
                item.as_document()?.iter().find_map(|(name, body)| {
                    let body = body.as_document()?;
                    let path = under(body, "filter").or_else(|| under(body, "arrayFilters"))?;
                    Some(format!("[{i}].{name}.{path}"))
                })
            })
        }
        _ => None,
    }
}

/// What the call of `method` sends, from its converted arguments, or the message of what is
/// wrong with them.
fn plan(method: Method, shape: Shape<'_>, call: &Call<'_>) -> Result<Plan, String> {
    if let Some(max) = method.max_write_args().filter(|max| call.count() > *max) {
        return Err(trf(
            Msg::MongoTooManyArguments,
            &[("op", &call.op), ("max", &max)],
        ));
    }
    if let Some(path) = &call.undefined_at {
        let msg = match method {
            Method::RunCommand | Method::AdminCommand => Msg::MongoUndefinedInCommand,
            _ => Msg::MongoUndefinedInFilter,
        };
        return Err(trf(msg, &[("op", &call.op), ("path", path)]));
    }
    if method == Method::BulkWrite {
        return bulk(&shape, call).map(Plan::Bulk);
    }
    let (op, answer) = build(method, shape, call)?;
    check(&op)?;
    Ok(Plan::One(op, answer))
}

/// The backend's `validate`, with its error as a message.
pub(super) fn check(op: &WriteOp) -> Result<(), String> {
    validate(op).map_err(message_of)
}

/// The text of an error found before anything is sent.
pub(super) fn message_of(e: DbError) -> String {
    match e {
        DbError::Query { message, .. } => message,
        other => other.localized(),
    }
}

/// The operation of `method`, any but `bulkWrite`, and what JavaScript gets for it.
fn build(method: Method, shape: Shape<'_>, call: &Call<'_>) -> Result<(WriteOp, Answer), String> {
    use Method::*;
    let ns = namespace(call);
    let op = match method {
        InsertOne => WriteOp::InsertOne {
            ns,
            doc: call.required_doc(0)?,
            options: options(call, 1)?,
        },
        InsertMany => WriteOp::InsertMany {
            ns,
            docs: documents(shape, call)?,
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
        Aggregate | DbAggregate => {
            let (pipeline, options) = pipeline_and_options(shape, call)?;
            WriteOp::Aggregate {
                db: call.db.clone(),
                coll: call.coll.clone(),
                pipeline,
                options,
            }
        }
        Drop => WriteOp::Drop { ns },
        RunCommand | AdminCommand => {
            let db = match method {
                AdminCommand => "admin".to_string(),
                _ => ns.db,
            };
            let cmd = shape.command.filter(|cmd| !cmd.is_empty());
            let cmd = cmd.ok_or_else(|| call.bad_arg(Msg::MongoArgDocument, 0))?;
            WriteOp::Command { db, cmd }
        }
        CreateIndex | CreateIndexes => return create_indexes(method, shape, call),
        DropIndex | DropIndexes => {
            let cmd = doc! {"dropIndexes": ns.coll, "index": index_to_drop(method, call)?};
            WriteOp::Command { db: ns.db, cmd }
        }
        RenameCollection | CreateCollection | CreateView | DropDatabase => {
            return change_collections(method, call)
        }
        // Reads: the barrier sends them elsewhere. `bulkWrite` is not one operation.
        Find | FindOne | CountDocuments | Count | EstimatedCount | Distinct | GetIndexes
        | CollStats | DbStats | CollectionNames | CollectionInfos | BulkWrite => {
            return Err(call.not_a_method())
        }
    };
    Ok((op, Answer::Server))
}

/// Where the call goes. The collection is empty for a method of a database, which has none.
pub(super) fn namespace(call: &Call<'_>) -> Ns {
    Ns {
        db: call.db.clone(),
        coll: call.coll.clone().unwrap_or_default(),
    }
}

/// The first argument as an array of documents.
pub(super) fn documents(shape: Shape<'_>, call: &Call<'_>) -> Result<Vec<Document>, String> {
    if shape.whole_list {
        Ok(shape.list)
    } else {
        Err(call.bad_arg(Msg::MongoArgDocuments, 0))
    }
}

/// The pipeline and the checked options of an `aggregate`, a read or not.
pub(super) fn pipeline_and_options(
    shape: Shape<'_>,
    call: &Call<'_>,
) -> Result<(Vec<Document>, Document), String> {
    if !shape.whole_list {
        return Err(trf(Msg::MongoArgPipeline, &[("op", &call.op)]));
    }
    let options = options(call, 1)?;
    check(&WriteOp::Aggregate {
        db: String::new(),
        coll: None,
        pipeline: Vec::new(),
        options: options.clone(),
    })?;
    Ok((shape.list, options))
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
pub(super) fn options(call: &Call<'_>, i: usize) -> Result<Document, String> {
    let mut options = call.doc(i)?.unwrap_or_default();
    options.remove("comment");
    Ok(options)
}

/// The kind of statement `op`, made by `method`, is.
pub(super) fn kind_of(op: &WriteOp, method: Method) -> StatementKind {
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
        // The user's own command, and not one the engine wrote for a shell method.
        WriteOp::Command { .. } if matches!(method, Method::RunCommand | Method::AdminCommand) => {
            StatementKind::Other
        }
        WriteOp::Drop { .. } | WriteOp::Command { .. } => StatementKind::Ddl,
    }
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
/// number, which the server did not say. One that ends the statement without the server's
/// answer (a lost connection) has no end: it may have been applied.
fn count_failure(log: &WriteLog, one_document: bool, e: &WriteError) {
    if e.applied {
        let inserted = if one_document { 1 } else { e.inserted };
        log.done((inserted > 0).then_some(inserted));
    } else if matches!(e.error, DbError::Query { .. }) {
        log.failed(e.inserted);
    }
}

/// The error of a failed write, with the documents that went in all the same.
fn error_of(e: WriteError) -> DbError {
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
pub(super) fn number(n: u64) -> Bson {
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
            count_failure(&log, one, &given);
            let got = error_of(given.clone());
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
