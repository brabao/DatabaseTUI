//! The current database of a session is the one of the shell's `db`, however it was changed.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bson::doc;

use super::*;
use crate::db::testing::{
    fake_docs_backend, fake_mongo_config, register_fake_docs, FakeDocs, FakeDocsServer,
};
use crate::db::{open_session, ConnectContext};
use crate::secrets::{MemorySecretStore, Secrets};
use crate::ssh::{SshEnv, Tunnels};

const TO_LOJA: &str = "db = db.getSiblingDB('loja'); undefined";

/// A session on a server of its own, on `test`.
async fn open(name: &str) -> (Box<dyn Session>, FakeDocsServer) {
    open_to(name, false).await
}

async fn open_to(name: &str, read_only: bool) -> (Box<dyn Session>, FakeDocsServer) {
    let host = format!("fake://database-{name}");
    let docs = FakeDocs::new(&host)
        .collection("loja", "c", vec![doc! {"_id": 1}])
        .answer_aggregate("loja", "c", vec![doc! {"a": "loja"}])
        .answer_aggregate("test", "c", vec![doc! {"a": "test"}]);
    let server = register_fake_docs(docs);
    let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
    let env = SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
    let ctx = ConnectContext::headless(secrets, Tunnels::new(env));
    let cfg = fake_mongo_config(&host);
    let opened = open_session(&cfg, None, &ctx, Duration::from_secs(10), read_only).await;
    (opened.unwrap(), server)
}

/// A session, not yet used, over the server at `host`, which somebody attends.
fn attended(host: &str) -> MongoSession {
    let target = ConnectTarget {
        config: fake_mongo_config(host),
        database: None,
        password: None,
        timeout: Duration::from_secs(10),
        via: None,
        read_only: false,
        agent: false,
        attended: true,
        mongo: Default::default(),
    };
    MongoSession::new(fake_docs_backend(host).unwrap(), &target, "8.0.4".into())
}

/// Runs `text`: the rows and how it ended.
async fn run(s: &mut dyn Session, text: &str) -> (Vec<Vec<Value>>, Result<(), DbError>) {
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let ended = s.execute(text, tx).await.map(drop);
    let mut rows = Vec::new();
    while let Some(msg) = rx.recv().await {
        if let SinkMsg::Rows(some) = msg {
            rows.extend(some);
        }
    }
    (rows, ended)
}

/// The one value `text` answers.
async fn value(s: &mut dyn Session, text: &str) -> Value {
    let (mut rows, ended) = run(s, text).await;
    assert_eq!((ended, rows.len()), (Ok(()), 1), "{text}");
    rows.remove(0).remove(0)
}

/// The session is on `name`, and so is what it reads.
async fn is_on(s: &mut dyn Session, name: &str, after: &str) {
    assert_eq!(s.current_database(), Some(name), "{after}");
    let read = value(s, "SELECT a FROM c").await;
    assert_eq!(read, Value::Text(name.into()), "{after}");
    assert_eq!(s.current_database(), Some(name), "{after}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_database_follows_db() {
    for (k, change) in [
        TO_LOJA,
        "db = db.getSiblingDB('loja')",
        "var db = db.getSiblingDB('loja')",
        // A `let` and a `const` at the top are variables of the session too, for our engine.
        "let db = db.getSiblingDB('loja')",
        "const db = db.getSiblingDB('loja')",
        "globalThis.db = db.getSiblingDB('loja'); 1",
        "(db = db.getSiblingDB('loja')).c.find()",
        "(async () => { await null; db = db.getSiblingDB('loja') })()",
        "Object.defineProperty(globalThis, 'db', {value: db.getSiblingDB('loja')}); 1",
        // What the check uses is not what the script put in its place.
        "db = db.getSiblingDB('loja'); WeakMap.prototype.get = Object.getOwnPropertyDescriptor = \
         () => { throw 1 }; Object.prototype.value = 5; globalThis.globalThis = 1; undefined",
    ]
    .into_iter()
    .enumerate()
    {
        let (mut s, server) = open(&format!("follows-{k}")).await;
        let ended = run(s.as_mut(), change).await.1;
        // Asking what `db` is costs the server nothing.
        let mut sent = server.ops();
        sent.retain(|op| !change.contains("find") || !op.ends_with(" loja.c"));
        assert_eq!(sent, [""; 0], "{change}");
        assert_eq!(s.current_database(), Some("loja"), "{change}: {ended:?}");
        assert_eq!(s.tx_state(), TxState::Idle);
        is_on(s.as_mut(), "loja", change).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_database_follows_db_of_a_statement_that_fails() {
    let (mut s, _) = open("fails").await;
    let s = s.as_mut();
    let ended = run(s, "db = db.getSiblingDB('loja'); nothing.here").await.1;
    assert!(matches!(ended, Err(DbError::Query { .. })), "{ended:?}");
    is_on(s, "loja", "an error").await;
    // Refused with an error that no script catches.
    let mut read_only = open_to("fails-refused", true).await.0;
    let refused = "db = db.getSiblingDB('loja'); try { db.c.drop() } catch (e) {}";
    let ended = run(read_only.as_mut(), refused).await.1;
    assert!(ended.is_err());
    is_on(read_only.as_mut(), "loja", "a refusal").await;
    // Cancelled, and the engine is the same one.
    assert!(run(s, "use test").await.1.is_ok());
    let cancel = s.cancel_handle();
    let cancelled = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel().await.unwrap()
    });
    let ended = run(s, "db = db.getSiblingDB('loja'); for (;;) {}").await.1;
    assert_eq!(ended, Err(DbError::Cancelled));
    cancelled.await.unwrap();
    is_on(s, "loja", "a cancel").await;
}

/// Nothing changes with a `db` that is not a database, and looking at it runs nothing of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_db_that_is_no_database_changes_nothing() {
    for (k, change) in [
        "db = 5",
        "db = null",
        "db = undefined",
        "db = 'loja'",
        "delete globalThis.db",
        "db = db.getSiblingDB('loja').c",
        "db = db.getSiblingDB('loja').c.find(); 1",
        "db = new Proxy(db.getSiblingDB('loja'), {get() { ran() }, has() { ran() }, \
         getPrototypeOf() { ran() }, getOwnPropertyDescriptor() { ran() }, ownKeys() { ran() }}); 1",
        "db = Object.create(db.getSiblingDB('loja')); 1",
        "db = {kind: 'database', db: 'loja', getName() { ran() }, toString() { ran() }, \
         get label() { ran() }}; 1",
        "const loja = db.getSiblingDB('loja'); \
         Object.defineProperty(globalThis, 'db', {get() { ran(); return loja }}); 1",
        "const loja = db.getSiblingDB('loja'); Object.defineProperty(Object.prototype, 'value', \
         {get() { ran(); return loja }}); \
         Object.defineProperty(globalThis, 'db', {__proto__: null, get() { ran(); return loja }}); 1",
        // Names that no server takes.
        "db = db.getSiblingDB(''); 1",
        "db = db.getSiblingDB('x'.repeat(64)); 1",
    ]
    .into_iter()
    .enumerate()
    {
        let (mut s, server) = open(&format!("changes-{k}")).await;
        let s = s.as_mut();
        let spy = "var hits = 0; function ran() { hits++; throw 'ran' }";
        assert!(run(s, spy).await.1.is_ok());
        assert_eq!(run(s, change).await.1, Ok(()), "{change}");
        assert_eq!(s.current_database(), Some("test"), "{change}");
        assert_eq!(value(s, "hits").await, Value::Int(0), "{change}");
        assert_eq!(server.ops(), [""; 0], "{change}");
        // `use` gives the shell its `db` back, unless the script made it one nobody can change.
        if !change.contains("globalThis, 'db'") {
            assert_eq!(run(s, "use loja").await.1, Ok(()), "{change}");
            is_on(s, "loja", change).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn use_and_db_change_the_same_database() {
    let (mut s, _) = open("use").await;
    let s = s.as_mut();
    for _ in 0..2 {
        assert!(run(s, TO_LOJA).await.1.is_ok());
        is_on(s, "loja", "db").await;
        // What the session itself does is there too.
        assert_eq!(value(s, "show collections").await, Value::Text("c".into()));
        assert!(run(s, "use test").await.1.is_ok());
        is_on(s, "test", "use").await;
        assert!(run(s, TO_LOJA).await.1.is_ok());
        s.use_database("test").await.unwrap();
        is_on(s, "test", "use_database").await;
    }
    assert!(run(s, TO_LOJA).await.1.is_ok());
    s.reset_context();
    is_on(s, "test", "reset_context").await;
}

/// The script before the cursor of a statement to explain runs as any.
#[tokio::test(flavor = "multi_thread")]
async fn an_explained_statement_moves_it_too() {
    let (mut s, _) = open("explain").await;
    let explained = s.explain("db = db.getSiblingDB('loja'); db.c.find()", false);
    explained.await.unwrap();
    is_on(s.as_mut(), "loja", "explain").await;
}

/// An engine made again starts where the one it replaces was.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_made_again_is_on_the_same_database() {
    let host = "fake://database-lost";
    register_fake_docs(FakeDocs::new(host).answer_aggregate("loja", "c", vec![doc! {"a": "loja"}]));
    let mut s = attended(host);
    assert!(run(&mut s, TO_LOJA).await.1.is_ok());
    s.lose_engine();
    is_on(&mut s, "loja", "a lost engine").await;
}

/// Neither the check nor the change opens a transaction, or ends the one that is open.
#[tokio::test(flavor = "multi_thread")]
async fn the_transaction_stays_as_it_was() {
    let host = "fake://database-tx";
    let server = register_fake_docs(FakeDocs::new(host).replica_set());
    let mut s = attended(host);
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    assert!(run(&mut s, TO_LOJA).await.1.is_ok());
    assert_eq!((s.tx_state(), server.ops().len()), (TxState::Idle, 0));
    assert!(run(&mut s, "use test").await.1.is_ok());
    assert!(run(&mut s, "db.c.insertOne({_id: 1})").await.1.is_ok());
    assert_eq!(s.tx_state(), TxState::Open);
    let before = server.ops().len();
    assert!(run(&mut s, TO_LOJA).await.1.is_ok());
    assert_eq!(
        (s.tx_state(), s.current_database()),
        (TxState::Open, Some("loja"))
    );
    assert_eq!(server.ops().len(), before);
    // Undone, the transaction takes no variable back: `db` is where the script left it.
    s.rollback().await.unwrap();
    assert_eq!(s.current_database(), Some("loja"));
}

/// The names of the databases that the sink heard of, and `rows` and `ask` where those came.
async fn heard(s: &mut MongoSession, text: &str) -> Vec<String> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let hear = async {
        let mut heard = Vec::new();
        while let Some(msg) = rx.recv().await {
            match msg {
                SinkMsg::Database(name) => heard.push(name),
                SinkMsg::Rows(_) => heard.push("rows".into()),
                SinkMsg::Confirm(q) => {
                    heard.push("ask".into());
                    q.answer(true);
                }
                _ => {}
            }
        }
        heard
    };
    tokio::join!(s.execute(text, tx), hear).1
}

/// Whoever reads the rows may stop at any of them, and a question may wait for long: the new
/// database goes before both, and only when there is one.
#[tokio::test(flavor = "multi_thread")]
async fn the_sink_hears_of_the_database_before_what_waits() {
    let host = "fake://database-heard";
    register_fake_docs(FakeDocs::new(host).collection("loja", "c", vec![doc! {"_id": 1}]));
    let mut s = attended(host);
    s.policy = Policy::Ask;
    for (text, want) in [
        ("db.c.find()", &[][..]),
        (
            "(db = db.getSiblingDB('loja')).c.find()",
            &["loja", "rows"][..],
        ),
        ("db.c.find()", &["rows"]),
        (
            "db = db.getSiblingDB('a'), db = db.getSiblingDB('b')",
            &["b", "rows"],
        ),
        (
            "{ db = db.getSiblingDB('loja'); db.x.drop(); db.x.drop(); db = db.getSiblingDB('b') }",
            &["loja", "ask", "ask", "b", "rows"],
        ),
        ("use loja", &["loja"]),
        ("use loja", &[]),
        ("use b", &["b"]),
        ("db = 5", &["rows"]),
        ("db = db.nothing.here", &[]),
    ] {
        assert_eq!(heard(&mut s, text).await, want, "{text}");
    }
    assert_eq!(s.current_database(), Some("b"));
}
