//! The writes of the shell API: the converted arguments of a call as a [`WriteOp`] (or, for
//! `bulkWrite`, as several), its I/O and count, and the server's answer as what the shell
//! shows.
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

use super::convert::{undefined_in, undefined_within};
use super::shell::{shell_fn, throw_error, Call, Method, Shape};
use super::Shared;
use crate::db::mongo::barrier::Verdict;
use crate::db::mongo::client::{bulk_is_ordered, validate};
use crate::db::mongo::writes::{
    bulk_keys_of, options_of, Change, Ns, UpdateSpec, WriteError, WriteLog, WriteOp, WriteReply,
    BULK_OPERATIONS,
};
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
enum Answer {
    /// The server's answer, in the shell's form.
    Server,
    /// This value, as it is.
    Value(Bson),
    /// This value, marked as a reply.
    Reply(Bson),
}

/// The operations of a `bulkWrite`.
struct Bulk {
    /// Each operation, with the position of its first item. The `insertOne`s in a row are one
    /// `insertMany`; any other item is an operation of its own.
    ops: Vec<(usize, WriteOp)>,
    /// How many items there are.
    items: usize,
    /// Whether it stops at the first error.
    ordered: bool,
}

/// What the operations of a `bulkWrite` did so far.
#[derive(Default)]
struct BulkTotals {
    inserted_ids: Document,
    matched: u64,
    modified: u64,
    deleted: u64,
    upserted_ids: Document,
}

impl BulkTotals {
    /// Adds the answer to an operation whose first item is item `first`; how many items it had.
    fn add(&mut self, first: usize, reply: WriteReply) -> u64 {
        match reply {
            WriteReply::InsertedOne(id) => {
                self.inserted_ids.insert(first.to_string(), id);
            }
            WriteReply::InsertedMany(ids) => {
                let items = ids.len() as u64;
                for (i, id) in ids.into_iter().enumerate() {
                    self.inserted_ids.insert((first + i).to_string(), id);
                }
                return items;
            }
            WriteReply::Updated {
                matched,
                modified,
                upserted_id,
            } => {
                self.matched += matched;
                self.modified += modified;
                if let Some(id) = upserted_id {
                    self.upserted_ids.insert(first.to_string(), id);
                }
            }
            WriteReply::Deleted(n) => self.deleted += n,
            // No item is answered so.
            WriteReply::Found(_)
            | WriteReply::Ran
            | WriteReply::Dropped(_)
            | WriteReply::Command(_) => {}
        }
        1
    }

    fn into_reply(self) -> Document {
        doc! {
            "acknowledged": true,
            "insertedCount": number(self.inserted_ids.len() as u64),
            "insertedIds": self.inserted_ids,
            "matchedCount": number(self.matched),
            "modifiedCount": number(self.modified),
            "deletedCount": number(self.deleted),
            "upsertedCount": number(self.upserted_ids.len() as u64),
            "upsertedIds": self.upserted_ids,
        }
    }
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

    /// Sends the operations of a `bulkWrite`, one at a time. An error that does not end the
    /// statement stops it when it is ordered; else the others run, and the first error is the
    /// one thrown.
    fn write_bulk<'js>(&self, ctx: &Ctx<'js>, bulk: Bulk) -> rquickjs::Result<Value<'js>> {
        let comment = self.comment();
        let mut totals = BulkTotals::default();
        let mut done = 0;
        let mut first_error = None;
        for (first, op) in bulk.ops {
            let kind = kind_of(&op, Method::BulkWrite);
            match self.raced(self.send(op, kind, &comment)) {
                Ok(reply) => done += totals.add(first, reply),
                Err(WriteError {
                    error: DbError::Query { message, .. },
                    applied,
                    inserted,
                }) => {
                    done += inserted.max(u64::from(applied));
                    first_error.get_or_insert(message);
                    if bulk.ordered {
                        break;
                    }
                }
                Err(e) => return Err(self.throw_db(ctx, e.error)),
            }
        }
        if let Some(error) = first_error {
            let message = trf(
                Msg::MongoBulkFailed,
                &[("error", &error), ("done", &done), ("total", &bulk.items)],
            );
            return Err(throw_error(ctx, false, &message));
        }
        self.reply(ctx, &Bson::Document(totals.into_reply()))
    }

    /// Sends one operation and counts it. The counting is inside the future: an operation
    /// cancelled before its first poll was never sent, and one cancelled later has no end.
    async fn send(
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
    fn reply<'js>(&self, ctx: &Ctx<'js>, shown: &Bson) -> rquickjs::Result<Value<'js>> {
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
fn check(op: &WriteOp) -> Result<(), String> {
    validate(op).map_err(message_of)
}

/// The text of an error found before anything is sent.
fn message_of(e: DbError) -> String {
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
        Drop => {
            no_arguments(call)?;
            WriteOp::Drop { ns }
        }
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
            return Err(call.op.clone())
        }
    };
    Ok((op, Answer::Server))
}

/// Where the call goes. The collection is empty for a method of a database, which has none.
fn namespace(call: &Call<'_>) -> Ns {
    Ns {
        db: call.db.clone(),
        coll: call.coll.clone().unwrap_or_default(),
    }
}

/// The first argument as an array of documents.
fn documents(shape: Shape<'_>, call: &Call<'_>) -> Result<Vec<Document>, String> {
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
fn options(call: &Call<'_>, i: usize) -> Result<Document, String> {
    let mut options = call.doc(i)?.unwrap_or_default();
    options.remove("comment");
    Ok(options)
}

/// Refuses a call with an argument, which would be ignored: a `writeConcern`, most likely.
fn no_arguments(call: &Call<'_>) -> Result<(), String> {
    match call.get(0) {
        None => Ok(()),
        Some(_) => Err(trf(Msg::MongoNoArguments, &[("op", &call.op)])),
    }
}

/// Argument `i` as the options of a DDL command, which the server checks. The ones in `taken`
/// are refused: they would replace an argument the barrier classified, or that the call
/// answers with. So is any `$...`, which would speak to the server past the command (`$db`).
fn ddl_options(call: &Call<'_>, i: usize, taken: &[&str]) -> Result<Document, String> {
    let options = options(call, i)?;
    let reserved = |name: &&String| name.starts_with('$') || taken.contains(&name.as_str());
    match options.keys().find(reserved) {
        None => Ok(options),
        Some(name) => Err(trf(
            Msg::MongoNotAnOption,
            &[("op", &call.op), ("name", name)],
        )),
    }
}

/// `createIndex` and `createIndexes`, which answer the names of the indexes.
fn create_indexes(
    method: Method,
    shape: Shape<'_>,
    call: &Call<'_>,
) -> Result<(WriteOp, Answer), String> {
    let one = method == Method::CreateIndex;
    let keys = if one {
        vec![call.required_doc(0)?]
    } else {
        documents(shape, call)?
    };
    if keys.is_empty() {
        return Err(trf(Msg::MongoNoDocuments, &[("op", &call.op)]));
    }
    let options = ddl_options(call, 1, &["key"])?;
    let (mut names, mut indexes) = (Vec::new(), Vec::new());
    for keys in keys {
        let name = index_name(&keys);
        let mut index = doc! {"key": keys, "name": name};
        index.extend(options.clone());
        names.extend(index.get("name").cloned());
        indexes.push(Bson::Document(index));
    }
    let ns = namespace(call);
    let cmd = doc! {"createIndexes": ns.coll, "indexes": indexes};
    let answer = match names.pop() {
        Some(name) if one => Answer::Value(name),
        last => {
            names.extend(last);
            Answer::Reply(Bson::Array(names))
        }
    };
    Ok((WriteOp::Command { db: ns.db, cmd }, answer))
}

/// The name an index gets when the user gives none: `a_1_b_-1`.
fn index_name(keys: &Document) -> String {
    let parts: Vec<String> = keys
        .iter()
        .map(|(field, order)| match order {
            Bson::String(kind) => format!("{field}_{kind}"),
            Bson::Double(n) => format!("{field}_{n}"),
            other => format!("{field}_{other}"),
        })
        .collect();
    parts.join("_")
}

/// The index a `dropIndex` or `dropIndexes` names. Only a `dropIndexes()` with no argument
/// means every index: not one that got `undefined`, nor a `dropIndex("*")`.
fn index_to_drop(method: Method, call: &Call<'_>) -> Result<Bson, String> {
    let many = method == Method::DropIndexes;
    if many && !call.has(0) {
        return Ok("*".into());
    }
    match call.get(0) {
        Some(Bson::String(name)) if many || name != "*" => Ok(name.as_str().into()),
        Some(Bson::Document(keys)) => Ok(keys.clone().into()),
        Some(Bson::Array(names)) if many && names.iter().all(|n| n.as_str().is_some()) => {
            Ok(names.clone().into())
        }
        _ => Err(call.bad_arg(Msg::MongoArgIndex, 0)),
    }
}

/// `renameCollection`, `createCollection`, `createView` and `dropDatabase`.
fn change_collections(method: Method, call: &Call<'_>) -> Result<(WriteOp, Answer), String> {
    let ns = namespace(call);
    let mut reply = doc! {"ok": 1};
    let (db, cmd) = match method {
        Method::RenameCollection => {
            let to = call.string(0)?;
            let drop_target = match call.get(1) {
                None => false,
                Some(Bson::Boolean(drop)) => *drop,
                Some(_) => return Err(call.bad_arg(Msg::MongoArgBoolean, 1)),
            };
            let cmd = doc! {
                "renameCollection": format!("{}.{}", ns.db, ns.coll),
                "to": format!("{}.{to}", ns.db),
                "dropTarget": drop_target,
            };
            ("admin".to_string(), cmd)
        }
        Method::CreateView => {
            let mut cmd = doc! {"create": call.string(0)?, "viewOn": call.string(1)?};
            let pipeline = match call.get(2) {
                None => Vec::new(),
                Some(Bson::Array(stages)) if stages.iter().all(|s| s.as_document().is_some()) => {
                    stages.clone()
                }
                Some(_) => return Err(trf(Msg::MongoArgPipeline, &[("op", &call.op)])),
            };
            cmd.insert("pipeline", pipeline);
            cmd.extend(ddl_options(call, 3, &["create", "viewOn", "pipeline"])?);
            (ns.db, cmd)
        }
        Method::DropDatabase => {
            no_arguments(call)?;
            reply.insert("dropped", ns.db.clone());
            (ns.db, doc! {"dropDatabase": 1})
        }
        // `createCollection`.
        _ => {
            let mut cmd = doc! {"create": call.string(0)?};
            cmd.extend(ddl_options(call, 1, &["create"])?);
            (ns.db, cmd)
        }
    };
    Ok((WriteOp::Command { db, cmd }, Answer::Reply(reply.into())))
}

/// The operations of a `bulkWrite`, all of them checked.
fn bulk(shape: &Shape<'_>, call: &Call<'_>) -> Result<Bulk, String> {
    if !shape.whole_list {
        return Err(call.bad_arg(Msg::MongoArgDocuments, 0));
    }
    if shape.items.is_empty() {
        return Err(trf(Msg::MongoNoDocuments, &[("op", &call.op)]));
    }
    let options = options(call, 1)?;
    let ordered = bulk_is_ordered(&options).map_err(message_of)?;
    let ns = namespace(call);
    let mut ops: Vec<(usize, WriteOp)> = Vec::new();
    for (i, item) in shape.list.iter().enumerate() {
        let mut op = bulk_operation(&ns, i, item, call)?;
        share_options(&mut op, &options);
        check(&op).map_err(|message| format!("{}: [{i}]: {message}", call.op))?;
        // What an `insertMany` checks of each document, an `insertOne` does too.
        match (ops.last_mut(), op) {
            (Some((_, WriteOp::InsertMany { docs, .. })), WriteOp::InsertOne { doc, .. }) => {
                docs.push(doc)
            }
            (Some((_, last @ WriteOp::InsertOne { .. })), WriteOp::InsertOne { doc, .. }) => {
                if let WriteOp::InsertOne { doc: first, .. } = last {
                    let docs = vec![std::mem::take(first), doc];
                    *last = WriteOp::InsertMany {
                        ns: ns.clone(),
                        docs,
                        options: Document::new(),
                    };
                    share_options(last, &options);
                }
            }
            (_, op) => ops.push((i, op)),
        }
    }
    Ok(Bulk {
        ops,
        items: shape.items.len(),
        ordered,
    })
}

/// Gives `op` the options of its `bulkWrite` that it takes.
fn share_options(op: &mut WriteOp, shared: &Document) {
    let accepted = options_of(op);
    if let Some(options) = op.options_mut() {
        for (name, value) in shared {
            if accepted.contains(&name.as_str()) {
                options.insert(name, value.clone());
            }
        }
    }
}

/// Item `i` of a `bulkWrite` (`{updateOne: {filter, update, ...}}`) as an operation.
fn bulk_operation(ns: &Ns, i: usize, item: &Document, call: &Call<'_>) -> Result<WriteOp, String> {
    let mut keys = item.iter();
    let named = match (keys.next(), keys.next()) {
        (Some((name, body)), None) => bulk_keys_of(name).map(|accepted| (name, body, accepted)),
        _ => None,
    };
    let Some((name, body, accepted)) = named else {
        return Err(trf(
            Msg::MongoBulkItem,
            &[
                ("op", &call.op),
                ("n", &i),
                ("list", &BULK_OPERATIONS.join(", ")),
            ],
        ));
    };
    let path = format!("[{i}].{name}");
    let not_a_document =
        |path: String| trf(Msg::MongoPathDocument, &[("op", &call.op), ("path", &path)]);
    let Bson::Document(body) = body else {
        return Err(not_a_document(path));
    };
    if let Some(key) = body.keys().find(|key| !accepted.contains(&key.as_str())) {
        return Err(trf(
            Msg::MongoUnknownOption,
            &[
                ("op", &format!("{}: {path}", call.op)),
                ("name", key),
                ("list", &accepted.join(", ")),
            ],
        ));
    }
    let mut options = body.clone();
    let mut required = |key: &str| match options.remove(key) {
        Some(Bson::Document(d)) => Ok(d),
        _ => Err(not_a_document(format!("{path}.{key}"))),
    };
    let ns = ns.clone();
    Ok(match name.as_str() {
        "insertOne" => WriteOp::InsertOne {
            ns,
            doc: required("document")?,
            options,
        },
        "deleteOne" | "deleteMany" => WriteOp::Delete {
            ns,
            filter: required("filter")?,
            many: name == "deleteMany",
            options,
        },
        "replaceOne" => WriteOp::Replace {
            ns,
            filter: required("filter")?,
            replacement: required("replacement")?,
            options,
        },
        // `updateOne` and `updateMany`: no other name has accepted keys.
        _ => {
            let filter = required("filter")?;
            let update = match body.get("update") {
                Some(Bson::Array(stages)) => {
                    let stage = |(n, stage): (usize, &Bson)| {
                        let stage = stage.as_document().cloned();
                        stage.ok_or_else(|| not_a_document(format!("{path}.update.{n}")))
                    };
                    let stages = stages.iter().enumerate().map(stage);
                    UpdateSpec::Pipeline(stages.collect::<Result<_, _>>()?)
                }
                _ => UpdateSpec::Document(required("update")?),
            };
            options.remove("update");
            WriteOp::Update {
                ns,
                filter,
                update,
                many: name == "updateMany",
                options,
            }
        }
    })
}

/// The kind of statement `op`, made by `method`, is.
fn kind_of(op: &WriteOp, method: Method) -> StatementKind {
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

    #[test]
    fn the_names_of_the_barrier_are_the_operations_of_a_bulk() {
        assert!(BULK_OPERATIONS.is_sorted());
        for name in BULK_OPERATIONS {
            assert!(
                bulk_keys_of(name).is_some_and(|keys| keys.is_sorted()),
                "{name}"
            );
        }
        assert_eq!(bulk_keys_of("insertMany"), None);
    }

    #[test]
    fn index_names_are_the_ones_of_the_shell() {
        for (keys, want) in [
            (doc! {"a": 1, "b": -1}, "a_1_b_-1"),
            (doc! {"a.b": 1_i64, "$**": 1.0}, "a.b_1_$**_1"),
            (doc! {"t": "text"}, "t_text"),
        ] {
            assert_eq!(index_name(&keys), want);
        }
    }
}
