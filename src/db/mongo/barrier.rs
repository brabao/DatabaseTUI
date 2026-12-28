//! The operation barrier: classifies every MongoDB shell operation and refuses the ones a
//! session does not allow, before anything leaves the process.
//!
//! Classification fails closed: whatever is not known to be a read is not a read.

use bson::{Bson, Document};

use crate::db::{ConnectTarget, DbError};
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

/// The class of `op` run on database `db`, where `colls` are the collections it names (its
/// own, and the one it makes or renames to).
///
/// A write to a database (`admin`, `config`, `local`) or a collection (`system.*`) of the
/// server's own is administrative whatever the method: deleting a document of
/// `admin.system.users` deletes a user. An aggregate writes where its `$out` or `$merge` says.
pub fn class_at(op: Op<'_>, db: &str, colls: &[&str]) -> OpClass {
    let class = class_of(op);
    let reserved = match (class, op) {
        (OpClass::Read | OpClass::Admin, _) => false,
        (_, Op::Aggregate(pipeline)) => pipeline_writes_reserved(pipeline, db),
        _ => is_reserved(db, "") || colls.iter().any(|coll| is_reserved(db, coll)),
    };
    if reserved {
        OpClass::Admin
    } else {
        class
    }
}

/// Whether `db.coll` belongs to the server: anything in `admin`, `config` or `local`, and the
/// collection `system` or one under `system.` anywhere. Database names are compared without
/// case: the server takes no two that differ only by it.
///
/// A database name that is empty or has a dot is reserved too. No database can have it, but a
/// command that takes a whole namespace (`renameCollection`) gets it joined to the
/// collection's, and the server splits that at the first dot: `admin.system` and `users` are
/// `admin` and `system.users`.
pub(super) fn is_reserved(db: &str, coll: &str) -> bool {
    db.is_empty()
        || db.contains('.')
        || ["admin", "config", "local"]
            .iter()
            .any(|name| db.eq_ignore_ascii_case(name))
        || coll == "system"
        || coll.starts_with("system.")
}

/// Whether a `$out` or `$merge` of `pipeline`, run on `db`, writes to a reserved collection.
/// Fails closed: a target that cannot be read is one.
fn pipeline_writes_reserved(pipeline: &[Document], db: &str) -> bool {
    let reserved = |target: Option<&Bson>| match target {
        Some(Bson::String(coll)) => is_reserved(db, coll),
        Some(Bson::Document(to)) => match (to.get("db"), to.get("coll")) {
            (None, Some(Bson::String(coll))) => is_reserved(db, coll),
            (Some(Bson::String(db)), Some(Bson::String(coll))) => is_reserved(db, coll),
            _ => true,
        },
        _ => true,
    };
    pipeline
        .iter()
        .flatten()
        .any(|(stage, target)| match (stage.as_str(), target) {
            ("$out", target) => reserved(Some(target)),
            ("$merge", Bson::Document(merge)) => reserved(merge.get("into")),
            ("$merge", target) => reserved(Some(target)),
            _ => false,
        })
}

/// A `bulkWrite` item that deletes or updates many documents with no filter. Fails closed:
/// an item that is not a document is destructive, and a malformed operation body or a
/// filter that is not a document counts as filterless (as for `updateMany`/`deleteMany`).
pub(super) fn bulk_item_is_destructive(item: &Bson) -> bool {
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
    writing_stage(pipeline).is_some()
}

/// The first `$out` or `$merge` of a pipeline: its name.
pub fn writing_stage(pipeline: &[Document]) -> Option<&'static str> {
    let names = pipeline.iter().flat_map(Document::keys);
    names
        .filter_map(|name| ["$out", "$merge"].into_iter().find(|stage| stage == name))
        .next()
}

/// What a session lets through: one policy per row of the table of spec §7.8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// CLI and MCP without `--write` (or on production without
    /// `--allow-production`) and the AI agent in its Read-only mode: reads only.
    ReadOnly,
    /// The TUI outside production: everything runs.
    Free,
    /// The TUI on production: destructive and administrative operations are asked first, and
    /// so is what would save the earlier writes of the transaction
    /// ([`Policy::asks_before_saving`]).
    Ask,
    /// CLI and MCP with writes, outside production: everything but administrative.
    Unattended,
    /// CLI and MCP with writes on production: neither destructive nor administrative.
    UnattendedProduction,
    /// The AI agent in its Free mode, outside production. What it writes waits in a
    /// transaction for a person to commit it, so whatever the transaction does not take is
    /// asked first, and so is what is administrative.
    Agent,
    /// The AI agent in its Free mode, on production: as [`Policy::Agent`], and what is
    /// destructive is asked in the transaction too.
    AgentProduction,
    /// A statement that is being explained, in any session: reads only.
    Explain,
}

/// What a [`Policy`] does with an operation of some class.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// It runs.
    Run,
    /// It runs only after a person confirms it.
    Ask,
    /// It does not run.
    Refuse,
}

impl Policy {
    /// What this policy does with an operation of `class`, which runs `outside` the session's
    /// transaction or in it. Only the agent's policies tell the two apart; no policy refuses in
    /// one place what it lets run in the other.
    pub fn verdict(self, class: OpClass, outside: bool) -> Verdict {
        use OpClass::{Admin, Destructive, Read, Write};
        match (self, class) {
            (_, Read) | (Policy::Free, _) => Verdict::Run,
            (Policy::ReadOnly | Policy::Explain, _) => Verdict::Refuse,
            (Policy::Ask, Write) => Verdict::Run,
            (Policy::Ask, Destructive | Admin) => Verdict::Ask,
            (Policy::Unattended, Write | Destructive) => Verdict::Run,
            (Policy::UnattendedProduction, Write) => Verdict::Run,
            (Policy::Unattended, Admin) => Verdict::Refuse,
            (Policy::UnattendedProduction, Destructive | Admin) => Verdict::Refuse,
            (Policy::Agent | Policy::AgentProduction, Write) if !outside => Verdict::Run,
            (Policy::Agent, Destructive) if !outside => Verdict::Run,
            (Policy::Agent | Policy::AgentProduction, Write | Destructive | Admin) => Verdict::Ask,
        }
    }

    /// Whether it is one of the agent's Free mode, whose verdicts depend on where the operation
    /// runs.
    pub fn is_free_agent(self) -> bool {
        matches!(self, Policy::Agent | Policy::AgentProduction)
    }

    /// Whether an operation that would save the earlier writes of the transaction, which waits
    /// for a person, is asked about whatever its class: on the production connection of a person,
    /// whose manual mode promises that nothing is saved without a yes. The agent's policies ask
    /// about everything outside the transaction, this included.
    pub fn asks_before_saving(self) -> bool {
        self == Policy::Ask || self.is_free_agent()
    }

    /// `Ok` with the verdict when `class` may run, at once ([`Verdict::Run`]) or once
    /// confirmed ([`Verdict::Ask`]); else the refusal for operation `op`
    /// (e.g. `db.c.insertOne`). `outside` is as in [`Policy::verdict`].
    pub fn check(self, op: &str, class: OpClass, outside: bool) -> Result<Verdict, DbError> {
        match self.verdict(class, outside) {
            Verdict::Refuse => Err(DbError::OpRefused {
                op: op.to_string(),
                class,
                policy: self,
            }),
            verdict => Ok(verdict),
        }
    }

    /// The policy of a session opened on `target`. A read-only session only reads; the AI
    /// agent's has its own; otherwise it depends on whether a person is there to answer
    /// ([`ConnectTarget::attended`]). All but the first depend on whether the connection is
    /// production.
    pub fn for_target(target: &ConnectTarget) -> Policy {
        if target.read_only {
            return Policy::ReadOnly;
        }
        if target.agent {
            return if target.config.production {
                Policy::AgentProduction
            } else {
                Policy::Agent
            };
        }
        match (target.attended, target.config.production) {
            (true, true) => Policy::Ask,
            (true, false) => Policy::Free,
            (false, true) => Policy::UnattendedProduction,
            (false, false) => Policy::Unattended,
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
pub(crate) fn refusal_text(op: &str, class: OpClass, policy: Policy) -> String {
    let msg = match (policy, class) {
        (Policy::Unattended, OpClass::Admin) => Msg::MongoRefusedAdmin,
        (Policy::UnattendedProduction, _) => Msg::MongoRefusedProduction,
        (Policy::Explain, _) => Msg::MongoExplainRefused,
        // `Free`, `Ask` and the agent's refuse nothing, and `Unattended` only administrative
        // commands; the read-only text keeps this total.
        (
            Policy::ReadOnly
            | Policy::Free
            | Policy::Ask
            | Policy::Unattended
            | Policy::Agent
            | Policy::AgentProduction,
            _,
        ) => Msg::MongoReadOnlyRefused,
    };
    trf(msg, &[("op", &op), ("class", &class.localized())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{ConnectionConfig, ConnectionParams};
    use crate::db::types::DriverKind;
    use bson::doc;
    use std::time::Duration;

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
    fn a_write_to_the_server_s_own_collections_is_administrative() {
        use Op::*;
        let some = doc! {"a": 1};
        for db in ["admin", "config", "local", "Admin"] {
            for op in [
                InsertOne,
                DeleteMany(&some),
                CreateIndex,
                Drop,
                DropDatabase,
            ] {
                assert_eq!(class_at(op, db, &["x"]), OpClass::Admin, "{db} {op:?}");
                assert_eq!(class_at(op, db, &[]), OpClass::Admin, "{db} {op:?}");
            }
            assert_eq!(class_at(Find, db, &["system.users"]), OpClass::Read);
        }
        for coll in ["system", "system.users", "system.buckets.x"] {
            assert_eq!(class_at(DeleteOne, "shop", &[coll]), OpClass::Admin);
            // The new name counts as well as the old one.
            assert_eq!(
                class_at(RenameCollection, "shop", &["a", coll]),
                OpClass::Admin
            );
            assert_eq!(class_at(Find, "shop", &[coll]), OpClass::Read);
        }
        // The server splits a namespace at its first dot, wherever the script put it.
        for (db, coll) in [
            ("admin.system", "users"),
            ("shop.system", "x"),
            ("config.x", "y"),
            ("", "admin.x"),
        ] {
            for op in [RenameCollection, DeleteOne, Drop, DropDatabase] {
                assert_eq!(class_at(op, db, &[coll]), OpClass::Admin, "{db} {op:?}");
            }
            assert_eq!(class_at(Find, db, &[coll]), OpClass::Read);
        }
        for coll in ["systems", "a.system.b", "System.x", "administration"] {
            assert_eq!(class_at(DeleteOne, "shop", &[coll]), OpClass::Write);
        }
        assert_eq!(class_at(Drop, "shop", &["a"]), OpClass::Destructive);
        assert_eq!(
            class_at(DropDatabase, "administration", &[]),
            OpClass::Destructive
        );
    }

    #[test]
    fn an_aggregate_is_judged_by_where_it_writes() {
        let out = |stage: Document| class_at(Op::Aggregate(&[stage]), "shop", &["system.a"]);
        for plain in [
            doc! {"$out": "x"},
            doc! {"$out": {"db": "other", "coll": "x"}},
            doc! {"$merge": "x"},
            doc! {"$merge": {"into": "x"}},
            doc! {"$merge": {"into": {"db": "other", "coll": "x"}}},
            doc! {"$merge": {"into": {"coll": "x"}}},
        ] {
            assert_eq!(out(plain.clone()), OpClass::Write, "{plain}");
        }
        for reserved in [
            doc! {"$out": "system.x"},
            doc! {"$out": {"db": "admin", "coll": "x"}},
            doc! {"$merge": "system.x"},
            doc! {"$merge": {"into": "system.x"}},
            doc! {"$merge": {"into": {"db": "config", "coll": "x"}}},
            doc! {"$out": {"db": "admin.system", "coll": "users"}},
            doc! {"$merge": {"into": {"db": "shop.system", "coll": "x"}}},
            doc! {"$merge": {"into": {"db": "", "coll": "x"}}},
            // Unreadable targets.
            doc! {"$out": 1},
            doc! {"$out": {"db": 1, "coll": "x"}},
            doc! {"$merge": {}},
            // Any stage counts.
            doc! {"$match": {}, "$out": {"db": "local", "coll": "x"}},
        ] {
            assert_eq!(out(reserved.clone()), OpClass::Admin, "{reserved}");
        }
        let plain_out = [doc! {"$out": "x"}];
        let class = |db| class_at(Op::Aggregate(&plain_out), db, &["a"]);
        assert_eq!(
            (class("shop"), class("admin")),
            (OpClass::Write, OpClass::Admin)
        );
        assert_eq!(class("admin.system"), OpClass::Admin);
        let read = [doc! {"$match": {}}];
        assert_eq!(
            class_at(Op::Aggregate(&read), "admin", &["a"]),
            OpClass::Read
        );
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
    fn policies_follow_the_table() {
        use OpClass::*;
        use Verdict::{Ask as Q, Refuse as No, Run};
        let classes = [Read, Write, Destructive, Admin];
        for (policy, want) in [
            (Policy::ReadOnly, [Run, No, No, No]),
            (Policy::Free, [Run, Run, Run, Run]),
            (Policy::Ask, [Run, Run, Q, Q]),
            (Policy::Unattended, [Run, Run, Run, No]),
            (Policy::UnattendedProduction, [Run, Run, No, No]),
            (Policy::Explain, [Run, No, No, No]),
        ] {
            // Where the operation runs changes nothing for them.
            for outside in [false, true] {
                for (class, want) in classes.into_iter().zip(want) {
                    let verdict = policy.verdict(class, outside);
                    assert_eq!(verdict, want, "{policy:?} {class:?} {outside}");
                    let checked = policy.check("db.c.op", class, outside);
                    match want {
                        No => assert_eq!(
                            checked,
                            Err(DbError::OpRefused {
                                op: "db.c.op".into(),
                                class,
                                policy
                            })
                        ),
                        verdict => assert_eq!(checked, Ok(verdict)),
                    }
                }
            }
        }
    }

    #[test]
    fn the_agents_table() {
        use OpClass::*;
        use Verdict::{Ask as Q, Run};
        // Inside the transaction, outside it. No transaction takes an administrative command:
        // one said to be inside is a question all the same.
        for (class, agent, production) in [
            (Read, [Run, Run], [Run, Run]),
            (Write, [Run, Q], [Run, Q]),
            (Destructive, [Run, Q], [Q, Q]),
            (Admin, [Q, Q], [Q, Q]),
        ] {
            for (policy, want) in [
                (Policy::Agent, agent),
                (Policy::AgentProduction, production),
            ] {
                let verdicts = [false, true].map(|outside| policy.verdict(class, outside));
                assert_eq!(verdicts, want, "{policy:?} {class:?}");
                let checked = [false, true].map(|outside| policy.check("db.c.op", class, outside));
                assert_eq!(checked, want.map(Ok), "{policy:?} {class:?}");
            }
        }
    }

    #[test]
    fn the_policy_of_a_target() {
        // (read_only, agent, attended, production)
        for (flags, want) in [
            ((true, false, true, false), Policy::ReadOnly),
            ((true, true, false, true), Policy::ReadOnly),
            ((true, true, true, false), Policy::ReadOnly),
            // Whether somebody attends the connection says nothing of the agent's.
            ((false, true, true, false), Policy::Agent),
            ((false, true, false, false), Policy::Agent),
            ((false, true, true, true), Policy::AgentProduction),
            ((false, true, false, true), Policy::AgentProduction),
            ((false, false, true, true), Policy::Ask),
            ((false, false, true, false), Policy::Free),
            ((false, false, false, true), Policy::UnattendedProduction),
            ((false, false, false, false), Policy::Unattended),
        ] {
            let (read_only, agent, attended, production) = flags;
            let target = ConnectTarget {
                config: ConnectionConfig {
                    id: "m".into(),
                    name: "m".into(),
                    kind: DriverKind::Mongodb,
                    group: None,
                    production,
                    transactions: Default::default(),
                    ai_notice_accepted: false,
                    ai_notice_accepted_for: Vec::new(),
                    params: ConnectionParams::Sqlite {
                        path: "unused".into(),
                    },
                },
                database: None,
                password: None,
                timeout: Duration::from_secs(1),
                via: None,
                read_only,
                agent,
                attended,
                mongo: Default::default(),
            };
            assert_eq!(Policy::for_target(&target), want, "{flags:?}");
        }
    }

    #[test]
    fn refusals_say_why() {
        let text = |policy: Policy, class| {
            policy
                .check("db.c.dropIt", class, true)
                .unwrap_err()
                .localized()
        };
        let mut all = Vec::new();
        for policy in [
            Policy::ReadOnly,
            Policy::Unattended,
            Policy::UnattendedProduction,
        ] {
            all.push(text(policy, OpClass::Admin));
        }
        all.push(text(Policy::UnattendedProduction, OpClass::Destructive));
        for (i, msg) in all.iter().enumerate() {
            assert!(msg.contains("db.c.dropIt"), "{msg}");
            assert!(!all[i + 1..].contains(msg), "{all:?}");
        }
        assert_eq!(
            all[1],
            trf(Msg::MongoRefusedAdmin, &[("op", &"db.c.dropIt")])
        );
        let declined = DbError::OpDeclined {
            op: "db.c.dropIt".into(),
        };
        assert_eq!(
            declined.localized(),
            trf(Msg::MongoOpDeclined, &[("op", &"db.c.dropIt")])
        );
    }
}
