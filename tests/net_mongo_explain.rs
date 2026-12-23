//! What the app takes from the MongoDB servers of `compose.yaml` about the query language: the
//! plans of `explain`, estimated and measured, and the names of the stages and operators that
//! the completion offers.
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80 mongo80-rs`).

mod common;

use bson::{doc, Bson, Document};
use databasetui::db::types::*;
use databasetui::db::DbError;
use databasetui::i18n::{trf, Msg};
use databasetui::mongo::operators;
use databasetui::plan::{self, Plan, PlanNode, PlanNote};
use mongodb::Collection;

use common::mongo::{assert_no_transaction_left, client, docs, long_life, targets, Scratch, DB};
use common::mongo_session::*;
use common::net::{config, Target};

/// The collections of `tests/fixtures/plan/README.md`, in a database of its own.
async fn shop(t: &Target, test: &str) -> Scratch {
    let scratch = Scratch::database(t, test);
    let db = client(t).database(scratch.db());
    let customers = (1..=200).map(|i| doc! {"_id": i, "city": format!("city {}", (i - 1) % 10)});
    let status = ["new", "paid", "sent", "done"];
    let orders = (0..600).map(|i| {
        doc! {
            "_id": i + 1,
            "customer_id": i % 200 + 1,
            "status": status[i as usize % 4],
            "total": i * 37 % 1000,
        }
    });
    let into = |name| db.collection::<Document>(name);
    into("customers").insert_many(customers).await.unwrap();
    into("orders").insert_many(orders).await.unwrap();
    let index = doc! {"key": {"status": 1, "customer_id": 1}, "name": "status_1_customer_id_1"};
    let cmd = doc! {"createIndexes": "orders", "indexes": [index]};
    db.run_command(cmd).await.unwrap();
    scratch
}

/// The queries of the fixtures.
const COLLSCAN: &str = "db.orders.find({total: {$gt: 500}})";
const INDEX_SORT: &str =
    "db.orders.find({status: 'paid', customer_id: {$lte: 100}}).sort({total: -1})";
const GROUP: &str = "db.orders.aggregate([{$match: {total: {$gt: 500}}}, \
                     {$group: {_id: '$status', total: {$sum: '$total'}}}])";
const LOOKUP_FACET: &str = "db.orders.aggregate([{$match: {status: 'paid'}}, \
    {$lookup: {from: 'customers', localField: 'customer_id', foreignField: '_id', as: 'customer'}}, \
    {$facet: {by_city: [{$sortByCount: '$customer.city'}], top: [{$sort: {total: -1}}, {$limit: 3}]}}])";

/// The nodes of `plan`, from the outside in.
fn nodes(plan: &Plan) -> Vec<&PlanNode> {
    fn add<'a>(node: &'a PlanNode, all: &mut Vec<&'a PlanNode>) {
        all.push(node);
        node.children.iter().for_each(|child| add(child, all));
    }
    let mut all = Vec::new();
    plan.roots.iter().for_each(|root| add(root, &mut all));
    all
}

/// The plans that each server really gives become trees, with the numbers of what ran when it
/// is measured. The queries are those of the fixtures, which are plans of the same servers.
#[tokio::test(flavor = "multi_thread")]
async fn explain_converts_real_plans() {
    const INDEX: &str = "status_1_customer_id_1";
    for t in targets() {
        let scratch = shop(&t, "plans").await;
        let mut s = open_with(&config(&t), Some(scratch.db()), &attended(), false).await;
        // The outermost node, the innermost one with what it reads, and the rows of both.
        for (js, outer, inner, reads, rows) in [
            (COLLSCAN, "COLLSCAN", "COLLSCAN", "orders", (304.0, 304.0)),
            (INDEX_SORT, "SORT", "IXSCAN", INDEX, (75.0, 75.0)),
            (GROUP, "GROUP", "COLLSCAN", "orders", (4.0, 304.0)),
            (LOOKUP_FACET, "$FACET", "IXSCAN", INDEX, (1.0, 150.0)),
        ] {
            for analyze in [false, true] {
                let what = format!("{} analyze={analyze}: {js}", t.name);
                let raw = s.explain(js, analyze).await;
                let plan = plan::parse(raw.unwrap_or_else(|e| panic!("{what}: {e}")));
                assert_eq!(plan.notes, [], "{what}");
                assert_eq!(plan.analyzed, analyze, "{what}");
                let nodes = nodes(&plan);
                let (first, last) = (nodes[0], nodes[nodes.len() - 1]);
                // `$group` where the pipeline is not run by the query engine.
                let is_outer = first.operation.to_uppercase();
                assert_eq!(
                    is_outer.trim_start_matches('$'),
                    outer.trim_start_matches('$'),
                    "{what}"
                );
                assert_eq!(last.operation, inner, "{what}");
                assert_eq!(last.object.as_deref(), Some(reads), "{what}");
                let joins = |n: &&PlanNode| n.object.as_deref() == Some("customers");
                let join = nodes.iter().copied().find(joins);
                assert_eq!(join.is_some(), js == LOOKUP_FACET, "{what}");
                let measured = |n: &PlanNode| n.actual.as_ref().map(|a| a.rows);
                if analyze {
                    assert!(nodes.iter().all(|n| n.actual.is_some()), "{what}");
                    assert_eq!(
                        (measured(first), measured(last)),
                        (Some(rows.0), Some(rows.1)),
                        "{what}"
                    );
                    assert!(join.is_none_or(|n| measured(n) == Some(150.0)), "{what}");
                } else {
                    assert!(nodes.iter().all(|n| n.actual.is_none()), "{what}");
                }
            }
        }
    }
}

/// Measuring runs the query for real: a read, and nothing that writes, wherever it is in the
/// statement.
#[tokio::test(flavor = "multi_thread")]
async fn explain_analyze_changes_nothing() {
    for t in targets() {
        let scratch = shop(&t, "analyze").await;
        let db = client(&t).database(scratch.db());
        let all = async || {
            let mut names = db.list_collection_names().await.unwrap();
            names.sort();
            let hash = db.run_command(doc! {"dbHash": 1}).await.unwrap();
            (names, hash.get_document("collections").unwrap().clone())
        };
        let before = all().await;
        assert_eq!(before.0, ["customers", "orders"], "{}", t.name);
        let mut s = open_with(&config(&t), Some(scratch.db()), &attended(), false).await;
        for js in [COLLSCAN, INDEX_SORT, GROUP, LOOKUP_FACET] {
            assert!(s.explain(js, true).await.unwrap().analyzed);
        }
        for (js, op) in [
            (
                "db.orders.aggregate([{$match: {total: 0}}, {$out: 'copy'}])",
                "db.orders.aggregate",
            ),
            (
                "db.orders.aggregate([{$set: {total: 0}}, {$merge: 'customers'}])",
                "db.orders.aggregate",
            ),
            (
                "db.orders.updateMany({}, {$set: {total: 0}})",
                "db.orders.updateMany",
            ),
            ("db.orders.deleteMany({})", "db.orders.deleteMany"),
            (
                "db.orders.insertOne({_id: 0}); db.orders.find()",
                "db.orders.insertOne",
            ),
            (
                "try { db.customers.drop() } catch {} db.orders.find()",
                "db.customers.drop",
            ),
        ] {
            match s.explain(js, true).await {
                Err(e @ DbError::OpRefused { .. }) => {
                    assert_eq!(e.localized(), trf(Msg::MongoExplainRefused, &[("op", &op)]));
                }
                other => panic!("{} {js}: {other:?}", t.name),
            }
        }
        assert_eq!(all().await, before, "{}", t.name);
    }
}

/// With a transaction open the plan is of what is outside it, and says so. The transaction is
/// there afterwards, also when the server refuses to explain.
#[tokio::test(flavor = "multi_thread")]
async fn explain_leaves_the_transaction_open() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "explain_tx");
    let name = scratch.name();
    let mut s = open_with(&config(&t), None, &attended(), false).await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    let js = format!("db.{name}.insertMany([{{_id: 1}}, {{_id: 2}}])");
    run(&mut s, &js).await.unwrap();
    assert_eq!(s.tx_state(), TxState::Open);
    let find = format!("db.{name}.find({{_id: {{$gt: 0}}}})");
    for analyze in [false, true] {
        let plan = plan::parse(s.explain(&find, analyze).await.unwrap());
        assert_eq!(plan.notes, [PlanNote::OutsideTx]);
        assert!(!plan.roots.is_empty());
        let rows = plan.roots[0].actual.as_ref().map(|a| a.rows);
        assert_eq!(rows, analyze.then_some(0.0), "it does not see them");
    }
    let bad = format!("db.{name}.find({{$dbtuiNope: 1}})");
    assert!(s.explain(&bad, true).await.is_err());
    assert_eq!(s.tx_state(), TxState::Open);
    assert_eq!(s.commit().await, Ok(()));
    assert_eq!(docs(&t, name).await, [doc! {"_id": 1}, doc! {"_id": 2}]);
    assert_no_transaction_left(&t, name).await;
}

/// A name that no server has: what a server says of it is how it says that it does not know one.
const UNKNOWN: &str = "$dbtuiNope";

/// What the server says of `pipeline` on `coll`: nothing when it runs.
async fn aggregate(coll: &Collection<Document>, stage: Document) -> String {
    match coll.aggregate([stage]).await {
        Ok(_) => String::new(),
        Err(e) => e.to_string(),
    }
}

/// The 8.0 server knows each name of `operators.rs`. It looks a name up before it reads what
/// comes with it, so most are asked about with a value they do not take: the answer is about
/// the value. For each list, a name that does not exist shows what the other answer is.
/// `NAMED_ARGUMENTS` has names of the other lists only, which a test beside it checks.
#[tokio::test(flavor = "multi_thread")]
async fn every_stage_and_operator_offered_exists() {
    for t in targets().iter().filter(|t| t.name != "mongo60") {
        let scratch = Scratch::new(t, "operators");
        let coll = client(t)
            .database(DB)
            .collection::<Document>(scratch.name());
        coll.insert_one(doc! {"_id": 1, "a": []}).await.unwrap();
        let mut unknown = Vec::new();

        let says = "Unrecognized pipeline stage name";
        let ask = |name: &str| aggregate(&coll, doc! {name: {}});
        assert!(ask(UNKNOWN).await.contains(says));
        for name in operators::STAGES {
            let answer = ask(name).await;
            // Nor is one offered that no server outside Atlas has, or only a cluster.
            let elsewhere = ["Atlas", "mongoS"].iter().any(|w| answer.contains(w));
            if elsewhere || answer.contains(says) {
                unknown.push(format!("stage {name}: {answer:.200}"));
            }
        }

        let find = async |filter: Document| match coll.find(filter).await {
            Ok(_) => String::new(),
            Err(e) => e.to_string(),
        };
        let says = "unknown operator";
        let ask = |name: &str| find(doc! {"a": {name: 1}});
        assert!(ask(UNKNOWN).await.contains(says));
        for name in operators::QUERY {
            let answer = ask(name).await;
            if answer.contains(says) {
                unknown.push(format!("query {name}: {answer:.200}"));
            }
        }
        let says = "unknown top level operator";
        let ask = |name: &str| find(doc! {name: 1});
        assert!(ask(UNKNOWN).await.contains(says));
        for name in operators::QUERY_TOP {
            let answer = ask(name).await;
            if answer.contains(says) {
                unknown.push(format!("query at the top {name}: {answer:.200}"));
            }
        }

        let update = async |change: Document| match coll.update_one(doc! {"_id": 0}, change).await {
            Ok(_) => String::new(),
            Err(e) => e.to_string(),
        };
        let says = "Unknown modifier";
        let ask = |name: &str| update(doc! {name: {"b": 1}});
        assert!(ask(UNKNOWN).await.contains(says));
        for name in operators::UPDATE {
            let answer = ask(name).await;
            if answer.contains(says) {
                unknown.push(format!("update {name}: {answer:.200}"));
            }
        }

        let says = "unknown group operator";
        let ask = |name: &str| aggregate(&coll, doc! {"$group": {"_id": null, "n": {name: 1}}});
        assert!(ask(UNKNOWN).await.contains(says));
        for name in operators::ACCUMULATORS {
            let answer = ask(name).await;
            if answer.contains(says) {
                unknown.push(format!("accumulator {name}: {answer:.200}"));
            }
        }

        let says = "Unrecognized expression";
        let ask = |name: &str| aggregate(&coll, doc! {"$match": {"$expr": {name: 1}}});
        assert!(ask(UNKNOWN).await.contains(says));
        for name in operators::EXPRESSIONS {
            let answer = ask(name).await;
            if answer.contains(says) {
                unknown.push(format!("expression {name}: {answer:.200}"));
            }
        }

        for (stage, others, value, says) in [
            // Every other key is one that the group makes.
            (
                "$group",
                doc! {},
                Bson::Int32(1),
                "must be an accumulator object",
            ),
            // This one looks at the type of the value first.
            (
                "$lookup",
                doc! {"from": "x", "as": "y"},
                "z".into(),
                "unknown argument",
            ),
            ("$merge", doc! {}, Bson::Int32(1), "unknown field"),
            ("$unwind", doc! {}, Bson::Int32(1), "unrecognized option"),
        ] {
            let ask = |key: &str| {
                let mut spec = others.clone();
                spec.insert(key, value.clone());
                aggregate(&coll, doc! {stage: spec})
            };
            let answer = ask("dbtuiNope").await;
            assert!(answer.contains(says), "{stage}: {answer}");
            let keys = operators::stage_keys(stage);
            assert!(!keys.is_empty(), "{stage}");
            for key in keys {
                let answer = ask(key).await;
                if answer.contains(says) {
                    unknown.push(format!("key {key} of {stage}: {answer:.200}"));
                }
            }
        }

        // These are known by what they do: anything else would be a value to add.
        let all = doc! {"$each": [3, 1, 2], "$position": 0, "$slice": 2, "$sort": 1};
        for (operator, with, want) in [
            ("$push", all, vec![1, 2]),
            ("$addToSet", doc! {"$each": [3, 3, 1]}, vec![3, 1]),
        ] {
            let offered = operators::modifiers(operator);
            assert!(with.keys().eq(offered.iter()), "{operator}: {offered:?}");
            coll.update_one(doc! {}, doc! {"$set": {"a": []}})
                .await
                .unwrap();
            coll.update_one(doc! {}, doc! {operator: {"a": with}})
                .await
                .unwrap();
            let now = docs(t, scratch.name()).await;
            assert_eq!(now, [doc! {"_id": 1, "a": want}], "{operator}");
        }
        assert!(unknown.is_empty(), "{}:\n{}", t.name, unknown.join("\n"));
    }
}
