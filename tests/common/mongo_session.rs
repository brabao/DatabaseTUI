//! MongoDB sessions on the servers of `compose.yaml`, for the tests that use one directly
//! (`tests/net_mongo*.rs`): how to open it, run a statement and answer its questions
//! ([`run_deciding`]), cancel it at a given moment ([`cancel_when`]), and read the events of a
//! session's worker.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use bson::{doc, Document};
use mongodb::Client;
use tokio::sync::mpsc as tmpsc;

use databasetui::config::connections::{ConnectionConfig, ConnectionParams, TlsMode};
use databasetui::db::types::*;
use databasetui::db::worker::{SessionEvent, SessionId};
use databasetui::db::{open_session, ConnectContext, DbError, Session};
use databasetui::i18n::{tr, Msg};

use super::mongo::{targets, DB};
use super::net::{config, ctx, Target, MONGO_RS};

/// How long a test waits for a connection, and for an event of a worker.
pub const CONNECT: Duration = Duration::from_secs(10);

/// `mongo80-rs` when it runs (the server with transactions).
pub fn replica_set() -> Option<Target> {
    targets().into_iter().find(|t| t.name == MONGO_RS)
}

pub async fn open_with(
    cfg: &ConnectionConfig,
    database: Option<&str>,
    ctx: &ConnectContext,
    read_only: bool,
) -> Box<dyn Session> {
    open_session(cfg, database, ctx, CONNECT, read_only)
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", cfg.name))
}

pub async fn open(t: &Target) -> Box<dyn Session> {
    open_with(&config(t), None, &ctx(), false).await
}

/// The context of a session somebody attends, as the TUI's tabs.
pub fn attended() -> ConnectContext {
    ConnectContext {
        attended: true,
        ..ctx()
    }
}

/// [`config`] with these options in the URI's query string.
pub fn with_options(t: &Target, options: &str) -> ConnectionConfig {
    let mut cfg = config(t);
    if let ConnectionParams::Network {
        mongo: Some(mongo), ..
    } = &mut cfg.params
    {
        mongo.options = options.to_owned();
    }
    cfg
}

/// `cfg` with `f` applied to its network fields.
pub fn with(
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

/// What one statement sent: its printed lines, columns (the late ones appended), rows and
/// questions (their details).
#[derive(Debug, Default)]
pub struct Output {
    /// What it printed.
    pub log: Vec<String>,
    /// The names of the columns.
    pub columns: Vec<String>,
    /// The rows.
    pub rows: Vec<Vec<Value>>,
    /// The detail of each question.
    pub questions: Vec<String>,
}

/// Runs `js`, collecting the sink while `execute` runs, and answers a no to every question.
pub async fn run(s: &mut Box<dyn Session>, js: &str) -> Result<Output, DbError> {
    let (out, ended) = run_answering(s, js, false).await;
    ended.map(|_| out)
}

/// Runs `js`, collecting the sink while `execute` runs, and answers `allow` to every
/// question.
pub async fn run_answering(
    s: &mut Box<dyn Session>,
    js: &str,
    allow: bool,
) -> (Output, Result<ExecSummary, DbError>) {
    run_deciding(s, js, async |_| allow).await
}

/// Runs `js`, collecting the sink while `execute` runs, and answers each question with what
/// `decide` says, which may do something else first.
pub async fn run_deciding(
    s: &mut Box<dyn Session>,
    js: &str,
    mut decide: impl AsyncFnMut(&OpQuestion) -> bool,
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
                SinkMsg::Wrote(_) | SinkMsg::Database(_) => {}
                SinkMsg::Confirm(q) => {
                    q.answer(decide(&q).await);
                    out.questions.push(q.detail);
                }
            }
        }
        out
    };
    let (ended, out) = tokio::join!(s.execute(js, tx), collect);
    (out, ended)
}

/// The message of a query error, without the `Error: ` of a script that threw it.
pub fn message(e: DbError) -> String {
    match e {
        DbError::Query { message, .. } => match message.strip_prefix("Error: ") {
            Some(m) => m.to_owned(),
            None => message,
        },
        other => panic!("not a query error: {other:?}"),
    }
}

/// `msg` up to its first placeholder: how every text made from it starts.
pub fn start_of(msg: Msg) -> &'static str {
    tr(msg).split('{').next().unwrap()
}

/// Waits until `check` is true.
pub async fn wait_for<F: std::future::Future<Output = bool>>(what: &str, check: impl Fn() -> F) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check().await {
        assert!(Instant::now() < deadline, "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Runs `js` on `s` and cancels it as soon as `ready` completes; how it ended. A cancel must
/// end it long before the 30 s of [`busy_filter`].
pub async fn cancel_when(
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

/// Four documents, the third of which keeps [`busy_filter`] busy.
pub fn with_a_slow_one() -> Vec<Document> {
    vec![
        doc! {"_id": 1},
        doc! {"_id": 2},
        doc! {"_id": 3, "slow": true},
        doc! {"_id": 4},
    ]
}

/// The operations running on `t` against collection `name` whose comment starts with
/// `dbtui:`, as the test's own client sees them.
pub async fn dbtui_ops(client: &Client, name: &str) -> usize {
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

pub type Events = Receiver<(SessionId, SessionEvent)>;

/// Receives events until `pred` matches one (inclusive); panics on timeout.
pub fn collect_until(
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
pub fn collect_rows(rx: &Events, target: usize) -> Vec<SessionEvent> {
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
pub fn rows_of(evs: &[SessionEvent]) -> Vec<Vec<Value>> {
    evs.iter()
        .filter_map(|e| match e {
            SessionEvent::Rows { rows, .. } => Some(rows.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}
