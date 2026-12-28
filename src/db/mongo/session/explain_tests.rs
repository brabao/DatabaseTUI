//! `explain`: the statement's final cursor, never read, and what comes before it.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bson::doc;

use super::*;
use crate::db::testing::{fake_mongo_config, register_fake_docs, FakeDocs, FakeDocsServer};
use crate::db::{open_session, ConnectContext};
use crate::plan::{PlanFormat, PlanNote};
use crate::secrets::{MemorySecretStore, Secrets};
use crate::ssh::{SshEnv, Tunnels};

/// A session on the fake at `host`: of an editor tab (`attended`), else of the CLI.
async fn open(host: &str, attended: bool) -> Box<dyn Session> {
    open_with(host, attended, false).await
}

async fn open_with(host: &str, attended: bool, read_only: bool) -> Box<dyn Session> {
    let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
    let env = SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
    let ctx = ConnectContext {
        attended,
        ..ConnectContext::headless(secrets, Tunnels::new(env))
    };
    let timeout = Duration::from_secs(10);
    open_session(&fake_mongo_config(host), None, &ctx, timeout, read_only)
        .await
        .unwrap()
}

/// How `js` ended, and what it printed.
async fn run(s: &mut Box<dyn Session>, js: &str) -> (Vec<String>, Result<ExecSummary, DbError>) {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let lines = tokio::spawn(async move {
        let mut lines = Vec::new();
        while let Some(m) = rx.recv().await {
            if let SinkMsg::Log(line) = m {
                lines.push(line);
            }
        }
        lines
    });
    let ended = s.execute(js, tx).await;
    (lines.await.unwrap(), ended)
}

/// The operations `server` got, without the closing of the cursors.
fn sent(server: &FakeDocsServer) -> Vec<String> {
    let mut ops = server.ops();
    ops.retain(|op| !op.starts_with("close "));
    ops
}

fn query(message: &str) -> DbError {
    DbError::Query {
        message: message.into(),
        position: None,
    }
}

fn needs_cursor() -> DbError {
    query(tr(Msg::MongoExplainNeedsCursor))
}

/// Explains `js`, cancelled once `server` got `op`; its error.
async fn cancelled(
    s: &mut Box<dyn Session>,
    server: &FakeDocsServer,
    op: &str,
    js: &str,
) -> DbError {
    let handle = s.cancel_handle();
    let (server, op) = (server.clone(), op.to_owned());
    let cancel = tokio::spawn(async move {
        // Bounded: without the operation the checks fail instead of this waiting.
        for _ in 0..1000 {
            if server.ops().contains(&op) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        handle.cancel().await.unwrap();
    });
    let ended = s.explain(js, false).await;
    cancel.await.unwrap();
    ended.unwrap_err()
}

#[tokio::test(flavor = "multi_thread")]
async fn explain_sends_the_final_cursor() {
    let host = "fake://explain-final";
    let server = register_fake_docs(FakeDocs::new(host).explained(doc! {
        "queryPlanner": {"n": 1_i64},
        "ok": 1.0,
        "$clusterTime": {"clusterTime": 1},
        "operationTime": 1,
    }));
    let mut s = open(host, false).await;
    let plan = s.explain("db.c.find({a: 1}).sort({b: 1})", false).await;
    let plan = plan.unwrap();
    assert_eq!((plan.format, plan.analyzed), (PlanFormat::MongoJson, false));
    assert!(plan.notes.is_empty());
    assert_eq!(
        plan.text,
        "{\n  \"queryPlanner\": {\n    \"n\": 1\n  },\n  \"ok\": 1.0\n}"
    );
    let plan = s.explain("db.c.find().limit(-5).maxTimeMS(9)", true).await;
    assert!(plan.unwrap().analyzed);
    let options = "{writeConcern: {w: 1}, allowDiskUse: true, comment: 'mine', maxTimeMS: 7}";
    let js = format!("db.c.aggregate([{{$match: {{a: 1}}}}], {options})");
    s.explain(&js, false).await.unwrap();
    s.explain("db.aggregate([])", false).await.unwrap();
    let want = [
        doc! {
            "explain": {"find": "c", "filter": {"a": 1}, "sort": {"b": 1}},
            "verbosity": "queryPlanner",
        },
        doc! {
            "explain": {"find": "c", "filter": {}, "limit": 5_i64, "singleBatch": true},
            "verbosity": "executionStats",
            "maxTimeMS": 9_i64,
        },
        doc! {
            "explain": {
                "aggregate": "c", "pipeline": [{"$match": {"a": 1}}], "cursor": {},
                "allowDiskUse": true,
            },
            "verbosity": "queryPlanner",
            "maxTimeMS": 7_i64,
        },
        doc! {
            "explain": {"aggregate": 1, "pipeline": [], "cursor": {}},
            "verbosity": "queryPlanner",
        },
    ];
    assert_eq!(server.commands(), want.map(|cmd| ("test".to_owned(), cmd)));
    assert_eq!(server.ops(), ["command test explain"; 4]);
    // The session's, one per statement.
    let comments = server.comments();
    assert!(comments.iter().all(|c| c.starts_with("dbtui:")));
    let ends: Vec<_> = comments
        .iter()
        .filter_map(|c| c.rsplit(':').next())
        .collect();
    assert_eq!(ends, ["1", "2", "3", "4"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn explain_runs_what_comes_before() {
    let host = "fake://explain-before";
    let docs = FakeDocs::new(host).collection("test", "a", vec![doc! {"_id": 1, "k": 7}]);
    let server = register_fake_docs(docs);
    let mut s = open(host, false).await;
    let js = "const x = db.a.findOne(); db.c.find({k: x.k})";
    s.explain(js, false).await.unwrap();
    assert_eq!(sent(&server), ["find test.a", "command test explain"]);
    let cmd = &server.commands()[0].1;
    let explained = cmd.get_document("explain").unwrap();
    assert_eq!(explained.get_document("filter").unwrap(), &doc! {"k": 7});
    // The variables of earlier statements are there, and an explained cursor is not used up.
    run(&mut s, "var c = db.a.find({k: 7})").await.1.unwrap();
    s.explain("c", false).await.unwrap();
    s.explain("c.limit(1)", false).await.unwrap();
    let (lines, ended) = run(&mut s, "print(c.toArray().length)").await;
    ended.unwrap();
    assert_eq!(lines, ["1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn explain_refuses_a_write() {
    let host = "fake://explain-write";
    let server = register_fake_docs(FakeDocs::new(host));
    // One that may write everything otherwise.
    let mut s = open(host, true).await;
    for (js, op) in [
        ("db.c.updateMany({a: 1}, {$set: {b: 1}})", "db.c.updateMany"),
        ("db.c.aggregate([{$out: 'x'}])", "db.c.aggregate"),
        ("db.c.deleteMany({}); db.c.find()", "db.c.deleteMany"),
        ("try { db.c.drop() } catch {} db.c.find()", "db.c.drop"),
        ("db.adminCommand({shutdown: 1})", "db.adminCommand"),
    ] {
        match s.explain(js, false).await {
            Err(e @ DbError::OpRefused { .. }) => {
                assert_eq!(e.localized(), trf(Msg::MongoExplainRefused, &[("op", &op)]));
            }
            other => panic!("{js}: {other:?}"),
        }
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
    // The next statement has the session's own policy again.
    run(&mut s, "db.c.insertOne({_id: 1})").await.1.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_session_explains() {
    let host = "fake://explain-read-only";
    let server = register_fake_docs(FakeDocs::new(host));
    let mut s = open_with(host, true, true).await;
    for analyze in [false, true] {
        let plan = s.explain("db.c.find()", analyze).await.unwrap();
        assert_eq!(plan.analyzed, analyze);
        assert!(plan.notes.is_empty());
    }
    assert_eq!(server.ops(), ["command test explain"; 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn explain_needs_a_cursor() {
    let host = "fake://explain-cursor";
    let docs = FakeDocs::new(host).collection("test", "c", vec![doc! {"_id": 1}, doc! {"_id": 2}]);
    let server = register_fake_docs(docs);
    let mut s = open(host, false).await;
    for js in [
        "db.c.findOne()",
        "db.c.countDocuments()",
        "[1]",
        "const x = db.c.find()",
        "use x",
        "show dbs",
        "it",
        "const read = db.c.find(); read.next(); read",
        "const all = db.c.find(); all.toArray(); all",
        "db.c.find().explain()",
    ] {
        assert_eq!(s.explain(js, false).await, Err(needs_cursor()), "{js}");
    }
    assert_eq!(s.current_database(), Some("test"));
    let explained = server.commands();
    assert_eq!(explained.len(), 1, "only the shell's own: {explained:?}");
    // What the script read is still the script's.
    run(&mut s, "var c = db.c.find(); c.hasNext()")
        .await
        .1
        .unwrap();
    assert_eq!(s.explain("c", false).await, Err(needs_cursor()));
    let (lines, _) = run(&mut s, "print(c.toArray().length)").await;
    assert_eq!(lines, ["2"]);
    // A failure keeps its own error.
    match s.explain("nope", false).await {
        Err(DbError::Query { message, position }) => {
            assert!(message.contains("nope is not defined"), "{message}");
            assert_eq!(position, Some(0));
        }
        other => panic!("{other:?}"),
    }
    let unhandled = "(async () => { throw new Error('lost') })(); db.c.find()";
    match s.explain(unhandled, false).await {
        Err(DbError::Query { message, .. }) => assert_eq!(message, "Error: lost"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn explain_stays_out_of_the_transaction() {
    // In a tab, whose transaction a statement that fails can end, and in the CLI, where every
    // operation would open one.
    for attended in [true, false] {
        let host = format!("fake://explain-tx-{attended}");
        let docs = FakeDocs::new(&host).collection("test", "a", vec![doc! {"_id": 1}]);
        let server = register_fake_docs(docs.replica_set());
        let mut s = open(&host, attended).await;
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        let explain = "db.a.findOne(); db.a.countDocuments(); db.a.distinct('_id'); db.c.find()";
        s.explain(explain, true).await.unwrap();
        run(&mut s, "db.c.find().explain()").await.1.unwrap();
        assert!(!sent(&server).contains(&"begin".to_owned()));
        assert_eq!(s.tx_state(), TxState::Idle);

        run(&mut s, "db.c.insertOne({_id: 1}); var c = db.a.find()")
            .await
            .1
            .unwrap();
        let before = sent(&server).len();
        s.explain(explain, true).await.unwrap();
        // Outside, a read does not see what the transaction wrote.
        let seen = "if (db.c.countDocuments() !== 0) throw new Error('seen'); db.c.find()";
        let plan = s.explain(seen, false).await.unwrap();
        assert_eq!(plan.notes, [PlanNote::OutsideTx]);
        assert_eq!(s.tx_state(), TxState::Open);
        // One that fails, wherever it does.
        s.explain("db.a.findOne({x: {$gt: 1}}); db.c.find()", false)
            .await
            .unwrap_err();
        s.explain("nope", false).await.unwrap_err();
        s.explain("db.c.drop(); db.c.find()", false)
            .await
            .unwrap_err();
        let bad = "try { db.c.find().explain('bad') } catch {}";
        run(&mut s, bad).await.1.unwrap();
        assert_eq!(s.tx_state(), TxState::Open);
        assert!(!sent(&server)[before..].contains(&"begin".to_owned()));
        s.commit().await.unwrap();
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
    }
}

/// Each half of the statement: the read before the cursor, and the command.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_explain_leaves_the_transaction_open() {
    for (i, (js, op)) in [
        ("db.a.countDocuments(); db.c.find()", "count test.a"),
        ("db.c.find()", "command test explain"),
    ]
    .into_iter()
    .enumerate()
    {
        let host = format!("fake://explain-tx-cancel-{i}");
        let server = register_fake_docs(FakeDocs::new(&host).replica_set().hold_reads());
        let mut s = open(&host, true).await;
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        run(&mut s, "db.c.insertOne({_id: 1})").await.1.unwrap();
        assert_eq!(cancelled(&mut s, &server, op, js).await, DbError::Cancelled);
        assert_eq!(s.tx_state(), TxState::Open, "{js}");
        s.commit().await.unwrap();
        assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}], "{js}");
    }
}

/// Reading a cursor of the transaction could end it, so an explain does not.
#[tokio::test(flavor = "multi_thread")]
async fn explain_does_not_read_a_cursor_of_the_transaction() {
    let host = "fake://explain-tx-cursor";
    let docs = (0..5).map(|i| doc! {"_id": i}).collect();
    let docs = FakeDocs::new(host).collection("test", "a", docs);
    let server = register_fake_docs(docs.replica_set());
    let mut s = open(host, true).await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    let js = "db.c.insertOne({_id: 1}); var c = db.a.find().batchSize(2); c.next()";
    run(&mut s, js).await.1.unwrap();
    let explained = s.explain("c.toArray(); db.c.find()", false).await;
    match explained {
        Err(DbError::Query { message, .. }) => {
            assert!(message.contains(tr(Msg::MongoExplainTxCursor)), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(s.tx_state(), TxState::Open);
    s.commit().await.unwrap();
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 1}]);
}

/// A commit still says why a statement undid its transaction.
#[tokio::test(flavor = "multi_thread")]
async fn explain_keeps_the_reason_for_the_next_commit() {
    let host = "fake://explain-tx-reason";
    register_fake_docs(FakeDocs::new(host).replica_set());
    let mut s = open(host, true).await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    let js = "db.c.insertOne({_id: 1}); db.c.insertOne({_id: 1})";
    run(&mut s, js).await.1.unwrap_err();
    s.explain("db.c.find()", false).await.unwrap();
    s.commit().await.unwrap_err();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_execution_is_an_error() {
    let failed = doc! {"executionSuccess": false, "errorMessage": "can't $divide by zero"};
    let succeeded = doc! {"executionSuccess": true, "nReturned": 1};
    let error = Err(query("can't $divide by zero"));
    let shard =
        doc! {"shardName": "a", "executionSuccess": false, "errorMessage": "can't $divide by zero"};
    for (i, (reply, wanted)) in [
        (doc! {"executionStats": failed.clone()}, error.clone()),
        (
            doc! {"stages": [{"$cursor": {"executionStats": failed.clone()}}, {"$group": {}}]},
            error.clone(),
        ),
        // A cluster answers one plan per shard.
        (
            doc! {"shards": {"a": {"stages": [{"$cursor": {"executionStats": failed.clone()}}]}}},
            error.clone(),
        ),
        (
            doc! {"executionStats": {"executionStages": {"shards": [shard]}}},
            error.clone(),
        ),
        // The other collection of a `$unionWith`, planned apart: in a cluster, where the
        // results are merged or in each shard, and in a single server.
        (
            doc! {"splitPipeline": {"shardsPart": [], "mergerPart": [
                {"$mergeCursors": {}},
                {"$unionWith": {"coll": "d", "pipeline": {
                    "shards": {"a": {"executionStats": failed.clone()}},
                }}},
            ]}, "shards": {"a": {"executionStats": succeeded.clone()}}},
            error.clone(),
        ),
        (
            doc! {"splitPipeline": {"shardsPart": [
                {"$unionWith": {"coll": "d", "pipeline": {"executionStats": failed.clone()}}},
            ]}},
            error.clone(),
        ),
        (
            doc! {"stages": [{"$unionWith": {"coll": "d", "pipeline": [
                {"$cursor": {"executionStats": failed.clone()}},
            ]}}]},
            error.clone(),
        ),
        // Inside a `$facet`, whose first stages answer without a plan.
        (
            doc! {"splitPipeline": {"shardsPart": [], "mergerPart": [
                {"$mergeCursors": {}},
                {"$facet": {"b": [{"$teeConsumer": {}}], "a": [
                    {"$teeConsumer": {}},
                    {"$unionWith": {"coll": "d", "pipeline": {
                        "shards": {"a": {"executionStats": failed.clone()}},
                    }}},
                ]}},
            ]}},
            error.clone(),
        ),
        (
            doc! {"splitPipeline": null, "shards": {"a": {"executionStats": succeeded.clone()}}},
            Ok(()),
        ),
        (doc! {"executionStats": succeeded}, Ok(())),
        // Not what the server says of the execution: somebody's own filter.
        (
            doc! {"command": {"filter": {"executionStats": failed}}, "ok": 1.0},
            Ok(()),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let host = format!("fake://explain-failed-{i}");
        register_fake_docs(FakeDocs::new(&host).explained(reply.clone()));
        let mut s = open(&host, false).await;
        let got = s.explain("db.c.find()", true).await.map(drop);
        assert_eq!(got, wanted, "{reply}");
    }
}

/// `explain()` comes after the `$out` ran, which saved the transaction as any other does.
#[tokio::test(flavor = "multi_thread")]
async fn the_shell_says_that_an_explained_write_already_ran() {
    let host = "fake://explain-wrote";
    let server = register_fake_docs(FakeDocs::new(host).replica_set());
    let mut s = open(host, true).await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    run(&mut s, "db.c.insertOne({_id: 1})").await.1.unwrap();
    assert_eq!(s.tx_state(), TxState::Open);
    let js = "db.c.insertOne({_id: 2}); db.c.aggregate([{$out: 'x'}]).explain()";
    let (lines, ended) = run(&mut s, js).await;
    match ended {
        Err(DbError::Query { message, .. }) => assert_eq!(
            message,
            format!(
                "Error: {}",
                trf(Msg::MongoExplainRan, &[("stage", &"$out")])
            )
        ),
        other => panic!("{other:?}"),
    }
    let kept = trf(Msg::MongoWritesKept, &[("n", &3)]);
    assert_eq!(lines.last(), Some(&kept), "{lines:?}");
    assert_eq!(s.tx_state(), TxState::Idle);
    let both = [doc! {"_id": 1}, doc! {"_id": 2}];
    assert_eq!(server.docs("test", "c"), both);
    assert_eq!(server.docs("test", "x"), both);
    assert!(server.commands().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn explain_can_be_cancelled() {
    let host = "fake://explain-cancel";
    let server = register_fake_docs(FakeDocs::new(host).hold_reads());
    let mut s = open(host, false).await;
    let op = "command test explain";
    let ended = cancelled(&mut s, &server, op, "db.c.find()").await;
    assert_eq!(ended, DbError::Cancelled);
    // What the cancel kills is the comment of the command.
    assert_eq!(server.killed(), server.comments());
    // In the JavaScript, and before it starts.
    let js = "db.adminCommand({ping: 1}); while (true) {}";
    let ended = cancelled(&mut s, &server, "command admin ping", js).await;
    assert_eq!(ended, DbError::Cancelled);
    s.cancel_handle().cancel().await.unwrap();
    assert_eq!(
        s.explain("db.c.find()", false).await,
        Err(DbError::Cancelled)
    );
    // The next one is another statement.
    run(&mut s, "1").await.1.unwrap();
}
