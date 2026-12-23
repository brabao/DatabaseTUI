//! `bulkWrite`: its items as [`WriteOp`]s, checked whole, then sent one operation at a time.

use bson::{doc, Bson, Document};
use rquickjs::{Ctx, Value};

use super::shell::{throw_error, Call, Method, Shape};
use super::writes::{check, kind_of, message_of, namespace, number, options};
use super::Shared;
use crate::db::mongo::client::bulk_is_ordered;
use crate::db::mongo::writes::{
    bulk_keys_of, options_of, Ns, UpdateSpec, WriteError, WriteOp, WriteReply, BULK_OPERATIONS,
};
use crate::db::DbError;
use crate::i18n::{trf, Msg};

/// The operations of a `bulkWrite`.
pub(super) struct Bulk {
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

impl Bulk {
    /// One of the operations, which all write to the documents of one collection: a transaction
    /// takes them all or none.
    pub(super) fn any_op(&self) -> Option<&WriteOp> {
        self.ops.first().map(|(_, op)| op)
    }
}

impl Shared {
    /// Sends the operations of a `bulkWrite`, one at a time and all of them on the same side of
    /// the transaction; `inside` and `call` are as in [`Shared::send`]. An error that does not
    /// end the statement stops it when it is ordered; else the others run, and the first error is
    /// the one thrown. In a transaction it always stops there, and says nothing of what was done:
    /// nothing of it stays.
    pub(super) fn write_bulk<'js>(
        &self,
        ctx: &Ctx<'js>,
        bulk: Bulk,
        inside: Option<bool>,
        call: &Call<'_>,
    ) -> rquickjs::Result<Value<'js>> {
        let inside = match (inside, bulk.any_op()) {
            (None, Some(op)) => {
                let comment = self.comment();
                Some(self.io(ctx, self.tx.place(op, &call.op, &comment))?)
            }
            (inside, _) => inside,
        };
        let mut totals = BulkTotals::default();
        let mut done = 0;
        let mut first_error = None;
        for (first, op) in bulk.ops {
            let kind = kind_of(&op, Method::BulkWrite);
            match self.send(op, kind, inside, call) {
                Ok(reply) => done += totals.add(first, reply),
                Err(WriteError {
                    error: DbError::Query { message, .. },
                    applied,
                    inserted,
                    ..
                }) => {
                    if self.tx.is_open() {
                        return Err(throw_error(ctx, false, &message));
                    }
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
}

/// The operations of a `bulkWrite`, all of them checked.
pub(super) fn bulk(shape: &Shape<'_>, call: &Call<'_>) -> Result<Bulk, String> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
