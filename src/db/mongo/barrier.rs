//! The operation barrier: classifies every MongoDB shell operation and refuses the ones a
//! session does not allow, before anything leaves the process.
//!
//! Classification fails closed: whatever is not known to be a read is not a read.

use bson::{Bson, Document};

use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};

/// What an operation does to the server (spec §7.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpClass {
    /// Only reads data or metadata.
    Read,
    /// Creates or changes data, indexes or collections.
    Write,
    /// Removes data, or changes every document of a collection.
    Destructive,
    /// Any command outside the closed list of reads.
    Admin,
}

/// One call of the shell API that reaches the server, with what classifying it needs.
#[derive(Debug, Clone, Copy)]
pub enum Op<'a> {
    /// `find`.
    Find,
    /// `findOne`.
    FindOne,
    /// `count`.
    Count,
    /// `estimatedCount`.
    EstimatedCount,
    /// `distinct`.
    Distinct,
    /// `listIndexes`.
    ListIndexes,
    /// `collStats`.
    CollStats,
    /// `dbStats`.
    DbStats,
    /// `listCollections`.
    ListCollections,
    /// `listDatabases`.
    ListDatabases,
    /// `aggregate`.
    Aggregate(&'a [Document]),
    /// `runCommand`.
    RunCommand(&'a Document),
    /// `insertOne`.
    InsertOne,
    /// `insertMany`.
    InsertMany,
    /// `replaceOne`.
    ReplaceOne,
    /// `findOneAndUpdate`.
    FindOneAndUpdate,
    /// `findOneAndReplace`.
    FindOneAndReplace,
    /// `findOneAndDelete`.
    FindOneAndDelete,
    /// `updateOne`.
    UpdateOne,
    /// `deleteOne`.
    DeleteOne,
    /// `updateMany`.
    UpdateMany(&'a Document),
    /// `deleteMany`.
    DeleteMany(&'a Document),
    /// `bulkWrite`, its items as given (any of them may not be a document).
    BulkWrite(&'a [Bson]),
    /// `createIndex`.
    CreateIndex,
    /// `createCollection`.
    CreateCollection,
    /// `createView`.
    CreateView,
    /// `dropIndex`.
    DropIndex,
    /// `drop`.
    Drop,
    /// `renameCollection`.
    RenameCollection,
    /// `dropDatabase`.
    DropDatabase,
}

/// The class of one operation.
pub fn class_of(op: Op<'_>) -> OpClass {
    use Op::*;
    match op {
        Find | FindOne | Count | EstimatedCount | Distinct | ListIndexes | CollStats | DbStats
        | ListCollections | ListDatabases => OpClass::Read,
        Aggregate(pipeline) if pipeline_writes(pipeline) => OpClass::Write,
        Aggregate(_) => OpClass::Read,
        RunCommand(cmd) => command_class(cmd),
        UpdateMany(filter) | DeleteMany(filter) if filter.is_empty() => OpClass::Destructive,
        BulkWrite(items) if items.iter().any(bulk_item_is_destructive) => OpClass::Destructive,
        Drop | DropIndex | DropDatabase | RenameCollection => OpClass::Destructive,
        InsertOne | InsertMany | ReplaceOne | FindOneAndUpdate | FindOneAndReplace
        | FindOneAndDelete | UpdateOne | DeleteOne | UpdateMany(_) | DeleteMany(_)
        | BulkWrite(_) | CreateIndex | CreateCollection | CreateView => OpClass::Write,
    }
}

/// A `bulkWrite` item that deletes or updates many documents with no filter. Fails closed:
/// an item that is not a document is destructive, and a malformed operation body or a
/// filter that is not a document counts as filterless (as for `updateMany`/`deleteMany`).
fn bulk_item_is_destructive(item: &Bson) -> bool {
    let Bson::Document(item) = item else {
        return true;
    };
    ["deleteMany", "updateMany"].iter().any(|name| {
        item.get(name).is_some_and(|body| match body {
            Bson::Document(body) => match body.get("filter") {
                Some(Bson::Document(filter)) => filter.is_empty(),
                None | Some(_) => true,
            },
            _ => true,
        })
    })
}

/// `runCommand`: Read only for the closed list of spec §7.8, judged by the document's
/// FIRST key, which is what the server runs (names compared without case,
/// `isMaster`/`ismaster` as `hello`; `explain` by the first key of what it explains);
/// anything else, an empty document included, is Admin.
pub fn command_class(cmd: &Document) -> OpClass {
    let Some((name, value)) = cmd.iter().next() else {
        return OpClass::Admin;
    };
    match name.to_ascii_lowercase().as_str() {
        "ping" | "buildinfo" | "hello" | "ismaster" | "serverstatus" | "dbstats" | "collstats"
        | "listcollections" | "listindexes" | "listdatabases" | "count" | "distinct" | "find" => {
            OpClass::Read
        }
        "aggregate" => match cmd.get("pipeline") {
            Some(Bson::Array(stages)) => {
                let docs: Option<Vec<Document>> =
                    stages.iter().map(|s| s.as_document().cloned()).collect();
                match docs {
                    Some(docs) if !pipeline_writes(&docs) => OpClass::Read,
                    _ => OpClass::Admin,
                }
            }
            _ => OpClass::Admin,
        },
        "explain" => match value {
            Bson::Document(inner) => command_class(inner),
            _ => OpClass::Admin,
        },
        _ => OpClass::Admin,
    }
}

/// Whether a pipeline has a top-level `$out` or `$merge` stage (any key of any stage).
pub fn pipeline_writes(pipeline: &[Document]) -> bool {
    pipeline
        .iter()
        .any(|stage| stage.keys().any(|k| k == "$out" || k == "$merge"))
}

/// What a session lets through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// CLI, MCP and the AI's read mode: reads only, refusals say "read-only".
    ReadOnly,
    /// The TUI in stage 2a: reads only, refusals say writes come later.
    ReadsOnly,
}

impl Policy {
    /// `Ok` when `class` may run; else the refusal for operation `op` (e.g. `db.c.insertOne`).
    pub fn check(self, op: &str, class: OpClass) -> Result<(), DbError> {
        match class {
            OpClass::Read => Ok(()),
            _ => Err(DbError::OpRefused {
                op: op.to_string(),
                class,
                read_only: self == Policy::ReadOnly,
            }),
        }
    }
}

impl OpClass {
    /// The class as shown in refusal messages.
    pub fn localized(self) -> String {
        match self {
            // Reads are never refused; the name exists only to keep this total.
            OpClass::Read => "read".to_string(),
            OpClass::Write => tr(Msg::MongoClassWrite).to_string(),
            OpClass::Destructive => tr(Msg::MongoClassDestructive).to_string(),
            OpClass::Admin => tr(Msg::MongoClassAdmin).to_string(),
        }
    }
}

/// The localized text of a refusal.
pub(crate) fn refusal_text(op: &str, class: OpClass, read_only: bool) -> String {
    let msg = if read_only {
        Msg::MongoReadOnlyRefused
    } else {
        Msg::MongoWriteLater
    };
    trf(msg, &[("op", &op), ("class", &class.localized())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    #[test]
    fn every_method_has_its_class() {
        use Op::*;
        let read = [doc! {"$match": {}}, doc! {"$group": {"_id": 1}}];
        let out = [doc! {"$match": {}}, doc! {"$out": "x"}];
        let merge = [doc! {"$merge": {"into": "x"}}];
        let sneaky = [doc! {"$match": {}, "$out": "x"}];
        let (empty, some) = (doc! {}, doc! {"a": 1});
        let table: Vec<(Op, OpClass)> = vec![
            (Find, OpClass::Read),
            (FindOne, OpClass::Read),
            (Count, OpClass::Read),
            (EstimatedCount, OpClass::Read),
            (Distinct, OpClass::Read),
            (ListIndexes, OpClass::Read),
            (CollStats, OpClass::Read),
            (DbStats, OpClass::Read),
            (ListCollections, OpClass::Read),
            (ListDatabases, OpClass::Read),
            (Aggregate(&read), OpClass::Read),
            (Aggregate(&out), OpClass::Write),
            (Aggregate(&merge), OpClass::Write),
            (Aggregate(&sneaky), OpClass::Write),
            (InsertOne, OpClass::Write),
            (InsertMany, OpClass::Write),
            (ReplaceOne, OpClass::Write),
            (UpdateOne, OpClass::Write),
            (DeleteOne, OpClass::Write),
            (UpdateMany(&some), OpClass::Write),
            (UpdateMany(&empty), OpClass::Destructive),
            (DeleteMany(&some), OpClass::Write),
            (DeleteMany(&empty), OpClass::Destructive),
            (FindOneAndUpdate, OpClass::Write),
            (FindOneAndReplace, OpClass::Write),
            (FindOneAndDelete, OpClass::Write),
            (CreateIndex, OpClass::Write),
            (CreateCollection, OpClass::Write),
            (CreateView, OpClass::Write),
            (DropIndex, OpClass::Destructive),
            (Drop, OpClass::Destructive),
            (RenameCollection, OpClass::Destructive),
            (DropDatabase, OpClass::Destructive),
        ];
        for (op, want) in table {
            assert_eq!(class_of(op), want, "{op:?}");
        }
    }

    #[test]
    fn bulk_write_takes_its_strongest_item() {
        let w = [
            doc! {"insertOne": {"document": {}}},
            doc! {"deleteMany": {"filter": {"a": 1}}},
        ];
        let d1 = [
            doc! {"insertOne": {"document": {}}},
            doc! {"deleteMany": {"filter": {}}},
        ];
        let d2 = [doc! {"updateMany": {"update": {"$set": {"a": 1}}}}];
        let [w, d1, d2] = [&w[..], &d1[..], &d2[..]].map(|items| {
            items
                .iter()
                .cloned()
                .map(Bson::Document)
                .collect::<Vec<_>>()
        });
        assert_eq!(class_of(Op::BulkWrite(&w)), OpClass::Write);
        assert_eq!(class_of(Op::BulkWrite(&d1)), OpClass::Destructive);
        assert_eq!(class_of(Op::BulkWrite(&d2)), OpClass::Destructive);
    }

    #[test]
    fn run_command_reads_only_from_the_closed_list() {
        for cmd in [
            doc! {"ping": 1},
            doc! {"buildInfo": 1},
            doc! {"buildinfo": 1},
            doc! {"hello": 1},
            doc! {"isMaster": 1},
            doc! {"serverStatus": 1},
            doc! {"dbStats": 1},
            doc! {"collStats": "c"},
            doc! {"listCollections": 1},
            doc! {"listIndexes": "c"},
            doc! {"listDatabases": 1},
            doc! {"count": "c"},
            doc! {"distinct": "c", "key": "a"},
            doc! {"find": "c"},
            doc! {"aggregate": "c", "pipeline": [{"$match": {}}], "cursor": {}},
            doc! {"explain": {"find": "c"}},
        ] {
            assert_eq!(command_class(&cmd), OpClass::Read, "{cmd}");
        }
        for cmd in [
            doc! {"aggregate": "c", "pipeline": [{"$out": "x"}], "cursor": {}},
            doc! {"explain": {"aggregate": "c", "pipeline": [{"$merge": {"into": "x"}}]}},
            doc! {"explain": {"delete": "c", "deletes": []}},
            doc! {"insert": "c", "documents": []},
            doc! {"dropDatabase": 1},
            doc! {"killOp": 1, "op": 3},
            doc! {"createUser": "u"},
            doc! {"setParameter": 1},
            doc! {"shutdown": 1},
            doc! {"eval": "1"},
            doc! {},
            doc! {"getMore": 1},
            doc! {"insert": "c", "ping": 1, "documents": [{}]},
            doc! {"explain": {"update": "c", "find": "c"}},
        ] {
            assert_eq!(command_class(&cmd), OpClass::Admin, "{cmd}");
        }
    }

    #[test]
    fn malformed_operations_fail_closed() {
        for (cmd, want) in [
            // `aggregate` without a pipeline, with one that is not an array, or with a stage
            // that is not a document.
            (doc! {"aggregate": "c", "cursor": {}}, OpClass::Admin),
            (
                doc! {"aggregate": "c", "pipeline": {"$match": {}}, "cursor": {}},
                OpClass::Admin,
            ),
            (
                doc! {"aggregate": "c", "pipeline": [{"$match": {}}, 1], "cursor": {}},
                OpClass::Admin,
            ),
            // `$out` in a key that is not the stage's first.
            (
                doc! {"aggregate": "c", "pipeline": [{"$match": {}, "$out": "x"}], "cursor": {}},
                OpClass::Admin,
            ),
            // `explain` of something that is not a command.
            (doc! {"explain": 1}, OpClass::Admin),
            // Names in another case.
            (doc! {"PING": 1}, OpClass::Read),
            (doc! {"ListCollections": 1}, OpClass::Read),
            (doc! {"FIND": "c"}, OpClass::Read),
            (doc! {"DROPDATABASE": 1}, OpClass::Admin),
            // Writes reached through `runCommand`.
            (
                doc! {"mapReduce": "c", "map": "f", "reduce": "g", "out": "x"},
                OpClass::Admin,
            ),
            (
                doc! {"findAndModify": "c", "query": {}, "remove": true},
                OpClass::Admin,
            ),
            (
                doc! {"bulkWrite": 1, "ops": [], "nsInfo": []},
                OpClass::Admin,
            ),
        ] {
            assert_eq!(command_class(&cmd), want, "{cmd}");
        }
        let item = |d: Document| Bson::Document(d);
        for (items, want) in [
            // An item that is not a document.
            (vec![Bson::Int32(1)], OpClass::Destructive),
            (
                vec![item(doc! {"insertOne": {"document": {}}}), Bson::Null],
                OpClass::Destructive,
            ),
            // A body that is not a document.
            (vec![item(doc! {"deleteMany": 1})], OpClass::Destructive),
            (vec![item(doc! {"updateMany": "x"})], OpClass::Destructive),
            // A filter that is not a document, like an empty one.
            (
                vec![item(doc! {"deleteMany": {"filter": 1}})],
                OpClass::Destructive,
            ),
            (
                vec![item(doc! {"updateMany": {"filter": [], "update": {}}})],
                OpClass::Destructive,
            ),
            // A malformed body of a one-document operation stays a write.
            (vec![item(doc! {"deleteOne": 1})], OpClass::Write),
        ] {
            assert_eq!(class_of(Op::BulkWrite(&items)), want, "{items:?}");
        }
    }

    #[test]
    fn policies_refuse_everything_but_reads() {
        for policy in [Policy::ReadOnly, Policy::ReadsOnly] {
            assert_eq!(policy.check("db.c.find", OpClass::Read), Ok(()));
            for class in [OpClass::Write, OpClass::Destructive, OpClass::Admin] {
                assert_eq!(
                    policy.check("db.c.insertOne", class),
                    Err(DbError::OpRefused {
                        op: "db.c.insertOne".into(),
                        class,
                        read_only: policy == Policy::ReadOnly
                    })
                );
            }
        }
        let msg = Policy::ReadsOnly
            .check("db.c.drop", OpClass::Destructive)
            .unwrap_err()
            .localized();
        assert!(msg.contains("db.c.drop"), "{msg}");
    }
}
