//! The shell API's host functions (spec §7.4 and §7.8; plan decisions 5, 7, 25, 38 and 39):
//! `__dbtui.call` runs every operation of `db` and of its collections, `__dbtui.cursor`
//! every cursor method. The prelude wraps them into `db`, collections and cursors.
//!
//! **The barrier.** [`Shared::call`] converts the arguments to BSON once, classifies the
//! operation from that BSON and where it goes ([`class_at`]) and asks the [`Policy`] before
//! any I/O; a refusal is kept and thrown as an uncatchable exception (see the engine's module
//! documentation): whatever JavaScript does, no I/O follows it and it is the statement's
//! result. The I/O then uses the same BSON: a getter that answers differently on a second
//! read never gets one. The operation's name comes from JavaScript but only picks which
//! [`Op`] to build: an unknown name, or a collection method without a collection, is
//! administrative and never runs; and `runCommand` reaches the server only when
//! [`command_class`](crate::db::mongo::barrier::command_class) said `Read`, with the
//! session's operation comment in place of any the user gave.
//!
//! **Writes.** An operation that is not a read goes to `Shared::write` (`engine/writes.rs`),
//! never to [`Shared::run`]. There the order is: the refusal, the check of the arguments, for
//! the AI agent whether it runs in the transaction, the question ([`Verdict::Ask`]), the I/O.
//! So a session that may not write always answers its refusal, and nobody confirms a malformed
//! call. An `undefined` inside the arguments is sent as `null`, as in mongosh, except where
//! [`undefined_at`] finds one (the filters of a write and a command that is not a read), where
//! it is an error: most likely a mistyped name, and `null` matches every document without the
//! field.
//!
//! **Cursors.** `find` and `aggregate` only classify: their request goes to a table here and
//! JavaScript gets a cursor object made by the prelude around its id, which closes the
//! cursor once nothing refers to it. The cursor methods change the request until the first
//! read, which opens it on the server; what was read and not consumed stays here as well.
//! Changing the JavaScript object never changes what the barrier classified, and a forged
//! id only reaches another read cursor of this session. The table is bounded, outside the
//! engine's heap limit: [`MAX_CURSORS`] cursors and about [`CURSOR_BYTES`] of requests and
//! buffered documents (past either a new cursor or a read is a catchable error), and one
//! read buffers at most [`READ_MAX`] documents and about [`READ_BYTES`].
//!
//! Backend calls run on the session's runtime with `Handle::block_on`, raced against the
//! interrupter. A server error ([`DbError::Query`]) is an ordinary, catchable `Error`; a cancel
//! or a lost connection aborts the statement like a refusal. No borrow of the cursor table is
//! held while JavaScript runs.

use std::collections::{HashMap, VecDeque};
use std::future::Future;

use bson::{doc, Bson, Document};
use rquickjs::object::Property;
use rquickjs::{qjs, Array, Ctx, Object, Value};

use super::convert::{argument_to_bson, has_own, to_js, undefined_to_null, ConvertError};
use super::question::{shown_name, Leaving};
use super::writes::{message_of, options, pipeline_and_options, undefined_at};
use super::{op_comment, CursorSource, PendingCursor, Shared};
use crate::db::mongo::backend::{
    CursorRequest, DocStream, FindSpec, Verbosity, COUNT_OPTIONS, DISTINCT_OPTIONS,
    ESTIMATED_COUNT_OPTIONS, FIND_ONE_OPTIONS, FIND_OPTIONS,
};
use crate::db::mongo::barrier::{class_at, class_of, Op, OpClass, Policy, Verdict};
use crate::db::mongo::client::{
    check_option_names, validate_count, validate_distinct, validate_estimated_count, validate_read,
};
use crate::db::mongo::tx::TxControl;
use crate::db::mongo::writes::Ns;
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::mongo::methods;

/// The own property of a cursor object that holds its id.
const CURSOR_KEY: &str = "__cursor";

/// The documents one read asks the server for when the cursor sets no `batchSize`.
const READ_BATCH: usize = 100;

/// The most documents one read buffers, whatever `batchSize` says.
const READ_MAX: usize = 1000;

/// About the most bytes (of BSON) one read buffers: it asks the stream for one document
/// at a time and stops at the first that reaches it, so it goes past it by less than one
/// document (at most 16 MiB).
const READ_BYTES: usize = 16 << 20;

/// The most cursors an engine holds (made and not yet closed); one more is an error.
const MAX_CURSORS: usize = 1000;

/// About the most bytes (of BSON) the cursors hold, in requests and buffered documents; a
/// new cursor or a read past it is an error.
const CURSOR_BYTES: usize = 64 << 20;

/// The most arguments `__dbtui.call` converts. No shell method takes more than four
/// (`createView`), so one too many is still seen ([`Method::max_write_args`]).
const MAX_ARGS: usize = 8;

/// The cursor operations `__dbtui.cursor` knows, listed when it gets another name.
const CURSOR_OPS: [&str; 15] = [
    "batch",
    "batchSize",
    "close",
    "count",
    "explain",
    "hasNext",
    "hint",
    "limit",
    "maxTimeMS",
    "next",
    "project",
    "projection",
    "skip",
    "sort",
    "toArray",
];

/// The cursors of an engine, by id, and the bytes they hold.
#[derive(Default)]
pub(super) struct Cursors {
    last_id: u64,
    entries: HashMap<u64, Cursor>,
    bytes: usize,
}

impl Cursors {
    fn insert(&mut self, id: u64, entry: Cursor) {
        self.bytes += entry.bytes();
        self.entries.insert(id, entry);
    }

    fn remove(&mut self, id: u64) -> Option<Cursor> {
        let entry = self.entries.remove(&id)?;
        self.bytes -= entry.bytes();
        Some(entry)
    }

    /// The stage of cursor `id` that wrote: see [`Cursor::wrote`].
    fn wrote(&self, id: u64) -> Option<&'static str> {
        self.entries.get(&id)?.wrote
    }

    /// The request of cursor `id`, while nothing read from it.
    fn unread(&self, id: u64) -> Option<CursorRequest> {
        let entry = self.entries.get(&id)?;
        matches!(entry.stream, Stream::Unopened).then(|| entry.request.clone())
    }

    /// Takes up to `max` buffered documents of cursor `id`.
    fn take(&mut self, id: u64, max: usize) -> Vec<Document> {
        let Some(entry) = self.entries.get_mut(&id) else {
            return Vec::new();
        };
        let n = max.min(entry.buffered.len());
        let mut out = Vec::with_capacity(n);
        for (doc, size) in entry.buffered.drain(..n) {
            entry.buffered_bytes -= size;
            self.bytes -= size;
            out.push(doc);
        }
        out
    }
}

/// One cursor: the request the barrier classified (changed by the cursor methods until the
/// first read), where it stands on the server, and what was read and not consumed (each
/// document with its size).
pub(super) struct Cursor {
    request: CursorRequest,
    request_bytes: usize,
    stream: Stream,
    /// The stage that wrote, of an `aggregate` that ran before the script had this.
    wrote: Option<&'static str>,
    buffered: VecDeque<(Document, usize)>,
    buffered_bytes: usize,
}

enum Stream {
    Unopened,
    Open(Box<dyn DocStream>),
    Exhausted,
}

impl Cursor {
    /// The documents one read asks the server for: the cursor's `batchSize`, at most
    /// [`READ_MAX`].
    fn batch_size(&self) -> usize {
        let set = match &self.request {
            CursorRequest::Find { spec, .. } => spec.batch_size,
            CursorRequest::Aggregate { batch_size, .. } => *batch_size,
        };
        set.filter(|n| *n > 0)
            .map_or(READ_BATCH, |n| n as usize)
            .min(READ_MAX)
    }

    /// What the cursor holds, in bytes of BSON (about).
    fn bytes(&self) -> usize {
        self.request_bytes + self.buffered_bytes
    }
}

/// About the size of a request in bytes of BSON.
fn request_size(request: &CursorRequest) -> usize {
    match request {
        CursorRequest::Find { spec, .. } => {
            let docs = [&spec.sort, &spec.projection];
            doc_size(&spec.filter)
                + docs.into_iter().flatten().map(doc_size).sum::<usize>()
                + spec.hint.as_ref().map_or(0, bson_size)
                + doc_size(&spec.options)
        }
        CursorRequest::Aggregate {
            pipeline,
            hint,
            options,
            ..
        } => {
            pipeline.iter().map(doc_size).sum::<usize>()
                + hint.as_ref().map_or(0, bson_size)
                + doc_size(options)
        }
    }
}

/// About the size of a document in bytes of BSON (its encoding, give or take the fixed
/// parts of the rarer types).
fn doc_size(d: &Document) -> usize {
    5 + d
        .iter()
        .map(|(k, v)| 2 + k.len() + bson_size(v))
        .sum::<usize>()
}

/// About the size of a value in bytes of BSON (see [`doc_size`]).
fn bson_size(b: &Bson) -> usize {
    match b {
        Bson::Document(d) => doc_size(d),
        Bson::Array(items) => 5 + items.iter().map(|v| 8 + bson_size(v)).sum::<usize>(),
        Bson::String(s) | Bson::Symbol(s) | Bson::JavaScriptCode(s) => 5 + s.len(),
        Bson::Binary(bin) => 5 + bin.bytes.len(),
        Bson::RegularExpression(r) => 2 + r.pattern.as_str().len() + r.options.as_str().len(),
        Bson::JavaScriptCodeWithScope(c) => 9 + c.code.len() + doc_size(&c.scope),
        _ => 16,
    }
}

/// An operation of `db` or of a collection (the name `__dbtui.call` gets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    Find,
    FindOne,
    Aggregate,
    CountDocuments,
    Count,
    EstimatedCount,
    Distinct,
    GetIndexes,
    CollStats,
    DbAggregate,
    DbStats,
    CollectionNames,
    CollectionInfos,
    RunCommand,
    AdminCommand,
    InsertOne,
    InsertMany,
    UpdateOne,
    UpdateMany,
    ReplaceOne,
    DeleteOne,
    DeleteMany,
    FindOneAndUpdate,
    FindOneAndReplace,
    FindOneAndDelete,
    BulkWrite,
    CreateIndex,
    CreateIndexes,
    DropIndex,
    DropIndexes,
    Drop,
    RenameCollection,
    CreateCollection,
    CreateView,
    DropDatabase,
}

impl Method {
    /// The method `name` of a collection (`on_collection`) or of a database.
    fn parse(name: &str, on_collection: bool) -> Option<Method> {
        use Method::*;
        Some(match (on_collection, name) {
            (true, "find") => Find,
            (true, "findOne") => FindOne,
            (true, "aggregate") => Aggregate,
            (true, "countDocuments") => CountDocuments,
            (true, "count") => Count,
            (true, "estimatedDocumentCount") => EstimatedCount,
            (true, "distinct") => Distinct,
            (true, "getIndexes") => GetIndexes,
            (true, "stats") => CollStats,
            (true, "insertOne") => InsertOne,
            (true, "insertMany") => InsertMany,
            (true, "updateOne") => UpdateOne,
            (true, "updateMany") => UpdateMany,
            (true, "replaceOne") => ReplaceOne,
            (true, "deleteOne") => DeleteOne,
            (true, "deleteMany") => DeleteMany,
            (true, "findOneAndUpdate") => FindOneAndUpdate,
            (true, "findOneAndReplace") => FindOneAndReplace,
            (true, "findOneAndDelete") => FindOneAndDelete,
            (true, "bulkWrite") => BulkWrite,
            (true, "createIndex") => CreateIndex,
            (true, "createIndexes") => CreateIndexes,
            (true, "dropIndex") => DropIndex,
            (true, "dropIndexes") => DropIndexes,
            (true, "drop") => Drop,
            (true, "renameCollection") => RenameCollection,
            (false, "aggregate") => DbAggregate,
            (false, "stats") => DbStats,
            (false, "getCollectionNames") => CollectionNames,
            (false, "getCollectionInfos") => CollectionInfos,
            (false, "runCommand") => RunCommand,
            (false, "adminCommand") => AdminCommand,
            (false, "createCollection") => CreateCollection,
            (false, "createView") => CreateView,
            (false, "dropDatabase") => DropDatabase,
            _ => return None,
        })
    }

    /// The most arguments the method takes when it writes: one more, which nothing would
    /// read, is an error. `None` for the methods that only read, which ignore it.
    pub(super) fn max_write_args(self) -> Option<usize> {
        use Method::*;
        Some(match self {
            Drop | DropDatabase => 0,
            DropIndex | DropIndexes | RunCommand | AdminCommand => 1,
            InsertOne | InsertMany | DeleteOne | DeleteMany | FindOneAndDelete | BulkWrite
            | Aggregate | DbAggregate | CreateIndex | CreateIndexes | RenameCollection
            | CreateCollection => 2,
            UpdateOne | UpdateMany | ReplaceOne | FindOneAndUpdate | FindOneAndReplace => 3,
            CreateView => 4,
            Find | FindOne | CountDocuments | Count | EstimatedCount | Distinct | GetIndexes
            | CollStats | DbStats | CollectionNames | CollectionInfos => return None,
        })
    }

    /// Whether the first argument is the name of a collection the operation makes. The
    /// barrier only sees it when it is a string, so nothing else may ever be taken for one.
    fn makes_named_collection(self) -> bool {
        use Method::*;
        matches!(self, RenameCollection | CreateCollection | CreateView)
    }

    /// The operation the barrier classifies; `None` for a command that is not a document.
    fn op<'a>(self, shape: &'a Shape<'_>) -> Option<Op<'a>> {
        use Method::*;
        Some(match self {
            Find => Op::Find,
            FindOne => Op::FindOne,
            Aggregate | DbAggregate => Op::Aggregate(&shape.list),
            CountDocuments | Count => Op::Count,
            EstimatedCount => Op::EstimatedCount,
            Distinct => Op::Distinct,
            GetIndexes => Op::ListIndexes,
            CollStats => Op::CollStats,
            DbStats => Op::DbStats,
            CollectionNames | CollectionInfos => Op::ListCollections,
            RunCommand | AdminCommand => Op::RunCommand(shape.command.as_ref()?),
            InsertOne => Op::InsertOne,
            InsertMany => Op::InsertMany,
            UpdateOne => Op::UpdateOne,
            UpdateMany => Op::UpdateMany(&shape.filter),
            ReplaceOne => Op::ReplaceOne,
            DeleteOne => Op::DeleteOne,
            DeleteMany => Op::DeleteMany(&shape.filter),
            FindOneAndUpdate => Op::FindOneAndUpdate,
            FindOneAndReplace => Op::FindOneAndReplace,
            FindOneAndDelete => Op::FindOneAndDelete,
            BulkWrite => Op::BulkWrite(shape.items),
            CreateIndex | CreateIndexes => Op::CreateIndex,
            DropIndex | DropIndexes => Op::DropIndex,
            Drop => Op::Drop,
            RenameCollection => Op::RenameCollection,
            CreateCollection => Op::CreateCollection,
            CreateView => Op::CreateView,
            DropDatabase => Op::DropDatabase,
        })
    }
}

/// What classifying needs from the first argument, read leniently so that a malformed one
/// classifies as strongly as it can (fail closed): a filter that is missing or not a
/// document is empty, `items` keeps every item of an array (`bulkWrite` classifies one
/// that is not a document as destructive), `list` only its documents (a pipeline with any
/// other item is refused before it runs), and a command is a document or a command name
/// (`db.runCommand("ping")`). The items are borrowed from the arguments; only the
/// documents of `list` are copied.
pub(super) struct Shape<'a> {
    filter: Document,
    /// The first argument's items, when it is an array (else empty).
    pub(super) items: &'a [Bson],
    /// Copies of the documents among `items`.
    pub(super) list: Vec<Document>,
    /// Whether the first argument is an array of documents only (`list` is all of it).
    pub(super) whole_list: bool,
    pub(super) command: Option<Document>,
}

impl<'a> Shape<'a> {
    fn of(args: &'a [Option<Bson>]) -> Shape<'a> {
        let first = args.first().and_then(Option::as_ref);
        let items: &[Bson] = match first {
            Some(Bson::Array(items)) => items,
            _ => &[],
        };
        let list: Vec<Document> = items
            .iter()
            .filter_map(|b| b.as_document().cloned())
            .collect();
        let whole_list = matches!(first, Some(Bson::Array(_))) && list.len() == items.len();
        Shape {
            filter: match first {
                Some(Bson::Document(d)) => d.clone(),
                _ => Document::new(),
            },
            items,
            list,
            whole_list,
            command: match first {
                Some(Bson::Document(d)) => Some(d.clone()),
                Some(Bson::String(name)) => Some(doc! {name.as_str(): 1}),
                _ => None,
            },
        }
    }
}

/// The converted arguments of a call: no `undefined` is left inside them.
struct Args {
    /// Each argument; `None` for `undefined`.
    values: Vec<Option<Bson>>,
    /// Where they held an `undefined` that a write may not have ([`undefined_at`]).
    undefined_at: Option<String>,
}

/// One call of `__dbtui.call`, past the barrier: the operation's name (for messages, its
/// parts as [`shown_name`] writes them), where it goes and its converted arguments (borrowed,
/// as [`Shape`] borrows them).
pub(super) struct Call<'a> {
    pub(super) op: String,
    pub(super) db: String,
    pub(super) coll: Option<String>,
    /// What it does, for the question about it.
    pub(super) class: OpClass,
    /// Where the arguments held an `undefined` that a write may not have ([`undefined_at`]).
    pub(super) undefined_at: Option<String>,
    pub(super) values: &'a [Option<Bson>],
}

impl Call<'_> {
    /// How many arguments were given, `undefined` and `null` included.
    pub(super) fn count(&self) -> usize {
        self.values.len()
    }

    /// The method's name.
    pub(super) fn method(&self) -> &str {
        // No method has a dot in its name.
        self.op.rsplit('.').next().unwrap_or(&self.op)
    }

    /// The message of a method that is not one here, for the paths the barrier never takes.
    pub(super) fn not_a_method(&self) -> String {
        let (kind, names) = methods_of(self.coll.is_some());
        no_method_text(kind, self.method(), names)
    }

    /// Argument `i`; `None` when missing, `undefined` or `null`.
    pub(super) fn get(&self, i: usize) -> Option<&Bson> {
        self.values
            .get(i)
            .and_then(Option::as_ref)
            .filter(|b| !matches!(b, Bson::Null))
    }

    /// Optional document argument `i`.
    pub(super) fn doc(&self, i: usize) -> Result<Option<Document>, String> {
        optional_doc(self.get(i), &self.op, i + 1)
    }

    /// Document argument `i`, which must be there.
    pub(super) fn required_doc(&self, i: usize) -> Result<Document, String> {
        self.doc(i)?
            .ok_or_else(|| self.bad_arg(Msg::MongoArgDocument, i))
    }

    /// The message `msg` about argument `i`.
    pub(super) fn bad_arg(&self, msg: Msg, i: usize) -> String {
        trf(msg, &[("op", &self.op), ("n", &(i + 1))])
    }

    /// String argument `i`.
    pub(super) fn string(&self, i: usize) -> Result<String, String> {
        match self.get(i) {
            Some(Bson::String(s)) => Ok(s.clone()),
            _ => Err(self.bad_arg(Msg::MongoArgString, i)),
        }
    }
}

/// A document, or nothing for `None`; else the message of argument `n` of `op`.
fn optional_doc(b: Option<&Bson>, op: &str, n: usize) -> Result<Option<Document>, String> {
    match b {
        None => Ok(None),
        Some(Bson::Document(d)) => Ok(Some(d.clone())),
        Some(_) => Err(trf(Msg::MongoArgDocument, &[("op", &op), ("n", &n)])),
    }
}

/// A whole number of type `T`, or nothing for `None`; else the message of argument `n` of
/// `op`.
fn optional_number<T: TryFrom<i64>>(
    b: Option<&Bson>,
    op: &str,
    n: usize,
) -> Result<Option<T>, String> {
    let Some(b) = b else { return Ok(None) };
    let whole = match b {
        Bson::Int32(v) => Some(i64::from(*v)),
        Bson::Int64(v) => Some(*v),
        // Within ±2⁶³ and integral: the cast is exact.
        Bson::Double(v) if v.fract() == 0.0 && v.abs() < 9.2e18 => Some(*v as i64),
        _ => None,
    };
    whole
        .and_then(|v| T::try_from(v).ok())
        .map(Some)
        .ok_or_else(|| trf(Msg::MongoArgNumber, &[("op", &op), ("n", &n)]))
}

/// Whether `filter` asks only for equality on top-level fields (no operator, dotted path or
/// regular expression, which `getCollectionInfos` would have to evaluate).
fn equality_only(filter: &Document) -> bool {
    fn plain(b: &Bson) -> bool {
        match b {
            Bson::Document(d) => d.keys().all(|k| !k.starts_with('$')) && d.values().all(plain),
            Bson::Array(items) => items.iter().all(plain),
            Bson::RegularExpression(_) => false,
            _ => true,
        }
    }
    filter
        .iter()
        .all(|(k, v)| !k.starts_with('$') && !k.contains('.') && plain(v))
}

/// Argument `i` of `call` as the options of a read, each one of `accepted`: without the user's
/// `comment`, whose place the session's takes, and the ones that are `null`.
fn read_options(call: &Call<'_>, i: usize, accepted: &[&str]) -> Result<Document, String> {
    let options = options(call, i)?;
    check_option_names(call.method(), accepted, &options).map_err(message_of)?;
    Ok(not_null(options))
}

/// `options` without the ones that are `null`, which are not given.
fn not_null(options: Document) -> Document {
    let given = options.into_iter();
    given.filter(|(_, v)| !matches!(v, Bson::Null)).collect()
}

/// What a `find` or a `findOne` sends, from its arguments; `accepted` are the options it takes.
fn find_spec(call: &Call<'_>, accepted: &[&str]) -> Result<FindSpec, String> {
    let mut spec = FindSpec {
        filter: call.doc(0)?.unwrap_or_default(),
        ..FindSpec::default()
    };
    let mut options = read_options(call, 2, accepted)?;
    for name in FIND_CURSOR_OPTIONS {
        if let Some(value) = options.remove(name) {
            set_find(&mut spec, name, Some(&value), &format!("options.{name}"))?;
        }
    }
    spec.options = options;
    if let Some(projection) = call.doc(1)? {
        spec.projection = Some(projection);
    }
    Ok(spec)
}

/// The options of `find` that its cursor has a method for.
const FIND_CURSOR_OPTIONS: [&str; 7] = [
    "batchSize",
    "hint",
    "limit",
    "maxTimeMS",
    "projection",
    "skip",
    "sort",
];

/// The options counting the documents of `spec` takes from it: the ones that change which they
/// are, or how they are read. One of the former that `countDocuments` does not take is an error.
fn count_options(spec: &FindSpec) -> Result<Document, DbError> {
    let mut options = Document::new();
    for name in ["collation", "let", "max", "min", "readConcern"] {
        if let Some(value) = spec.options.get(name) {
            options.insert(name, value);
        }
    }
    if let Some(index) = &spec.hint {
        options.insert("hint", index);
    }
    if let Some(ms) = spec.max_time_ms {
        options.insert("maxTimeMS", i64::try_from(ms).unwrap_or(i64::MAX));
    }
    check_option_names("countDocuments", COUNT_OPTIONS, &options)?;
    Ok(options)
}

/// Sets cursor option `name` of a `find` cursor.
fn set_find(spec: &mut FindSpec, name: &str, value: Option<&Bson>, op: &str) -> Result<(), String> {
    let common = set_common(
        &mut spec.hint,
        &mut spec.max_time_ms,
        &mut spec.batch_size,
        name,
        value,
        op,
    )?;
    if !common {
        match name {
            "sort" => spec.sort = optional_doc(value, op, 1)?,
            "project" | "projection" => spec.projection = optional_doc(value, op, 1)?,
            "limit" => spec.limit = optional_number(value, op, 1)?,
            _ => spec.skip = optional_number(value, op, 1)?,
        }
    }
    Ok(())
}

/// Sets `name` when it is an option of both kinds of cursor (`hint`, `maxTimeMS`,
/// `batchSize`); whether it is one.
fn set_common(
    hint: &mut Option<Bson>,
    max_time_ms: &mut Option<u64>,
    batch_size: &mut Option<u32>,
    name: &str,
    value: Option<&Bson>,
    op: &str,
) -> Result<bool, String> {
    match name {
        "hint" => *hint = value.cloned(),
        "maxTimeMS" => *max_time_ms = optional_number(value, op, 1)?,
        "batchSize" => *batch_size = optional_number(value, op, 1)?,
        _ => return Ok(false),
    }
    Ok(true)
}

/// A count as a JavaScript number.
fn number<'js>(ctx: &Ctx<'js>, n: u64) -> Value<'js> {
    match i32::try_from(n) {
        Ok(i) => Value::new_int(ctx.clone(), i),
        Err(_) => Value::new_number(ctx.clone(), n as f64),
    }
}

/// The cursor id a JavaScript value holds, if it is one.
fn cursor_id(v: &Value<'_>) -> Option<u64> {
    let n = v.as_number()?;
    // Ids count from 1 and stay far below 2⁵³: the cast is exact.
    (n.fract() == 0.0 && (1.0..9.0e15).contains(&n)).then_some(n as u64)
}

impl Shared {
    /// `__dbtui.call(op, db, coll, args)`: classifies, checks the barrier, then runs a read
    /// or a write.
    pub(super) fn call<'js>(
        &self,
        ctx: &Ctx<'js>,
        args: &[Value<'js>],
    ) -> rquickjs::Result<Value<'js>> {
        self.rethrow_kept(ctx)?;
        let not_string = |n: usize| {
            let message = trf(Msg::MongoArgString, &[("op", &"__dbtui.call"), ("n", &n)]);
            throw_error(ctx, true, &message)
        };
        // Argument `i` as a string; `None` when missing, `undefined` or `null`.
        let text = |i: usize| -> rquickjs::Result<Option<String>> {
            match args.get(i).filter(|v| !v.is_undefined() && !v.is_null()) {
                None => Ok(None),
                Some(v) => match v.as_string() {
                    Some(s) => Ok(Some(s.to_string()?)),
                    None => Err(not_string(i + 1)),
                },
            }
        };
        let name = text(0)?.ok_or_else(|| not_string(1))?;
        let db = text(1)?.ok_or_else(|| not_string(2))?;
        let coll = text(2)?;
        let method = Method::parse(&name, coll.is_some());
        let Args {
            values,
            undefined_at,
        } = self.convert_args(ctx, method, args.get(3))?;
        let op = match &coll {
            Some(c) => format!("db.{}.{}", shown_name(c), shown_name(&name)),
            None => format!("db.{}", shown_name(&name)),
        };
        let shape = Shape::of(&values);
        let made = match values.first() {
            Some(Some(Bson::String(made)))
                if method.is_some_and(Method::makes_named_collection) =>
            {
                Some(made.as_str())
            }
            _ => None,
        };
        let colls: Vec<&str> = coll.as_deref().into_iter().chain(made).collect();
        let class = method
            .and_then(|m| m.op(&shape))
            .map_or(OpClass::Admin, |op| class_at(op, &db, &colls));
        let verdict = self.check(ctx, &op, class)?;
        let Some(method) = method else {
            let (kind, names) = methods_of(coll.is_some());
            return Err(self.no_method(ctx, kind, &name, names));
        };
        let call = Call {
            op,
            db,
            coll,
            class,
            undefined_at,
            values: &values,
        };
        if class == OpClass::Read {
            self.confirm(ctx, &call, verdict, Leaving::default())?;
            self.run(ctx, method, shape, call)
        } else {
            self.write(ctx, method, shape, &call)
        }
    }

    /// The barrier: what the policy says of an operation it does not refuse, else the
    /// refusal, kept. It is as if the operation ran outside the transaction, where no policy
    /// lets more run: [`Shared::write`] asks again once it knows. The operation runs only past
    /// [`Shared::confirm`].
    fn check(&self, ctx: &Ctx<'_>, op: &str, class: OpClass) -> rquickjs::Result<Verdict> {
        self.policy
            .get()
            .check(op, class, true)
            .map_err(|refusal| self.abort(ctx, refusal))
    }

    /// Converts the argument list once, with one budget for all of it. This is the last user
    /// code (getters, `toJSON`, proxies) of a call; an error it kept without stopping (a
    /// refusal inside a `Promise` executor) ends the call here, before any I/O.
    /// An `undefined` inside an argument becomes `null`; one that a write (`method`) may not
    /// have is told apart first.
    fn convert_args<'js>(
        &self,
        ctx: &Ctx<'js>,
        method: Option<Method>,
        list: Option<&Value<'js>>,
    ) -> rquickjs::Result<Args> {
        let mut out = Vec::new();
        let Some(list) = list.filter(|v| !v.is_undefined() && !v.is_null()) else {
            return Ok(Args {
                values: out,
                undefined_at: None,
            });
        };
        let mut limits = self.limits();
        match list.as_array() {
            Some(arr) => {
                for i in 0..arr.len().min(MAX_ARGS) {
                    let v: Value = arr.get(i)?;
                    out.push(argument_to_bson(&v, &mut limits).map_err(|e| self.throw(ctx, e))?);
                }
            }
            // Not a list: the one argument.
            None => out.push(argument_to_bson(list, &mut limits).map_err(|e| self.throw(ctx, e))?),
        }
        self.rethrow_kept(ctx)?;
        let undefined_at = method.and_then(|method| undefined_at(method, &out));
        out.iter_mut().flatten().for_each(undefined_to_null);
        Ok(Args {
            values: out,
            undefined_at,
        })
    }

    /// The comment of every operation of the running statement.
    pub(super) fn comment(&self) -> String {
        op_comment(&self.tag, self.generation.get())
    }

    /// Runs a backend call on the session's runtime, raced against the interrupter. A
    /// server error becomes a catchable `Error`; anything else (a cancel, a lost
    /// connection) aborts the statement.
    pub(super) fn io<T>(
        &self,
        ctx: &Ctx<'_>,
        fut: impl Future<Output = Result<T, DbError>>,
    ) -> rquickjs::Result<T> {
        self.raced(fut).map_err(|e| self.throw_db(ctx, e))
    }

    /// Runs `fut` on the session's runtime, raced against the interrupter, which answers
    /// [`DbError::Cancelled`].
    pub(super) fn raced<T, E: From<DbError>>(
        &self,
        fut: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        let generation = self.generation.get();
        let stop = &self.interrupter;
        if stop.is_interrupted(generation) {
            return Err(DbError::Cancelled.into());
        }
        self.runtime.block_on(async {
            tokio::select! {
                biased;
                () = stop.interrupted(generation) => Err(DbError::Cancelled.into()),
                r = fut => r,
            }
        })
    }

    /// Throws the error of a backend call: see [`Shared::io`].
    pub(super) fn throw_db(&self, ctx: &Ctx<'_>, e: DbError) -> rquickjs::Error {
        match e {
            DbError::Query { message, .. } => throw_error(ctx, false, &message),
            other => self.abort(ctx, other),
        }
    }

    /// A BSON value as JavaScript, within the statement's budget.
    pub(super) fn js<'js>(&self, ctx: &Ctx<'js>, b: &Bson) -> rquickjs::Result<Value<'js>> {
        to_js(ctx, b, &mut self.limits()).map_err(|e| self.throw(ctx, e))
    }

    /// Documents as a JavaScript array.
    fn docs<'js>(&self, ctx: &Ctx<'js>, docs: Vec<Document>) -> rquickjs::Result<Value<'js>> {
        self.js(
            ctx,
            &Bson::Array(docs.into_iter().map(Bson::Document).collect()),
        )
    }

    /// Runs read `method` (the barrier let it through); any other is an error.
    fn run<'js>(
        &self,
        ctx: &Ctx<'js>,
        method: Method,
        shape: Shape<'_>,
        args: Call<'_>,
    ) -> rquickjs::Result<Value<'js>> {
        use Method::*;
        let bad = |message: String| throw_error(ctx, true, &message);
        let comment = self.comment();
        let (db, coll) = (args.db.as_str(), args.coll.as_deref());
        // `Method::parse` gives the collection methods only with a collection.
        let coll_name = coll.unwrap_or_default();
        let find = |spec| CursorRequest::Find {
            db: db.to_string(),
            coll: coll_name.to_string(),
            spec,
        };
        let refused = |e: DbError| bad(message_of(e));
        let backend = &self.backend;
        match method {
            Find => {
                let req = find(find_spec(&args, FIND_OPTIONS).map_err(bad)?);
                validate_read(&req).map_err(refused)?;
                self.new_cursor(ctx, req)
            }
            Aggregate | DbAggregate => {
                let (pipeline, mut options) = pipeline_and_options(shape, &args).map_err(bad)?;
                let mut take = |name| options.remove(name).filter(|b| !matches!(b, Bson::Null));
                let (batch_size, max_time_ms) = (take("batchSize"), take("maxTimeMS"));
                let hint = take("hint");
                options = not_null(options);
                self.new_cursor(
                    ctx,
                    CursorRequest::Aggregate {
                        db: db.to_string(),
                        coll: coll.map(str::to_string),
                        pipeline,
                        batch_size: optional_number(batch_size.as_ref(), &args.op, 2)
                            .map_err(bad)?,
                        max_time_ms: optional_number(max_time_ms.as_ref(), &args.op, 2)
                            .map_err(bad)?,
                        hint,
                        options,
                    },
                )
            }
            FindOne => {
                let req = find(FindSpec {
                    limit: Some(1),
                    ..find_spec(&args, FIND_ONE_OPTIONS).map_err(bad)?
                });
                validate_read(&req).map_err(refused)?;
                let mut stream = self.io(ctx, self.reads().open_cursor(&req, &comment))?;
                let first = self.io(ctx, stream.next_batch(1))?.into_iter().next();
                drop(stream);
                match first {
                    Some(d) => self.js(ctx, &Bson::Document(d)),
                    None => Ok(Value::new_null(ctx.clone())),
                }
            }
            CountDocuments | Count => {
                let filter = args.doc(0).map_err(bad)?.unwrap_or_default();
                let mut options = read_options(&args, 1, COUNT_OPTIONS).map_err(bad)?;
                let skip = optional_number(options.remove("skip").as_ref(), &args.op, 2);
                let limit = optional_number(options.remove("limit").as_ref(), &args.op, 2);
                let (skip, limit) = (skip.map_err(bad)?, limit.map_err(bad)?);
                validate_count(&options).map_err(refused)?;
                let ns = Ns {
                    db: db.to_string(),
                    coll: coll_name.to_string(),
                };
                self.count_documents(ctx, ns, filter, (skip, limit), &options)
            }
            EstimatedCount => {
                let options = read_options(&args, 0, ESTIMATED_COUNT_OPTIONS).map_err(bad)?;
                validate_estimated_count(&options).map_err(refused)?;
                let counted = backend.estimated_count(db, coll_name, &options, &comment);
                let n = self.io(ctx, counted)?;
                Ok(number(ctx, n))
            }
            Distinct => {
                let key = args.string(0).map_err(bad)?;
                let filter = args.doc(1).map_err(bad)?.unwrap_or_default();
                let options = read_options(&args, 2, DISTINCT_OPTIONS).map_err(bad)?;
                validate_distinct(&options).map_err(refused)?;
                let ns = Ns {
                    db: db.to_string(),
                    coll: coll_name.to_string(),
                };
                let tx = self.reads();
                let values = tx.distinct(&ns, &key, filter, &options, &comment);
                let values = self.io(ctx, values)?;
                self.js(ctx, &Bson::Array(values))
            }
            GetIndexes => {
                let indexes = self.io(ctx, backend.list_indexes(db, coll_name, &comment))?;
                self.docs(ctx, indexes)
            }
            CollStats | DbStats => {
                let cmd = match method {
                    CollStats => doc! {"collStats": coll_name, "comment": comment},
                    _ => doc! {"dbStats": 1, "comment": comment},
                };
                let reply = self.io(ctx, backend.run_command(db, cmd))?;
                self.js(ctx, &Bson::Document(reply))
            }
            CollectionNames => {
                let infos = self.io(ctx, backend.list_collections(db, &comment))?;
                let mut names: Vec<String> = infos
                    .iter()
                    .filter_map(|i| i.get_str("name").ok().map(str::to_string))
                    .collect();
                names.sort();
                self.js(
                    ctx,
                    &Bson::Array(names.into_iter().map(Bson::String).collect()),
                )
            }
            CollectionInfos => {
                let filter = args.doc(0).map_err(bad)?.unwrap_or_default();
                if !equality_only(&filter) {
                    return Err(bad(tr(Msg::MongoInfosFilter).to_string()));
                }
                let infos = self.io(ctx, backend.list_collections(db, &comment))?;
                let infos = infos
                    .into_iter()
                    .filter(|info| filter.iter().all(|(k, v)| info.get(k) == Some(v)))
                    .collect();
                self.docs(ctx, infos)
            }
            RunCommand | AdminCommand => {
                // A `Read` class means the command is a document of the closed list.
                let Some(mut cmd) = shape.command else {
                    return Err(bad(args.bad_arg(Msg::MongoArgDocument, 0)));
                };
                // Ours, always: the cancel finds the operation by it. Replacing a key keeps
                // its place, so the command name stays the first key.
                cmd.insert("comment", comment);
                let on = if method == AdminCommand { "admin" } else { db };
                let reply = self.io(ctx, backend.run_command(on, cmd))?;
                self.js(ctx, &Bson::Document(reply))
            }
            // Not reads: `call` sends them to `write`, and nothing is sent from here.
            InsertOne | InsertMany | UpdateOne | UpdateMany | ReplaceOne | DeleteOne
            | DeleteMany | FindOneAndUpdate | FindOneAndReplace | FindOneAndDelete | BulkWrite
            | CreateIndex | CreateIndexes | DropIndex | DropIndexes | Drop | RenameCollection
            | CreateCollection | CreateView | DropDatabase => Err(bad(args.not_a_method())),
        }
    }

    /// Adds an unopened cursor: see [`Shared::add_cursor`].
    fn new_cursor<'js>(
        &self,
        ctx: &Ctx<'js>,
        request: CursorRequest,
    ) -> rquickjs::Result<Value<'js>> {
        self.add_cursor(ctx, request, Stream::Unopened, None)
    }

    /// The cursor of an aggregate that answers no documents, as its stage `wrote` them:
    /// already read.
    pub(super) fn spent_cursor<'js>(
        &self,
        ctx: &Ctx<'js>,
        wrote: Option<&'static str>,
    ) -> rquickjs::Result<Value<'js>> {
        let request = CursorRequest::Aggregate {
            db: String::new(),
            coll: None,
            pipeline: Vec::new(),
            batch_size: None,
            max_time_ms: None,
            hint: None,
            options: Document::new(),
        };
        self.add_cursor(ctx, request, Stream::Exhausted, wrote)
    }

    /// Adds a cursor and gives the prelude's cursor object around its id (which closes it
    /// once nothing refers to it). Past [`MAX_CURSORS`] or [`CURSOR_BYTES`], a catchable
    /// error.
    fn add_cursor<'js>(
        &self,
        ctx: &Ctx<'js>,
        request: CursorRequest,
        stream: Stream,
        wrote: Option<&'static str>,
    ) -> rquickjs::Result<Value<'js>> {
        let find = matches!(request, CursorRequest::Find { .. });
        let entry = Cursor {
            request_bytes: request_size(&request),
            request,
            stream,
            wrote,
            buffered: VecDeque::new(),
            buffered_bytes: 0,
        };
        let added = {
            let mut cursors = self.cursors.borrow_mut();
            if cursors.entries.len() >= MAX_CURSORS {
                Err(trf(Msg::MongoTooManyCursors, &[("n", &MAX_CURSORS)]))
            } else if cursors.bytes + entry.bytes() > CURSOR_BYTES {
                Err(cursor_memory())
            } else {
                cursors.last_id += 1;
                let id = cursors.last_id;
                cursors.insert(id, entry);
                Ok(id)
            }
        };
        let id = added.map_err(|message| throw_error(ctx, false, &message))?;
        let wrapped =
            shell_fn(ctx, "cursor").and_then(|wrap| wrap.call::<_, Value>((number(ctx, id), find)));
        if wrapped.is_err() {
            drop(self.cursors.borrow_mut().remove(id));
        }
        wrapped
    }

    /// `__dbtui.cursor(id, method, args)`: a cursor method.
    pub(super) fn cursor<'js>(
        &self,
        ctx: &Ctx<'js>,
        args: &[Value<'js>],
    ) -> rquickjs::Result<Value<'js>> {
        let id = args.first().and_then(cursor_id);
        let method = match args.get(1).and_then(Value::as_string) {
            Some(s) => s.to_string()?,
            None => {
                return Err(throw_error(
                    ctx,
                    true,
                    &trf(Msg::MongoArgString, &[("op", &"__dbtui.cursor"), ("n", &2)]),
                ))
            }
        };
        let undefined = Value::new_undefined(ctx.clone());
        // Closing does no read and works even after a refusal (the job of a cursor nothing
        // refers to may run then). Dropping the stream closes it on the server: at once,
        // or after a refusal once the statement is over.
        if method == "close" {
            let closed = id.and_then(|id| self.cursors.borrow_mut().remove(id));
            match closed {
                Some(closed) if self.kept.borrow().is_some() => {
                    self.closing.borrow_mut().push(closed)
                }
                other => drop(other),
            }
            return Ok(undefined);
        }
        self.rethrow_kept(ctx)?;
        match method.as_str() {
            "sort" | "limit" | "skip" | "project" | "projection" | "hint" | "maxTimeMS"
            | "batchSize" => {
                let value = self
                    .convert_args(ctx, None, args.get(2))?
                    .values
                    .into_iter()
                    .next()
                    .flatten();
                self.modify(ctx, id, &method, value)?;
                Ok(undefined)
            }
            "batch" => {
                self.fill(ctx, id)?;
                let docs = self.take(id, usize::MAX);
                self.docs(ctx, docs)
            }
            "hasNext" => Ok(Value::new_bool(ctx.clone(), self.fill(ctx, id)?)),
            "next" => {
                self.fill(ctx, id)?;
                match self.take(id, 1).pop() {
                    Some(d) => self.js(ctx, &Bson::Document(d)),
                    None => Ok(Value::new_null(ctx.clone())),
                }
            }
            "toArray" => self.to_array(ctx, id),
            "count" => self.count(ctx, id),
            "explain" => {
                let verbosity = self.convert_args(ctx, None, args.get(2))?.values;
                self.explain(ctx, id, verbosity.into_iter().flatten().next())
            }
            _ => Err(self.no_method(ctx, "cursor", &method, &CURSOR_OPS)),
        }
    }

    /// Changes the request of a cursor that was not read yet.
    fn modify(
        &self,
        ctx: &Ctx<'_>,
        id: Option<u64>,
        name: &str,
        value: Option<Bson>,
    ) -> rquickjs::Result<()> {
        enum Fault {
            Used,
            NoMethod,
            Bad(String),
        }
        let op = format!("cursor.{name}");
        let value = value.filter(|b| !matches!(b, Bson::Null));
        let value = value.as_ref();
        let outcome = {
            let mut cursors = self.cursors.borrow_mut();
            match id.and_then(|id| cursors.entries.get_mut(&id)) {
                Some(Cursor {
                    stream: Stream::Unopened,
                    wrote: None,
                    request,
                    ..
                }) => match request {
                    CursorRequest::Find { spec, .. } => {
                        set_find(spec, name, value, &op).map_err(Fault::Bad)
                    }
                    CursorRequest::Aggregate {
                        batch_size,
                        max_time_ms,
                        hint,
                        ..
                    } => match set_common(hint, max_time_ms, batch_size, name, value, &op) {
                        Ok(true) => Ok(()),
                        // The pipeline already says it (plan decision 39).
                        Ok(false) => Err(Fault::NoMethod),
                        Err(message) => Err(Fault::Bad(message)),
                    },
                },
                // Read already, handed to the session, or not a cursor of this session.
                _ => Err(Fault::Used),
            }
        };
        match outcome {
            Ok(()) => Ok(()),
            Err(Fault::Used) => Err(throw_error(ctx, false, tr(Msg::MongoCursorUsed))),
            Err(Fault::Bad(message)) => Err(throw_error(ctx, true, &message)),
            Err(Fault::NoMethod) => Err(self.no_method(ctx, "cursor", name, &CURSOR_OPS)),
        }
    }

    /// Makes sure the cursor has documents buffered when any are left, reading one batch
    /// from the server (opening the cursor first) when nothing is buffered; whether any are.
    fn fill(&self, ctx: &Ctx<'_>, id: Option<u64>) -> rquickjs::Result<bool> {
        let Some(id) = id else { return Ok(false) };
        // Out of the table while it reads: no borrow is held over the I/O and the error it
        // may throw.
        let Some(mut entry) = self.cursors.borrow_mut().remove(id) else {
            return Ok(false);
        };
        let others = self.cursors.borrow().bytes;
        let read = self.read_batch(ctx, &mut entry, others);
        let any = !entry.buffered.is_empty();
        self.cursors.borrow_mut().insert(id, entry);
        read.map(|()| any)
    }

    /// Reads the next batch of `entry` into its buffer when the buffer is empty: up to its
    /// batch size ([`Cursor::batch_size`]), about [`READ_BYTES`] at most, and no more than
    /// [`CURSOR_BYTES`] leaves room for besides what the `others` hold (a read with no room
    /// left is an error). One document at a time: `next_batch` answers as many as asked
    /// whatever their size, and the driver buffers the server's batches anyway, so a call
    /// per document costs no round trip.
    fn read_batch(&self, ctx: &Ctx<'_>, entry: &mut Cursor, others: usize) -> rquickjs::Result<()> {
        if !entry.buffered.is_empty() || matches!(entry.stream, Stream::Exhausted) {
            return Ok(());
        }
        let room = CURSOR_BYTES.saturating_sub(others + entry.bytes());
        if room == 0 {
            return Err(throw_error(ctx, false, &cursor_memory()));
        }
        let budget = room.min(READ_BYTES);
        if let Stream::Unopened = entry.stream {
            // The barrier classified the request when `find`/`aggregate` made it.
            let comment = self.comment();
            let opened = self.io(ctx, self.reads().open_cursor(&entry.request, &comment))?;
            entry.stream = Stream::Open(opened);
        }
        if self.explaining() && matches!(&entry.stream, Stream::Open(stream) if stream.in_tx()) {
            return Err(throw_error(ctx, false, tr(Msg::MongoExplainTxCursor)));
        }
        let want = entry.batch_size();
        let (mut got, mut bytes) = (0, 0);
        while got < want && bytes < budget {
            let Stream::Open(stream) = &mut entry.stream else {
                break;
            };
            let docs = self.io(ctx, stream.next_batch(1))?;
            if docs.is_empty() {
                // Dropping the stream closes it.
                entry.stream = Stream::Exhausted;
                break;
            }
            got += docs.len();
            for doc in docs {
                let size = doc_size(&doc);
                bytes += size;
                entry.buffered_bytes += size;
                entry.buffered.push_back((doc, size));
            }
        }
        Ok(())
    }

    /// Takes up to `max` buffered documents.
    fn take(&self, id: Option<u64>, max: usize) -> Vec<Document> {
        match id {
            Some(id) => self.cursors.borrow_mut().take(id, max),
            None => Vec::new(),
        }
    }

    /// Every document left, read a batch at a time (the conversions and the I/O look at the
    /// interrupter; a large result meets the memory limit, as it should).
    fn to_array<'js>(&self, ctx: &Ctx<'js>, id: Option<u64>) -> rquickjs::Result<Value<'js>> {
        let arr = Array::new(ctx.clone())?;
        let mut limits = self.limits();
        let mut len = 0;
        while self.fill(ctx, id)? {
            for d in self.take(id, usize::MAX) {
                let v =
                    to_js(ctx, &Bson::Document(d), &mut limits).map_err(|e| self.throw(ctx, e))?;
                arr.set(len, v)?;
                len += 1;
            }
        }
        Ok(arr.into_value())
    }

    /// `count` of a `find` cursor: `countDocuments` with its filter, skip and limit.
    fn count<'js>(&self, ctx: &Ctx<'js>, id: Option<u64>) -> rquickjs::Result<Value<'js>> {
        let found = {
            let cursors = self.cursors.borrow();
            match id
                .and_then(|id| cursors.entries.get(&id))
                .map(|c| &c.request)
            {
                Some(CursorRequest::Find { db, coll, spec }) => Some(Some((
                    db.clone(),
                    coll.clone(),
                    spec.filter.clone(),
                    (spec.skip, spec.limit.map(i64::unsigned_abs)),
                    count_options(spec),
                ))),
                Some(CursorRequest::Aggregate { .. }) => Some(None),
                None => None,
            }
        };
        let (db, coll, filter, page, options) = match found {
            Some(Some(query)) => query,
            Some(None) => return Err(self.no_method(ctx, "cursor", "count", &CURSOR_OPS)),
            None => return Ok(number(ctx, 0)),
        };
        let options = options.map_err(|e| throw_error(ctx, true, &message_of(e)))?;
        let op = format!("db.{}.countDocuments", shown_name(&coll));
        // A read, which no policy asks about: a question counts as a no.
        if self.check(ctx, &op, class_of(Op::Count))? != Verdict::Run {
            return Err(self.abort(ctx, DbError::OpDeclined { op }));
        }
        self.count_documents(ctx, Ns { db, coll }, filter, page, &options)
    }

    /// `explain` of a cursor that nothing read, which stays as it is: the server's reply.
    /// Always outside the transaction, where the server refuses it.
    fn explain<'js>(
        &self,
        ctx: &Ctx<'js>,
        id: Option<u64>,
        verbosity: Option<Bson>,
    ) -> rquickjs::Result<Value<'js>> {
        // First: whatever else is wrong with the call, that is what the user has to know.
        if let Some(stage) = id.and_then(|id| self.cursors.borrow().wrote(id)) {
            let message = trf(Msg::MongoExplainRan, &[("stage", &stage)]);
            return Err(throw_error(ctx, false, &message));
        }
        let mut known = Verbosity::ALL.into_iter();
        let verbosity = match verbosity {
            None | Some(Bson::Null) => Some(Verbosity::QueryPlanner),
            Some(Bson::String(name)) => known.find(|v| v.name() == name),
            Some(_) => None,
        };
        let Some(verbosity) = verbosity else {
            let list = Verbosity::ALL.map(Verbosity::name).join(", ");
            let message = trf(Msg::MongoExplainVerbosity, &[("list", &list)]);
            return Err(throw_error(ctx, true, &message));
        };
        let request = id.and_then(|id| self.cursors.borrow().unread(id));
        let Some(request) = request else {
            return Err(throw_error(ctx, false, tr(Msg::MongoExplainUsed)));
        };
        let class = match &request {
            CursorRequest::Find { .. } => class_of(Op::Find),
            CursorRequest::Aggregate { pipeline, .. } => class_of(Op::Aggregate(pipeline)),
        };
        // A read, which no policy asks about: a question counts as a no.
        if self.check(ctx, "cursor.explain", class)? != Verdict::Run {
            let op = "cursor.explain".to_string();
            return Err(self.abort(ctx, DbError::OpDeclined { op }));
        }
        let comment = self.comment();
        let explained = self.backend.explain(&request, verbosity, &comment);
        let reply = self.io(ctx, explained)?;
        self.js(ctx, &Bson::Document(reply))
    }

    /// Whether the running statement is being explained.
    fn explaining(&self) -> bool {
        self.policy.get() == Policy::Explain
    }

    /// Where the reads of the running statement go: outside the transaction when it is being
    /// explained, since one that fails or is cancelled would end it.
    fn reads(&self) -> TxControl {
        if self.explaining() {
            self.tx.outside()
        } else {
            self.tx.clone()
        }
    }

    /// `countDocuments`, which the barrier let through; `page` is its `skip` and `limit`.
    fn count_documents<'js>(
        &self,
        ctx: &Ctx<'js>,
        ns: Ns,
        filter: Document,
        (skip, limit): (Option<u64>, Option<u64>),
        options: &Document,
    ) -> rquickjs::Result<Value<'js>> {
        let comment = self.comment();
        let tx = self.reads();
        let counted = tx.count_documents(&ns, filter, skip, limit, options, &comment);
        let n = self.io(ctx, counted)?;
        Ok(number(ctx, n))
    }

    /// `__dbtui.noMethod(kind, name, names)`: the `TypeError` of a name that is not a method
    /// of a shell object, with every method it has, in alphabetical order.
    pub(super) fn no_method<S: AsRef<str>>(
        &self,
        ctx: &Ctx<'_>,
        kind: &str,
        name: &str,
        names: &[S],
    ) -> rquickjs::Error {
        if let Err(kept) = self.rethrow_kept(ctx) {
            return kept;
        }
        throw_error(ctx, true, &no_method_text(kind, name, names))
    }

    /// `__dbtui.notBound(kind, name)`: the `TypeError` of a shell method called on
    /// something that is not a shell object of its kind.
    pub(super) fn not_bound(&self, ctx: &Ctx<'_>, kind: &str, name: &str) -> rquickjs::Error {
        if let Err(kept) = self.rethrow_kept(ctx) {
            return kept;
        }
        let message = trf(
            Msg::MongoNotBound,
            &[("name", &name), ("kind", &kind_text(kind))],
        );
        throw_error(ctx, true, &message)
    }

    /// The cursor a statement's final value is, taken for the session: what the script read
    /// and did not consume, then the rest. The entry stays, exhausted, so the variable that
    /// may still hold it reads nothing more. `None` for any other value (an id that is not
    /// a cursor of this session included).
    ///
    /// In a statement that is being explained nothing is taken: see [`Engine::eval_with`].
    ///
    /// [`Engine::eval_with`]: super::Engine::eval_with
    pub(super) fn final_cursor(
        &self,
        v: &Value<'_>,
    ) -> Result<Option<PendingCursor>, ConvertError> {
        let Some(obj) = v.as_object() else {
            return Ok(None);
        };
        if !has_own(obj, CURSOR_KEY, &mut self.limits())? {
            return Ok(None);
        }
        let Some(id) = cursor_id(&obj.get::<_, Value>(CURSOR_KEY)?) else {
            return Ok(None);
        };
        let mut cursors = self.cursors.borrow_mut();
        if self.explaining() {
            let unread = cursors.unread(id);
            return Ok(Some(PendingCursor {
                buffered: Vec::new(),
                source: unread.map_or(CursorSource::Exhausted, CursorSource::Unopened),
            }));
        }
        let buffered = cursors.take(id, usize::MAX);
        let Some(entry) = cursors.entries.get_mut(&id) else {
            return Ok(None);
        };
        let source = match std::mem::replace(&mut entry.stream, Stream::Exhausted) {
            Stream::Unopened => CursorSource::Unopened(entry.request.clone()),
            Stream::Open(stream) => CursorSource::Open(stream),
            Stream::Exhausted => CursorSource::Exhausted,
        };
        Ok(Some(PendingCursor { buffered, source }))
    }
}

/// Throws a `TypeError` (`type_error`) or an `Error` with `message`, made without the
/// 256-byte cap of QuickJS's `JS_Throw*Error` messages and without running JavaScript: the
/// message is defined, not assigned, so no setter on `Error.prototype` runs (the prelude
/// fixes `Error.prepareStackTrace` and `Error.stackTraceLimit`, the other hooks of making
/// an error).
pub(super) fn throw_error(ctx: &Ctx<'_>, type_error: bool, message: &str) -> rquickjs::Error {
    let raw = ctx.as_raw().as_ptr();
    // SAFETY: what `Exception::throw_type` does: a live context, a `%s` format and a
    // NUL-terminated argument; the thrown value stays pending in the context.
    unsafe {
        if type_error {
            qjs::JS_ThrowTypeError(raw, c"%s".as_ptr(), c"".as_ptr());
        } else {
            qjs::JS_ThrowPlainError(raw, c"%s".as_ptr(), c"".as_ptr());
        }
    }
    let error = ctx.catch();
    // An out-of-memory error stays what it is.
    if !error.is_uncatchable_error() {
        if let Some(obj) = error.as_object() {
            let _ = obj.prop("message", Property::from(message).writable().configurable());
        }
    }
    ctx.throw(error)
}

/// The kind of object the methods of a collection (`collection`) or of a database are of,
/// and their names.
fn methods_of(collection: bool) -> (&'static str, &'static [&'static str]) {
    if collection {
        ("collection", methods::COLLECTION)
    } else {
        ("database", methods::DATABASE)
    }
}

/// The message of a method `name` that an object of `kind`, whose methods are `names`, does
/// not have.
fn no_method_text<S: AsRef<str>>(kind: &str, name: &str, names: &[S]) -> String {
    let mut names: Vec<&str> = names.iter().map(AsRef::as_ref).collect();
    names.sort_unstable();
    trf(
        Msg::MongoNoMethod,
        &[
            ("name", &name),
            ("kind", &kind_text(kind)),
            ("list", &names.join(", ")),
        ],
    )
}

/// The message of a cursor past [`CURSOR_BYTES`].
fn cursor_memory() -> String {
    trf(Msg::MongoCursorMemory, &[("mb", &(CURSOR_BYTES >> 20))])
}

/// The localized `{kind}` of the shell messages; the prelude passes `database`,
/// `collection` or `cursor`.
fn kind_text(kind: &str) -> &'static str {
    tr(match kind {
        "database" => Msg::MongoKindDatabase,
        "collection" => Msg::MongoKindCollection,
        _ => Msg::MongoKindCursor,
    })
}

/// The name of `db` or of a collection (`loja`, `loja.pedidos`), `None` for any other value.
pub(super) fn shell_name(v: &Value<'_>) -> rquickjs::Result<Option<String>> {
    if !v.is_object() {
        return Ok(None);
    }
    shell_fn(v.ctx(), "name")?.call((v.clone(),))
}

/// Whether `v` is the reply of a write, marked by the prelude when it was made.
pub(super) fn is_reply(v: &Value<'_>) -> rquickjs::Result<bool> {
    if !v.is_object() {
        return Ok(false);
    }
    shell_fn(v.ctx(), "isReply")?.call((v.clone(),))
}

/// The function `name` of the prelude's frozen `__dbtui.shell` (which user code cannot
/// replace: `__dbtui` is a non-writable, non-configurable global).
pub(super) fn shell_fn<'js>(
    ctx: &Ctx<'js>,
    name: &str,
) -> rquickjs::Result<rquickjs::Function<'js>> {
    let host: Object = ctx.globals().get("__dbtui")?;
    let shell: Object = host.get("shell")?;
    shell.get(name)
}

/// Points the global `db` at database `name` (the start and `use`). The property is
/// defined, not assigned, so a setter the script put on `globalThis.db` does not run; one
/// a top-level `var db` made non-configurable gets the new value. Fails only when the
/// script made `db` read-only and non-configurable.
pub(super) fn point_db(ctx: &Ctx<'_>, name: &str) -> rquickjs::Result<()> {
    let db: Value = shell_fn(ctx, "database")?.call((name,))?;
    let globals = ctx.globals();
    let whole = Property::from(db.clone())
        .writable()
        .enumerable()
        .configurable();
    if globals.prop("db", whole).is_ok() {
        return Ok(());
    }
    drop(ctx.catch());
    globals.prop("db", Property::from(db))
}

/// The name of the database the global `db` is, `None` when it is anything else. It runs no
/// code of the script (`current` in the prelude). `None` too when there is no room left to ask.
pub(super) fn current_db(ctx: &Ctx<'_>) -> Option<String> {
    let name = shell_fn(ctx, "current").and_then(|current| current.call(()));
    name.unwrap_or_else(|_| {
        drop(ctx.catch());
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_borrows_the_first_argument() {
        let args = vec![Some(Bson::Array(vec![
            Bson::Document(doc! {"a": 1}),
            Bson::Int32(2),
        ]))];
        let shape = Shape::of(&args);
        let Some(Bson::Array(items)) = &args[0] else {
            unreachable!()
        };
        assert!(std::ptr::eq(shape.items, items.as_slice()), "not a copy");
        assert_eq!(
            (shape.list.as_slice(), shape.whole_list),
            (&[doc! {"a": 1}][..], false)
        );
        let filter = [Some(Bson::Document(doc! {"x": 1}))];
        let shape = Shape::of(&filter);
        assert!(shape.items.is_empty() && shape.list.is_empty() && !shape.whole_list);
        assert_eq!(shape.filter, doc! {"x": 1});
    }
}
