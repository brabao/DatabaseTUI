//! The MongoDB driver against the servers of `compose.yaml`: `mongo60` (no
//! authentication), `mongo80` (SCRAM, optional TLS with the test CA of
//! `tests/fixtures/tls`) and `mongo80-rs` (a replica set, for the transactions),
//! directly and through `ssh-bastion`. Each test works
//! on collections of its own (`t_<test>_<pid>` in database `dbtui`), seeded
//! and checked with the official driver and dropped at the end, even when the
//! test fails.
//! Skipped unless `DBTUI_IT=1` (run
//! `scripts/it.sh mongo60 mongo80 mongo80-rs ssh-bastion`).

mod common;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use bson::{doc, Bson, DateTime, Document};
use databasetui::config::connections::{
    ConnectionConfig, ConnectionParams, PasswordMode, SshParams, TlsMode,
};
use databasetui::db::mongo::barrier::Policy;
use databasetui::db::types::*;
use databasetui::db::worker::*;
use databasetui::db::{open_session, ConnectContext, DbError, Session};
use databasetui::i18n::{tr, trf, Msg};
use databasetui::ssh::tunnel::socks::SocksFront;
use databasetui::ssh::tunnel::LeaseRequest;
use mongodb::options::IndexOptions;
use mongodb::{Client, IndexModel};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc as tmpsc;

use common::bastion::BastionHome;
use common::mongo::{
    assert_no_transaction_left, busy_filter, client, docs, ids, seed, LostAnswer, Scratch, DB,
};
use common::net::{
    config, ctx, ctx_with, enabled, running, service_running, Target, MONGO, MONGO_AUTH, MONGO_RS,
};

const CONNECT: Duration = Duration::from_secs(10);

/// The test CA that signed the certificate of `mongo80`.
const TEST_CA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tls/ca.pem");

/// The port `t` listens on inside the compose network: a replica set uses the published one
/// (see `compose.yaml`).
fn inner_port(t: &Target) -> u16 {
    if t.name == MONGO_RS {
        t.port
    } else {
        27017
    }
}

/// The running MongoDB targets, or none when the tests are skipped.
fn targets() -> Vec<Target> {
    if enabled() {
        running(&MONGO)
    } else {
        Vec::new()
    }
}

/// `mongo80` when it runs (the server with authentication and TLS).
fn secured() -> Option<Target> {
    targets().into_iter().find(|t| t.name == MONGO_AUTH)
}

/// `mongo80-rs` when it runs (the server with transactions).
fn replica_set() -> Option<Target> {
    targets().into_iter().find(|t| t.name == MONGO_RS)
}

/// The version prefix a target runs, from its service name (`mongo80-rs` -> `8.0`).
fn version_prefix(t: &Target) -> String {
    let digits = t.name.trim_start_matches("mongo").trim_end_matches("-rs");
    format!("{}.{}", &digits[..1], &digits[1..])
}

async fn open_with(
    cfg: &ConnectionConfig,
    database: Option<&str>,
    ctx: &ConnectContext,
    read_only: bool,
) -> Box<dyn Session> {
    open_session(cfg, database, ctx, CONNECT, read_only)
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", cfg.name))
}

async fn open(t: &Target) -> Box<dyn Session> {
    open_with(&config(t), None, &ctx(), false).await
}

/// What one statement sent: its printed lines, columns (the late ones appended), rows and
/// questions (their details).
#[derive(Debug, Default)]
struct Output {
    log: Vec<String>,
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
    questions: Vec<String>,
}

/// Runs `js`, collecting the sink while `execute` runs, and answers a no to every question.
async fn run(s: &mut Box<dyn Session>, js: &str) -> Result<Output, DbError> {
    let (out, ended) = run_answering(s, js, false).await;
    ended.map(|_| out)
}

/// Runs `js`, collecting the sink while `execute` runs, and answers `allow` to every
/// question.
async fn run_answering(
    s: &mut Box<dyn Session>,
    js: &str,
    allow: bool,
) -> (Output, Result<ExecSummary, DbError>) {
    let (tx, mut rx) = tmpsc::channel(4);
    let collect = async move {
        let mut out = Output::default();
        while let Some(m) = rx.recv().await {
            match m {
                SinkMsg::Log(t) => out.log.push(t),
                SinkMsg::Columns(c) | SinkMsg::MoreColumns(c) => {
                    out.columns.extend(c.into_iter().map(|c| c.name))
                }
                SinkMsg::Rows(r) => out.rows.extend(r),
                SinkMsg::Wrote(_) => {}
                SinkMsg::Confirm(q) => {
                    q.answer(allow);
                    out.questions.push(q.detail);
                }
            }
        }
        out
    };
    let (ended, out) = tokio::join!(s.execute(js, tx), collect);
    (out, ended)
}

/// Runs `db.runCommand({ping: 1}).ok` on `s` and checks that it is 1.
async fn ping(s: &mut Box<dyn Session>, what: &str) {
    let out = run(s, "db.runCommand({ping: 1}).ok")
        .await
        .unwrap_or_else(|e| panic!("{what}: {e}"));
    assert_eq!(out.columns, ["result"], "{what}");
    assert!(
        matches!(&out.rows[..], [row] if matches!(row[..], [Value::Int(1)] | [Value::Float(1.0)])),
        "{what}: {:?}",
        out.rows
    );
}

/// `cfg` with `f` applied to its network fields.
fn with(
    mut cfg: ConnectionConfig,
    f: impl FnOnce(&mut String, &mut u16, &mut TlsMode, &mut Option<PathBuf>),
) -> ConnectionConfig {
    if let ConnectionParams::Network {
        host,
        port,
        tls,
        tls_ca,
        ..
    } = &mut cfg.params
    {
        f(host, port, tls, tls_ca);
    }
    cfg
}

#[tokio::test(flavor = "multi_thread")]
async fn connect_and_version() {
    for t in targets() {
        // `mongo60` without a password, `mongo80` with SCRAM and the password full of
        // characters that break naive quoting.
        let s = open(&t).await;
        let v = s.server_version();
        assert_eq!(v.product, Product::Mongodb, "{}", t.name);
        assert!(
            v.version.starts_with(&format!("{}.", version_prefix(&t))),
            "{}: {v:?}",
            t.name
        );
        assert!(!v.below_minimum(), "{v:?}");
        assert_eq!(s.current_database(), Some(DB), "{}", t.name);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_password_is_auth_failed() {
    let Some(t) = secured() else { return };
    let wrong = "wrong-pw";
    match open_session(&config(&t), None, &ctx_with(wrong), CONNECT, false).await {
        Err(DbError::AuthFailed(m)) => assert!(!m.contains(wrong), "{m}"),
        Err(e) => panic!("{}: {e:?}", t.name),
        Ok(_) => panic!("{}: connected with a wrong password", t.name),
    }
}

type Events = Receiver<(SessionId, SessionEvent)>;

/// Receives events until `pred` matches one (inclusive); panics on timeout.
fn collect_until(
    rx: &Events,
    mut pred: impl FnMut(&SessionEvent) -> bool,
    timeout: Duration,
) -> Vec<SessionEvent> {
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((_, ev)) => {
                let stop = pred(&ev);
                out.push(ev);
                if stop {
                    return out;
                }
            }
            Err(e) => panic!("{e:?} waiting for event; got so far: {out:#?}"),
        }
    }
}

/// Collects events until `target` rows arrived in `Rows` events.
fn collect_rows(rx: &Events, target: usize) -> Vec<SessionEvent> {
    let mut n = 0;
    collect_until(
        rx,
        |e| {
            if let SessionEvent::Rows { rows, .. } = e {
                n += rows.len();
            }
            n >= target
        },
        CONNECT,
    )
}

/// The rows of the `Rows` events in `evs`, in order.
fn rows_of(evs: &[SessionEvent]) -> Vec<Vec<Value>> {
    evs.iter()
        .filter_map(|e| match e {
            SessionEvent::Rows { rows, .. } => Some(rows.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// The names of the columns of the `Columns` (`late` false) or `MoreColumns` (`late`
/// true) events in `evs`.
fn columns_of(evs: &[SessionEvent], late: bool) -> Vec<String> {
    evs.iter()
        .filter_map(|e| match e {
            SessionEvent::Columns { columns, .. } if !late => Some(columns),
            SessionEvent::MoreColumns { columns, .. } if late => Some(columns),
            _ => None,
        })
        .flatten()
        .map(|c| c.name.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn large_cursor_pages_and_late_columns() {
    for t in targets() {
        let scratch = Scratch::new(&t, "large_cursor_pages_and_late_columns");
        // 1200 documents; the 150th is the first with the key `tarde`.
        let docs = (0..1200)
            .map(|i| {
                if i == 149 {
                    doc! {"_id": i, "n": i, "tarde": true}
                } else {
                    doc! {"_id": i, "n": i}
                }
            })
            .collect();
        seed(&t, DB, scratch.name(), docs).await;

        let (tx, rx) = mpsc::channel();
        let spec = SessionSpec {
            config: config(&t),
            database: None,
            ctx: ctx(),
            timeout: CONNECT,
            mode: TxMode::Auto,
            read_only: false,
            agent: false,
        };
        let h = spawn_session(&tokio::runtime::Handle::current(), 1, spec, tx);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert!(
            matches!(&evs[0], SessionEvent::Connected { .. }),
            "{}: {evs:?}",
            t.name
        );
        h.send(SessionCommand::Execute {
            run_id: 1,
            statements: vec![format!("db.{}.find().sort({{_id: 1}})", scratch.name())],
        });

        // The first page: 500 rows, and `tarde` arrives after the first rows.
        let first = collect_rows(&rx, 500);
        assert!(
            matches!(&first[0], SessionEvent::Started { .. }),
            "{first:?}"
        );
        assert_eq!(columns_of(&first, false), ["_id", "n"], "{}", t.name);
        assert_eq!(columns_of(&first, true), ["tarde"], "{}", t.name);
        let late_at = first
            .iter()
            .position(|e| matches!(e, SessionEvent::MoreColumns { .. }))
            .unwrap();
        assert!(rows_of(&first[..late_at]).len() < 150, "{}", t.name);
        let mut rows = rows_of(&first);
        assert_eq!(rows.len(), 500, "{}", t.name);
        // The page is full: nothing more until FetchMore.
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        h.send(SessionCommand::FetchMore);
        rows.extend(rows_of(&collect_rows(&rx, 500)));
        assert_eq!(rows.len(), 1000, "{}", t.name);
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        h.send(SessionCommand::FetchMore);
        let last = collect_until(
            &rx,
            |e| matches!(e, SessionEvent::Done { .. } | SessionEvent::Failed { .. }),
            CONNECT,
        );
        rows.extend(rows_of(&last));
        assert!(
            matches!(
                last.last(),
                Some(SessionEvent::Done {
                    rows_fetched: 1200,
                    ..
                })
            ),
            "{}: {last:?}",
            t.name
        );
        assert!(last
            .iter()
            .any(|e| matches!(e, SessionEvent::Rows { complete: true, .. })));
        assert_eq!(rows.len(), 1200, "{}", t.name);
        // Every document, in order; only the 150th has `tarde`, the later ones lack it.
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row[0], Value::Int(i as i64), "{}: row {i}", t.name);
        }
        assert_eq!(rows[149][2], Value::Bool(true), "{}", t.name);
        assert_eq!(rows[150][2], Value::Missing, "{}", t.name);
        assert_eq!(rows[1199][2], Value::Missing, "{}", t.name);
        h.send(SessionCommand::Close);
        drop(scratch);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_verify_full_with_the_test_ca() {
    let Some(t) = secured() else { return };
    let localhost = |mode: TlsMode, ca: Option<&str>| {
        with(config(&t), |host, _, tls, tls_ca| {
            *host = "localhost".into();
            *tls = mode;
            *tls_ca = ca.map(PathBuf::from);
        })
    };
    // Verified against the test CA, by the name `localhost`.
    let mut s = open_with(
        &localhost(TlsMode::VerifyFull, Some(TEST_CA)),
        None,
        &ctx(),
        false,
    )
    .await;
    ping(&mut s, "verify-full with the test CA").await;
    drop(s);
    // Without the test CA the certificate is not trusted.
    let untrusted = localhost(TlsMode::VerifyFull, None);
    match open_session(&untrusted, None, &ctx(), CONNECT, false).await {
        Err(DbError::Connect(m)) => assert!(m.contains("UnknownIssuer"), "{m}"),
        Err(e) => panic!("not a connect error: {e:?}"),
        Ok(_) => panic!("trusted a certificate signed by an unknown CA"),
    }
    // `require` does not check the certificate.
    let mut s = open_with(&localhost(TlsMode::Require, None), None, &ctx(), false).await;
    ping(&mut s, "require without a CA").await;
}

/// The running MongoDB targets, when the bastion runs too.
fn bastion_targets() -> Vec<Target> {
    if service_running("ssh-bastion") {
        targets()
    } else {
        Vec::new()
    }
}

/// The connection to `t` through the bastion, with the database's host and port as the
/// bastion sees them.
fn tunneled(t: &Target) -> ConnectionConfig {
    let mut cfg = with(config(t), |host, port, _, _| {
        *host = t.name.to_owned();
        *port = inner_port(t);
    });
    if let ConnectionParams::Network { ssh, .. } = &mut cfg.params {
        *ssh = Some(SshParams {
            host: "bastion".into(),
            user: None,
            port: None,
            identity_file: None,
            secrets: PasswordMode::Ask,
        });
    }
    cfg
}

#[tokio::test(flavor = "multi_thread")]
async fn through_the_bastion_with_and_without_tls() {
    for t in bastion_targets() {
        let home = BastionHome::new(true, "");
        let cfg = match t.name {
            // No TLS on the others.
            name if name != MONGO_AUTH => tunneled(&t),
            // TLS end to end: the certificate is checked against the name `mongo80`, which
            // only the bastion resolves, not against the local end of the tunnel.
            _ => with(tunneled(&t), |_, _, tls, tls_ca| {
                *tls = TlsMode::VerifyFull;
                *tls_ca = Some(PathBuf::from(TEST_CA));
            }),
        };
        let mut s = open_with(&cfg, None, &home.ctx(), false).await;
        ping(&mut s, t.name).await;
        if t.name == MONGO_RS {
            // The tunnel's session hands on the transaction and the counts too.
            let scratch = Scratch::new(&t, "through_the_bastion");
            s.set_tx_mode(TxMode::Manual).await.unwrap();
            let js = format!("db.{}.insertOne({{}})", scratch.name());
            run(&mut s, &js).await.unwrap();
            assert_eq!((s.tx_state(), s.write_counts().done), (TxState::Open, 1));
            s.rollback().await.unwrap();
            assert!(ids(&t, scratch.name()).await.is_empty());
        }
        drop(s);
        if t.name == MONGO_AUTH {
            // The same server by its alias `mongo80-unlisted`, a name the certificate does
            // not list (it does list `localhost` and 127.0.0.1): refused, so the name checked
            // is the database's as the bastion reaches it, not the tunnel's local end.
            let unlisted = with(cfg.clone(), |host, _, _, _| {
                *host = "mongo80-unlisted".into();
            });
            match open_session(&unlisted, None, &home.ctx(), CONNECT, false).await {
                Err(DbError::Connect(m)) => assert!(
                    m.contains("not valid for name") && m.contains("mongo80-unlisted"),
                    "{m}"
                ),
                Err(e) => panic!("not a connect error: {e:?}"),
                Ok(_) => panic!("verify-full accepted a name the certificate does not list"),
            }
        }
        home.tunnels().shutdown().await;
    }
}

/// Greets `front` offering username and password, then logs in as `user`/`password`;
/// returns the stream and the login's status byte.
async fn socks_login(front: &SocksFront, user: &str, password: &str) -> (TcpStream, u8) {
    let mut s = TcpStream::connect(front.addr()).await.unwrap();
    s.write_all(&[5, 1, 2]).await.unwrap();
    let mut method = [0u8; 2];
    s.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 2]);
    let mut login = vec![1, user.len() as u8];
    login.extend(user.as_bytes());
    login.push(password.len() as u8);
    login.extend(password.as_bytes());
    s.write_all(&login).await.unwrap();
    let mut status = [0u8; 2];
    s.read_exact(&mut status).await.unwrap();
    assert_eq!(status[0], 1);
    (s, status[1])
}

/// Asks `s`, logged in, for `CONNECT host:port`; returns the reply code.
async fn socks_connect(s: &mut TcpStream, host: &str, port: u16) -> u8 {
    let mut req = vec![5, 1, 0, 3, host.len() as u8];
    req.extend(host.as_bytes());
    req.extend(port.to_be_bytes());
    s.write_all(&req).await.unwrap();
    let mut reply = [0u8; 10];
    s.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[0], 5);
    reply[1]
}

#[tokio::test(flavor = "multi_thread")]
async fn socks_front_refuses_wrong_credentials_and_destination() {
    let Some(t) = bastion_targets().into_iter().find(|t| t.name == "mongo60") else {
        return;
    };
    let home = BastionHome::new(true, "");
    let ctx = home.ctx();
    let cfg = tunneled(&t);
    let lease = home
        .tunnels()
        .lease(
            &cfg,
            LeaseRequest {
                secrets: &ctx.secrets,
                prompter: ctx.prompter.clone(),
                timeout: CONNECT,
                progress: None,
            },
        )
        .await
        .unwrap();
    let front = SocksFront::start(lease, t.name, inner_port(&t))
        .await
        .unwrap();
    // A wrong password: status 0x01, and the front hangs up.
    let (_, status) = socks_login(&front, front.username(), "not-the-password").await;
    assert_eq!(status, 0x01);
    // The right credentials, another destination: "connection not allowed" (0x02).
    let (mut s, status) = socks_login(&front, front.username(), front.password()).await;
    assert_eq!(status, 0x00);
    assert_eq!(socks_connect(&mut s, "mongo80", inner_port(&t)).await, 0x02);
    // The connection's own destination goes through.
    let (mut s, status) = socks_login(&front, front.username(), front.password()).await;
    assert_eq!(status, 0x00);
    assert_eq!(socks_connect(&mut s, t.name, inner_port(&t)).await, 0x00);
    drop((s, front));
    home.tunnels().shutdown().await;
}

/// The operations running on `t` against collection `name` whose comment starts with
/// `dbtui:`, as the test's own client sees them.
async fn dbtui_ops(client: &Client, name: &str) -> usize {
    let pipeline = [
        doc! {"$currentOp": {"allUsers": true}},
        doc! {"$match": {
            "ns": format!("{DB}.{name}"),
            "command.comment": {"$regex": "^dbtui:"},
        }},
    ];
    let mut cursor = client.database("admin").aggregate(pipeline).await.unwrap();
    let mut n = 0;
    while cursor.advance().await.unwrap() {
        n += 1;
    }
    n
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_kills_the_server_operation() {
    for t in targets() {
        let scratch = Scratch::new(&t, "cancel_kills_the_server_operation");
        let name = scratch.name().to_owned();
        seed(&t, DB, &name, vec![doc! {"_id": 1}]).await;
        let watcher = client(&t);
        let mut s = open(&t).await;
        let js = format!(
            "db.{name}.find({{$where: \"function() {{ const t = Date.now(); \
             while (Date.now() - t < 30000) {{}} return true }}\"}}).toArray()"
        );
        let cancel = s.cancel_handle();
        let canceller = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            // The operation runs on the server, under the session's comment.
            let deadline = Instant::now() + CONNECT;
            while dbtui_ops(&watcher, &name).await == 0 {
                assert!(Instant::now() < deadline, "{}: the find never ran", t.name);
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let at = Instant::now();
            cancel.cancel().await.unwrap();
            at
        };
        let (res, at) = tokio::join!(run(&mut s, &js), canceller);
        assert!(
            matches!(res, Err(DbError::Cancelled)),
            "{}: {res:?}",
            t.name
        );
        assert!(
            at.elapsed() < Duration::from_secs(5),
            "{}: {:?}",
            t.name,
            at.elapsed()
        );
        // The server stopped it too.
        let deadline = Instant::now() + Duration::from_secs(5);
        while dbtui_ops(&watcher, &name).await > 0 {
            assert!(
                Instant::now() < deadline,
                "{}: the find still runs on the server",
                t.name
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The session goes on.
        ping(&mut s, t.name).await;
        drop(scratch);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_barrier_holds_against_the_server() {
    for t in targets() {
        let mut scratch = Scratch::new(&t, "the_barrier_holds_against_the_server");
        let name = scratch.name().to_owned();
        let out = scratch.also(format!("{name}_out")).to_owned();
        seed(&t, DB, &name, (0..3).map(|i| doc! {"_id": i}).collect()).await;
        let refused = [
            format!("db.{name}.insertOne({{x: 1}})"),
            format!("db.{name}.deleteMany({{}})"),
            format!("db.{name}.drop()"),
            format!("db.{name}.aggregate([{{$out: \"{out}\"}}])"),
            "db.runCommand({dropDatabase: 1})".to_owned(),
        ];
        // A read-only session (CLI, MCP, AI).
        let mut s = open_with(&config(&t), None, &ctx(), true).await;
        for js in &refused {
            match run(&mut s, js).await {
                Err(DbError::OpRefused { policy, .. }) => {
                    assert_eq!(policy, Policy::ReadOnly, "{}: {js}", t.name)
                }
                other => panic!("{}: {js}: {other:?}", t.name),
            }
        }
        // Nothing reached the server.
        let client = client(&t);
        let db = client.database(DB);
        let count = db
            .collection::<Document>(&name)
            .count_documents(doc! {})
            .await
            .unwrap();
        assert_eq!(count, 3, "{}", t.name);
        let collections = db.list_collection_names().await.unwrap();
        assert!(collections.contains(&name), "{}: {collections:?}", t.name);
        assert!(!collections.contains(&out), "{}: {collections:?}", t.name);
        let databases = client.list_database_names().await.unwrap();
        assert!(
            databases.iter().any(|d| d == DB),
            "{}: {databases:?}",
            t.name
        );
        drop(scratch);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn use_and_show() {
    for t in targets() {
        let scratch = Scratch::new(&t, "use_and_show");
        seed(&t, DB, scratch.name(), vec![doc! {"_id": 1}]).await;
        let mut s = open_with(&config(&t), Some("test"), &ctx(), false).await;
        assert_eq!(s.current_database(), Some("test"), "{}", t.name);
        run(&mut s, &format!("use {DB}")).await.unwrap();
        assert_eq!(s.current_database(), Some(DB), "{}", t.name);
        let collections = run(&mut s, "show collections").await.unwrap();
        assert!(
            collections
                .rows
                .iter()
                .any(|r| r[0] == Value::Text(scratch.name().to_owned())),
            "{}: {collections:?}",
            t.name
        );
        let dbs = run(&mut s, "show dbs").await.unwrap();
        assert_eq!(dbs.columns[0], "name", "{}", t.name);
        assert!(
            dbs.rows.iter().any(|r| r[0] == Value::Text(DB.into())),
            "{}: {dbs:?}",
            t.name
        );
        drop(scratch);
    }
}

/// Creates `model` on `db.coll` of `t` with the test's own client.
async fn index(t: &Target, db: &str, coll: &str, keys: Document, options: IndexOptions) {
    let model = IndexModel::builder().keys(keys).options(options).build();
    client(t)
        .database(db)
        .collection::<Document>(coll)
        .create_index(model)
        .await
        .unwrap_or_else(|e| panic!("{}: index on {coll}: {e}", t.name));
}

fn column<'a>(d: &'a TableDetail, name: &str) -> &'a ColumnInfo {
    d.columns
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("{name}: {:?}", d.columns))
}

fn names(columns: &[ColumnInfo]) -> Vec<&str> {
    columns.iter().map(|c| c.name.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn describe_infers_fields_and_indexes() {
    for t in targets() {
        let scratch = Scratch::new(&t, "describe");
        let name = scratch.name().to_string();
        seed(
            &t,
            DB,
            &name,
            vec![
                doc! {"_id": 1, "email": "a@x", "end": {"cidade": "Rio"}, "itens": [{"sku": "a", "qtd": 2}],
                "criado": DateTime::now(), "status": "pago"},
                doc! {"_id": 2, "email": "b@x", "end": null, "criado": DateTime::now(), "status": "aberto"},
            ],
        )
        .await;
        index(
            &t,
            DB,
            &name,
            doc! {"email": 1},
            IndexOptions::builder().unique(true).build(),
        )
        .await;
        index(
            &t,
            DB,
            &name,
            doc! {"criado": 1},
            IndexOptions::builder()
                .expire_after(Duration::from_secs(3600))
                .build(),
        )
        .await;
        index(
            &t,
            DB,
            &name,
            doc! {"status": 1},
            IndexOptions::builder()
                .partial_filter_expression(doc! {"status": "pago"})
                .build(),
        )
        .await;
        for read_only in [false, true] {
            let what = format!("{} read_only={read_only}", t.name);
            let mut s = open_with(&config(&t), None, &ctx(), read_only).await;
            let d = s
                .describe_table(DB, &name)
                .await
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(d.table.kind, TableType::Table, "{what}");
            assert!(column(&d, "_id").primary_key, "{what}");
            assert_eq!(column(&d, "end").type_name, "object|null", "{what}");
            let cidade = column(&d, "end.cidade");
            assert_eq!(
                (cidade.type_name.as_str(), cidade.nullable),
                ("string", true),
                "{what}"
            );
            assert_eq!(column(&d, "itens[].sku").type_name, "string", "{what}");
            assert!(column(&d, "itens").nullable, "{what}");
            assert_eq!(column(&d, "criado").type_name, "date", "{what}");
            let marks: Vec<_> = d
                .indexes
                .iter()
                .map(|i| {
                    (
                        i.name.as_str(),
                        i.columns.join(","),
                        i.unique,
                        i.ttl_seconds,
                        i.partial,
                    )
                })
                .collect();
            assert_eq!(
                marks,
                [
                    ("_id_", "_id".to_string(), true, None, false),
                    ("email_1", "email".to_string(), true, None, false),
                    ("criado_1", "criado".to_string(), false, Some(3600), false),
                    ("status_1", "status".to_string(), false, None, true),
                ],
                "{what}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn views_and_schema_columns() {
    for t in targets() {
        // A database of its own: `schema_columns` reads all of it (decision 25).
        let scratch = Scratch::database(&t, "views");
        let db = scratch.db().to_string();
        let client = client(&t);
        client
            .database(&db)
            .collection::<Document>("pessoas")
            .insert_many(vec![doc! {"_id": 1, "email": "a@x", "senha": "s"}])
            .await
            .unwrap();
        client
            .database(&db)
            .create_collection("so_email")
            .view_on("pessoas".to_string())
            .pipeline(vec![doc! {"$project": {"email": 1}}])
            .await
            .unwrap();
        let mut s = open_with(&config(&t), None, &ctx(), true).await;
        let v = s
            .describe_table(&db, "so_email")
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", t.name));
        assert_eq!(
            (v.table.kind, v.indexes.len()),
            (TableType::View, 0),
            "{}",
            t.name
        );
        assert_eq!(names(&v.columns), ["_id", "email"], "{}", t.name);
        let all = s
            .schema_columns(&db)
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", t.name));
        let got: Vec<(&str, Vec<&str>)> = all
            .iter()
            .map(|tc| (tc.table.as_str(), names(&tc.columns)))
            .collect();
        assert_eq!(
            got,
            [
                ("pessoas", vec!["_id", "email", "senha"]),
                ("so_email", vec!["_id", "email"])
            ],
            "{}",
            t.name
        );
        // Nothing was written.
        let pessoas = client.database(&db).collection::<Document>("pessoas");
        assert_eq!(
            pessoas.count_documents(doc! {}).await.unwrap(),
            1,
            "{}",
            t.name
        );
        let mut listed: Vec<String> = client
            .database(&db)
            .list_collection_names()
            .await
            .unwrap()
            .into_iter()
            .filter(|n| !n.starts_with("system."))
            .collect();
        listed.sort();
        assert_eq!(listed, ["pessoas", "so_email"], "{}", t.name);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sample_size_is_honored() {
    for t in targets() {
        let scratch = Scratch::new(&t, "sample_size");
        let name = scratch.name().to_string();
        seed(
            &t,
            DB,
            &name,
            (0..20)
                .map(|i| doc! {"_id": i, "a": 1, format!("k{i}"): i})
                .collect(),
        )
        .await;
        let mut c = ctx();
        c.mongo.sample_size = 1;
        let mut s = open_with(&config(&t), None, &c, true).await;
        let d = s
            .describe_table(DB, &name)
            .await
            .unwrap_or_else(|e| panic!("{}: {e}", t.name));
        let got = names(&d.columns);
        assert_eq!(got.len(), 3, "{}: {got:?}", t.name);
        assert_eq!(&got[..2], ["_id", "a"], "{}", t.name);
        assert!(got[2].starts_with('k'), "{}: {got:?}", t.name);
    }
}

/// The context of a session somebody attends, as the TUI's tabs.
fn attended() -> ConnectContext {
    ConnectContext {
        attended: true,
        ..ctx()
    }
}

/// [`config`] with these options in the URI's query string.
fn with_options(t: &Target, options: &str) -> ConnectionConfig {
    let mut cfg = config(t);
    if let ConnectionParams::Network {
        mongo: Some(mongo), ..
    } = &mut cfg.params
    {
        mongo.options = options.to_owned();
    }
    cfg
}

/// A session on `t` whose operations run in a transaction, as those of a CLI script do.
async fn open_manual(t: &Target) -> Box<dyn Session> {
    let mut s = open(t).await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    s
}

/// The message of a query error, without the `Error: ` of a script that threw it.
fn message(e: DbError) -> String {
    match e {
        DbError::Query { message, .. } => match message.strip_prefix("Error: ") {
            Some(m) => m.to_owned(),
            None => message,
        },
        other => panic!("not a query error: {other:?}"),
    }
}

/// `msg` up to its first placeholder: how every text made from it starts.
fn start_of(msg: Msg) -> &'static str {
    tr(msg).split('{').next().unwrap()
}

/// Runs each `(expression, answer)` on `s` and compares the answers as JSON. `$c` in an
/// expression is the collection `name`.
async fn check_answers(s: &mut Box<dyn Session>, t: &Target, name: &str, cases: &[(&str, &str)]) {
    for (js, want) in cases {
        let js = js.replace("$c", &format!("db.{name}"));
        let out = run(s, &format!("print(JSON.stringify({js}))"))
            .await
            .unwrap_or_else(|e| panic!("{}: {js}: {e:?}", t.name));
        assert_eq!(out.log, [*want], "{}: {js}", t.name);
    }
}

/// Creates `name` on `t`, whose documents must have an `n`, with an index on it.
async fn create_validated(t: &Target, name: &str) {
    client(t)
        .database(DB)
        .create_collection(name)
        .validator(doc! {"n": {"$exists": true}})
        .await
        .unwrap();
    index(t, DB, name, doc! {"n": 1}, IndexOptions::default()).await;
}

/// Every option of the CRUD methods but `writeConcern`, each where the answer shows that the
/// server used it. `1` and `2` both match the `findOneAnd*` with a `sort`: without it, or
/// without the `collation`, the server takes `1`.
const OPTIONS_IN_USE: &[(&str, &str)] = &[
    (
        "$c.insertOne({_id: 10}, {bypassDocumentValidation: true}).insertedId",
        "10",
    ),
    (
        "$c.insertMany([{_id: 11, n: 1}, {_id: 12}], \
         {bypassDocumentValidation: true, ordered: false}).insertedIds",
        r#"{"0":11,"1":12}"#,
    ),
    (
        "$c.updateMany({s: 'a'}, {$set: {'l.$[big]': 0}}, {arrayFilters: [{big: {$gt: 3}}], \
         collation: {locale: 'en', strength: 2}}).modifiedCount",
        "2",
    ),
    (
        "$c.updateOne({$expr: {$eq: ['$n', '$$v']}}, [{$set: {m: '$$v'}}], \
         {let: {v: 2}, hint: 'n_1'}).modifiedCount",
        "1",
    ),
    (
        "$c.updateOne({_id: 3}, {$unset: {n: 1}}, {bypassDocumentValidation: true}).modifiedCount",
        "1",
    ),
    (
        "$c.updateOne({_id: 20}, {$set: {n: 20}}, {upsert: true}).insertedId",
        "20",
    ),
    (
        "$c.replaceOne({_id: 21}, {n: 21}, {upsert: true}).insertedId",
        "21",
    ),
    (
        "$c.replaceOne({s: 'B'}, {s: 'b2'}, {bypassDocumentValidation: true, \
         collation: {locale: 'en', strength: 2}}).modifiedCount",
        "1",
    ),
    (
        "$c.replaceOne({$expr: {$eq: ['$n', '$$v']}}, {n: 22}, \
         {let: {v: 21}, hint: {n: 1}}).modifiedCount",
        "1",
    ),
    (
        "$c.deleteOne({$expr: {$eq: ['$n', '$$v']}}, {let: {v: 22}, hint: 'n_1'}).deletedCount",
        "1",
    ),
    (
        "$c.deleteMany({s: 'B2'}, {collation: {locale: 'en', strength: 2}}).deletedCount",
        "1",
    ),
    (
        "$c.findOneAndUpdate({}, {$inc: {n: 100}}, \
         {sort: {n: -1}, projection: {_id: 0, n: 1}, returnDocument: 'after'})",
        r#"{"n":120}"#,
    ),
    (
        "$c.findOneAndUpdate({_id: 1}, {$set: {'l.$[one]': 9}}, \
         {arrayFilters: [{one: 1}], returnNewDocument: true, projection: {_id: 0, l: 1}})",
        r#"{"l":[9,0]}"#,
    ),
    (
        "$c.findOneAndUpdate({_id: 30}, {$set: {z: 1}}, \
         {upsert: true, bypassDocumentValidation: true, returnDocument: 'after'})",
        r#"{"_id":30,"z":1}"#,
    ),
    (
        "$c.findOneAndUpdate({s: 'A', $expr: {$eq: ['$n', '$$v']}}, {$set: {k: 1}}, \
         {let: {v: 1}, collation: {locale: 'en', strength: 2}, hint: 'n_1', \
         projection: {_id: 1}, maxTimeMS: 60000})",
        r#"{"_id":1}"#,
    ),
    (
        "$c.findOneAndReplace({s: 'a', $expr: {$lte: ['$n', '$$v']}}, {s: 'A'}, \
         {let: {v: 2}, collation: {locale: 'en', strength: 2}, hint: 'n_1', sort: {_id: -1}, \
         bypassDocumentValidation: true, projection: {n: 1}, returnDocument: 'before', \
         maxTimeMS: 60000})",
        r#"{"_id":2,"n":2}"#,
    ),
    (
        "$c.findOneAndReplace({_id: 31}, {n: 31}, {upsert: true, returnNewDocument: true})",
        r#"{"_id":31,"n":31}"#,
    ),
    (
        "$c.findOneAndReplace({_id: 31}, {n: 32}, {returnDocument: 'after'})",
        r#"{"_id":31,"n":32}"#,
    ),
    (
        "$c.findOneAndDelete({s: 'a', $expr: {$lte: ['$_id', '$$v']}}, \
         {let: {v: 2}, collation: {locale: 'en', strength: 2}, hint: '_id_', sort: {_id: -1}, \
         projection: {_id: 0, s: 1}, maxTimeMS: 60000})",
        r#"{"s":"A"}"#,
    ),
    (
        "$c.find().sort({_id: 1}).toArray().map(d => d._id)",
        "[1,10,11,12,20,30,31]",
    ),
];

#[tokio::test(flavor = "multi_thread")]
async fn every_option_of_a_write_reaches_the_server() {
    for t in targets() {
        for in_tx in [false, true] {
            if in_tx && t.name != MONGO_RS {
                continue;
            }
            let scratch = Scratch::new(&t, &format!("write_options_{in_tx}"));
            let name = scratch.name();
            create_validated(&t, name).await;
            seed(
                &t,
                DB,
                name,
                vec![
                    doc! {"_id": 1, "n": 1, "s": "a", "l": [1, 5]},
                    doc! {"_id": 2, "n": 2, "s": "A", "l": [1, 5]},
                    doc! {"_id": 3, "n": 3, "s": "b"},
                ],
            )
            .await;
            let mut s = if in_tx {
                open_manual(&t).await
            } else {
                open(&t).await
            };
            check_answers(&mut s, &t, name, OPTIONS_IN_USE).await;
            s.commit().await.unwrap();
            assert_eq!(ids(&t, name).await.len(), 7, "{}", t.name);
        }
    }
}

/// The options whose effect is an error: an index that does not exist, a time limit and a
/// write concern no server here meets. On a replica set the write is applied all the same,
/// and the error says so.
#[tokio::test(flavor = "multi_thread")]
async fn options_that_fail_on_the_server_say_why() {
    for t in targets() {
        let mut scratch = Scratch::new(&t, "options_that_fail");
        let name = scratch.name().to_owned();
        let out = scratch.also(format!("{name}_out")).to_owned();
        create_validated(&t, &name).await;
        let slow = doc! {"_id": 1, "n": 1, "slow": true};
        seed(&t, DB, &name, vec![slow.clone()]).await;
        let mut s = open(&t).await;
        let merge = format!("[{{$merge: '{out}'}}]");
        for call in [
            "updateOne({n: 1}, {$set: {k: 1}}, {hint: 'nope'})",
            "updateMany({n: 1}, {$set: {k: 1}}, {hint: 'nope'})",
            "replaceOne({n: 1}, {n: 2}, {hint: 'nope'})",
            "deleteOne({n: 1}, {hint: 'nope'})",
            "deleteMany({n: 1}, {hint: 'nope'})",
            "findOneAndUpdate({n: 1}, {$set: {k: 1}}, {hint: 'nope'})",
            "findOneAndReplace({n: 1}, {n: 2}, {hint: 'nope'})",
            "findOneAndDelete({n: 1}, {hint: 'nope'})",
            &format!("aggregate({merge}, {{hint: 'nope'}})"),
            "bulkWrite([{updateOne: {filter: {n: 1}, update: {$set: {k: 1}}, hint: 'nope'}}])",
            "bulkWrite([{updateMany: {filter: {n: 1}, update: {$set: {k: 1}}, hint: 'nope'}}])",
            "bulkWrite([{replaceOne: {filter: {n: 1}, replacement: {n: 2}, hint: 'nope'}}])",
            "bulkWrite([{deleteOne: {filter: {n: 1}, hint: 'nope'}}])",
            "bulkWrite([{deleteMany: {filter: {n: 1}, hint: 'nope'}}])",
        ] {
            let js = format!("db.{name}.{call}");
            let e = message(run(&mut s, &js).await.unwrap_err());
            assert!(e.contains("hint"), "{}: {js}: {e}", t.name);
        }
        let busy = busy_filter();
        for call in [
            format!("findOneAndUpdate({busy}, {{$set: {{k: 1}}}}, {{maxTimeMS: 100}})"),
            format!("findOneAndReplace({busy}, {{n: 2}}, {{maxTimeMS: 100}})"),
            format!("findOneAndDelete({busy}, {{maxTimeMS: 100}})"),
        ] {
            let js = format!("db.{name}.{call}");
            let e = message(run(&mut s, &js).await.unwrap_err());
            assert!(e.contains("time limit"), "{}: {js}: {e}", t.name);
        }
        assert_eq!(docs(&t, &name).await, [slow], "{}", t.name);
        let concern = "writeConcern: {w: 2, wtimeout: 100}";
        for (call, left) in [
            (format!("insertOne({{_id: 2, n: 1}}, {{{concern}}})"), 2),
            (
                format!("insertMany([{{_id: 3, n: 1}}, {{_id: 4, n: 1}}], {{{concern}}})"),
                4,
            ),
            (
                format!("updateMany({{}}, {{$set: {{n: 2}}}}, {{{concern}}})"),
                4,
            ),
            (
                format!("updateOne({{_id: 2}}, {{$set: {{n: 7}}}}, {{{concern}}})"),
                4,
            ),
            (
                format!("replaceOne({{_id: 2}}, {{n: 3}}, {{{concern}}})"),
                4,
            ),
            (format!("deleteOne({{_id: 2}}, {{{concern}}})"), 3),
            (format!("deleteMany({{_id: 4}}, {{{concern}}})"), 2),
            (
                format!("findOneAndUpdate({{_id: 3}}, {{$set: {{n: 4}}}}, {{{concern}}})"),
                2,
            ),
            (
                format!("findOneAndReplace({{_id: 3}}, {{n: 5}}, {{{concern}}})"),
                2,
            ),
            (format!("findOneAndDelete({{_id: 3}}, {{{concern}}})"), 1),
            (format!("aggregate({merge}, {{{concern}}})"), 1),
            (
                format!("bulkWrite([{{deleteOne: {{filter: {{_id: 1}}}}}}], {{{concern}}})"),
                0,
            ),
        ] {
            let js = format!("db.{name}.{call}");
            let (sent, ended) = run_answering(&mut s, &js, false).await;
            let e = message(ended.unwrap_err());
            let count = ids(&t, &name).await.len();
            if t.name == MONGO_RS {
                assert!(e.starts_with(start_of(Msg::MongoWriteConcernFailed)), "{e}");
                assert_eq!(sent.log, [trf(Msg::MongoWritesKept, &[("n", &1)])], "{js}");
                assert_eq!(count, left, "{js}");
            } else {
                assert!(e.contains("not replicated"), "{}: {js}: {e}", t.name);
                // The server refused it before it began, but its error does not say so.
                let many = ["updateMany", "deleteMany", "aggregate"];
                let many = many.iter().any(|op| call.starts_with(op));
                let said = many.then(|| tr(Msg::MongoMayBePartial).to_owned());
                assert_eq!(sent.log, Vec::from_iter(said), "{}: {js}", t.name);
                assert_eq!(count, 1, "{}: {js}", t.name);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn bulk_write_counts_every_item() {
    for t in targets() {
        let scratch = Scratch::new(&t, "bulk_write");
        let name = scratch.name();
        let mut s = open(&t).await;
        check_answers(
            &mut s,
            &t,
            name,
            &[(
                "$c.bulkWrite([{insertOne: {document: {_id: 1, n: 1}}}, \
                 {insertOne: {document: {_id: 2, n: 1}}}, \
                 {updateMany: {filter: {n: 1}, update: {$inc: {n: 1}}}}, \
                 {updateOne: {filter: {_id: 3}, update: {$set: {n: 3}}, upsert: true}}, \
                 {replaceOne: {filter: {_id: 1}, replacement: {n: 9}}}, \
                 {deleteOne: {filter: {_id: 2}}}, {deleteMany: {filter: {n: 100}}}])",
                r#"{"acknowledged":true,"insertedCount":2,"insertedIds":{"0":1,"1":2},"matchedCount":3,"modifiedCount":3,"deletedCount":1,"upsertedCount":1,"upsertedIds":{"3":3}}"#,
            )],
        )
        .await;
        assert_eq!(
            docs(&t, name).await,
            [doc! {"_id": 1, "n": 9}, doc! {"_id": 3, "n": 3}],
            "{}",
            t.name
        );
        // One that fails halfway: what it says it did is what is there.
        let items = "[{insertOne: {document: {_id: 11}}}, {insertOne: {document: {_id: 1}}}, \
                     {insertOne: {document: {_id: 12}}}, {deleteOne: {filter: {_id: 3}}}]";
        for (ordered, done, left) in [(true, 1, vec![1, 3, 11]), (false, 3, vec![1, 11, 12])] {
            let js = format!("db.{name}.bulkWrite({items}, {{ordered: {ordered}}})");
            let e = message(run(&mut s, &js).await.unwrap_err());
            let end = trf(
                Msg::MongoBulkFailed,
                &[("error", &""), ("done", &done), ("total", &4)],
            );
            assert!(e.contains("E11000") && e.ends_with(&end), "{}: {e}", t.name);
            let left: Vec<Bson> = left.into_iter().map(Into::into).collect();
            assert_eq!(ids(&t, name).await, left, "{} ordered={ordered}", t.name);
            run(&mut s, &format!("db.{name}.deleteOne({{_id: 11}})"))
                .await
                .unwrap();
        }
    }
}

/// The options of a `bulkWrite` go to each of its operations, and the ones of an item to its
/// own. The collection asks for an `n`, so what is without one needs `bypassDocumentValidation`;
/// and `$$v` is an error without `let`.
#[tokio::test(flavor = "multi_thread")]
async fn bulk_write_hands_its_options_on() {
    for t in targets() {
        let scratch = Scratch::new(&t, "bulk_options");
        let name = scratch.name();
        create_validated(&t, name).await;
        let before = vec![
            doc! {"_id": 1, "n": 1, "s": "a", "l": [1, 5]},
            doc! {"_id": 2, "n": 2, "s": "A", "l": [1, 5]},
            doc! {"_id": 3, "n": 3, "s": "b"},
            doc! {"_id": 4, "n": 4, "s": "c"},
            doc! {"_id": 5, "n": 5, "s": "d"},
            doc! {"_id": 6, "n": 6},
            doc! {"_id": 7, "n": 7},
            doc! {"_id": 8, "n": 8},
            doc! {"_id": 9, "n": 9},
        ];
        seed(&t, DB, name, before.clone()).await;
        // `$$v` is 6; the items look for it, and for the numbers after it.
        let nth = |i: i32| format!("{{$expr: {{$eq: ['$n', {{$add: ['$$v', {i}]}}]}}}}");
        let same = "collation: {locale: 'en', strength: 2}";
        let items = [
            // Alone, and two in a row, which go together.
            "{insertOne: {document: {_id: 10}}}".to_owned(),
            format!(
                "{{updateOne: {{filter: {}, update: [{{$unset: 'n'}}]}}}}",
                nth(0)
            ),
            "{insertOne: {document: {_id: 11}}}".to_owned(),
            "{insertOne: {document: {_id: 12}}}".to_owned(),
            format!(
                "{{updateMany: {{filter: {}, update: [{{$set: {{m: '$$v'}}}}, {{$unset: 'n'}}]}}}}",
                nth(1)
            ),
            format!(
                "{{replaceOne: {{filter: {}, replacement: {{r: 1}}}}}}",
                nth(2)
            ),
            format!("{{deleteOne: {{filter: {}}}}}", nth(3)),
            // Their own options.
            format!(
                "{{updateMany: {{filter: {{s: 'a'}}, update: {{$set: {{'l.$[big]': 0}}}}, \
                 arrayFilters: [{{big: {{$gt: 3}}}}], {same}}}}}"
            ),
            format!("{{replaceOne: {{filter: {{s: 'B'}}, replacement: {{n: 33}}, {same}}}}}"),
            format!("{{deleteOne: {{filter: {{s: 'C'}}, {same}}}}}"),
            format!("{{deleteMany: {{filter: {{s: 'D'}}, {same}}}}}"),
            "{updateOne: {filter: {_id: 20}, update: {$set: {n: 20}}, upsert: true}}".to_owned(),
            "{replaceOne: {filter: {_id: 21}, replacement: {n: 21}, upsert: true}}".to_owned(),
        ];
        let items = items.join(", ");
        let js = |options: &str| format!("db.{name}.bulkWrite([{items}], {{{options}}})");
        let mut s = open(&t).await;
        // One without the other fails at the first item that needs it.
        let e = run(&mut s, &js("let: {v: 6}")).await.unwrap_err();
        assert!(message(e).contains("validation"), "{}", t.name);
        assert_eq!(docs(&t, name).await, before, "{}", t.name);
        run(&mut s, &js("let: {v: 6}, bypassDocumentValidation: true"))
            .await
            .unwrap_or_else(|e| panic!("{}: {e:?}", t.name));
        let after = [
            doc! {"_id": 1, "n": 1, "s": "a", "l": [1, 0]},
            doc! {"_id": 2, "n": 2, "s": "A", "l": [1, 0]},
            doc! {"_id": 3, "n": 33},
            doc! {"_id": 6},
            doc! {"_id": 7, "m": 6},
            doc! {"_id": 8, "r": 1},
            doc! {"_id": 10},
            doc! {"_id": 11},
            doc! {"_id": 12},
            doc! {"_id": 20, "n": 20},
            doc! {"_id": 21, "n": 21},
        ];
        assert_eq!(docs(&t, name).await, after, "{}", t.name);
    }
}

/// The options that change neither an answer nor a document, and every key inside `collation`
/// and `writeConcern`, in the command as the server's profiler has it.
#[tokio::test(flavor = "multi_thread")]
async fn options_nobody_sees_are_in_the_command() {
    for t in targets() {
        // The profiler is of a whole database.
        let scratch = Scratch::database(&t, "profiled");
        seed(
            &t,
            scratch.db(),
            "c",
            vec![doc! {"_id": 1}, doc! {"_id": 2}],
        )
        .await;
        let db = client(&t).database(scratch.db());
        db.run_command(doc! {"profile": 2}).await.unwrap();
        let collation = doc! {
            "locale": "en", "strength": 2, "caseLevel": true, "caseFirst": "lower",
            "numericOrdering": true, "alternate": "shifted", "maxVariable": "space",
            "normalization": true, "backwards": true,
        };
        let sent = Bson::from(collation.clone()).into_relaxed_extjson();
        let mut s = open_with(&config(&t), Some(scratch.db()), &ctx(), false).await;
        for (js, command, want) in [
            (
                format!(
                    "db.c.aggregate([{{$merge: 'out'}}], {{allowDiskUse: true, maxTimeMS: 60000, \
                     collation: {sent}, writeConcern: {{w: 1, j: true, wtimeout: 5000}}}})"
                ),
                "aggregate",
                doc! {"allowDiskUse": true, "maxTimeMS": 60000, "collation": collation.clone(),
                "writeConcern": {"w": 1, "j": true, "wtimeout": 5000}},
            ),
            (
                format!(
                    "db.c.findOneAndDelete({{_id: 1}}, {{collation: {sent}, \
                     writeConcern: {{w: 'majority', j: false, wtimeoutMS: 6000}}}})"
                ),
                "findAndModify",
                doc! {"collation": collation.clone(),
                "writeConcern": {"w": "majority", "j": false, "wtimeout": 6000}},
            ),
        ] {
            run(&mut s, &js)
                .await
                .unwrap_or_else(|e| panic!("{}: {js}: {e:?}", t.name));
            let filter = doc! {format!("command.{command}"): "c"};
            let profile = db.collection::<Document>("system.profile");
            let entry = profile.find_one(filter).await.unwrap().unwrap();
            let got = entry.get_document("command").unwrap();
            for (option, want) in &want {
                let got = got.get(option).map(|v| v.clone().into_relaxed_extjson());
                let want = want.clone().into_relaxed_extjson();
                assert_eq!(got, Some(want), "{}: {command}: {option}", t.name);
            }
        }
        db.run_command(doc! {"profile": 0}).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_insert_many_says_how_many_went_in() {
    for t in targets() {
        let scratch = Scratch::new(&t, "failed_insert_many");
        let name = scratch.name();
        let mut s = open(&t).await;
        for (ordered, inserted) in [(true, 2), (false, 4)] {
            run(&mut s, &format!("db.{name}.deleteMany({{}})"))
                .await
                .unwrap();
            let js = format!(
                "db.{name}.insertMany([{{_id: 1}}, {{_id: 2}}, {{_id: 1}}, {{_id: 3}}, \
                 {{_id: 2}}, {{_id: 4}}], {{ordered: {ordered}}})"
            );
            let (out, ended) = run_answering(&mut s, &js, false).await;
            let e = message(ended.unwrap_err());
            let end = trf(
                Msg::MongoInsertManyFailed,
                &[("error", &""), ("n", &inserted)],
            );
            let what = format!("{} ordered={ordered}", t.name);
            assert!(e.contains("E11000") && e.ends_with(&end), "{what}: {e}");
            assert_eq!(ids(&t, name).await.len(), inserted, "{what}");
            assert_eq!(out.log, [trf(Msg::MongoWritesKept, &[("n", &1)])], "{what}");
        }
    }
}

/// A duplicate key on the fifth document of an `updateMany`: the four before it changed, and
/// its error does not say how many. In a transaction nothing stays, and nothing is said.
#[tokio::test(flavor = "multi_thread")]
async fn an_update_many_that_fails_halfway_says_that_some_may_have_changed() {
    let partial = tr(Msg::MongoMayBePartial);
    for t in targets() {
        let scratch = Scratch::new(&t, "half_update");
        let name = scratch.name();
        let five = (1..=5).map(|n| doc! {"_id": n, "k": n}).collect();
        seed(&t, DB, name, five).await;
        let mut s = open(&t).await;
        let index = format!("db.{name}.createIndex({{k: 1}}, {{unique: true}})");
        run(&mut s, &index).await.unwrap();
        // 11, 12, 13, 14 and 14 again.
        let set = "[{$set: {k: {$min: [{$add: ['$_id', 10]}, 14]}}}]";
        let update = format!("db.{name}.updateMany({{}}, {set})");
        let item = format!("{{updateMany: {{filter: {{k: {{$lt: 10}}}}, update: {set}}}}}");
        let count = trf(Msg::MongoWritesKept, &[("n", &1)]);
        let changed = || async {
            let have = docs(&t, name).await;
            have.iter()
                .filter(|d| !matches!(d.get("k"), Some(Bson::Int32(1..=5))))
                .count()
        };
        if t.name == MONGO_RS {
            s.set_tx_mode(TxMode::Manual).await.unwrap();
            let (out, ended) = run_answering(&mut s, &update, false).await;
            assert!(message(ended.unwrap_err()).contains("E11000"), "{}", t.name);
            assert!(out.log.is_empty(), "{}: {:?}", t.name, out.log);
            s.rollback().await.unwrap();
            s.set_tx_mode(TxMode::Auto).await.unwrap();
            assert_eq!(changed().await, 0, "{}", t.name);
        }
        let put_back = format!("db.{name}.updateMany({{}}, [{{$set: {{k: '$_id'}}}}])");
        for (js, want) in [
            (update.clone(), vec![partial]),
            (
                format!("db.{name}.deleteOne({{_id: 0}}); {update}"),
                vec![&count, partial],
            ),
            (format!("db.{name}.bulkWrite([{item}])"), vec![partial]),
        ] {
            let (out, ended) = run_answering(&mut s, &js, false).await;
            let e = message(ended.unwrap_err());
            assert!(e.contains("E11000"), "{}: {js}: {e}", t.name);
            assert_eq!(out.log, want, "{}: {js}", t.name);
            assert_eq!(changed().await, 4, "{}: {js}", t.name);
            run(&mut s, &put_back).await.unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn indexes_and_collections() {
    for t in targets() {
        // A database of its own, which the script drops.
        let scratch = Scratch::database(&t, "ddl");
        let client = client(&t);
        let db = client.database(scratch.db());
        let mut s = open_with(&config(&t), Some(scratch.db()), &ctx(), false).await;
        check_answers(
            &mut s,
            &t,
            "c",
            &[
                ("$c.drop()", "false"),
                ("$c.insertOne({_id: 1, a: 1}).insertedId", "1"),
                (
                    "$c.createIndex({a: 1, b: -1}, {unique: true})",
                    r#""a_1_b_-1""#,
                ),
                (
                    "$c.createIndex({a: 1}, {name: 'by_a', sparse: true})",
                    r#""by_a""#,
                ),
                (
                    "$c.createIndexes([{x: 1}, {y: 'text'}])",
                    r#"["x_1","y_text"]"#,
                ),
                (
                    "$c.getIndexes().map(i => i.name).sort()",
                    r#"["_id_","a_1_b_-1","by_a","x_1","y_text"]"#,
                ),
                ("$c.dropIndex('by_a').ok", "1"),
                ("$c.dropIndex({a: 1, b: -1}).ok", "1"),
                ("$c.dropIndexes(['x_1']).ok", "1"),
                ("$c.getIndexes().length", "2"),
                ("$c.dropIndexes().ok", "1"),
                ("$c.getIndexes().length", "1"),
                (
                    "db.createCollection('capped', {capped: true, size: 4096, max: 2}).ok",
                    "1",
                ),
                (
                    "db.capped.insertMany([{_id: 1}, {_id: 2}, {_id: 3}]).acknowledged",
                    "true",
                ),
                ("db.capped.countDocuments({})", "2"),
                (
                    "db.createView('v', 'c', [{$match: {a: 1}}, {$project: {_id: 0}}]).ok",
                    "1",
                ),
                ("db.v.find().toArray()", r#"[{"a":1}]"#),
                ("db.other.insertOne({_id: 7}).insertedId", "7"),
            ],
        )
        .await;
        for (js, want) in [
            ("db.c.dropIndex('nope')", "index not found"),
            ("db.c.renameCollection('other')", "target namespace exists"),
            ("db.nope.renameCollection('other', true)", "does not exist"),
            ("db.v.insertOne({})", "is a view"),
            (
                "db.createCollection('c', {capped: true, size: 10})",
                "already exists",
            ),
        ] {
            let e = message(run(&mut s, js).await.unwrap_err());
            assert!(e.contains(want), "{}: {js}: {e}", t.name);
        }
        check_answers(
            &mut s,
            &t,
            "c",
            &[
                ("$c.renameCollection('moved').ok", "1"),
                ("$c.countDocuments({})", "0"),
                ("db.moved.renameCollection('other', true).ok", "1"),
                ("db.other.find().toArray()", r#"[{"_id":1,"a":1}]"#),
                ("db.other.drop()", "true"),
                ("db.other.drop()", "false"),
            ],
        )
        .await;
        let mut left = db.list_collection_names().await.unwrap();
        left.retain(|n| !n.starts_with("system."));
        left.sort();
        assert_eq!(left, ["capped", "v"], "{}", t.name);
        run(&mut s, "db.dropDatabase()").await.unwrap();
        let databases = client.list_database_names().await.unwrap();
        assert!(!databases.iter().any(|d| d == scratch.db()), "{}", t.name);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn out_and_merge_write_whoever_reads_the_cursor() {
    for t in targets() {
        let mut scratch = Scratch::new(&t, "out_and_merge");
        let elsewhere = Scratch::database(&t, "out_and_merge");
        let name = scratch.name().to_owned();
        let out = scratch.also(format!("{name}_out")).to_owned();
        let collated = scratch.also(format!("{name}_collated")).to_owned();
        create_validated(&t, &out).await;
        seed(
            &t,
            DB,
            &name,
            vec![
                doc! {"_id": 1, "n": 1},
                doc! {"_id": 2, "n": 2, "s": "a"},
                doc! {"_id": 3},
            ],
        )
        .await;
        let mut s = open(&t).await;
        // Nobody reads the cursor: the collection is replaced all the same.
        let js =
            format!("db.{name}.aggregate([{{$match: {{n: 1}}}}, {{$out: '{out}'}}]); print('ok')");
        let sent = run(&mut s, &js).await.unwrap();
        assert_eq!(sent.log, ["ok"], "{}", t.name);
        assert_eq!(
            docs(&t, &out).await,
            [doc! {"_id": 1, "n": 1}],
            "{}",
            t.name
        );
        // Read, it is empty; and the options are used.
        let js = format!(
            "db.{name}.aggregate([{{$match: {{$expr: {{$gt: ['$n', '$$v']}}}}}}, \
             {{$merge: {{into: '{out}', whenMatched: 'replace'}}}}], {{let: {{v: 1}}, \
             allowDiskUse: true, batchSize: 5, hint: '_id_', maxTimeMS: 60000}}).toArray().length"
        );
        let sent = run(&mut s, &js).await.unwrap();
        assert_eq!(sent.rows, [[Value::Int(0)]], "{}", t.name);
        assert_eq!(ids(&t, &out).await, [1.into(), 2.into()], "{}", t.name);
        let js = format!(
            "db.{name}.aggregate([{{$match: {{s: 'A'}}}}, {{$merge: '{collated}'}}], \
             {{collation: {{locale: 'en', strength: 2}}}})"
        );
        run(&mut s, &js).await.unwrap();
        assert_eq!(ids(&t, &collated).await, [2.into()], "{}", t.name);
        // The last document has no `n`, which `out` asks for.
        let js = |options: &str| format!("db.{name}.aggregate([{{$merge: '{out}'}}], {options})");
        let e = message(run(&mut s, &js("{}")).await.unwrap_err());
        assert!(e.contains("validation"), "{}: {e}", t.name);
        let merged = run(&mut s, &js("{bypassDocumentValidation: true}")).await;
        assert!(merged.unwrap().rows.is_empty(), "{}", t.name);
        assert_eq!(ids(&t, &out).await.len(), 3, "{}", t.name);
        // Into another database.
        let db = elsewhere.db();
        for stage in [
            format!("{{$out: {{db: '{db}', coll: 'o'}}}}"),
            format!("{{$merge: {{into: {{db: '{db}', coll: 'm'}}}}}}"),
        ] {
            let js = format!("db.{name}.aggregate([{stage}])");
            run(&mut s, &js).await.unwrap();
        }
        let js = format!("const o = db.getSiblingDB('{db}'); print(o.o.count(), o.m.count())");
        assert_eq!(run(&mut s, &js).await.unwrap().log, ["3 3"], "{}", t.name);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn summaries_and_counts_of_what_a_session_wrote() {
    for t in targets() {
        let scratch = Scratch::new(&t, "summaries");
        let name = scratch.name();
        let mut s = open(&t).await;
        let steps: [(&str, StatementKind, Option<u64>); 10] = [
            (
                "$c.insertMany([{_id: 1}, {_id: 2}, {_id: 3}])",
                StatementKind::Insert,
                Some(3),
            ),
            ("$c.find()", StatementKind::Select, None),
            (
                "$c.updateMany({}, {$set: {a: 1}})",
                StatementKind::Update,
                Some(3),
            ),
            // Matched, not changed.
            (
                "$c.updateMany({}, {$set: {a: 1}})",
                StatementKind::Update,
                Some(0),
            ),
            (
                "$c.updateOne({_id: 9}, {$set: {a: 1}}, {upsert: true})",
                StatementKind::Update,
                Some(1),
            ),
            (
                "$c.findOneAndDelete({_id: 9})",
                StatementKind::Delete,
                Some(1),
            ),
            (
                "$c.findOneAndUpdate({_id: 9}, {$set: {a: 1}})",
                StatementKind::Update,
                Some(0),
            ),
            ("$c.createIndex({a: 1})", StatementKind::Ddl, None),
            // The strongest kind, and the documents of all of them.
            (
                "$c.insertOne({_id: 4}); $c.deleteMany({_id: {$gt: 2}}); $c.find()",
                StatementKind::Delete,
                Some(3),
            ),
            ("print('nothing')", StatementKind::Other, None),
        ];
        for (js, kind, affected) in steps {
            let js = js.replace("$c", &format!("db.{name}"));
            let summary = run_answering(&mut s, &js, false).await.1.unwrap();
            assert_eq!(
                (summary.kind, summary.rows_affected),
                (kind, affected),
                "{}: {js}",
                t.name
            );
        }
        let want = WriteCounts {
            kind: Some(StatementKind::Ddl),
            affected: Some(11),
            started: 9,
            done: 9,
            ended: 9,
            outside: 9,
            kept: 9,
            commit_unknown: false,
            may_be_partial: false,
        };
        assert_eq!(s.write_counts(), want, "{}", t.name);
        s.reset_context();
        assert_eq!(s.write_counts(), WriteCounts::default(), "{}", t.name);
    }
}

/// Runs `js` on `s` and cancels it as soon as `ready` completes; how it ended. A cancel must
/// end it long before the 30 s of [`busy_filter`].
async fn cancel_when(
    s: &mut Box<dyn Session>,
    js: &str,
    ready: impl std::future::Future<Output = ()>,
) -> DbError {
    let cancel = s.cancel_handle();
    let canceller = async {
        ready.await;
        let at = Instant::now();
        cancel.cancel().await.unwrap();
        at
    };
    let (ended, at) = tokio::join!(run(s, js), canceller);
    let took = at.elapsed();
    assert!(took < Duration::from_secs(10), "{js}: {took:?}");
    ended.unwrap_err()
}

/// Waits until `check` is true.
async fn wait_for<F: std::future::Future<Output = bool>>(what: &str, check: impl Fn() -> F) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check().await {
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Four documents, the third of which keeps [`busy_filter`] busy.
fn with_a_slow_one() -> Vec<Document> {
    vec![
        doc! {"_id": 1},
        doc! {"_id": 2},
        doc! {"_id": 3, "slow": true},
        doc! {"_id": 4},
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_write_says_what_stayed() {
    for t in targets() {
        let scratch = Scratch::new(&t, "cancel_a_write");
        let name = scratch.name();
        seed(&t, DB, name, with_a_slow_one()).await;
        let watcher = client(&t);
        let changed = || async { docs(&t, name).await[2].contains_key("k") };
        let mut s = open(&t).await;
        // In the middle of an `updateMany`: it had changed the documents before the slow one.
        let js = format!(
            "db.{name}.insertOne({{_id: 0}}); db.{name}.updateMany({}, {{$set: {{k: 1}}}})",
            busy_filter()
        );
        let e = cancel_when(&mut s, &js, wait_for("the first update", changed)).await;
        assert_eq!(
            e.localized(),
            trf(Msg::MongoCancelledInFlight, &[("n", &1)])
        );
        let what = (1, true, StatementKind::Update, Some(1));
        assert!(
            matches!(e, DbError::CancelledAfterWrites { done, in_flight, kind, affected }
                if (done, in_flight, kind, affected) == what),
            "{}: {e:?}",
            t.name
        );
        // The server stopped it, there. (`_id: 0` is the last one in it.)
        let stopped = || async { dbtui_ops(&watcher, name).await == 0 };
        wait_for("the update stopped", stopped).await;
        let have = docs(&t, name).await;
        let have: Vec<bool> = have.iter().map(|d| d.contains_key("k")).collect();
        assert_eq!(have, [false, true, true, false, false], "{}", t.name);
        // In a read after a write: nothing is in flight. The read is of another collection, so
        // that seeing it run means that the delete was answered: seeing the document gone does
        // not, for the answer may still be on its way.
        let read = Scratch::new(&t, "cancel_a_write_read");
        let read = read.name();
        seed(&t, DB, read, with_a_slow_one()).await;
        let js = format!(
            "db.{name}.deleteOne({{_id: 0}}); db.{read}.distinct('_id', {})",
            busy_filter()
        );
        let reading = || async { dbtui_ops(&watcher, read).await > 0 };
        let e = cancel_when(&mut s, &js, wait_for("the read", reading)).await;
        assert_eq!(ids(&t, name).await.len(), 4, "{}", t.name);
        assert!(
            matches!(
                e,
                DbError::CancelledAfterWrites {
                    done: 1,
                    in_flight: false,
                    ..
                }
            ),
            "{}: {e:?}",
            t.name
        );
        ping(&mut s, t.name).await;
        let counts = s.write_counts();
        let counts = (counts.started, counts.done, counts.ended, counts.kept);
        assert_eq!(counts, (3, 2, 2, 2), "{}", t.name);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn production_asks_before_a_destructive_operation() {
    for t in targets() {
        let scratch = Scratch::new(&t, "production_asks");
        let name = scratch.name();
        let mut cfg = config(&t);
        cfg.production = true;
        let mut s = open_with(&cfg, None, &attended(), false).await;
        let js = format!(
            "db.{name}.insertMany([{{_id: 1}}, {{_id: 2}}]); \
             try {{ db.{name}.deleteMany({{}}) }} catch (e) {{}} db.{name}.insertOne({{_id: 3}})"
        );
        // No: it stops there, whatever the script catches. The insert was not asked about.
        let (out, ended) = run_answering(&mut s, &js, false).await;
        let asked = format!("{DB}.{name}.deleteMany({{}})");
        assert_eq!(out.questions, std::slice::from_ref(&asked), "{}", t.name);
        let op = format!("db.{name}.deleteMany");
        assert_eq!(ended.unwrap_err(), DbError::OpDeclined { op }, "{}", t.name);
        assert_eq!(
            out.log,
            [trf(Msg::MongoWritesKept, &[("n", &1)])],
            "{}",
            t.name
        );
        assert_eq!(ids(&t, name).await.len(), 2, "{}", t.name);
        // Yes: it runs, and each of the others is asked about too.
        let js = format!(
            "db.{name}.deleteMany({{}}); db.{name}.insertOne({{_id: 3}}); \
             db.runCommand({{collMod: '{name}', validationLevel: 'off'}}); db.{name}.drop()"
        );
        let (out, ended) = run_answering(&mut s, &js, true).await;
        let summary = ended.unwrap();
        assert_eq!(out.questions.len(), 3, "{}: {:?}", t.name, out.questions);
        assert_eq!(out.questions[0], asked, "{}", t.name);
        assert_eq!(summary.kind, StatementKind::Ddl, "{}", t.name);
        assert_eq!(summary.rows_affected, Some(3), "{}", t.name);
        assert_eq!(out.rows, [[Value::Bool(true)]], "{}", t.name);
        assert!(ids(&t, name).await.is_empty(), "{}", t.name);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_replica_set_has_transactions() {
    for t in targets() {
        for options in ["", "directConnection=true"] {
            let what = format!("{} {options}", t.name);
            let scratch = Scratch::new(&t, "has_transactions");
            let mut s = open_with(&with_options(&t, options), None, &ctx(), false).await;
            let manual = s.set_tx_mode(TxMode::Manual).await;
            if t.name == MONGO_RS {
                manual.unwrap();
            } else {
                assert!(
                    matches!(manual, Err(DbError::Unsupported(_))),
                    "{what}: {manual:?}"
                );
            }
            let js = format!("db.{}.insertOne({{_id: 1}})", scratch.name());
            run(&mut s, &js).await.unwrap();
            s.rollback().await.unwrap();
            let left = usize::from(t.name != MONGO_RS);
            assert_eq!(ids(&t, scratch.name()).await.len(), left, "{what}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_commits_or_rolls_back_whole() {
    let Some(t) = replica_set() else { return };
    let scratch = Scratch::new(&t, "tx_whole");
    let name = scratch.name();
    seed(&t, DB, name, vec![doc! {"_id": 1}]).await;
    let mut s = open_manual(&t).await;
    let js = format!(
        "db.{name}.insertOne({{_id: 2}}); db.{name}.updateMany({{}}, {{$set: {{k: 1}}}}); \
         db.{name}.bulkWrite([{{insertOne: {{document: {{_id: 3}}}}}}, \
         {{deleteOne: {{filter: {{_id: 1}}}}}}]); \
         print(db.{name}.find().toArray().length, db.{name}.countDocuments({{k: 1}}), \
         db.{name}.distinct('_id').length)"
    );
    // It sees what it wrote, and nobody else does until the commit.
    assert_eq!(run(&mut s, &js).await.unwrap().log, ["2 1 2"]);
    assert_eq!(s.tx_state(), TxState::Open);
    assert_eq!(ids(&t, name).await, [1.into()]);
    s.rollback().await.unwrap();
    assert_eq!(s.tx_state(), TxState::Idle);
    assert_eq!(docs(&t, name).await, [doc! {"_id": 1}]);
    assert_eq!(s.write_counts().kept, 0);
    assert_eq!(run(&mut s, &js).await.unwrap().log, ["2 1 2"]);
    s.commit().await.unwrap();
    assert_eq!(s.tx_state(), TxState::Idle);
    assert_eq!(
        docs(&t, name).await,
        [doc! {"_id": 2, "k": 1}, doc! {"_id": 3}]
    );
    let counts = s.write_counts();
    assert_eq!((counts.kept, counts.outside), (4, 0));
    assert!(!counts.commit_unknown);
    assert_no_transaction_left(&t, name).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caught_error_still_undoes_the_transaction() {
    let Some(t) = replica_set() else { return };
    let scratch = Scratch::new(&t, "tx_caught");
    let name = scratch.name();
    seed(&t, DB, name, vec![doc! {"_id": 1}]).await;
    let mut s = open_manual(&t).await;
    let insert = |id: i32| format!("db.{name}.insertOne({{_id: {id}}});");
    let duplicate = "db.$c.insertOne({_id: 1})";
    // The server refuses these two before it takes them for part of the transaction.
    let bad_stage = "db.$c.aggregate([{$nope: 1}]).toArray()";
    let bad_name = "db.getSiblingDB('in valid').c.insertOne({})";
    let bad_bulk = "db.$c.bulkWrite([{insertOne: {document: {_id: 8}}}, \
                    {insertOne: {document: {_id: 1}}}, {insertOne: {document: {_id: 9}}}], \
                    {ordered: false})";
    for (failing, why) in [
        (duplicate, "E11000"),
        (bad_stage, "$nope"),
        (bad_name, "in valid"),
        (bad_bulk, "E11000"),
    ] {
        let failing = format!("try {{ {failing} }} catch (e) {{}} ").replace("$c", name);
        for js in [
            format!("{} {failing}", insert(2)),
            // The error of a later write may be the one that ends the script.
            format!("{} {failing} {}", insert(2), insert(3)),
            failing.clone(),
            format!("{failing} {}", insert(2)),
        ] {
            let goes_on = js.ends_with("} ");
            let (_, ended) = run_answering(&mut s, &js, false).await;
            assert_eq!(ended.is_ok(), goes_on, "{js}: {ended:?}");
            let e = message(s.commit().await.unwrap_err());
            assert!(e.starts_with(start_of(Msg::MongoTxUndone)), "{js}: {e}");
            assert!(e.contains(why), "{js}: {e}");
            assert_eq!(ids(&t, name).await, [1.into()], "{js}");
            assert_eq!(s.tx_state(), TxState::Idle, "{js}");
            assert_eq!(s.write_counts().kept, 0, "{js}");
        }
    }
    // The session starts another transaction.
    run(&mut s, &insert(2)).await.unwrap();
    s.commit().await.unwrap();
    assert_eq!(ids(&t, name).await.len(), 2);
    assert_no_transaction_left(&t, name).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_transaction_does_not_take_commits_it() {
    let Some(t) = replica_set() else { return };
    let mut scratch = Scratch::new(&t, "tx_implicit");
    let name = scratch.name().to_owned();
    let other = scratch.also(format!("{name}_other")).to_owned();
    let moved = scratch.also(format!("{name}_moved")).to_owned();
    let db = client(&t).database(DB);
    // What the operations below change, as the server has it.
    let state = || async {
        let mut found = doc! {"other": Bson::Null, "moved": Bson::Null, "level": Bson::Null};
        let mut all = db.list_collections().await.unwrap();
        while all.advance().await.unwrap() {
            let coll = all.deserialize_current().unwrap();
            if coll.name == other {
                found.insert("other", ids(&t, &other).await);
            } else if coll.name == moved {
                found.insert("moved", ids(&t, &moved).await);
            } else if coll.name == name {
                let level = coll.options.validation_level;
                found.insert("level", level.map(|l| bson::serialize_to_bson(&l).unwrap()));
            }
        }
        let indexes = db.collection::<Document>(&name).list_index_names().await;
        found.insert("indexes", indexes.unwrap());
        found
    };
    for (outside, kept, changes) in [
        ("db.<o>.drop()", 2, doc! {"other": Bson::Null}),
        (
            "db.<c>.createIndex({a: 1})",
            2,
            doc! {"indexes": ["_id_", "a_1"]},
        ),
        (
            "db.<o>.insertOne({_id: 1}); db.<o>.renameCollection('<m>', true)",
            3,
            doc! {"other": Bson::Null, "moved": [1, 50]},
        ),
        ("db.<c>.aggregate([{$out: '<o>'}])", 2, doc! {"other": [1]}),
        (
            "db.<c>.aggregate([{$merge: '<o>'}]).toArray()",
            2,
            doc! {"other": [1, 50]},
        ),
        (
            "db.runCommand({collMod: '<c>', validationLevel: 'off'})",
            2,
            doc! {"level": "off"},
        ),
    ] {
        for name in [&name, &other, &moved] {
            db.collection::<Document>(name).drop().await.unwrap();
        }
        db.create_collection(&name).await.unwrap();
        seed(&t, DB, &other, vec![doc! {"_id": 50}]).await;
        let mut want = state().await;
        let before =
            doc! {"other": [50], "moved": Bson::Null, "level": Bson::Null, "indexes": ["_id_"]};
        assert_eq!(want, before, "{outside}");
        want.extend(changes);
        // `collMod` is an administrative command: only a session somebody attends runs it.
        let mut s = open_with(&config(&t), None, &attended(), false).await;
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        let outside = outside
            .replace("<c>", &name)
            .replace("<o>", &other)
            .replace("<m>", &moved);
        let js =
            format!("db.{name}.insertOne({{_id: 1}}); {outside}; db.{name}.insertOne({{_id: 2}})");
        run(&mut s, &js)
            .await
            .unwrap_or_else(|e| panic!("{js}: {e:?}"));
        s.rollback().await.unwrap();
        assert_eq!(ids(&t, &name).await, [1.into()], "{js}");
        let counts = s.write_counts();
        assert_eq!((counts.outside, counts.kept), (1, kept), "{js}");
        assert_eq!(state().await, want, "{js}");
    }
    assert_no_transaction_left(&t, &name).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cursor_reads_in_its_transaction() {
    let Some(t) = replica_set() else { return };
    let mut scratch = Scratch::new(&t, "tx_cursor");
    let name = scratch.name().to_owned();
    let other = scratch.also(format!("{name}_other")).to_owned();
    seed(&t, DB, &name, (0..1000).map(|i| doc! {"_id": i}).collect()).await;
    let mut s = open_manual(&t).await;
    // Several batches, with writes between them.
    let js = format!(
        "db.{name}.insertOne({{_id: 1000}}); let n = 0; \
         db.{name}.find().batchSize(100).forEach(d => {{ \
         if (n++ % 250 == 0) db.{name}.updateOne({{_id: d._id}}, {{$set: {{k: 1}}}}) }}); \
         print(n, db.{name}.countDocuments({{k: 1}})); db.{name}.find().batchSize(100)"
    );
    let out = run(&mut s, &js).await.unwrap();
    assert_eq!(out.log, ["1001 5"]);
    assert_eq!(out.rows.len(), 1001, "the grid reads in it too");
    assert_eq!(s.tx_state(), TxState::Open);
    s.rollback().await.unwrap();
    // One that a `drop` leaves behind says what to do.
    let js = format!(
        "const c = db.{name}.find().batchSize(100); c.next(); db.{other}.drop(); \
         while (c.hasNext()) c.next()"
    );
    let e = message(run(&mut s, &js).await.unwrap_err());
    assert_eq!(e, tr(Msg::MongoCursorTxEnded));
    s.rollback().await.unwrap();
    // Read whole before it, it is fine.
    let js = format!(
        "const all = db.{name}.find().batchSize(100).toArray(); db.{other}.drop(); all.length"
    );
    assert_eq!(run(&mut s, &js).await.unwrap().rows, [[Value::Int(1000)]]);
    s.commit().await.unwrap();
    assert_no_transaction_left(&t, &name).await;
}

/// The driver takes a transaction for started only once its first operation ends: a rollback
/// before that must reach the server all the same.
#[tokio::test(flavor = "multi_thread")]
async fn cancelling_the_first_operation_leaves_no_transaction() {
    let Some(t) = replica_set() else { return };
    let scratch = Scratch::new(&t, "tx_cancel_first");
    let name = scratch.name();
    seed(&t, DB, name, with_a_slow_one()).await;
    let watcher = client(&t);
    let busy = busy_filter();
    let mut s = open_manual(&t).await;
    // Long ones, which the server is running.
    for js in [
        format!("db.{name}.updateMany({busy}, {{$set: {{k: 1}}}})"),
        format!("db.{name}.find({busy}).toArray()"),
        format!("db.{name}.distinct('_id', {busy})"),
    ] {
        let running = || async { dbtui_ops(&watcher, name).await > 0 };
        let e = cancel_when(&mut s, &js, wait_for(&js, running)).await;
        assert_eq!(e, DbError::Cancelled, "{js}: nothing of it stays");
        s.rollback().await.unwrap();
        assert_eq!(s.tx_state(), TxState::Idle, "{js}");
        assert!(docs(&t, name).await.iter().all(|d| !d.contains_key("k")));
        assert_no_transaction_left(&t, name).await;
    }
    // Short ones, cancelled at any point of their way: before they are sent, while they run
    // or after their answer.
    let short = format!("db.{name}.updateOne({{_id: 1}}, {{$set: {{k: 1}}}})");
    for delay in 0..20 {
        let cancel = s.cancel_handle();
        let canceller = async {
            tokio::time::sleep(Duration::from_micros(250 * delay)).await;
            cancel.cancel().await.unwrap();
        };
        let (ended, ()) = tokio::join!(run(&mut s, &short), canceller);
        assert!(
            matches!(ended, Ok(_) | Err(DbError::Cancelled)),
            "{ended:?}"
        );
        s.rollback().await.unwrap();
        assert!(!docs(&t, name).await[0].contains_key("k"), "{delay}");
    }
    assert_no_transaction_left(&t, name).await;
    // One that ran, and whose answer never came: there is no operation to kill any more, and
    // the transaction it opened holds the document.
    let network = LostAnswer::start(&t, "updateOne lost", true);
    let cfg = with(
        with_options(&t, "directConnection=true"),
        |_, port, _, _| *port = network.port,
    );
    let mut lossy = open_with(&cfg, None, &ctx(), false).await;
    lossy.set_tx_mode(TxMode::Manual).await.unwrap();
    let js = format!("db.{name}.updateOne({{_id: 1}}, {{$set: {{k: 'updateOne lost'}}}})");
    let lost = || async { network.has_lost_one() };
    let e = cancel_when(&mut lossy, &js, wait_for("the lost answer", lost)).await;
    assert_eq!(e, DbError::Cancelled);
    lossy.rollback().await.unwrap();
    assert_eq!(lossy.tx_state(), TxState::Idle);
    assert!(!docs(&t, name).await[0].contains_key("k"));
    assert_no_transaction_left(&t, name).await;
    // The session goes on.
    run(&mut s, &short).await.unwrap();
    s.commit().await.unwrap();
    assert!(docs(&t, name).await[0].contains_key("k"));
}

/// A session in manual mode that reaches `t` through `network`.
async fn open_manual_through(t: &Target, network: &LostAnswer) -> Box<dyn Session> {
    let cfg = with(with_options(t, "directConnection=true"), |_, port, _, _| {
        *port = network.port
    });
    let mut s = open_with(&cfg, None, &ctx(), false).await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    s
}

/// The same with an operation still on its way when the rollback ends, for a slow network: it
/// must not open the transaction then, for nobody would end it.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_operation_that_arrives_after_the_rollback_does_nothing() {
    let Some(t) = replica_set() else { return };
    let mut scratch = Scratch::new(&t, "tx_late");
    let name = scratch.name().to_owned();
    let view = scratch.also(format!("{name}_view")).to_owned();
    let series = scratch.also(format!("{name}_series")).to_owned();
    seed(&t, DB, &name, vec![doc! {"_id": 1}]).await;
    let db = client(&t).database(DB);
    for cmd in [
        doc! {"create": &view, "viewOn": &name, "pipeline": []},
        doc! {"create": &series, "timeseries": {"timeField": "at"}},
    ] {
        db.run_command(cmd).await.unwrap();
    }
    seed(&t, DB, &series, vec![doc! {"at": DateTime::now()}]).await;
    let write = format!("db.{name}.updateOne({{_id: 1}}, {{$set: {{k: 1}}}})");
    let reads = [
        "find({late: {$ne: 'sent late'}}).toArray()",
        "aggregate([{$match: {late: {$ne: 'sent late'}}}]).toArray()",
        "countDocuments({late: {$ne: 'sent late'}})",
        "distinct('_id', {late: {$ne: 'sent late'}})",
    ];
    let mut calls = vec![format!(
        "db.{name}.updateOne({{_id: 1}}, {{$set: {{late: 'sent late'}}}})"
    )];
    for coll in [&name, &view, &series] {
        calls.extend(reads.map(|read| format!("db.{coll}.{read}")));
    }
    for js in calls {
        let network = LostAnswer::late(&t, "sent late");
        let mut s = open_manual_through(&t, &network).await;
        let sent = || async { network.has_seen_one() };
        let e = cancel_when(&mut s, &js, wait_for("the operation", sent)).await;
        assert_eq!(e, DbError::Cancelled, "{js}");
        s.rollback().await.unwrap();
        network.let_go();
        let answered = || async { network.has_lost_one() };
        wait_for("the late answer", answered).await;
        assert_no_transaction_left(&t, &name).await;
        assert!(!docs(&t, &name).await[0].contains_key("late"), "{js}");
        // The session goes on, with the same document.
        run(&mut s, &write).await.unwrap();
        s.commit().await.unwrap();
    }
}

/// After one that succeeded, an operation cannot open the transaction again: the server refuses
/// it by itself when it arrives late, and the rollback sends nothing for that.
#[tokio::test(flavor = "multi_thread")]
async fn a_later_operation_that_arrives_after_the_rollback_does_nothing() {
    let Some(t) = replica_set() else { return };
    let scratch = Scratch::new(&t, "tx_late_second");
    let name = scratch.name();
    seed(&t, DB, name, vec![doc! {"_id": 1}]).await;
    let network = LostAnswer::late_before(&t, "sent late", "dbtui: no index");
    let mut s = open_manual_through(&t, &network).await;
    let js = format!(
        "db.{name}.insertOne({{_id: 2}}); \
         db.{name}.updateOne({{_id: 1}}, {{$set: {{late: 'sent late'}}}})"
    );
    let sent = || async { network.has_seen_one() };
    let e = cancel_when(&mut s, &js, wait_for("the operation", sent)).await;
    assert_eq!(e, DbError::Cancelled);
    s.rollback().await.unwrap();
    assert!(!network.has_seen_other());
    network.let_go();
    let answered = || async { network.has_lost_one() };
    wait_for("the late answer", answered).await;
    assert_eq!(docs(&t, name).await, [doc! {"_id": 1}]);
    assert_no_transaction_left(&t, name).await;
}

/// What the rollback sends to have a late operation refused reads nothing, whatever the
/// transaction began with: on this view, any read that runs goes through the whole pipeline. One
/// that did would be given up after a second at the earliest (and the rollback would still
/// end), so a rollback that takes less proves that it does not run. The slowest of a loaded
/// machine may take that long too: one quick rollback among a few is enough.
#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_does_not_wait_for_a_slow_view() {
    let Some(t) = replica_set() else { return };
    let mut scratch = Scratch::new(&t, "tx_view");
    let name = scratch.name().to_owned();
    let view = scratch.also(format!("{name}_view")).to_owned();
    seed(&t, DB, &name, vec![doc! {"_id": 1}]).await;
    // A hundred million documents, of which the end leaves none: not even a read without a
    // filter finds one before that.
    let count = || doc! {"$range": [0, 10_000]};
    let cmd = doc! {"create": &view, "viewOn": &name, "pipeline": [
        {"$set": {"i": count()}}, {"$unwind": "$i"},
        {"$set": {"j": count()}}, {"$unwind": "$j"},
        {"$project": {"_id": {"$add": ["$i", "$j"]}}}, {"$match": {"_id": -1}},
    ]};
    let client = client(&t);
    client.database(DB).run_command(cmd).await.unwrap();
    let mut s = open_manual(&t).await;
    let js = format!("db.{view}.find().toArray()");
    // The server says it runs on the collection of the view.
    let running =
        || async { dbtui_ops(&client, &view).await + dbtui_ops(&client, &name).await > 0 };
    let mut took = Vec::new();
    for _ in 0..5 {
        let e = cancel_when(&mut s, &js, wait_for("the read", running)).await;
        assert_eq!(e, DbError::Cancelled);
        let at = Instant::now();
        s.rollback().await.unwrap();
        took.push(at.elapsed());
        if took.last() < Some(&Duration::from_secs(1)) {
            break;
        }
    }
    assert!(took.last() < Some(&Duration::from_secs(1)), "{took:?}");
    assert_no_transaction_left(&t, &name).await;
}

/// An operation that arrives in the middle of the rollback, and is a long one, is ended too:
/// the rollback does not wait for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_does_not_wait_for_a_late_operation() {
    let Some(t) = replica_set() else { return };
    let scratch = Scratch::new(&t, "tx_late_long");
    let name = scratch.name();
    seed(&t, DB, name, with_a_slow_one()).await;
    let watcher = client(&t);
    // The other word is in the last operation a rollback sends.
    let network = LostAnswer::late_before(&t, "sent late", "dbtui: no index");
    let mut s = open_manual_through(&t, &network).await;
    let js = format!(
        "db.{name}.updateMany({}, {{$set: {{late: 'sent late'}}}})",
        busy_filter()
    );
    let sent = || async { network.has_seen_one() };
    let e = cancel_when(&mut s, &js, wait_for("the operation", sent)).await;
    assert_eq!(e, DbError::Cancelled);
    let arrives = async {
        let killed = || async { network.has_seen_other() };
        wait_for("the end of the rollback", killed).await;
        network.let_go();
        let running = || async { dbtui_ops(&watcher, name).await > 0 };
        wait_for("the late operation", running).await;
        network.let_other_go();
    };
    let at = Instant::now();
    let (ended, ()) = tokio::join!(s.rollback(), arrives);
    ended.unwrap();
    let took = at.elapsed();
    assert!(took < Duration::from_secs(15), "{took:?}");
    assert_eq!(s.tx_state(), TxState::Idle);
    assert_no_transaction_left(&t, name).await;
    assert!(docs(&t, name).await.iter().all(|d| !d.contains_key("late")));
}

/// The server refuses writes to them in a transaction: they run outside, and what came before
/// is committed.
#[tokio::test(flavor = "multi_thread")]
async fn capped_and_time_series_collections_are_written_outside() {
    let Some(t) = replica_set() else { return };
    let mut scratch = Scratch::new(&t, "tx_special");
    let name = scratch.name().to_owned();
    let special = scratch.also(format!("{name}_special")).to_owned();
    for (options, doc) in [
        ("{capped: true, size: 4096}", "{_id: 1}"),
        (
            "{timeseries: {timeField: 'at'}}",
            "{_id: 1, at: new Date()}",
        ),
    ] {
        let mut s = open_manual(&t).await;
        run(
            &mut s,
            &format!("db.createCollection('{special}', {options})"),
        )
        .await
        .unwrap();
        let js = format!(
            "db.{name}.insertOne({{_id: 1}}); db.{special}.insertOne({doc}); \
             db.{name}.insertOne({{_id: 2}}); print(db.{special}.find().toArray().length)"
        );
        assert_eq!(run(&mut s, &js).await.unwrap().log, ["1"], "{options}");
        s.rollback().await.unwrap();
        assert_eq!(ids(&t, &name).await, [1.into()], "{options}");
        assert_eq!(ids(&t, &special).await.len(), 1, "{options}");
        let js = format!("db.{name}.deleteMany({{}}); db.{special}.drop()");
        run(&mut s, &js).await.unwrap();
        s.commit().await.unwrap();
    }
}

/// A transaction reads from the primary, whatever the URI prefers.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_preference_does_not_stop_a_transaction() {
    let Some(t) = replica_set() else { return };
    let scratch = Scratch::new(&t, "tx_read_preference");
    let name = scratch.name();
    for options in [
        "readPreference=secondaryPreferred",
        "readPreference=nearest&directConnection=true",
    ] {
        let mut s = open_with(&with_options(&t, options), None, &ctx(), false).await;
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        let js = format!(
            "db.{name}.find().toArray(); db.{name}.insertOne({{}}); db.{name}.countDocuments()"
        );
        run(&mut s, &js)
            .await
            .unwrap_or_else(|e| panic!("{options}: {e:?}"));
        s.commit().await.unwrap();
    }
    assert_eq!(ids(&t, name).await.len(), 2);
}
