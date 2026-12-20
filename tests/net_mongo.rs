//! The MongoDB driver against the servers of `compose.yaml`: `mongo60` (no
//! authentication) and `mongo80` (SCRAM, optional TLS with the test CA of
//! `tests/fixtures/tls`), directly and through `ssh-bastion`. Each test works
//! on collections of its own (`t_<test>_<pid>` in database `dbtui`), seeded
//! and checked with the official driver and dropped at the end, even when the
//! test fails.
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80 ssh-bastion`).

mod common;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use bson::{doc, DateTime, Document};
use databasetui::config::connections::{
    ConnectionConfig, ConnectionParams, PasswordMode, SshParams, TlsMode,
};
use databasetui::db::types::*;
use databasetui::db::worker::*;
use databasetui::db::{open_session, ConnectContext, DbError, Session};
use databasetui::ssh::tunnel::socks::SocksFront;
use databasetui::ssh::tunnel::LeaseRequest;
use mongodb::options::{ClientOptions, Credential, IndexOptions, ServerAddress};
use mongodb::{Client, IndexModel};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc as tmpsc;

use common::bastion::BastionHome;
use common::net::{config, ctx, ctx_with, enabled, running, service_running, Target};
use common::net::{MONGO, PASSWORD};

const CONNECT: Duration = Duration::from_secs(10);

/// The test CA that signed the certificate of `mongo80`.
const TEST_CA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tls/ca.pem");

/// The database every test works in.
const DB: &str = "dbtui";

/// The port MongoDB listens on inside the compose network.
const INNER_PORT: u16 = 27017;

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
    targets().into_iter().find(|t| t.name == "mongo80")
}

/// The version prefix a target runs, from its service name (`mongo80` -> `8.0`).
fn version_prefix(t: &Target) -> String {
    let digits = t.name.trim_start_matches("mongo");
    format!("{}.{}", &digits[..1], &digits[1..])
}

/// Driver options for the test's own client on `t`: straight to the published port,
/// as `dbtui` (in `admin`) when the server has authentication.
fn client_options(t: &Target) -> ClientOptions {
    let mut opts = ClientOptions::builder()
        .hosts(vec![ServerAddress::Tcp {
            host: "127.0.0.1".into(),
            port: Some(t.port),
        }])
        .direct_connection(true)
        .build();
    if let ConnectionParams::Network { user, .. } = &config(t).params {
        if !user.is_empty() {
            opts.credential = Some(
                Credential::builder()
                    .username(user.clone())
                    .password(PASSWORD.to_owned())
                    .source("admin".to_owned())
                    .build(),
            );
        }
    }
    opts
}

/// The test's own client on `t`, to seed and check data.
fn client(t: &Target) -> Client {
    Client::with_options(client_options(t)).unwrap()
}

/// Collections of one test on one target, dropped when this goes out of scope (also when
/// the test panics).
struct Scratch {
    opts: ClientOptions,
    names: Vec<String>,
    /// The database the collections live in (`DB` unless made by `Scratch::database`).
    db: String,
    /// Drop the whole database instead of the collections.
    whole: bool,
}

impl Scratch {
    /// The collection `t_<test>_<pid>` on `t` (and any other name pushed later).
    fn new(t: &Target, test: &str) -> Scratch {
        Scratch {
            opts: client_options(t),
            names: vec![format!("t_{test}_{}", std::process::id())],
            db: DB.to_owned(),
            whole: false,
        }
    }

    /// A database of its own, `dbtui_<test>_<pid>`, dropped whole at the end.
    fn database(t: &Target, test: &str) -> Scratch {
        Scratch {
            opts: client_options(t),
            names: Vec::new(),
            db: format!("dbtui_{test}_{}", std::process::id()),
            whole: true,
        }
    }

    /// The database the test works in.
    fn db(&self) -> &str {
        &self.db
    }

    /// The main collection's name.
    fn name(&self) -> &str {
        &self.names[0]
    }

    /// Also drop `name` at the end.
    fn also(&mut self, name: String) -> &str {
        self.names.push(name);
        self.names.last().unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A runtime of its own: the test's may be gone (or be unwinding).
        let (opts, names) = (self.opts.clone(), std::mem::take(&mut self.names));
        let (db_name, whole) = (self.db.clone(), self.whole);
        let dropped = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let db = Client::with_options(opts).unwrap().database(&db_name);
                if whole {
                    db.drop().await.unwrap();
                    return;
                }
                for name in names {
                    db.collection::<Document>(&name).drop().await.unwrap();
                }
            });
        })
        .join();
        if dropped.is_err() && !std::thread::panicking() {
            panic!("could not drop the test collections");
        }
    }
}

/// Inserts `docs` into collection `name` of `t`.
async fn seed(t: &Target, name: &str, docs: Vec<Document>) {
    client(t)
        .database(DB)
        .collection::<Document>(name)
        .insert_many(docs)
        .await
        .unwrap_or_else(|e| panic!("{}: seeding {name}: {e}", t.name));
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

/// What one statement sent: its printed lines, columns (the late ones appended) and rows.
#[derive(Debug, Default)]
struct Output {
    log: Vec<String>,
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

/// Runs `js`, collecting the sink while `execute` runs.
async fn run(s: &mut Box<dyn Session>, js: &str) -> Result<Output, DbError> {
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
            }
        }
        out
    };
    let (res, out) = tokio::join!(s.execute(js, tx), collect);
    res.map(|_| out)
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
        seed(&t, scratch.name(), docs).await;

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
        *port = INNER_PORT;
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
            // No TLS on `mongo60`.
            "mongo60" => tunneled(&t),
            // TLS end to end: the certificate is checked against the name `mongo80`, which
            // only the bastion resolves, not against the local end of the tunnel.
            _ => with(tunneled(&t), |_, _, tls, tls_ca| {
                *tls = TlsMode::VerifyFull;
                *tls_ca = Some(PathBuf::from(TEST_CA));
            }),
        };
        let mut s = open_with(&cfg, None, &home.ctx(), false).await;
        ping(&mut s, t.name).await;
        drop(s);
        if t.name == "mongo80" {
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
    let front = SocksFront::start(lease, t.name, INNER_PORT).await.unwrap();
    // A wrong password: status 0x01, and the front hangs up.
    let (_, status) = socks_login(&front, front.username(), "not-the-password").await;
    assert_eq!(status, 0x01);
    // The right credentials, another destination: "connection not allowed" (0x02).
    let (mut s, status) = socks_login(&front, front.username(), front.password()).await;
    assert_eq!(status, 0x00);
    assert_eq!(socks_connect(&mut s, "mongo80", INNER_PORT).await, 0x02);
    // The connection's own destination goes through.
    let (mut s, status) = socks_login(&front, front.username(), front.password()).await;
    assert_eq!(status, 0x00);
    assert_eq!(socks_connect(&mut s, t.name, INNER_PORT).await, 0x00);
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
        seed(&t, &name, vec![doc! {"_id": 1}]).await;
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
        seed(&t, &name, (0..3).map(|i| doc! {"_id": i}).collect()).await;
        let refused = [
            format!("db.{name}.insertOne({{x: 1}})"),
            format!("db.{name}.deleteMany({{}})"),
            format!("db.{name}.drop()"),
            format!("db.{name}.aggregate([{{$out: \"{out}\"}}])"),
            "db.runCommand({dropDatabase: 1})".to_owned(),
        ];
        // The TUI's session, then a read-only one (CLI, MCP, AI).
        for read_only in [false, true] {
            let mut s = open_with(&config(&t), None, &ctx(), read_only).await;
            for js in &refused {
                match run(&mut s, js).await {
                    Err(DbError::OpRefused { read_only: ro, .. }) => {
                        assert_eq!(ro, read_only, "{}: {js}", t.name)
                    }
                    other => panic!("{} (read_only {read_only}): {js}: {other:?}", t.name),
                }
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
        seed(&t, scratch.name(), vec![doc! {"_id": 1}]).await;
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
