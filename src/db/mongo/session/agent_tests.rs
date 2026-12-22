//! What the AI agent's session runs, asks about and refuses.

use std::path::Path;

use bson::doc;

use super::*;
use crate::db::mongo::writes::{Ns, WriteOp};
use crate::db::testing::{
    fake_docs_backend, fake_mongo_config, register_fake_docs, FakeDocs, FakeDocsServer,
};
use crate::db::{open_agent_session, open_session, ConnectContext};
use crate::secrets::{MemorySecretStore, Secrets};
use crate::ssh::{SshEnv, Tunnels};

const TIMEOUT: Duration = Duration::from_secs(10);

/// The operations of [`the_agent_asks_before_leaving_the_transaction`], which no transaction
/// takes: a command, a `$out` and writes to the capped `log`.
const OUTSIDE: [(&str, &str); 6] = [
    ("db.c.createIndex({a: 1})", "db.c.createIndex"),
    ("db.c.drop()", "db.c.drop"),
    (
        "db.c.aggregate([{$match: {}}, {$out: 'x'}])",
        "db.c.aggregate",
    ),
    ("db.log.insertOne({_id: 1})", "db.log.insertOne"),
    (
        "db.log.bulkWrite([{insertOne: {document: {_id: 1}}}, {insertOne: {document: {_id: 2}}}])",
        "db.log.bulkWrite",
    ),
    (
        "db.getSiblingDB('admin').x.insertOne({_id: 1})",
        "db.x.insertOne",
    ),
];

fn ctx(attended: bool) -> ConnectContext {
    let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
    let env = SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
    ConnectContext {
        attended,
        ..ConnectContext::headless(secrets, Tunnels::new(env))
    }
}

/// The fake server of `docs`, a replica set where `test.log` is capped, and the agent's session
/// on it in the Free mode.
async fn agent(host: &str, docs: FakeDocs, production: bool) -> (FakeDocsServer, Box<dyn Session>) {
    let server = register_fake_docs(docs.capped("test", "log").replica_set());
    let mut cfg = fake_mongo_config(host);
    cfg.production = production;
    let mut s = open_agent_session(&cfg, None, &ctx(true), TIMEOUT, false)
        .await
        .unwrap();
    assert!(s.manual_tx().await.unwrap());
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    (server, s)
}

/// What a question said, and what the server had got by then.
#[derive(Debug, PartialEq)]
struct Asked {
    op: String,
    leaves_tx: bool,
    saves_earlier: bool,
    sent: Vec<String>,
}

fn asked(op: &str, (leaves_tx, saves_earlier): (bool, bool), sent: &[&str]) -> Asked {
    Asked {
        op: op.into(),
        leaves_tx,
        saves_earlier,
        sent: sent.iter().map(|op| op.to_string()).collect(),
    }
}

/// Runs `js`, with `answer` for every question; the questions and how it ended.
async fn run_as(
    s: &mut Box<dyn Session>,
    server: &FakeDocsServer,
    js: &str,
    mut answer: impl FnMut() -> bool,
) -> (Vec<Asked>, Result<ExecSummary, DbError>) {
    let (tx, mut rx) = channel(1);
    let person = async {
        let mut questions = Vec::new();
        while let Some(msg) = rx.recv().await {
            if let SinkMsg::Confirm(q) = msg {
                questions.push(Asked {
                    op: q.op.clone(),
                    leaves_tx: q.leaves_tx,
                    saves_earlier: q.saves_earlier,
                    sent: sent(server),
                });
                q.answer(answer());
            }
        }
        questions
    };
    let (ended, questions) = tokio::join!(s.execute(js, tx), person);
    (questions, ended)
}

/// Runs `js`, which asks nothing and works.
async fn runs(s: &mut Box<dyn Session>, server: &FakeDocsServer, js: &str) {
    let (questions, ended) = run_as(s, server, js, || false).await;
    assert_eq!(questions, [], "{js}");
    ended.unwrap_or_else(|e| panic!("{js}: {e:?}"));
}

/// The operations `server` got, without the closing of the cursors.
fn sent(server: &FakeDocsServer) -> Vec<String> {
    let mut ops = server.ops();
    ops.retain(|op| !op.starts_with("close "));
    ops
}

fn declined(op: &str) -> Result<ExecSummary, DbError> {
    Err(DbError::OpDeclined { op: op.into() })
}

fn query(message: &str) -> DbError {
    DbError::Query {
        message: message.into(),
        position: None,
    }
}

/// The message of the error a script ended with, which nothing caught.
fn thrown(ended: Result<ExecSummary, DbError>) -> String {
    match ended {
        Err(DbError::Query { message, .. }) => message.replacen("Error: ", "", 1),
        other => panic!("{other:?}"),
    }
}

fn of(msg: Msg, why: &str) -> DbError {
    query(&trf(msg, &[("error", &why)]))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_agent_only_reads() {
    let host = "fake://agent-read-only";
    let server = register_fake_docs(FakeDocs::new(host).replica_set());
    for production in [false, true] {
        let mut cfg = fake_mongo_config(host);
        cfg.production = production;
        let mut s = open_agent_session(&cfg, None, &ctx(true), TIMEOUT, true)
            .await
            .unwrap();
        assert_eq!(s.manual_tx().await, Ok(false));
        for (js, op, class) in [
            ("db.c.insertOne({})", "db.c.insertOne", OpClass::Write),
            (
                "db.c.deleteMany({})",
                "db.c.deleteMany",
                OpClass::Destructive,
            ),
            (
                "db.c.createIndex({a: 1})",
                "db.c.createIndex",
                OpClass::Write,
            ),
            (
                "db.runCommand({shutdown: 1})",
                "db.runCommand",
                OpClass::Admin,
            ),
        ] {
            let (questions, ended) = run_as(&mut s, &server, js, || true).await;
            assert_eq!(questions, []);
            let refused = DbError::OpRefused {
                op: op.into(),
                class,
                policy: Policy::ReadOnly,
            };
            assert_eq!(ended, Err(refused), "{js}");
        }
        runs(&mut s, &server, "db.c.find()").await;
    }
    assert_eq!(sent(&server), ["find test.c"; 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_asks_before_leaving_the_transaction() {
    for (i, (js, op)) in OUTSIDE.into_iter().enumerate() {
        // With a transaction open from before.
        let host = format!("fake://agent-leaves-{i}");
        let docs = FakeDocs::new(&host).collection("test", "c", vec![doc! {"_id": 0}]);
        let (server, mut s) = agent(&host, docs, false).await;
        runs(&mut s, &server, "db.c.insertOne({_id: 9})").await;
        let open = ["begin", "insertOne test.c"];
        let question = asked(op, (true, true), &open);
        let (questions, ended) = run_as(&mut s, &server, js, || false).await;
        assert_eq!((questions, ended), (vec![question], declined(op)), "{js}");
        // Nothing was sent, and what the agent wrote still waits for the person.
        assert_eq!(
            (sent(&server), s.tx_state()),
            (asked(op, (true, true), &open).sent, TxState::Open)
        );
        assert_eq!(server.docs("test", "c").len(), 1);

        let (questions, ended) = run_as(&mut s, &server, js, || true).await;
        assert_eq!(questions, [asked(op, (true, true), &open)], "{js}");
        ended.unwrap();
        assert_eq!(s.tx_state(), TxState::Idle, "{js}");
        let ops = sent(&server);
        assert_eq!((&ops[2][..], ops.len()), ("commit", 4), "{js}: {ops:?}");

        // With none: it is outside all the same, and saves nothing else.
        let host = format!("fake://agent-outside-{i}");
        let docs = FakeDocs::new(&host).collection("test", "c", vec![doc! {"_id": 0}]);
        let (server, mut s) = agent(&host, docs, false).await;
        let (questions, ended) = run_as(&mut s, &server, js, || false).await;
        assert_eq!(questions, [asked(op, (true, false), &[])], "{js}");
        assert_eq!(ended, declined(op));
        assert!(sent(&server).is_empty(), "{js}");
        let (questions, ended) = run_as(&mut s, &server, js, || true).await;
        assert_eq!(questions, [asked(op, (true, false), &[])], "{js}");
        ended.unwrap();
        assert_eq!((sent(&server).len(), s.tx_state()), (1, TxState::Idle));
    }
}

/// The transaction the question is about may be one the script itself opened, and each question
/// is about what is open then.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_counts_what_the_same_script_wrote() {
    let host = "fake://agent-same-script";
    let (server, mut s) = agent(host, FakeDocs::new(host), false).await;
    let js = "db.c.insertOne({_id: 1}); db.c.createIndex({a: 1}); db.c.createIndex({b: 1})";
    let (questions, ended) = run_as(&mut s, &server, js, || true).await;
    ended.unwrap();
    let mut done = vec!["begin", "insertOne test.c"];
    let first = asked("db.c.createIndex", (true, true), &done);
    done.extend(["commit", "command test createIndexes"]);
    let second = asked("db.c.createIndex", (true, false), &done);
    assert_eq!(questions, [first, second]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_writes_without_asking_inside() {
    let host = "fake://agent-inside";
    let docs = FakeDocs::new(host).collection("test", "c", vec![doc! {"_id": 0}]);
    let (server, mut s) = agent(host, docs, false).await;
    for js in [
        "db.c.insertOne({_id: 1})",
        "db.c.deleteMany({})",
        "db.c.updateMany({}, {$set: {a: 1}})",
        "db.c.bulkWrite([{insertOne: {document: {_id: 2}}}, {deleteMany: {filter: {}}}])",
        "db.c.findOneAndDelete({_id: 7})",
        "db.c.find()",
        // It runs outside, commits nothing and changes nothing.
        "db.runCommand({ping: 1})",
    ] {
        runs(&mut s, &server, js).await;
        assert_eq!(s.tx_state(), TxState::Open, "{js}");
    }
    assert_eq!(server.docs("test", "c").len(), 1, "nothing was saved");
    // A read outside a transaction asks nothing either.
    s.rollback().await.unwrap();
    runs(&mut s, &server, "db.c.find()").await;
    assert_eq!(s.tx_state(), TxState::Idle);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_asks_to_empty_a_production_collection() {
    let host = "fake://agent-production";
    let docs = FakeDocs::new(host).collection("test", "c", vec![doc! {"_id": 0}]);
    let (server, mut s) = agent(host, docs, true).await;
    runs(&mut s, &server, "db.c.insertOne({_id: 1})").await;
    runs(&mut s, &server, "db.c.deleteMany({_id: 5})").await;
    let before = sent(&server);
    let before: Vec<&str> = before.iter().map(String::as_str).collect();
    for (js, op) in [
        ("db.c.deleteMany({})", "db.c.deleteMany"),
        ("db.c.updateMany({}, {$set: {a: 1}})", "db.c.updateMany"),
        (
            "db.c.bulkWrite([{insertOne: {document: {}}}, {deleteMany: {filter: {}}}])",
            "db.c.bulkWrite",
        ),
    ] {
        let (questions, ended) = run_as(&mut s, &server, js, || false).await;
        // It stays in the transaction, and the question does not say otherwise.
        assert_eq!(questions, [asked(op, (false, false), &before)]);
        assert_eq!((ended, s.tx_state()), (declined(op), TxState::Open));
    }
    let (questions, ended) = run_as(&mut s, &server, "db.c.deleteMany({})", || true).await;
    assert_eq!((questions.len(), ended.is_ok()), (1, true));
    assert_eq!(
        (s.tx_state(), server.docs("test", "c").len()),
        (TxState::Open, 1)
    );
    // The type of the collection was asked once for all of them.
    let lookups = server.tx_lookups();
    let of_c = lookups.iter().filter(|l| *l == "listCollections test.c");
    assert_eq!(of_c.count(), 1, "{lookups:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_command_of_the_agent_asks() {
    for production in [false, true] {
        let host = format!("fake://agent-admin-{production}");
        let (server, mut s) = agent(&host, FakeDocs::new(&host), production).await;
        let js = "try { db.runCommand({shutdown: 1}) } catch (e) {}";
        let (questions, ended) = run_as(&mut s, &server, js, || false).await;
        assert_eq!(questions, [asked("db.runCommand", (true, false), &[])]);
        assert_eq!(ended, declined("db.runCommand"));
        assert!(sent(&server).is_empty() && server.commands().is_empty());
        let js = "db.adminCommand({fakeAdmin: 1})";
        let (questions, ended) = run_as(&mut s, &server, js, || true).await;
        assert_eq!((questions.len(), ended.is_ok()), (1, true));
        assert_eq!(server.commands().len(), 1);
    }
}

/// The person may take longer to answer than the server keeps the transaction.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_after_the_transaction_expired_runs_nothing() {
    let host = "fake://agent-expired";
    let (server, mut s) = agent(host, FakeDocs::new(host), false).await;
    let expired = query(tr(Msg::MongoTxExpired));
    let server_ends_it = || {
        server.expire_tx();
        true
    };
    // The transaction is one of an earlier statement, or the script's; the script may catch the
    // error and go on.
    for (before, js) in [
        (Some("db.c.insertOne({_id: 1})"), "db.c.createIndex({a: 1})"),
        (
            None,
            "db.c.insertOne({_id: 1}); try { db.c.createIndex({a: 1}) } catch (e) {} \
             try { db.c.createIndex({b: 1}) } catch (e) {} db.c.insertOne({_id: 2})",
        ),
    ] {
        if let Some(js) = before {
            runs(&mut s, &server, js).await;
        }
        let (questions, ended) = run_as(&mut s, &server, js, server_ends_it).await;
        assert_eq!(questions.len(), 1, "{js}");
        assert_eq!(thrown(ended), tr(Msg::MongoTxExpired), "{js}");
        assert_eq!(s.commit().await, Err(expired.clone()));
        assert_eq!(s.tx_state(), TxState::Idle);
        assert!(server.commands().is_empty(), "{:?}", server.commands());
        assert!(server.docs("test", "c").is_empty());
    }
}

/// The write that was to stay inside does not go outside when there is no inside left.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_to_a_write_inside_an_expired_transaction_runs_nothing() {
    let host = "fake://agent-expired-inside";
    let docs = FakeDocs::new(host).collection("test", "c", vec![doc! {"_id": 0}]);
    let (server, mut s) = agent(host, docs, true).await;
    runs(&mut s, &server, "db.c.insertOne({_id: 1})").await;
    let server_ends_it = || {
        server.expire_tx();
        true
    };
    let js = "try { db.c.deleteMany({}) } catch (e) {} db.c.deleteOne({_id: 0})";
    let (questions, ended) = run_as(&mut s, &server, js, server_ends_it).await;
    assert_eq!(questions.len(), 1);
    assert_eq!(thrown(ended), tr(Msg::MongoTxExpired));
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 0}]);
}

/// Without the manual mode, which the worker always sets, nothing would wait for a person.
#[tokio::test(flavor = "multi_thread")]
async fn in_autocommit_the_agent_asks_about_every_write() {
    let host = "fake://agent-auto";
    let (server, mut s) = agent(host, FakeDocs::new(host), false).await;
    s.set_tx_mode(TxMode::Auto).await.unwrap();
    let js = "db.c.insertOne({_id: 1})";
    let (questions, ended) = run_as(&mut s, &server, js, || false).await;
    assert_eq!(questions, [asked("db.c.insertOne", (true, false), &[])]);
    assert_eq!(ended, declined("db.c.insertOne"));
    assert!(sent(&server).is_empty());
}

/// The commit that the operation needs first may fail, or get no answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_runs_nothing_when_the_commit_before_it_fails() {
    for (host, docs, state, why) in [
        (
            "fake://agent-commit-refused",
            FakeDocs::new("fake://agent-commit-refused").fail_commit(1, query("no commit")),
            TxState::Failed,
            trf(Msg::MongoTxFailed, &[("error", &"no commit")]),
        ),
        (
            "fake://agent-commit-lost",
            FakeDocs::new("fake://agent-commit-lost").lose_commit(1),
            TxState::Unknown,
            tr(Msg::MongoCommitUnknown).to_string(),
        ),
    ] {
        let (server, mut s) = agent(host, docs, false).await;
        runs(&mut s, &server, "db.c.insertOne({_id: 1})").await;
        // The items of a bulk are sent one by one: none of them may go on.
        let js = "db.log.bulkWrite([{insertOne: {document: {_id: 1}}}, \
                  {deleteOne: {filter: {_id: 1}}}], {ordered: false})";
        let (questions, ended) = run_as(&mut s, &server, js, || true).await;
        assert_eq!(questions.len(), 1);
        assert_eq!(thrown(ended), why);
        assert_eq!(s.tx_state(), state);
        let open = ["begin", "insertOne test.c", "commit"];
        assert_eq!(sent(&server), open);
    }
}

/// Nobody approves what they do not see: where a pipeline writes comes before what is cut, for
/// the agent and for a tab on production, which is asked about the server's own collections.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_question_shows_where_it_writes() {
    for (host, free, out, want) in [
        ("fake://agent-long", true, "'customers'", "test.customers"),
        (
            "fake://agent-long-tab",
            false,
            "{db: 'admin', coll: 'customers'}",
            "admin.customers",
        ),
    ] {
        register_fake_docs(FakeDocs::new(host).replica_set());
        let mut cfg = fake_mongo_config(host);
        cfg.production = !free;
        let ctx = ctx(true);
        let mut s = if free {
            open_agent_session(&cfg, None, &ctx, TIMEOUT, false).await
        } else {
            open_session(&cfg, None, &ctx, TIMEOUT, false).await
        }
        .unwrap();
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        let js = format!(
            "db.c.aggregate([{{$match: {{note: {{$ne: 'x'.repeat(400)}}}}}}, {{$out: {out}}}])"
        );
        let (tx, mut rx) = channel(1);
        let person = async {
            let mut details = Vec::new();
            while let Some(msg) = rx.recv().await {
                if let SinkMsg::Confirm(q) = msg {
                    q.answer(false);
                    details.push(q.detail.clone());
                }
            }
            details
        };
        let (_, details) = tokio::join!(s.execute(&js, tx), person);
        let start = format!("$out → {want}: test.c.aggregate([");
        let shown = |d: &String| d.starts_with(&start) && d.contains("$ne");
        assert!(details.len() == 1 && shown(&details[0]), "{details:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_no_ends_the_script_and_not_the_transaction() {
    let host = "fake://agent-no";
    let (server, mut s) = agent(host, FakeDocs::new(host), false).await;
    runs(&mut s, &server, "db.c.insertOne({_id: 1})").await;
    let js = "db.c.insertOne({_id: 2}); try { db.c.createIndex({a: 1}) } catch (e) {} \
              db.c.insertOne({_id: 3})";
    let (questions, ended) = run_as(&mut s, &server, js, || false).await;
    assert_eq!(questions.len(), 1);
    assert_eq!(ended, declined("db.c.createIndex"));
    assert_eq!(s.tx_state(), TxState::Open);
    // The person decides about the rest.
    s.commit().await.unwrap();
    let ids = [doc! {"_id": 1}, doc! {"_id": 2}];
    assert_eq!(server.docs("test", "c"), ids);
}

/// Nobody knows whether the transaction takes the write.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_lookup_is_a_question_or_ends_the_transaction() {
    let host = "fake://agent-lookup";
    let docs = FakeDocs::new(host).fail_tx_lookup("test", "bad", query("no name"));
    let (server, mut s) = agent(host, docs, false).await;
    let js = "db.bad.insertOne({_id: 1})";
    let question = || asked("db.bad.insertOne", (true, false), &[]);
    let (questions, ended) = run_as(&mut s, &server, js, || false).await;
    assert_eq!(questions, [question()]);
    assert_eq!(ended, declined("db.bad.insertOne"));
    assert!(sent(&server).is_empty());
    assert_eq!((s.tx_state(), s.commit().await), (TxState::Idle, Ok(())));
    // What was confirmed is that it runs outside, whatever another lookup would say.
    let (questions, ended) = run_as(&mut s, &server, js, || true).await;
    assert_eq!((questions, ended.is_ok()), (vec![question()], true));
    assert_eq!(sent(&server), ["insertOne test.bad"]);
    let lookups = server.tx_lookups();
    let of_bad = lookups.iter().filter(|l| *l == "listCollections test.bad");
    assert_eq!(of_bad.count(), 2, "one for each statement: {lookups:?}");

    // In an open transaction it ends it: nothing is left to ask about.
    runs(&mut s, &server, "db.c.insertOne({_id: 1})").await;
    let before = sent(&server);
    let (questions, ended) = run_as(&mut s, &server, js, || true).await;
    assert_eq!(questions, []);
    assert_eq!(thrown(ended), "no name");
    assert_eq!((s.tx_state(), sent(&server)), (TxState::Failed, before));
    assert_eq!(s.commit().await, Err(of(Msg::MongoTxUndone, "no name")));
    // One the script opened is undone with it.
    let js = "db.c.insertOne({_id: 1}); db.bad.insertOne({_id: 2})";
    let (questions, ended) = run_as(&mut s, &server, js, || true).await;
    assert_eq!(questions, []);
    assert_eq!(thrown(ended), "no name");
    assert_eq!(s.tx_state(), TxState::Idle);
    assert!(server.docs("test", "c").is_empty());
}

/// A cancel in the lookup is one before the write, which a commit on its way is about.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_in_the_lookup_asks_nothing() {
    let host = "fake://agent-lookup-held";
    let docs = FakeDocs::new(host).hold_tx_lookup("test", "c");
    let (server, mut s) = agent(host, docs, true).await;
    let handle = s.cancel_handle();
    let watched = server.clone();
    let cancel = tokio::spawn(async move {
        for _ in 0..1000 {
            if watched.tx_lookups().iter().any(|l| l.ends_with("test.c")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        handle.cancel().await.unwrap();
    });
    let (questions, ended) = run_as(&mut s, &server, "db.c.deleteMany({})", || true).await;
    cancel.await.unwrap();
    assert_eq!((questions, ended), (Vec::new(), Err(DbError::Cancelled)));
    assert_eq!(s.tx_state(), TxState::Idle);
    let interrupted = of(Msg::MongoTxUndone, tr(Msg::MongoTxInterrupted));
    assert_eq!(s.commit().await, Err(interrupted));
    assert!(sent(&server).is_empty());
}

/// While the person thinks, somebody makes the collection one that no transaction takes writes
/// to. What was confirmed is a write that a rollback undoes: it must not run outside.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_confirmed_inside_never_runs_outside() {
    let host = "fake://agent-changed";
    let docs = FakeDocs::new(host).collection("test", "c", vec![doc! {"_id": 0}]);
    let (server, mut s) = agent(host, docs, true).await;
    let (tx, mut rx) = channel(1);
    let person = async {
        let mut questions = 0;
        while let Some(msg) = rx.recv().await {
            let SinkMsg::Confirm(q) = msg else { continue };
            questions += 1;
            assert!(!q.leaves_tx);
            let other = fake_docs_backend(host).unwrap();
            let ns = Ns {
                db: "test".into(),
                coll: "c".into(),
            };
            let create = doc! {"create": "c", "capped": true, "size": 4096};
            for op in [
                WriteOp::Drop { ns: ns.clone() },
                WriteOp::Command {
                    db: "test".into(),
                    cmd: create,
                },
                WriteOp::InsertOne {
                    ns,
                    doc: doc! {"_id": 5},
                    options: doc! {},
                },
            ] {
                other.write(op, false, "other").await.unwrap();
            }
            q.answer(true);
        }
        questions
    };
    let (ended, questions) = tokio::join!(s.execute("db.c.deleteMany({})", tx), person);
    assert_eq!(questions, 1);
    let why = "Writes in transactions are not allowed on capped collections.";
    assert_eq!(thrown(ended), why);
    assert_eq!(server.docs("test", "c"), [doc! {"_id": 5}]);
    assert_eq!(s.write_counts().outside, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_explain_asks_nothing_but_what_it_writes() {
    let host = "fake://agent-explain";
    let docs = FakeDocs::new(host).collection("test", "c", vec![doc! {"_id": 0}]);
    let (server, mut s) = agent(host, docs, true).await;
    runs(&mut s, &server, "db.c.insertOne({_id: 1})").await;
    runs(&mut s, &server, "db.c.find().explain()").await;
    runs(&mut s, &server, "db.c.aggregate([{$match: {}}]).explain()").await;
    assert_eq!(s.tx_state(), TxState::Open);
    let js = "db.c.aggregate([{$out: 'x'}]).explain()";
    let before = sent(&server);
    let (questions, ended) = run_as(&mut s, &server, js, || false).await;
    let of_out = |q: &Asked| q.op == "db.c.aggregate" && q.leaves_tx && q.saves_earlier;
    assert!(
        questions.len() == 1 && of_out(&questions[0]),
        "{questions:?}"
    );
    assert_eq!(ended, declined("db.c.aggregate"));
    assert_eq!((sent(&server), s.tx_state()), (before, TxState::Open));
    // The app's own explain only lets reads through.
    let refused = s.explain(js, false).await.unwrap_err();
    assert!(matches!(
        refused,
        DbError::OpRefused {
            policy: Policy::Explain,
            ..
        }
    ));
}

/// A tab and the CLI go on as they were: what leaves the transaction is no question by itself.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_agent_is_asked_about_leaving_the_transaction() {
    for (i, (attended, production)) in [(true, false), (true, true), (false, false), (false, true)]
        .into_iter()
        .enumerate()
    {
        let host = format!("fake://agent-not-{i}");
        let docs = FakeDocs::new(&host).capped("test", "log").replica_set();
        let server = register_fake_docs(docs);
        let mut cfg = fake_mongo_config(&host);
        cfg.production = production;
        let mut s = open_session(&cfg, None, &ctx(attended), TIMEOUT, false)
            .await
            .unwrap();
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        for js in [
            "db.c.insertOne({_id: 1})",
            "db.c.createIndex({a: 1})",
            "db.log.insertOne({_id: 1})",
            "db.c.aggregate([{$out: 'x'}])",
        ] {
            runs(&mut s, &server, js).await;
        }
        if attended && production {
            // The type of a collection is not asked before the answer.
            let js = "db.y.deleteMany({})";
            let (questions, ended) = run_as(&mut s, &server, js, || false).await;
            assert_eq!((questions.len(), ended), (1, declined("db.y.deleteMany")));
            let lookups = server.tx_lookups();
            assert!(
                !lookups.iter().any(|l| l.ends_with("test.y")),
                "{lookups:?}"
            );
        }
    }
}
