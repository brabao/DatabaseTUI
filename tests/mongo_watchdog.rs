//! The session's watchdog: a statement that swallows the cancel loses the engine.
//!
//! Alone in its own test binary on purpose: the engine it gives up keeps spinning on a
//! detached thread until the process ends, and would load the timing assertions of any
//! test sharing the process.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use databasetui::config::connections::{
    ConnectionConfig, ConnectionParams, PasswordMode, TlsMode, TxDefault,
};
use databasetui::db::mongo::session::WATCHDOG;
use databasetui::db::testing::{register_fake_docs, FakeDocs};
use databasetui::db::types::{DriverKind, ExecSummary, SinkMsg, StatementKind, Value};
use databasetui::db::{open_session, ConnectContext, DbError, Session};
use databasetui::i18n::{tr, Msg};
use databasetui::secrets::{MemorySecretStore, Secrets};
use databasetui::ssh::{SshEnv, Tunnels};

/// A MongoDB connection to the fake document server at `host`, without a password.
fn config(host: &str) -> ConnectionConfig {
    ConnectionConfig {
        id: host.into(),
        name: "mongo".into(),
        group: None,
        kind: DriverKind::Mongodb,
        production: false,
        transactions: TxDefault::Default,
        ai_notice_accepted: false,
        ai_notice_accepted_for: Vec::new(),
        params: ConnectionParams::Network {
            host: host.into(),
            port: 27017,
            user: String::new(),
            database: None,
            password: PasswordMode::None,
            tls: TlsMode::Prefer,
            tls_ca: None,
            ssh: None,
            docker: None,
            mongo: None,
        },
    }
}

/// Passwords in memory only, no SSH.
fn ctx() -> ConnectContext {
    let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
    let env = SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
    ConnectContext::headless(secrets, Tunnels::new(env))
}

/// A session on the fake document server already registered at `host`.
async fn open(host: &str, read_only: bool) -> Box<dyn Session> {
    open_session(
        &config(host),
        None,
        &ctx(),
        Duration::from_secs(10),
        read_only,
    )
    .await
    .unwrap()
}

/// Runs `js`, collecting the sink in a task of its own while `execute` runs (a channel
/// read only afterwards would block `execute` past its capacity).
async fn run(s: &mut Box<dyn Session>, js: &str) -> (Vec<SinkMsg>, Result<ExecSummary, DbError>) {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let collect = tokio::spawn(async move {
        let mut msgs = Vec::new();
        while let Some(m) = rx.recv().await {
            msgs.push(m);
        }
        msgs
    });
    let res = s.execute(js, tx).await;
    (collect.await.unwrap(), res)
}

/// A person may take longer than the watchdog: only a cancel starts it.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_outlives_the_watchdog() {
    let host = "fake://sess-watchdog-ask";
    let server = register_fake_docs(FakeDocs::new(host));
    let ctx = ConnectContext {
        attended: true,
        ..ctx()
    };
    let mut cfg = config(host);
    cfg.production = true;
    let mut s = open_session(&cfg, None, &ctx, Duration::from_secs(10), false)
        .await
        .unwrap();
    assert!(run(&mut s, "var kept = 1").await.1.is_ok());
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let person = async {
        let Some(SinkMsg::Confirm(q)) = rx.recv().await else {
            panic!("no question")
        };
        tokio::time::sleep(WATCHDOG + Duration::from_millis(500)).await;
        q.answer(true);
        while rx.recv().await.is_some() {}
    };
    let (res, ()) = tokio::join!(s.execute("db.c.drop()", tx), person);
    assert!(res.is_ok(), "{res:?}");
    assert_eq!(server.ops(), ["drop test.c"]);
    // The same engine: its variables are there.
    let (msgs, _) = run(&mut s, "kept").await;
    assert!(matches!(&msgs[1], SinkMsg::Rows(r) if r[0][0] == Value::Int(1)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_statement_that_swallows_the_cancel_loses_the_engine() {
    register_fake_docs(FakeDocs::new("fake://sess-watchdog"));
    let mut s = open("fake://sess-watchdog", false).await;
    assert!(run(&mut s, "use loja").await.1.is_ok());
    assert!(run(&mut s, "var kept = 1").await.1.is_ok());
    let h = s.cancel_handle();
    let cancel = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        h.cancel().await.unwrap()
    });
    // A job that queues itself again inside a loop that catches everything: QuickJS-ng
    // drops the interrupt in the job, and the loop starts it again forever.
    let js = "Promise.resolve().then(function f() { for (;;) { try { \
              Promise.resolve().then(f); for (;;) {} } catch (e) {} } })";
    let started = Instant::now();
    let (_, res) = tokio::time::timeout(WATCHDOG * 4, run(&mut s, js))
        .await
        .unwrap();
    assert_eq!(res.err(), Some(DbError::Cancelled));
    // The engine did not stop by itself: the watchdog answered.
    assert!(started.elapsed() >= WATCHDOG);
    cancel.await.unwrap();
    // A fresh engine, on the database the session is on, says the context is gone.
    let (msgs, res) = run(&mut s, "typeof kept + ' ' + db.getName()").await;
    assert!(res.is_ok());
    assert!(matches!(&msgs[0], SinkMsg::Log(t) if t == tr(Msg::MongoContextLost)));
    assert!(
        matches!(&msgs[2], SinkMsg::Rows(r) if r[0][0] == Value::Text("undefined loja".into()))
    );
    let (msgs, _) = run(&mut s, "1").await;
    assert!(!matches!(&msgs[0], SinkMsg::Log(_)));
    // Cancel handles reach the new engine.
    let h = s.cancel_handle();
    let cancel = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        h.cancel().await.unwrap()
    });
    let started = Instant::now();
    assert_eq!(
        run(&mut s, "while (true) {}").await.1.err(),
        Some(DbError::Cancelled)
    );
    assert!(started.elapsed() < WATCHDOG);
    cancel.await.unwrap();
    assert!(run(&mut s, "2").await.1.is_ok());
    // What a statement wrote before it lost its engine is not lost with it. Last on purpose:
    // from here on another engine spins.
    let h = s.cancel_handle();
    let cancel = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        h.cancel().await.unwrap()
    });
    let started = Instant::now();
    let (_, res) = run(&mut s, &format!("db.c.insertOne({{_id: 1}}); {js}")).await;
    let want = DbError::CancelledAfterWrites {
        done: 1,
        in_flight: false,
        kind: StatementKind::Insert,
        affected: Some(1),
    };
    assert_eq!(res.err(), Some(want));
    assert!(started.elapsed() >= WATCHDOG);
    cancel.await.unwrap();
    // The next statement, on another engine, has none of it.
    let (_, res) = run(&mut s, "3").await;
    assert_eq!(res.unwrap().kind, StatementKind::Select);
    assert_eq!(s.write_counts().done, 1);
}
