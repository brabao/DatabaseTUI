//! What the AI agent's session runs, asks about and refuses, and what a tab's asks before it leaves
//! the transaction.

use std::path::Path;

use bson::doc;

use super::*;
use crate::db::journal::{StatementWrites, WriteName};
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

/// Only for a write that is outside because of it: a time-series collection, the server's own
/// databases, a command and a `$out` are outside for another reason.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_about_a_capped_collection_says_so() {
    let host = "fake://agent-capped";
    let docs = FakeDocs::new(host).time_series("test", "ts");
    let (server, mut s) = agent(host, docs, false).await;
    for (js, want) in [
        ("db.log.insertOne({_id: 1})", true),
        ("db.log.insertMany([{_id: 1}, {_id: 2}])", true),
        (
            "db.log.bulkWrite([{insertOne: {document: {_id: 1}}}])",
            true,
        ),
        ("db.ts.insertOne({_id: 1})", false),
        ("db.getSiblingDB('admin').x.insertOne({_id: 1})", false),
        ("db.log.createIndex({a: 1})", false),
        ("db.log.drop()", false),
        ("db.log.aggregate([{$out: 'x'}])", false),
    ] {
        for open in [false, true] {
            if open {
                runs(&mut s, &server, "db.c.insertOne({})").await;
            }
            let (tx, mut rx) = channel(1);
            let person = async {
                let mut capped = Vec::new();
                while let Some(msg) = rx.recv().await {
                    if let SinkMsg::Confirm(q) = msg {
                        capped.push(q.capped);
                    }
                }
                capped
            };
            let (ended, capped) = tokio::join!(s.execute(js, tx), person);
            assert_eq!(capped, [want], "{js}, open: {open}");
            assert!(
                matches!(ended, Err(DbError::OpDeclined { .. })),
                "{ended:?}"
            );
        }
        s.rollback().await.unwrap();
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

/// The text of each question of `js`, all of them answered with a no, what it printed, and how
/// it ended.
async fn details(
    s: &mut Box<dyn Session>,
    js: &str,
) -> (Vec<String>, Vec<String>, Result<ExecSummary, DbError>) {
    let (tx, mut rx) = channel(1);
    let person = async {
        let (mut details, mut log) = (Vec::new(), Vec::new());
        while let Some(msg) = rx.recv().await {
            match msg {
                SinkMsg::Confirm(q) => {
                    q.answer(false);
                    details.push(q.detail.clone());
                }
                SinkMsg::Log(line) => log.push(line),
                _ => {}
            }
        }
        (details, log)
    };
    let (ended, (details, log)) = tokio::join!(s.execute(js, tx), person);
    (details, log, ended)
}

/// Nobody approves what they do not see: whatever is long before it, what decides the effect of
/// an operation is in its question.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_shows_all_that_an_operation_does() {
    let host = "fake://agent-shows";
    let (server, mut s) = agent(host, FakeDocs::new(host), true).await;
    // A long text, and `n` items made by `item`.
    let mut missing = Vec::new();
    let start = "var pad = 'x'.repeat(200) + '!'; \
                 var many = (n, item) => Array.from({length: n}, (_, i) => item(i)); ";
    for (js, wants) in [
        (
            "db.c.aggregate([{$match: {note: {$ne: pad}}}, {$out: 'customers'}])",
            &["$out → test.customers: test.c.aggregate([", "\"$ne\":\"xxx"][..],
        ),
        (
            "db.runCommand({createIndexes: 'c', indexes: [{key: {at: 1}, name: 'at_1', \
             background: true, unique: false, sparse: false, hidden: false, v: 2, \
             partialFilterExpression: {a: 1}, expireAfterSeconds: 0}], comment: pad})",
            &["\"expireAfterSeconds\":0"],
        ),
        (
            "db.runCommand({createIndexes: 'c', indexes: many(12, (i) => i < 11 \
             ? {key: {['field' + i]: 1}, name: 'i' + i} \
             : {key: {at: 1}, name: 'ttl', expireAfterSeconds: 0}), comment: pad})",
            &["\"field10\"", "\"ttl\"", "\"expireAfterSeconds\":0"],
        ),
        (
            "db.runCommand({delete: 'c', deletes: many(21, (i) => i < 20 \
             ? {q: {_id: i}, limit: 1} : {q: {}, limit: 0})})",
            &["{\"q\":{\"_id\":19},\"limit\":1}", "{\"q\":{},\"limit\":0}"],
        ),
        (
            "db.adminCommand({applyOps: many(21, (i) => i < 20 \
             ? {op: 'i', ns: 'test.c', o: {_id: i}} : {op: 'c', ns: 'test.$cmd', o: {drop: 'c'}})})",
            &["\"o\":{\"_id\":19}", "\"o\":{\"drop\":\"c\"}"],
        ),
        (
            "db.adminCommand({bulkWrite: 1, ops: many(21, (i) => i < 20 \
             ? {insert: 0, document: {_id: i}} : {delete: 0, filter: {}, multi: true}), \
             nsInfo: [{ns: 'test.c'}]})",
            &["{\"delete\":0,\"filter\":{},\"multi\":true}", "\"ns\":\"test.c\""],
        ),
        (
            "db.runCommand({grantRolesToUser: 'u', roles: [...many(40, () => 'read'), 'root']})",
            &["\"read\",\"root\"]"],
        ),
        (
            "db.runCommand({convertToCapped: 'c', \
             ...Object.fromEntries(many(100, (i) => ['junk' + i, i])), size: 1})",
            &["\"junk99\":99", "\"size\":1}"],
        ),
        (
            "db.c.aggregate([{$merge: {into: 'd', whenMatched: many(10, (i) => i < 9 \
             ? {$set: {['a' + i]: pad}} : {$replaceWith: {gone: 1}})}}])",
            &[
                "$merge → test.d: test.c.aggregate([{\"$merge\":{\"into\":\"d\"",
                "{\"$replaceWith\":{\"gone\":1}}",
            ],
        ),
        (
            "db.c.updateMany({}, {$set: {a: pad}, $inc: {b: 1}, $mul: {c: 2}, $min: {d: 1}, \
             $max: {e: 1}, $rename: {f: 'g'}, $push: {h: pad}, $pull: {i: pad}, $unset: {j: 1}})",
            &["updateMany({}, ", "\"$unset\":{\"j\":1}"],
        ),
        (
            "db.runCommand({collMod: 'c', comment: pad, validator: {a: pad, b: pad}, \
             index: {name: pad, expireAfterSeconds: 0}})",
            &["\"validator\":{\"a\":\"xxx", "\"expireAfterSeconds\":0"],
        ),
        // The end of a long text may be what decides.
        (
            "db.log.deleteMany({$where: '/* only sessions that expired: ' + pad + ' */ true'})",
            &["\"$where\":\"/* only sessions that expired: xxx", "! */ true\"}"],
        ),
        (
            "db.log.deleteMany({a: {$regex: pad + '|'}, b: new RegExp(pad + '|', 'i')})",
            &["!|\"}", "!|\",\"options\":\"i\"}"],
        ),
        (
            "db.log.deleteMany({$expr: {$function: {args: [], lang: 'js', \
             body: 'function() { /* ' + pad + ' */ return false }'}}})",
            &["! */ return false }\"}}})"],
        ),
        (
            "db.adminCommand({applyOps: [{op: 'c', ns: 'test.$cmd', o: {drop: pad + '_2024'}}]})",
            &["!_2024\"}"],
        ),
        (
            "db.c.updateMany({}, {$set: {[pad + '_a']: 1, b: new BinData(0, 'A'.repeat(200) + 'BBBB')}})",
            &["!_a\":1", "ABBBB\""],
        ),
        // In the server's own collections a document is not only data: it may be a user, or code.
        (
            "db.getSiblingDB('admin').getCollection('system.users').insertMany([\
             {_id: 'ok'}, {_id: 'mallory', note: pad, roles: ['root']}])",
            &[
                "admin.system.users.insertMany([{\"_id\":\"ok\"},{\"_id\":\"mallory\"",
                "!\",\"roles\":[\"root\"]}])",
            ],
        ),
        (
            "db.getCollection('system.js').insertOne({_id: 'f', value: pad + 'evil()'})",
            &["!evil()\"})"],
        ),
        (
            "db.getCollection('system.js').bulkWrite([{insertOne: {document: {_id: 'f'}}}, \
             {insertOne: {document: {_id: 'g', value: pad + 'evil()'}}}])",
            &["[0] {\"insertOne\"", "[1] {\"insertOne\"", "!evil()\"}}}"],
        ),
    ] {
        let (asked, _, _) = details(&mut s, &format!("{start}{js}")).await;
        let [text] = &asked[..] else {
            panic!("{js}: {asked:?}");
        };
        let mut rest = text.as_str();
        for want in wants {
            match rest.split_once(want) {
                Some((_, after)) => rest = after,
                None => missing.push(format!("{want} is not in {text}")),
            }
        }
        if text.contains('…') {
            missing.push(format!("something is cut in {text}"));
        }
        if js.contains("pad") && !text.contains(&"x".repeat(200)) {
            missing.push(format!("no long text in {text}"));
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
    assert!(sent(&server).is_empty());
}

/// They are data, and may be long: how many there are and the start of the first one say what
/// they are.
#[tokio::test(flavor = "multi_thread")]
async fn the_documents_to_insert_are_counted() {
    let host = "fake://agent-inserts";
    let (_server, mut s) = agent(host, FakeDocs::new(host), false).await;
    let start = "var doc = (i) => ({_id: i, a: 'x'.repeat(200), b: [{c: 'y'.repeat(81)}], d: 1}); \
                 var many = (n, item) => Array.from({length: n}, (_, i) => item(i)); ";
    let first = format!(
        r#"{{"_id":0,"a":"{}… (200)","b":[{{"c":"{}… (81)"}}],"d":1}}"#,
        "x".repeat(80),
        "y".repeat(80)
    );
    let update = format!(
        r#"{{"updateOne":{{"filter":{{}},"update":{{"$set":{{"a":"{}"}}}}}}}}"#,
        "z".repeat(200)
    );
    // Each has 334 bytes: 5 of the document itself, 9 of `_id`, 208 of `a`, 105 of `b` and 7
    // of `d`.
    let size: &dyn std::fmt::Display = &"167.0 KB";
    let count = trf(Msg::MongoInsertDocuments, &[("n", &500), ("size", size)]);
    let kinds: &dyn std::fmt::Display = &"insertOne: 30 (10.0 KB), updateOne: 1";
    let bulk = trf(Msg::MongoBulkOperations, &[("n", &31), ("kinds", kinds)]);
    for (js, want) in [
        ("insertOne(doc(0))", format!("insertOne({first})")),
        ("insertMany([doc(0)])", format!("insertMany([{first}])")),
        (
            "insertMany(many(500, doc), {ordered: false})",
            format!("insertMany({count}{first}, {{\"ordered\":false}})"),
        ),
        // It asks because no transaction takes it, so it is about all of its other writes.
        (
            "bulkWrite([...many(30, (i) => ({insertOne: {document: doc(i)}})), \
             {updateOne: {filter: {}, update: {$set: {a: 'z'.repeat(200)}}}}])",
            format!(
                "bulkWrite({bulk}[0] {{\"insertOne\":{{\"document\":{first}}}}}, [30] {update})"
            ),
        ),
    ] {
        let (asked, _, _) = details(&mut s, &format!("{start}db.log.{js}")).await;
        assert_eq!(asked, [format!("test.log.{want}")]);
    }
}

/// Nobody can approve what does not fit in a question. The agent is told to make it smaller,
/// and may; a person sees that it is only a part.
#[tokio::test(flavor = "multi_thread")]
async fn an_operation_too_long_to_show() {
    let js = "db.runCommand({delete: 'c', deletes: \
              Array.from({length: 300}, (_, i) => ({q: {_id: i}, limit: 1}))})";
    let host = "fake://agent-too-long";
    let (server, mut s) = agent(host, FakeDocs::new(host), false).await;
    runs(&mut s, &server, "db.c.insertOne({_id: 1})").await;
    let before = sent(&server);
    let caught = format!("try {{ {js} }} catch (e) {{ print(e.name + ': ' + e.message) }}");
    let (asked, log, ended) = details(&mut s, &caught).await;
    assert_eq!((asked, ended.is_ok()), (Vec::new(), true));
    let [log] = &log[..] else { panic!("{log:?}") };
    let n = log
        .strip_prefix(
            "TypeError: This operation is too long to be shown to the person who must approve it (",
        )
        .and_then(|l| l.strip_suffix(" characters, at most 4000). Use a smaller operation."));
    let n: usize = n.unwrap_or_else(|| panic!("{log}")).parse().unwrap();
    assert!((7000..10_000).contains(&n), "{n}");
    // So is one whose end nobody would see, from the first character too many.
    let padded =
        |n: usize| format!("db.log.deleteMany({{$where: '/*' + ' '.repeat({n}) + '*/ true'}})");
    let (asked, _, ended) = details(&mut s, &padded(3958)).await;
    assert_eq!(asked, Vec::<String>::new());
    let error = thrown(ended);
    assert!(error.contains("(4001 characters, at most 4000)"), "{error}");
    let (asked, _, _) = details(&mut s, &padded(3957)).await;
    assert_eq!((asked.len(), asked[0].chars().count()), (1, 4000));
    assert!(asked[0].ends_with("*/ true\"})"), "{asked:?}");
    assert_eq!((sent(&server), s.tx_state()), (before, TxState::Open));

    let host = "fake://agent-too-long-tab";
    let server = register_fake_docs(FakeDocs::new(host));
    let mut cfg = fake_mongo_config(host);
    cfg.production = true;
    let mut s = open_session(&cfg, None, &ctx(true), TIMEOUT, false)
        .await
        .unwrap();
    let (asked, _, ended) = details(&mut s, js).await;
    assert_eq!((asked.len(), ended), (1, declined("db.runCommand")));
    // First, where it is seen without scrolling.
    let (line, text) = asked[0].split_once('\n').expect("a line about it");
    assert_eq!(line, tr(Msg::MongoQuestionPart));
    assert!(text.starts_with("test.runCommand({\"delete\":\"c\",\"deletes\":[{\"q\":{\"_id\":0}"));
    assert_eq!(text.chars().count(), 4001);
    assert!(text.ends_with('…') && sent(&server).is_empty());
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
    // The next write to it goes where one goes now.
    let js = "db.c.insertOne({_id: 6})";
    let (questions, ended) = run_as(&mut s, &server, js, || true).await;
    assert_eq!(questions.len(), 1);
    ended.unwrap();
    assert_eq!(server.docs("test", "c").len(), 2);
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

/// A session in manual mode on the server of `docs`, a replica set where `test.log` is capped:
/// of a tab (`attended`) or of the CLI.
async fn manual(
    host: &str,
    docs: FakeDocs,
    attended: bool,
    production: bool,
) -> (FakeDocsServer, Box<dyn Session>) {
    let server = register_fake_docs(docs.capped("test", "log").replica_set());
    let mut cfg = fake_mongo_config(host);
    cfg.production = production;
    let mut s = open_session(&cfg, None, &ctx(attended), TIMEOUT, false)
        .await
        .unwrap();
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    (server, s)
}

/// Outside production, and with nobody there, what leaves the transaction is no question.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_asks_nothing_is_not_asked_about_leaving_the_transaction() {
    for (i, (attended, production)) in [(true, false), (false, false), (false, true)]
        .into_iter()
        .enumerate()
    {
        let host = format!("fake://agent-not-{i}");
        let (server, mut s) = manual(&host, FakeDocs::new(&host), attended, production).await;
        for js in [
            "db.c.insertOne({_id: 1})",
            "db.c.createIndex({a: 1})",
            "db.c.insertOne({_id: 2})",
            "db.log.insertOne({_id: 1})",
            "db.c.insertOne({_id: 3})",
            "db.c.aggregate([{$out: 'x'}])",
        ] {
            runs(&mut s, &server, js).await;
        }
    }
}

/// Manual mode, the default of production, promises that nothing is saved without a yes: what
/// would save the earlier writes asks, whatever it does.
#[tokio::test(flavor = "multi_thread")]
async fn a_production_tab_asks_before_saving_the_earlier_writes() {
    for (i, (js, op)) in OUTSIDE.into_iter().enumerate() {
        let host = format!("fake://tab-saves-{i}");
        let docs = FakeDocs::new(&host).collection("test", "c", vec![doc! {"_id": 0}]);
        let (server, mut s) = manual(&host, docs, true, true).await;
        // With nothing to save only what asks everywhere.
        let (questions, ended) = run_as(&mut s, &server, js, || true).await;
        let asks = js.contains("drop") || js.contains("admin");
        let alone = asked(op, (true, false), &[]);
        assert_eq!(questions, Vec::from_iter(asks.then_some(alone)), "{js}");
        ended.unwrap();

        runs(&mut s, &server, "db.c.insertOne({_id: 9})").await;
        let before = sent(&server);
        let before: Vec<&str> = before.iter().map(String::as_str).collect();
        let question = || asked(op, (true, true), &before);
        let (questions, ended) = run_as(&mut s, &server, js, || false).await;
        assert_eq!((questions, ended), (vec![question()], declined(op)), "{js}");
        // The earlier work still waits for `F7` or `F8`.
        assert_eq!(sent(&server), before, "{js}");
        assert_eq!(s.tx_state(), TxState::Open, "{js}");
        assert_eq!(s.saved_by().take(), None);

        // The indexes and documents of the first time are there: how it ends is no matter.
        let (questions, _) = run_as(&mut s, &server, js, || true).await;
        assert_eq!(questions, [question()], "{js}");
        assert_eq!(s.tx_state(), TxState::Idle, "{js}");
        assert_eq!(sent(&server)[before.len()], "commit", "{js}");
        let saved = s.saved_by().take().unwrap();
        assert_eq!(saved.op, op);
    }
}

/// Runs `js`, which asks one question; the question.
async fn one_question(s: &mut Box<dyn Session>, js: &str, allow: bool) -> OpQuestion {
    let (tx, mut rx) = channel(1);
    let person = async {
        let mut questions = Vec::new();
        while let Some(msg) = rx.recv().await {
            if let SinkMsg::Confirm(q) = msg {
                q.answer(allow);
                questions.push(q);
            }
        }
        questions
    };
    let (ended, mut questions) = tokio::join!(s.execute(js, tx), person);
    assert_eq!((questions.len(), ended.is_ok()), (1, allow), "{js}");
    questions.remove(0)
}

/// A question that a production tab asks anyway says where the operation goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_production_question_says_where_the_operation_goes() {
    let host = "fake://tab-where";
    let lookup = query("not authorized");
    let docs = FakeDocs::new(host).fail_tx_lookup("test", "hidden", lookup.clone());
    let (server, mut s) = manual(host, docs, true, true).await;
    let says = |q: &OpQuestion| (q.leaves_tx, q.saves_earlier, q.capped);
    let mixed = "db.log.bulkWrite([{deleteMany: {filter: {}}}, \
                 {updateOne: {filter: {_id: 1}, update: {$set: {a: 1}}}}])";
    for open in [false, true] {
        for (js, want) in [
            ("db.c.deleteMany({})", (false, false, false)),
            ("db.log.deleteMany({})", (true, open, true)),
            (mixed, (true, open, true)),
            ("db.c.drop()", (true, open, false)),
        ] {
            let q = one_question(&mut s, js, false).await;
            assert_eq!(says(&q), want, "{js}, open: {open}");
            if js == mixed {
                // All of it, not only what is destructive.
                assert!(q.detail.contains("updateOne\":{"), "{}", q.detail);
            }
        }
        if !open {
            // Where it goes cannot be known: not that a rollback undoes it.
            let q = one_question(&mut s, "db.hidden.deleteMany({})", false).await;
            assert_eq!(says(&q), (true, false, false));
            assert_eq!(s.tx_state(), TxState::Idle);
            runs(&mut s, &server, "db.c.insertOne({_id: 1})").await;
        }
    }
    // With work to lose nobody is asked: the write fails, as any whose place is not known.
    let js = "db.hidden.deleteMany({})";
    let (questions, ended) = run_as(&mut s, &server, js, || true).await;
    assert_eq!(questions, []);
    assert!(ended.is_err());
    assert_eq!(s.tx_state(), TxState::Failed);

    // What was confirmed goes where the question said, which is asked once.
    s.rollback().await.unwrap();
    let before = server.tx_lookups().len();
    one_question(&mut s, "db.log.deleteMany({})", true).await;
    assert_eq!(server.tx_lookups().len(), before + 1);
    assert_eq!(s.tx_state(), TxState::Idle);

    // In autocommit there is no transaction to speak of, nor a collection to look up.
    s.set_tx_mode(TxMode::Auto).await.unwrap();
    for js in ["db.log.deleteMany({})", "db.c.drop()"] {
        let q = one_question(&mut s, js, false).await;
        assert_eq!(says(&q), (false, false, false), "{js}");
    }
    assert_eq!(server.tx_lookups().len(), before + 1);
}

/// A log in short: the fate of each transaction (`+` before the one found open), then each group
/// of writes with its transaction (`-` outside).
fn short(log: &StatementWrites) -> String {
    let mut said: Vec<String> = Vec::new();
    for (i, fate) in log.txs.iter().enumerate() {
        let found = if log.held && i == 0 { "+" } else { "" };
        said.push(format!("{found}{fate:?}"));
    }
    for w in &log.writes {
        let WriteName {
            method, db, coll, ..
        } = &w.name;
        let coll = coll.as_deref().unwrap_or("*");
        let tx = w.tx.map_or("-".to_string(), |tx| tx.to_string());
        let (outcome, times) = (w.outcome, w.times);
        said.push(format!("{tx} {method} {db}.{coll} {outcome:?} {times}"));
    }
    said.join("; ")
}

/// Each statement of the agent has a log of its writes: where they ran and what became of each
/// transaction, however it ends.
#[tokio::test(flavor = "multi_thread")]
async fn the_agents_statements_log_their_writes() {
    let insert = "db.c.insertOne({_id: 1})";
    let refused = || query("no commit");
    #[rustfmt::skip]
    let table: &[(&str, &str, &str)] = &[
        ("read", "db.c.find()", ""),
        ("open", "for (let i = 0; i < 3; i++) db.c.insertOne({})", "Open; 0 insertOne test.c Done 3"),
        ("thrown", "db.c.insertOne({}); throw new Error('x')", "Undone; 0 insertOne test.c Done 1"),
        ("failed", "db.c.insertOne({_id: 1}); db.c.insertOne({_id: 1})",
         "Undone; 0 insertOne test.c Done 1; 0 insertOne test.c Failed 1"),
        ("outside", "db.log.insertOne({}); db.c.insertOne({}); throw new Error('x')",
         "Undone; - insertOne test.log Done 1; 0 insertOne test.c Done 1"),
        ("twice", "db.c.insertOne({}); db.c.createIndex({a: 1}); db.log.insertOne({}); \
                   db.c.insertOne({}); throw new Error('x')",
         "Committed; Undone; 0 insertOne test.c Done 1; - createIndex test.c Done 1; \
          - insertOne test.log Done 1; 1 insertOne test.c Done 1"),
        ("caught", "db.c.insertOne({}); db.c.createIndex({a: 1}); \
                    try { db.log.insertMany([{_id: 1}, {_id: 1}]) } catch (e) {}",
         "Committed; 0 insertOne test.c Done 1; - createIndex test.c Done 1; \
          - insertMany test.log Partial 1"),
        ("bulk", "db.log.bulkWrite([{insertOne: {document: {}}}, {deleteOne: {filter: {}}}])",
         "- bulkWrite insertOne test.log Done 1; - bulkWrite deleteOne test.log Done 1"),
        ("refused", "db.c.insertOne({}); db.c.createIndex({a: 1})",
         "Undone; 0 insertOne test.c Done 1"),
        ("unanswered", "db.c.insertOne({}); db.c.createIndex({a: 1})",
         "Unknown; 0 insertOne test.c Done 1"),
    ];
    for (name, js, want) in table {
        let host = format!("fake://agent-log-{name}");
        let mut docs = FakeDocs::new(&host);
        match *name {
            "refused" => docs = docs.fail_commit(1, refused()),
            "unanswered" => docs = docs.lose_commit(1),
            _ => {}
        }
        let (server, mut s) = agent(&host, docs, false).await;
        let log = s.write_journal().unwrap();
        let _ = run_as(&mut s, &server, js, || true).await;
        assert_eq!(short(&log.read()), *want, "{name}");
        // What comes later is not its own.
        let _ = s.rollback().await;
        assert_eq!(short(&log.read()), *want, "{name}");
    }
    // One found open, and a second statement that commits it and expires in its own.
    let host = "fake://agent-log-held";
    let (server, mut s) = agent(host, FakeDocs::new(host), false).await;
    runs(&mut s, &server, insert).await;
    let log = s.write_journal().unwrap();
    runs(&mut s, &server, "db.c.countDocuments()").await;
    assert_eq!(short(&log.read()), "+Open");
    let log = s.write_journal().unwrap();
    let js = "db.c.createIndex({a: 1}); db.c.insertOne({}); db.c.createIndex({b: 1})";
    let mut asked = 0;
    let _ = run_as(&mut s, &server, js, || {
        asked += 1;
        if asked == 2 {
            server.expire_tx();
        }
        true
    })
    .await;
    let log = log.read();
    let want = "+Committed; Undone; - createIndex test.c Done 1; 1 insertOne test.c Done 1";
    assert_eq!((short(&log).as_str(), log.expired), (want, true));
}

/// The log is there while the statement runs, and stays when it never ends: the commit was
/// accepted, and the operation after it has no answer.
#[tokio::test(flavor = "multi_thread")]
async fn the_log_can_be_read_while_the_statement_hangs() {
    let host = "fake://agent-log-hangs";
    let docs = FakeDocs::new(host).hold_write("test", "c", 2);
    let (server, mut s) = agent(host, docs, false).await;
    let log = s.write_journal().unwrap();
    let js = "db.c.insertOne({}); db.c.createIndex({a: 1})";
    let hangs = async {
        while server.commands().is_empty() && !short(&log.read()).contains("createIndex") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        ended = run_as(&mut s, &server, js, || true) => panic!("{ended:?}"),
        () = hangs => {}
    }
    drop(s);
    let want = "Committed; 0 insertOne test.c Done 1; - createIndex test.c Unanswered 1";
    assert_eq!(short(&log.read()), want);
}

/// Only the agent's writing session has somebody to tell.
#[tokio::test(flavor = "multi_thread")]
async fn no_other_session_logs_its_writes() {
    let host = "fake://agent-log-editor";
    register_fake_docs(FakeDocs::new(host).replica_set());
    let cfg = fake_mongo_config(host);
    let mut tab = open_session(&cfg, None, &ctx(true), TIMEOUT, false)
        .await
        .unwrap();
    assert!(tab.write_journal().is_none());
    let mut reads = open_agent_session(&cfg, None, &ctx(true), TIMEOUT, true)
        .await
        .unwrap();
    assert!(reads.write_journal().is_none());
}
