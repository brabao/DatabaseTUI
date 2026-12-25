//! Integration tests for the session worker (paging, ordering, cancellation,
//! releasing a session, transactions, connection loss and panics).

mod common;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use databasetui::config::connections::{
    ConnectionConfig, ConnectionParams, PasswordMode, SshParams, TlsMode, TxDefault,
};
use databasetui::db::journal::{Outcome, TxFate};
use databasetui::db::testing::{
    fake_docs_backend, register_fake, register_fake_docs, register_fake_ssh, FakeBehaviour,
    FakeDocs, FakeDocsServer, FakeExec, FakePlan, FakeSsh,
};
use databasetui::db::tx::Tracker;
use databasetui::db::types::*;
use databasetui::db::worker::*;
use databasetui::db::{ConnectContext, DbError, Release, Session};
use databasetui::i18n::{tr, trf, Msg};
use databasetui::plan::{self, Plan, RawPlan};
use databasetui::secrets::{MemorySecretStore, Secrets};
use databasetui::ssh::{ConnectStage, HopLabel, SshEnv, Tunnels};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use tempfile::TempDir;
use tokio::runtime::Runtime;

use common::fake_session::{fake_plan, CancelMode, FakeSession, Probe};

const ID: SessionId = 7;
const TIMEOUT: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(300);
/// Runs for minutes unless interrupted; bounded so a lost interrupt cannot
/// hang the suite forever.
const LONG_QUERY: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c \
     WHERE x < 1000000000) SELECT count(*) FROM c";

type Events = Receiver<(SessionId, SessionEvent)>;

fn cfg(path: PathBuf) -> ConnectionConfig {
    ConnectionConfig {
        id: "t".into(),
        name: "t".into(),
        group: None,
        kind: DriverKind::Sqlite,
        production: false,
        transactions: TxDefault::Default,
        ai_notice_accepted: false,
        ai_notice_accepted_for: Vec::new(),
        params: ConnectionParams::Sqlite { path },
    }
}

/// Creates a database with table `n(x)` holding 1..=1200.
fn make_db(rt: &Runtime) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("w.db");
    rt.block_on(async {
        let mut c = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        for sql in [
            "CREATE TABLE n(x INTEGER)",
            "INSERT INTO n WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<1200) SELECT x FROM c",
        ] {
            sqlx::query(sql).execute(&mut c).await.unwrap();
        }
        c.close().await.unwrap();
    });
    (dir, path)
}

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
            Ok((id, ev)) => {
                assert_eq!(id, ID, "event from wrong session");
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

fn assert_quiet(rx: &Events) {
    match rx.recv_timeout(QUIET) {
        Err(RecvTimeoutError::Timeout) => {}
        other => panic!("expected no event, got {other:?}"),
    }
}

/// Spawns a worker on `cfg` (passwords in memory only).
fn spawn(
    rt: &Runtime,
    cfg: ConnectionConfig,
    tx: mpsc::Sender<(SessionId, SessionEvent)>,
) -> SessionHandle {
    let spec = SessionSpec {
        config: cfg,
        database: None,
        ctx: ctx(Path::new("/nonexistent/dbtui-tests")),
        timeout: Duration::from_secs(10),
        mode: TxMode::Auto,
        read_only: false,
        agent: false,
    };
    spawn_session(rt.handle(), ID, spec, tx)
}

/// Passwords in memory only; tunnels in an SSH environment under `home`.
fn ctx(home: &Path) -> ConnectContext {
    let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
    ConnectContext::headless(secrets, Tunnels::new(SshEnv::isolated(home)))
}

/// Through an SSH tunnel, the worker reports each stage before
/// `Connected`: the hop's login, then the database.
#[test]
fn tunnel_stages_come_before_connected() {
    let rt = Runtime::new().unwrap();
    let home = tempfile::tempdir().unwrap();
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new("fake://worker-tunnel-stages"),
    );
    register_fake_ssh("fake-ssh://worker-tunnel-stages", FakeSsh::default());
    let cfg = ConnectionConfig {
        id: "tunneled".into(),
        name: "tunneled".into(),
        group: None,
        kind: DriverKind::Postgres,
        production: false,
        transactions: TxDefault::Default,
        ai_notice_accepted: false,
        ai_notice_accepted_for: Vec::new(),
        params: ConnectionParams::Network {
            host: "fake://worker-tunnel-stages".into(),
            port: 5432,
            user: "u".into(),
            database: None,
            password: PasswordMode::None,
            tls: TlsMode::Prefer,
            tls_ca: None,
            ssh: Some(SshParams {
                host: "fake-ssh://worker-tunnel-stages".into(),
                user: Some("dbtui".into()),
                port: None,
                identity_file: None,
                secrets: PasswordMode::Ask,
            }),
            docker: None,
            mongo: None,
        },
    };
    let (tx, rx) = mpsc::channel();
    let spec = SessionSpec {
        config: cfg,
        database: None,
        ctx: ctx(home.path()),
        timeout: Duration::from_secs(10),
        mode: TxMode::Auto,
        read_only: false,
        agent: false,
    };
    let _h = spawn_session(rt.handle(), ID, spec, tx);
    let ev = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    let hop = HopLabel {
        user: "dbtui".into(),
        host: "fake-ssh://worker-tunnel-stages".into(),
        port: 22,
        via: None,
    };
    assert_eq!(
        ev[..2],
        [
            SessionEvent::Connecting {
                stage: ConnectStage::Ssh(hop)
            },
            SessionEvent::Connecting {
                stage: ConnectStage::Database
            },
        ]
    );
    assert!(matches!(ev[2], SessionEvent::Connected { .. }), "{ev:?}");
    assert_eq!(ev.len(), 4, "{ev:?}");
}

/// Spawns a worker on `path` and waits for `Connected` and the first
/// `TxState`.
fn start(rt: &Runtime, path: &Path) -> (SessionHandle, Events) {
    let (tx, rx) = mpsc::channel();
    let h = spawn(rt, cfg(path.to_path_buf()), tx);
    assert_eq!(h.id, ID);
    let ev = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert!(
        matches!(&ev[0], SessionEvent::Connected { version, has_database_level: false, .. } if version.product == Product::Sqlite),
        "{ev:?}"
    );
    assert_eq!(
        ev[1],
        SessionEvent::TxState {
            state: TxState::Idle,
            mode: TxMode::Auto
        }
    );
    (h, rx)
}

fn exec(h: &SessionHandle, run_id: u64, stmts: &[&str]) {
    h.send(SessionCommand::Execute {
        run_id,
        statements: stmts.iter().map(|s| s.to_string()).collect(),
    });
}

/// Total rows carried by `Rows` events of `run_id`.
fn row_count(evs: &[SessionEvent], run: u64) -> usize {
    evs.iter()
        .map(|e| match e {
            SessionEvent::Rows { run_id, rows, .. } if *run_id == run => rows.len(),
            _ => 0,
        })
        .sum()
}

fn all_rows(evs: &[SessionEvent], run: u64) -> Vec<Vec<Value>> {
    evs.iter()
        .flat_map(|e| match e {
            SessionEvent::Rows { run_id, rows, .. } if *run_id == run => rows.clone(),
            _ => Vec::new(),
        })
        .collect()
}

fn last_complete(evs: &[SessionEvent]) -> Option<bool> {
    evs.iter().rev().find_map(|e| match e {
        SessionEvent::Rows { complete, .. } => Some(*complete),
        _ => None,
    })
}

/// Collects `Rows` of `run` until `target` more rows arrived in total.
fn collect_rows(rx: &Events, run: u64, target: usize) -> Vec<SessionEvent> {
    let mut n = 0;
    collect_until(
        rx,
        |e| {
            if let SessionEvent::Rows { run_id, rows, .. } = e {
                if *run_id == run {
                    n += rows.len();
                }
            }
            n >= target
        },
        TIMEOUT,
    )
}

fn is_done(e: &SessionEvent, run: u64) -> bool {
    matches!(e, SessionEvent::Done { run_id, .. } if *run_id == run)
}

fn is_end(e: &SessionEvent, run: u64) -> bool {
    matches!(e, SessionEvent::Done { run_id, .. } | SessionEvent::Failed { run_id, .. } if *run_id == run)
}

#[test]
fn paginates_in_pages_of_500() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &["SELECT x FROM n ORDER BY x"]);

    let page1 = collect_rows(&rx, 1, PAGE_SIZE);
    assert!(
        matches!(&page1[0], SessionEvent::Started { run_id: 1, index: 0, sql } if sql == "SELECT x FROM n ORDER BY x")
    );
    assert!(
        matches!(&page1[1], SessionEvent::Columns { run_id: 1, columns } if columns.len() == 1 && columns[0].name == "x")
    );
    assert_eq!(row_count(&page1, 1), 500);
    assert_eq!(last_complete(&page1), Some(false));
    assert_quiet(&rx);

    h.send(SessionCommand::FetchMore);
    let page2 = collect_rows(&rx, 1, PAGE_SIZE);
    assert_eq!(row_count(&page2, 1), 500);
    assert_eq!(last_complete(&page2), Some(false));
    assert_quiet(&rx);

    h.send(SessionCommand::FetchMore);
    let page3 = collect_until(&rx, |e| is_done(e, 1), TIMEOUT);
    assert_eq!(row_count(&page3, 1), 200);
    assert_eq!(last_complete(&page3), Some(true));
    match page3.last().unwrap() {
        SessionEvent::Done {
            index: 0,
            summary,
            rows_fetched,
            ..
        } => {
            assert_eq!(*rows_fetched, 1200);
            assert_eq!(summary.kind, StatementKind::Select);
            assert_eq!(summary.rows_affected, None);
        }
        other => panic!("{other:?}"),
    }
    let mut all = all_rows(&page1, 1);
    all.extend(all_rows(&page2, 1));
    all.extend(all_rows(&page3, 1));
    let expected: Vec<Vec<Value>> = (1..=1200).map(|i| vec![Value::Int(i)]).collect();
    assert_eq!(all, expected);
}

#[test]
fn exact_page_multiple_completes_without_fetch_more() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &["SELECT x FROM n ORDER BY x LIMIT 500"]);
    let evs = collect_until(&rx, |e| is_done(e, 1), TIMEOUT);
    assert_eq!(row_count(&evs, 1), 500);
    assert_eq!(last_complete(&evs), Some(true));
}

#[test]
fn multiple_statements_run_in_order() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(
        &h,
        3,
        &["INSERT INTO n VALUES (0)", "SELECT count(*) FROM n"],
    );
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::Done { index: 1, .. }),
        TIMEOUT,
    );

    let done0 = evs
        .iter()
        .position(|e| matches!(e, SessionEvent::Done { index: 0, .. }))
        .expect("Done 0");
    match &evs[done0] {
        SessionEvent::Done {
            run_id: 3, summary, ..
        } => {
            assert_eq!(summary.kind, StatementKind::Insert);
            assert_eq!(summary.rows_affected, Some(1));
        }
        other => panic!("{other:?}"),
    }
    // DML returns no result set: no Columns/Rows between Started 0 and Done 0.
    assert!(matches!(&evs[0], SessionEvent::Started { index: 0, .. }));
    assert_eq!(done0, 1, "{evs:#?}");
    assert!(matches!(
        &evs[2],
        SessionEvent::Started {
            run_id: 3,
            index: 1,
            ..
        }
    ));
    assert_eq!(all_rows(&evs, 3), vec![vec![Value::Int(1201)]]);
    assert_eq!(last_complete(&evs), Some(true));
    assert!(matches!(
        evs.last().unwrap(),
        SessionEvent::Done {
            run_id: 3,
            index: 1,
            rows_fetched: 1,
            ..
        }
    ));
}

#[test]
fn paged_select_before_other_statements_stops_at_first_page() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(
        &h,
        3,
        &["SELECT x FROM n ORDER BY x", "INSERT INTO n VALUES (0)"],
    );
    // No FetchMore is ever sent: the INSERT must still run.
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::Done { index: 1, .. }),
        TIMEOUT,
    );
    let done0 = evs
        .iter()
        .position(|e| matches!(e, SessionEvent::Done { index: 0, .. }))
        .expect("Done 0");
    match &evs[done0] {
        SessionEvent::Done {
            run_id: 3,
            summary,
            rows_fetched,
            ..
        } => {
            assert_eq!(summary.kind, StatementKind::Select);
            assert_eq!(summary.rows_affected, None);
            assert_eq!(*rows_fetched, PAGE_SIZE as u64);
        }
        other => panic!("{other:?}"),
    }
    // Exactly the first page, never marked complete (more rows exist).
    assert_eq!(row_count(&evs[..done0], 3), PAGE_SIZE);
    assert_eq!(last_complete(&evs[..done0]), Some(false));
    match evs.last().unwrap() {
        SessionEvent::Done {
            run_id: 3,
            index: 1,
            summary,
            ..
        } => {
            assert_eq!(summary.kind, StatementKind::Insert);
            assert_eq!(summary.rows_affected, Some(1));
        }
        other => panic!("{other:?}"),
    }
    assert_quiet(&rx);

    // The session is reusable and the INSERT really happened.
    exec(&h, 4, &["SELECT count(*) FROM n"]);
    let evs = collect_until(&rx, |e| is_end(e, 4), TIMEOUT);
    assert_eq!(all_rows(&evs, 4), vec![vec![Value::Int(1201)]]);
}

#[test]
fn fetch_more_ignored_for_non_last_statement() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &["SELECT x FROM n ORDER BY x", "SELECT 1"]);
    let page = collect_rows(&rx, 1, PAGE_SIZE);
    assert_eq!(row_count(&page, 1), PAGE_SIZE);
    // Only the last statement of a run pages on demand.
    h.send(SessionCommand::FetchMore);
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::Done { index: 1, .. }),
        TIMEOUT,
    );
    let done0 = evs
        .iter()
        .position(|e| matches!(e, SessionEvent::Done { index: 0, .. }))
        .expect("Done 0");
    assert!(
        matches!(
            &evs[done0],
            SessionEvent::Done { run_id: 1, index: 0, rows_fetched, .. } if *rows_fetched == PAGE_SIZE as u64
        ),
        "{evs:#?}"
    );
    assert_eq!(row_count(&evs[..done0], 1), 0, "{evs:#?}");
    assert_eq!(all_rows(&evs[done0..], 1), vec![vec![Value::Int(1)]]);
    assert_quiet(&rx);
}

#[test]
fn exact_page_before_other_statements_is_complete() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &["SELECT x FROM n LIMIT 500", "SELECT 2"]);
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::Done { index: 1, .. }),
        TIMEOUT,
    );
    let done0 = evs
        .iter()
        .position(|e| matches!(e, SessionEvent::Done { index: 0, .. }))
        .expect("Done 0");
    // Exactly one page and no more: reported complete, not cut short.
    assert_eq!(row_count(&evs[..done0], 1), PAGE_SIZE);
    assert_eq!(last_complete(&evs[..done0]), Some(true));
}

#[test]
fn paged_write_before_other_statements_runs_to_completion() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(
        &h,
        1,
        &[
            "UPDATE n SET x = x + 10000 RETURNING x",
            "SELECT count(*) FROM n WHERE x > 10000",
        ],
    );
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::Done { index: 1, .. }),
        TIMEOUT,
    );
    let done0 = evs
        .iter()
        .position(|e| matches!(e, SessionEvent::Done { index: 0, .. }))
        .expect("Done 0");
    match &evs[done0] {
        SessionEvent::Done {
            summary,
            rows_fetched,
            ..
        } => {
            // The whole write happened; only the first page was delivered.
            assert_eq!(summary.rows_affected, Some(1200));
            assert_eq!(*rows_fetched, PAGE_SIZE as u64);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(row_count(&evs[..done0], 1), PAGE_SIZE);
    let after: Vec<SessionEvent> = evs[done0..].to_vec();
    assert_eq!(all_rows(&after, 1), vec![vec![Value::Int(1200)]]);
}

#[test]
fn failure_stops_remaining_statements() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 4, &["SELEC 1", "SELECT 1"]);
    let evs = collect_until(&rx, |e| is_end(e, 4), TIMEOUT);
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Failed {
                run_id: 4,
                index: 0,
                error: DbError::Query { .. },
                ..
            }
        ),
        "{evs:?}"
    );
    assert_quiet(&rx);
    assert!(!evs
        .iter()
        .any(|e| matches!(e, SessionEvent::Started { index: 1, .. })));
}

#[test]
fn cancel_running_query() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 5, &[LONG_QUERY, "SELECT 2"]);
    std::thread::sleep(Duration::from_millis(200));
    let t = Instant::now();
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 5), TIMEOUT);
    assert!(t.elapsed() < TIMEOUT);
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Failed {
                run_id: 5,
                index: 0,
                error: DbError::Cancelled,
                ..
            }
        ),
        "{evs:?}"
    );
    assert_quiet(&rx);

    exec(&h, 6, &["SELECT 1"]);
    let evs = collect_until(&rx, |e| is_end(e, 6), TIMEOUT);
    assert!(is_done(evs.last().unwrap(), 6), "{evs:?}");
    assert_eq!(all_rows(&evs, 6), vec![vec![Value::Int(1)]]);
}

#[test]
fn cancel_pending_page() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &["SELECT x FROM n"]);
    collect_rows(&rx, 1, PAGE_SIZE);
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Failed {
                run_id: 1,
                index: 0,
                error: DbError::Cancelled,
                ..
            }
        ),
        "{evs:?}"
    );
    assert_eq!(row_count(&evs, 1), 0);
    assert_quiet(&rx);

    exec(&h, 2, &["SELECT 1"]);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(is_done(evs.last().unwrap(), 2), "{evs:?}");
    assert_eq!(all_rows(&evs, 2), vec![vec![Value::Int(1)]]);
}

#[test]
fn cancel_sent_right_after_execute() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    // No sleep: the cancel may arrive before SQLite starts the statement.
    exec(&h, 1, &[LONG_QUERY, "SELECT 2"]);
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Failed {
                run_id: 1,
                index: 0,
                error: DbError::Cancelled,
                ..
            }
        ),
        "{evs:?}"
    );
    assert_quiet(&rx);

    exec(&h, 2, &["SELECT 1"]);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(is_done(evs.last().unwrap(), 2), "{evs:?}");
}

#[test]
fn close_sent_right_after_execute_stops_worker() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &[LONG_QUERY]);
    h.send(SessionCommand::Close);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(_) => {}
            // The worker task ended and dropped its events sender.
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => panic!("worker did not stop"),
        }
    }
}

#[test]
fn cancelled_insert_reports_what_happened() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &["INSERT INTO n VALUES (-5)"]);
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    // Either outcome is legal depending on timing; it must match the data.
    let committed = match evs.last().unwrap() {
        SessionEvent::Done { summary, .. } => {
            assert_eq!(summary.rows_affected, Some(1));
            true
        }
        SessionEvent::Failed {
            error: DbError::Cancelled,
            ..
        } => false,
        other => panic!("{other:?}"),
    };
    exec(&h, 2, &["SELECT count(*) FROM n WHERE x = -5"]);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert_eq!(
        all_rows(&evs, 2),
        vec![vec![Value::Int(i64::from(committed))]],
        "outcome said committed={committed}"
    );
}

#[test]
fn cancelled_returning_write_reports_done() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(
        &h,
        1,
        &["INSERT INTO n SELECT x + 10000 FROM n RETURNING *"],
    );
    collect_rows(&rx, 1, 1);
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    match evs.last().unwrap() {
        SessionEvent::Done { summary, .. } => assert_eq!(summary.rows_affected, Some(1200)),
        other => panic!("{other:?}"),
    }
    assert_quiet(&rx);
    exec(&h, 2, &["SELECT count(*) FROM n"]);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert_eq!(all_rows(&evs, 2), vec![vec![Value::Int(2400)]]);
}

#[test]
fn new_execute_cancels_running_statement() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &[LONG_QUERY, "SELECT 2"]);
    collect_until(
        &rx,
        |e| matches!(e, SessionEvent::Started { run_id: 1, .. }),
        TIMEOUT,
    );
    std::thread::sleep(Duration::from_millis(200));

    exec(&h, 2, &["SELECT 42"]);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(
        matches!(
            &evs[0],
            SessionEvent::Failed {
                run_id: 1,
                index: 0,
                error: DbError::Cancelled,
                ..
            }
        ),
        "{evs:?}"
    );
    assert!(
        matches!(
            &evs[1],
            SessionEvent::Started {
                run_id: 2,
                index: 0,
                ..
            }
        ),
        "{evs:?}"
    );
    assert!(is_done(evs.last().unwrap(), 2), "{evs:?}");
    assert_eq!(all_rows(&evs, 2), vec![vec![Value::Int(42)]]);
    assert_quiet(&rx);
}

#[test]
fn new_execute_discards_pending_page() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &["SELECT x FROM n ORDER BY x"]);
    let page = collect_rows(&rx, 1, PAGE_SIZE);
    assert_eq!(row_count(&page, 1), 500);

    exec(&h, 2, &["SELECT 42"]);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(is_done(evs.last().unwrap(), 2), "{evs:?}");
    assert_eq!(all_rows(&evs, 2), vec![vec![Value::Int(42)]]);
    // The discarded run ends quietly: no more rows, no Failed, no Done.
    assert!(
        !evs.iter().any(|e| matches!(
            e,
            SessionEvent::Rows { run_id: 1, .. }
                | SessionEvent::Failed { run_id: 1, .. }
                | SessionEvent::Done { run_id: 1, .. }
                | SessionEvent::Started { run_id: 1, .. }
        )),
        "{evs:?}"
    );
    assert_quiet(&rx);
}

#[test]
fn metadata_is_served_when_idle() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    h.send(SessionCommand::LoadMetadata {
        generation: 0,
        request: MetadataRequest::Tables {
            schema: "main".into(),
        },
    });
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::Metadata { .. }), TIMEOUT);
    match evs.last().unwrap() {
        SessionEvent::Metadata {
            generation: 0,
            request: MetadataRequest::Tables { .. },
            result: Ok(MetadataResponse::Tables { schema, tables }),
        } => {
            assert_eq!(schema, "main");
            assert_eq!(tables.len(), 1);
            assert_eq!(tables[0].name, "n");
        }
        other => panic!("{other:?}"),
    }
    h.send(SessionCommand::LoadMetadata {
        generation: 0,
        request: MetadataRequest::Table {
            schema: "main".into(),
            table: "n".into(),
        },
    });
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::Metadata { .. }), TIMEOUT);
    assert!(
        matches!(evs.last().unwrap(), SessionEvent::Metadata { generation: 0, request: MetadataRequest::Table { .. }, result: Ok(MetadataResponse::Table(d)) } if d.columns.len() == 1),
        "{evs:?}"
    );
}

#[test]
fn metadata_is_queued_while_page_pending() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &["SELECT x FROM n ORDER BY x"]);
    collect_rows(&rx, 1, PAGE_SIZE);
    h.send(SessionCommand::LoadMetadata {
        generation: 0,
        request: MetadataRequest::Schemas,
    });
    assert_quiet(&rx);

    // Discarding the pending run releases the queued request before the new run starts.
    exec(&h, 2, &["SELECT 42"]);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(
        matches!(&evs[0], SessionEvent::Metadata { generation: 0, request: MetadataRequest::Schemas, result: Ok(MetadataResponse::Schemas(s)) } if s[0].name == "main"),
        "{evs:?}"
    );
    assert!(is_done(evs.last().unwrap(), 2), "{evs:?}");
}

#[test]
fn connect_failure_reported() {
    let rt = Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    let h = spawn(&rt, cfg(dir.path().join("missing.db")), tx);
    let evs = collect_until(&rx, |_| true, TIMEOUT);
    assert!(
        matches!(&evs[0], SessionEvent::ConnectFailed(DbError::Connect(_))),
        "{evs:?}"
    );
    // The worker is gone; sending must not panic.
    h.send(SessionCommand::FetchMore);
}

#[test]
fn close_stops_worker() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &["SELECT x FROM n"]);
    collect_rows(&rx, 1, PAGE_SIZE);
    h.send(SessionCommand::Close);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((_, ev)) => assert!(
                !matches!(ev, SessionEvent::Done { .. } | SessionEvent::Failed { .. }),
                "{ev:?}"
            ),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => panic!("worker did not stop"),
        }
    }
    h.send(SessionCommand::Execute {
        run_id: 2,
        statements: vec!["SELECT 1".into()],
    });
}

#[test]
fn busy_database_is_query_error() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    // Connect first: the lock must hit the INSERT, not the connection.
    let (h, rx) = start(&rt, &path);
    let mut locker = rt.block_on(async {
        let mut c = SqliteConnectOptions::new()
            .filename(&path)
            .connect()
            .await
            .unwrap();
        sqlx::query("BEGIN EXCLUSIVE")
            .execute(&mut c)
            .await
            .unwrap();
        c
    });
    let t = Instant::now();
    exec(&h, 9, &["INSERT INTO n VALUES (-1)"]);
    let evs = collect_until(&rx, |e| is_end(e, 9), Duration::from_secs(5));
    assert!(t.elapsed() < Duration::from_secs(5));
    match evs.last().unwrap() {
        SessionEvent::Failed {
            error: DbError::Query { message, .. },
            ..
        } => assert!(message.contains("locked"), "{message}"),
        other => panic!("{other:?}"),
    }
    rt.block_on(async {
        sqlx::query("ROLLBACK").execute(&mut locker).await.unwrap();
        locker.close().await.unwrap();
    });
}

// ---------------------------------------------------------------------------
// Scripted sessions (see `common::fake_session`).

/// How the session of an editor tab starts, in `mode`.
fn tab_start(mode: TxMode) -> Start {
    Start {
        mode,
        agent: false,
        timeout: Duration::from_secs(10),
    }
}

/// Spawns a worker on `fake`, opened in `mode`.
fn spawn_fake(
    rt: &tokio::runtime::Handle,
    fake: FakeSession,
    mode: TxMode,
) -> (SessionHandle, Events) {
    let (tx, rx) = mpsc::channel();
    let open =
        move || -> futures_util::future::BoxFuture<'static, Result<Box<dyn Session>, DbError>> {
            Box::pin(async move { Ok(Box::new(fake) as Box<dyn Session>) })
        };
    let h = spawn_session_with(rt, ID, open, tab_start(mode), tx);
    (h, rx)
}

/// Spawns a worker on `fake` and waits for `Connected` and its `TxState`.
fn start_fake(rt: &Runtime, fake: FakeSession, mode: TxMode) -> (SessionHandle, Events) {
    let (h, rx) = spawn_fake(rt.handle(), fake, mode);
    let ev = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert!(
        matches!(&ev[0], SessionEvent::Connected { has_database_level: true, database: Some(d), .. } if d == "app"),
        "{ev:?}"
    );
    (h, rx)
}

/// Waits until the fake logged `line`.
fn wait_logged(probe: &Probe, line: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while !probe.log().iter().any(|l| l == line) {
        assert!(
            Instant::now() < deadline,
            "{line} never logged: {:?}",
            probe.log()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits until the worker stopped (its event channel closed), returning
/// what it sent meanwhile.
fn wait_stopped(rx: &Events) -> Vec<SessionEvent> {
    let deadline = Instant::now() + TIMEOUT;
    let mut out = Vec::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((_, ev)) => out.push(ev),
            Err(RecvTimeoutError::Disconnected) => return out,
            Err(RecvTimeoutError::Timeout) => panic!("worker did not stop: {out:?}"),
        }
    }
}

#[test]
fn cancel_is_awaited_before_next_statement() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let fake = fake.cancel(CancelMode::Delay(Duration::from_millis(200)));
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    exec(&h, 1, &["long", "select 1"]);
    wait_logged(&probe, "execute:long");
    h.send(SessionCommand::Cancel);
    // `long` ends as soon as the cancel starts; its request still takes
    // 200 ms to complete.
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Failed {
                run_id: 1,
                index: 0,
                error: DbError::Cancelled,
                ..
            }
        ),
        "{evs:?}"
    );
    exec(&h, 2, &["select 1"]);
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::Started { run_id: 2, .. }),
        TIMEOUT,
    );
    let started_at = Instant::now();
    assert!(
        !evs.iter()
            .any(|e| matches!(e, SessionEvent::Started { run_id: 1, .. })),
        "the run went on after the cancel: {evs:?}"
    );
    let done = probe.cancel_done().expect("the cancel completed");
    assert!(
        done <= started_at,
        "next statement started before the cancel completed"
    );
    assert_eq!(probe.count("cancel"), 1);
    // Only run 2 ever ran `select 1`.
    collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert_eq!(probe.count("execute:select 1"), 1, "{:?}", probe.log());
}

/// The network path (`cancel_retry() == None`): one cancellation per
/// request, even while the statement goes on running after it.
#[test]
fn single_cancel_without_retry_is_awaited() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let fake = fake.cancel(CancelMode::Delay(Duration::from_millis(100)));
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    exec(&h, 1, &["sleep 400", "select 1"]);
    wait_logged(&probe, "execute:sleep 400");
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    // The statement ignored the cancel and finished: it is not a query.
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Done {
                run_id: 1,
                index: 0,
                ..
            }
        ),
        "{evs:?}"
    );
    assert_eq!(probe.count("cancel"), 1, "{:?}", probe.log());
    assert_quiet(&rx);

    // A request while one is in flight sends nothing more; one after it
    // completed sends another.
    exec(&h, 2, &["sleep 3000"]);
    wait_logged(&probe, "execute:sleep 3000");
    let before = probe.cancel_done();
    h.send(SessionCommand::Cancel);
    h.send(SessionCommand::Cancel);
    let deadline = Instant::now() + TIMEOUT;
    while probe.cancel_done() == before {
        assert!(Instant::now() < deadline, "the cancel never completed");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(probe.count("cancel"), 2, "{:?}", probe.log());
    h.send(SessionCommand::Cancel);
    // The statement ignores the cancels: it ends after its 3 s.
    collect_until(&rx, |e| is_end(e, 2), TIMEOUT + Duration::from_secs(3));
    assert_eq!(probe.count("cancel"), 3, "{:?}", probe.log());
}

/// Paused-clock helper: the next event, with the (virtual) time it came.
async fn next_paused(rx: &Events) -> (SessionEvent, tokio::time::Instant) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match rx.try_recv() {
            Ok((_, ev)) => return (ev, tokio::time::Instant::now()),
            Err(mpsc::TryRecvError::Empty) => {
                assert!(tokio::time::Instant::now() < deadline, "no event");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(e) => panic!("{e:?}"),
        }
    }
}

/// Paused-clock helper: events until `pred` matches.
async fn until_paused(
    rx: &Events,
    mut pred: impl FnMut(&SessionEvent) -> bool,
) -> (Vec<SessionEvent>, tokio::time::Instant) {
    let mut out = Vec::new();
    loop {
        let (ev, at) = next_paused(rx).await;
        let stop = pred(&ev);
        out.push(ev);
        if stop {
            return (out, at);
        }
    }
}

/// Paused-clock helper: waits until the fake logged `line`.
async fn logged_paused(probe: &Probe, line: &str) {
    while !probe.log().iter().any(|l| l == line) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

async fn hung_cancel(statement: &str) {
    let (fake, probe) = FakeSession::new();
    let fake = fake.cancel(CancelMode::Hang).tx(TxState::Open);
    let (h, rx) = spawn_fake(&tokio::runtime::Handle::current(), fake, TxMode::Auto);
    until_paused(&rx, |e| matches!(e, SessionEvent::TxState { .. })).await;
    exec(&h, 1, &[statement, "select 1"]);
    logged_paused(&probe, &format!("execute:{statement}")).await;
    let t0 = tokio::time::Instant::now();
    h.send(SessionCommand::Cancel);
    let (evs, at) = until_paused(&rx, |e| matches!(e, SessionEvent::Disconnected { .. })).await;
    let waited = at - t0;
    assert!(
        waited >= Duration::from_secs(5) && waited < Duration::from_millis(5200),
        "{waited:?}"
    );
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Disconnected {
                error: DbError::CancelTimeout,
                tx_lost: true
            }
        ),
        "{evs:?}"
    );
    assert!(!evs
        .iter()
        .any(|e| matches!(e, SessionEvent::Started { index: 1, .. })));
    assert_eq!(probe.count("execute:select 1"), 0);
    // The worker is gone: the channel closes.
    loop {
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Disconnected) => break,
            Ok((_, ev)) => panic!("event after Disconnected: {ev:?}"),
            Err(mpsc::TryRecvError::Empty) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

/// The statement returns at once, but its cancel never completes.
#[tokio::test(start_paused = true)]
async fn hung_cancel_closes_connection() {
    hung_cancel("long").await;
}

/// Neither the statement nor its cancel ever completes.
#[tokio::test(start_paused = true)]
async fn hung_cancel_and_statement_closes_connection() {
    hung_cancel("hang").await;
}

/// A page of `rows 1200` is pending in run 1.
fn pending_page(fake: FakeSession, sql: &str) -> (Runtime, SessionHandle, Events) {
    let rt = Runtime::new().unwrap();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    exec(&h, 1, &[sql]);
    let page = collect_rows(&rx, 1, PAGE_SIZE);
    assert_eq!(row_count(&page, 1), PAGE_SIZE);
    assert_quiet(&rx);
    (rt, h, rx)
}

fn is_tx_done(e: &SessionEvent) -> bool {
    matches!(e, SessionEvent::TxDone { .. })
}

#[test]
fn commit_with_pending_page_drains() {
    let (fake, probe) = FakeSession::new();
    let fake = fake.release(Release::DrainOnly).tx(TxState::Open);
    let (_rt, h, rx) = pending_page(fake, "rows 1200");
    // No FetchMore: the Commit releases the session by draining.
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, is_tx_done, TIMEOUT);
    assert_eq!(evs[0], SessionEvent::Draining { run_id: 1 }, "{evs:?}");
    // The drained query ends like a cut one: done, with the rows delivered.
    assert!(
        evs.iter().any(|e| matches!(
            e,
            SessionEvent::Done { run_id: 1, index: 0, rows_fetched, .. } if *rows_fetched == PAGE_SIZE as u64
        )),
        "{evs:?}"
    );
    assert_eq!(
        evs.last().unwrap(),
        &SessionEvent::TxDone {
            op: TxOp::Commit,
            result: Ok(())
        }
    );
    assert_eq!(
        probe.log(),
        ["set_mode:Auto", "execute:rows 1200", "commit"]
    );
    assert_eq!(probe.count("commit"), 1);
    assert_eq!(probe.count("cancel"), 0, "{:?}", probe.log());
}

#[test]
fn rollback_with_pending_page_cancels() {
    let (fake, probe) = FakeSession::new();
    let fake = fake.release(Release::DrainOnly).tx(TxState::Open);
    let (_rt, h, rx) = pending_page(fake, "rows 1200");
    h.send(SessionCommand::Rollback);
    let evs = collect_until(&rx, is_tx_done, TIMEOUT);
    assert!(
        !evs.iter()
            .any(|e| matches!(e, SessionEvent::Draining { .. })),
        "{evs:?}"
    );
    assert_eq!(
        evs.last().unwrap(),
        &SessionEvent::TxDone {
            op: TxOp::Rollback,
            result: Ok(())
        }
    );
    let log = probe.log();
    let cancel = log.iter().position(|l| l == "cancel").expect("cancelled");
    let rollback = log
        .iter()
        .position(|l| l == "rollback")
        .expect("rolled back");
    assert!(cancel < rollback, "{log:?}");
}

#[test]
fn cancel_while_draining_waits_for_confirmation() {
    let (fake, probe) = FakeSession::new();
    let fake = fake.release(Release::DrainOnly).tx(TxState::Open);
    let (_rt, h, rx) = pending_page(fake, "rows 1200 drain 5000");
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, |_| true, TIMEOUT);
    assert_eq!(evs[0], SessionEvent::Draining { run_id: 1 });
    // F9 while draining: asked again, nothing cancelled yet.
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |_| true, TIMEOUT);
    assert_eq!(evs[0], SessionEvent::Draining { run_id: 1 });
    assert_quiet(&rx);
    assert_eq!(probe.count("cancel"), 0);
    // Confirmed: the statement is cancelled, then the Commit runs.
    h.send(SessionCommand::ConfirmAbortTx);
    let evs = collect_until(&rx, is_tx_done, TIMEOUT);
    assert!(
        matches!(
            &evs[0],
            SessionEvent::Failed {
                run_id: 1,
                index: 0,
                error: DbError::Cancelled,
                ..
            }
        ),
        "{evs:?}"
    );
    assert_eq!(probe.count("cancel"), 1);
    assert_eq!(probe.count("commit"), 1);
}

#[test]
fn cancel_of_pending_page_drains_when_cancelling_would_abort() {
    let (fake, probe) = FakeSession::new();
    let fake = fake.release(Release::DrainOnly).tx(TxState::Open);
    let (_rt, h, rx) = pending_page(fake, "rows 1200");
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert_eq!(evs[0], SessionEvent::Draining { run_id: 1 }, "{evs:?}");
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Failed {
                error: DbError::Cancelled,
                ..
            }
        ),
        "{evs:?}"
    );
    assert_eq!(probe.count("cancel"), 0);
}

/// `Failed { error: Cancelled }` of statement 0 of `run_id`, as reported
/// for a run that a `Cancel` dropped before it started.
fn dropped(run_id: u64) -> SessionEvent {
    SessionEvent::Failed {
        run_id,
        index: 0,
        error: DbError::Cancelled,
        elapsed: Duration::ZERO,
    }
}

#[test]
fn cancel_behind_a_drain_drops_the_queued_run() {
    let (fake, probe) = FakeSession::new();
    let fake = fake.release(Release::DrainOnly).tx(TxState::Open);
    let (_rt, h, rx) = pending_page(fake, "rows 1200 drain 5000");
    // A new run: the pending page is drained first.
    exec(&h, 2, &["select 2"]);
    let evs = collect_until(&rx, |_| true, TIMEOUT);
    assert_eq!(evs, [SessionEvent::Draining { run_id: 1 }]);
    // F9: the queued run never starts, and the drain asks again.
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::Draining { .. }), TIMEOUT);
    assert_eq!(evs, [dropped(2), SessionEvent::Draining { run_id: 1 }]);
    assert_quiet(&rx);
    assert_eq!(probe.count("cancel"), 0);
    // Confirmed: the drained statement is cancelled; nothing runs after.
    h.send(SessionCommand::ConfirmAbortTx);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(
        matches!(
            evs.as_slice(),
            [SessionEvent::Failed {
                run_id: 1,
                index: 0,
                error: DbError::Cancelled,
                ..
            }]
        ),
        "{evs:?}"
    );
    assert_quiet(&rx);
    assert_eq!(probe.count("cancel"), 1);
    assert_eq!(probe.count("execute:select 2"), 0, "{:?}", probe.log());
}

#[test]
fn cancel_while_the_old_run_stops_drops_the_new_one() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    let started = |run| move |e: &SessionEvent| matches!(e, SessionEvent::Started { run_id, .. } if *run_id == run);
    // A statement that ignores cancels, so it outlives the new run's
    // Execute and the F9 after it.
    exec(&h, 1, &["sleep 300"]);
    collect_until(&rx, started(1), TIMEOUT);
    wait_logged(&probe, "execute:sleep 300");
    exec(&h, 2, &["select 2"]);
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    // The new run is dropped at once, before the old one ends.
    assert_eq!(evs.first(), Some(&dropped(2)), "{evs:?}");
    assert!(is_done(evs.last().unwrap(), 1), "{evs:?}");
    assert_quiet(&rx);
    assert_eq!(probe.count("execute:select 2"), 0, "{:?}", probe.log());
    // A Cancel before the new run's Execute still leaves it running.
    exec(&h, 3, &["sleep 300"]);
    collect_until(&rx, started(3), TIMEOUT);
    h.send(SessionCommand::Cancel);
    exec(&h, 4, &["select 4"]);
    let evs = collect_until(&rx, |e| is_end(e, 4), TIMEOUT);
    assert!(is_done(evs.last().unwrap(), 4), "{evs:?}");
}

#[test]
fn tx_command_during_a_running_statement_waits_for_it() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake.release(Release::DrainOnly), TxMode::Auto);
    exec(&h, 1, &["sleep 200", "select 1"]);
    wait_logged(&probe, "execute:sleep 200");
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, is_tx_done, TIMEOUT);
    let done1 = evs
        .iter()
        .position(|e| {
            matches!(
                e,
                SessionEvent::Done {
                    run_id: 1,
                    index: 1,
                    ..
                }
            )
        })
        .expect("the whole run ran");
    assert_eq!(done1 + 1, evs.len() - 1, "{evs:?}");
    assert_eq!(probe.count("cancel"), 0);
}

/// Behind a page that waits, `sent` is served in the order it was sent; what the session was
/// asked after the page's own statement, and the events until every command was answered.
fn behind_a_page(sent: Vec<SessionCommand>) -> (Vec<String>, Vec<SessionEvent>) {
    let (fake, probe) = FakeSession::new();
    let fake = fake.release(Release::DrainOnly).tx(TxState::Open);
    // It is still being drained when the last command arrives.
    let (_rt, h, rx) = pending_page(fake, "rows 1200 drain 300");
    let mut left = sent.len();
    for cmd in sent {
        left -= usize::from(cmd == SessionCommand::Cancel);
        h.send(cmd);
    }
    let evs = collect_until(
        &rx,
        |e| {
            left -= usize::from(is_tx_done(e) || is_end(e, 2));
            left == 0
        },
        TIMEOUT,
    );
    (probe.log()[2..].to_vec(), evs)
}

fn run_2(statement: &str) -> SessionCommand {
    SessionCommand::Execute {
        run_id: 2,
        statements: vec![statement.into()],
    }
}

/// A commit is of everything sent before it, the run that waits for the old page included; a
/// rollback undoes it.
#[test]
fn a_transaction_command_waits_for_the_run_sent_before_it() {
    for (cmd, line) in [
        (SessionCommand::Commit, "commit"),
        (SessionCommand::Rollback, "rollback"),
    ] {
        // Nor does a rollback cancel the page, which another run is replacing.
        let (log, _) = behind_a_page(vec![run_2("insert 1"), cmd.clone()]);
        assert_eq!(log, ["execute:insert 1", line]);
        // The one sent before the run does not wait for it.
        let (mut log, _) = behind_a_page(vec![cmd, run_2("insert 1")]);
        log.retain(|l| l != "cancel");
        assert_eq!(log, [line, "execute:insert 1"]);
    }
    let around = vec![
        SessionCommand::UseDatabase("other".into()),
        run_2("insert 1"),
        SessionCommand::Commit,
        SessionCommand::UseDatabase("app".into()),
    ];
    let (log, _) = behind_a_page(around);
    assert_eq!(log, ["use:other", "execute:insert 1", "commit", "use:app"]);
}

#[test]
fn a_commit_releases_the_page_of_the_run_sent_before_it() {
    let (log, evs) = behind_a_page(vec![run_2("rows 1200"), SessionCommand::Commit]);
    assert_eq!(log, ["execute:rows 1200", "commit"]);
    let page = PAGE_SIZE as u64;
    let done = |e: &SessionEvent| matches!(e, SessionEvent::Done { run_id: 2, rows_fetched, .. } if *rows_fetched == page);
    assert!(evs.iter().any(done), "{evs:?}");
}

/// A `Cancel` drops the run that waits, and what was sent after that run is served.
#[test]
fn a_cancel_drops_the_waiting_run_and_not_the_commit() {
    let (log, evs) = behind_a_page(vec![
        run_2("insert 1"),
        SessionCommand::Commit,
        SessionCommand::Cancel,
    ]);
    assert_eq!(log, ["commit"]);
    assert!(evs.contains(&dropped(2)), "{evs:?}");
}

#[test]
fn refused_statement_fails_without_running() {
    let rt = Runtime::new().unwrap();
    let mut tracker = Tracker::new(Product::Postgres, TxMode::Auto);
    tracker.after("BEGIN", true, false);
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake.tracker(tracker), TxMode::Auto);
    exec(&h, 1, &["vacuum", "select 1"]);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Failed {
                run_id: 1,
                index: 0,
                error: DbError::Refused(Msg::TxBlocksStatement),
                ..
            }
        ),
        "{evs:?}"
    );
    assert_quiet(&rx);
    assert!(
        !probe.log().iter().any(|l| l.starts_with("execute:")),
        "{:?}",
        probe.log()
    );
}

#[test]
fn panic_reports_worker_died() {
    let rt = Runtime::new().unwrap();
    let (fake, _probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    exec(&h, 1, &["panic"]);
    let evs = wait_stopped(&rx);
    assert!(
        matches!(evs.last(), Some(SessionEvent::WorkerDied { message }) if message.contains("fake session exploded")),
        "{evs:?}"
    );
}

#[test]
fn connection_lost_reports_disconnected() {
    let rt = Runtime::new().unwrap();
    let (fake, _probe) = FakeSession::new();
    let (h, rx) = spawn_fake(rt.handle(), fake.tx(TxState::Open), TxMode::Auto);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert_eq!(
        evs.last().unwrap(),
        &SessionEvent::TxState {
            state: TxState::Open,
            mode: TxMode::Auto
        }
    );
    exec(&h, 1, &["lost", "select 1"]);
    let evs = wait_stopped(&rx);
    assert!(
        matches!(
            &evs[..],
            [
                SessionEvent::Started { index: 0, .. },
                SessionEvent::Failed {
                    error: DbError::ConnectionLost(_),
                    ..
                },
                SessionEvent::Disconnected {
                    error: DbError::ConnectionLost(_),
                    tx_lost: true
                },
            ]
        ),
        "{evs:?}"
    );
}

#[test]
fn transaction_state_and_commands_are_reported() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let fake = fake.tracker(Tracker::new(Product::Postgres, TxMode::Auto));
    let (h, rx) = spawn_fake(rt.handle(), fake, TxMode::Manual);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert_eq!(
        evs,
        [
            SessionEvent::Connected {
                version: ServerVersion::new(Product::Postgres, "16.4".into()),
                has_database_level: true,
                database: Some("app".into()),
                manual_tx: Some(true),
                tx_limit: None,
            },
            SessionEvent::TxState {
                state: TxState::Idle,
                mode: TxMode::Manual
            }
        ]
    );
    assert_eq!(probe.log(), ["set_mode:Manual"]);

    // Manual mode: the statement opens a transaction; reported once.
    exec(&h, 1, &["insert 1", "insert 2"]);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert!(
        matches!(evs[evs.len() - 2], SessionEvent::Done { index: 0, .. }),
        "{evs:?}"
    );
    assert_eq!(
        evs.last().unwrap(),
        &SessionEvent::TxState {
            state: TxState::Open,
            mode: TxMode::Manual
        }
    );
    let evs = collect_until(
        &rx,
        |e| is_end(e, 1) && matches!(e, SessionEvent::Done { index: 1, .. }),
        TIMEOUT,
    );
    assert!(!evs
        .iter()
        .any(|e| matches!(e, SessionEvent::TxState { .. })));
    assert_quiet(&rx);

    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert_eq!(
        evs,
        [
            SessionEvent::TxDone {
                op: TxOp::Commit,
                result: Ok(())
            },
            SessionEvent::TxState {
                state: TxState::Idle,
                mode: TxMode::Manual
            }
        ]
    );

    h.send(SessionCommand::SetTxMode(TxMode::Auto));
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert_eq!(
        evs,
        [
            SessionEvent::TxDone {
                op: TxOp::SetMode,
                result: Ok(())
            },
            SessionEvent::TxState {
                state: TxState::Idle,
                mode: TxMode::Auto
            }
        ]
    );

    h.send(SessionCommand::UseDatabase("other".into()));
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::DatabaseChanged { .. }),
        TIMEOUT,
    );
    assert_eq!(
        evs,
        [
            SessionEvent::TxDone {
                op: TxOp::UseDatabase,
                result: Ok(())
            },
            SessionEvent::DatabaseChanged {
                database: Some("other".into())
            }
        ]
    );
    assert_quiet(&rx);
}

/// A `Commit` of a failed PostgreSQL transaction succeeds (the server rolls
/// it back) and comes with a warning saying so; one of an open transaction
/// does not.
#[test]
fn commit_of_a_failed_transaction_warns() {
    let rt = Runtime::new().unwrap();
    let (fake, _probe) = FakeSession::new();
    let mut tracker = Tracker::new(Product::Postgres, TxMode::Auto);
    tracker.after("BEGIN", true, false);
    tracker.after("select 1/0", false, false);
    assert_eq!(tracker.state(), TxState::Failed);
    let (h, rx) = start_fake(&rt, fake.tracker(tracker), TxMode::Auto);
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert_eq!(
        evs,
        [
            SessionEvent::TxDone {
                op: TxOp::Commit,
                result: Ok(())
            },
            SessionEvent::TxNotice(Msg::TxFailedRolledBack),
            SessionEvent::TxState {
                state: TxState::Idle,
                mode: TxMode::Auto
            }
        ]
    );
    assert_quiet(&rx);

    exec(&h, 1, &["begin"]);
    collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert!(
        !evs.iter().any(|e| matches!(e, SessionEvent::TxNotice(_))),
        "{evs:?}"
    );
    assert_quiet(&rx);
}

#[test]
fn sync_after_a_statement_reports_what_the_server_says() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let fake = fake
        .tracker(Tracker::new(Product::Mariadb, TxMode::Auto))
        .synced(SyncedState {
            tx: Some(TxState::Open),
            mode: Some(TxMode::Manual),
            database: Some("db2".into()),
        });
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    exec(&h, 1, &["call p()"]);
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::DatabaseChanged { .. }),
        TIMEOUT,
    );
    assert!(
        evs.contains(&SessionEvent::TxState {
            state: TxState::Open,
            mode: TxMode::Manual
        }),
        "{evs:?}"
    );
    assert_eq!(
        evs.last().unwrap(),
        &SessionEvent::DatabaseChanged {
            database: Some("db2".into())
        }
    );
    assert_eq!(probe.count("sync"), 1);
    // A statement that needs no sync does not ask.
    exec(&h, 2, &["select 1"]);
    collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert_quiet(&rx);
    assert_eq!(probe.count("sync"), 1);
}

/// A cancellation whose task panics is a failed request, not a dead worker:
/// the statement goes on and the session stays usable.
#[test]
fn panicking_cancel_is_a_failed_request() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake.cancel(CancelMode::Panic), TxMode::Auto);
    exec(&h, 1, &["sleep 300"]);
    wait_logged(&probe, "execute:sleep 300");
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(
        evs.iter().any(|e| matches!(
            e,
            SessionEvent::CancelFailed { error: DbError::CancelFailed(m) } if m.contains("cancel exploded")
        )),
        "{evs:?}"
    );
    assert!(
        matches!(evs.last().unwrap(), SessionEvent::Done { run_id: 1, .. }),
        "{evs:?}"
    );
    exec(&h, 2, &["select 1"]);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(is_done(evs.last().unwrap(), 2), "{evs:?}");
}

// ---------------------------------------------------------------------------
// EXPLAIN runs (scripted sessions).

fn explain(h: &SessionHandle, run_id: u64, stmts: &[&str], analyze: bool) {
    h.send(SessionCommand::Explain {
        run_id,
        statements: stmts.iter().map(|s| s.to_string()).collect(),
        analyze,
    });
}

/// The plan the worker reports for the fake's answer to `sql`.
fn parsed(sql: &str, analyze: bool) -> Box<Plan> {
    Box::new(plan::parse(fake_plan(sql, analyze)))
}

/// `Done` of an EXPLAIN: no rows, kind `Explain`.
fn is_explain_done(e: &SessionEvent, run: u64, i: usize) -> bool {
    matches!(
        e,
        SessionEvent::Done {
            run_id,
            index,
            summary: ExecSummary {
                kind: StatementKind::Explain,
                rows_affected: None,
                extra_results: 0,
            },
            rows_fetched: 0,
            ..
        } if *run_id == run && *index == i
    )
}

/// Asserts `line` was logged before `later`.
fn assert_logged_before(probe: &Probe, line: &str, later: &str) {
    let log = probe.log();
    let at = |l: &str| log.iter().position(|x| x == l);
    match (at(line), at(later)) {
        (Some(a), Some(b)) => assert!(a < b, "{line} after {later}: {log:?}"),
        _ => panic!("{line} or {later} never logged: {log:?}"),
    }
}

#[test]
fn explain_emits_started_plan_done() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    explain(&h, 1, &["select 1", "select 2"], false);
    let evs = collect_until(
        &rx,
        |e| is_explain_done(e, 1, 1) || matches!(e, SessionEvent::Failed { .. }),
        TIMEOUT,
    );
    assert_eq!(evs.len(), 6, "{evs:?}");
    for (i, sql) in ["select 1", "select 2"].into_iter().enumerate() {
        let evs = &evs[i * 3..];
        assert_eq!(
            evs[0],
            SessionEvent::Started {
                run_id: 1,
                index: i,
                sql: sql.into()
            }
        );
        assert_eq!(
            evs[1],
            SessionEvent::Plan {
                run_id: 1,
                index: i,
                plan: parsed(sql, false)
            }
        );
        assert!(is_explain_done(&evs[2], 1, i), "{evs:?}");
    }
    assert_quiet(&rx);
    // ANALYZE reaches the session; nothing is ever executed.
    explain(&h, 2, &["select 3"], true);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(
        evs.contains(&SessionEvent::Plan {
            run_id: 2,
            index: 0,
            plan: parsed("select 3", true)
        }),
        "{evs:?}"
    );
    assert!(is_explain_done(evs.last().unwrap(), 2, 0), "{evs:?}");
    assert_eq!(
        probe.log(),
        [
            "set_mode:Auto",
            "explain:select 1",
            "explained:select 1",
            "explain:select 2",
            "explained:select 2",
            "explain analyze:select 3",
            "explained:select 3",
        ]
    );
}

#[test]
fn explain_failure_skips_rest() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    explain(&h, 1, &["bad", "select 2"], false);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(
        matches!(
            &evs[..],
            [
                SessionEvent::Started { index: 0, .. },
                SessionEvent::Failed {
                    run_id: 1,
                    index: 0,
                    error: DbError::Query {
                        position: Some(0),
                        ..
                    },
                    ..
                },
            ]
        ),
        "{evs:?}"
    );
    assert_quiet(&rx);
    assert_eq!(probe.count("explain:select 2"), 0, "{:?}", probe.log());
}

#[test]
fn explain_cancel() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    explain(&h, 1, &["long", "select 2"], true);
    wait_logged(&probe, "explain analyze:long");
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    // The driver returned (undoing its wrapper) before the outcome came.
    assert_logged_before(&probe, "cancel", "explained:long");
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Failed {
                run_id: 1,
                index: 0,
                error: DbError::Cancelled,
                ..
            }
        ),
        "{evs:?}"
    );
    assert_quiet(&rx);
    assert_eq!(probe.count("explain analyze:select 2"), 0);
}

/// An EXPLAIN that ignores the `Cancel` and returns its plan anyway is
/// still cancelled, like a query: the worker waits for the driver, then
/// reports `Failed { Cancelled }` and no `Plan`.
#[test]
fn explain_cancel_ignored_reports_cancelled() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    explain(&h, 1, &["gated", "select 2"], true);
    wait_logged(&probe, "explain analyze:gated");
    h.send(SessionCommand::Cancel);
    wait_logged(&probe, "cancel");
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::Started { .. }), TIMEOUT);
    assert_eq!(evs.len(), 1, "{evs:?}");
    // Nothing is reported while the driver's call runs.
    assert_quiet(&rx);
    probe.open_gate();
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    // The call had returned (undoing its wrapper) when the outcome came.
    assert_eq!(probe.count("explained:gated"), 1, "{:?}", probe.log());
    assert!(
        matches!(
            &evs[..],
            [SessionEvent::Failed {
                run_id: 1,
                index: 0,
                error: DbError::Cancelled,
                ..
            }]
        ),
        "{evs:?}"
    );
    assert_quiet(&rx);
    assert_eq!(probe.count("explain analyze:select 2"), 0);
}

#[test]
fn execute_supersedes_explain() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    // An EXPLAIN that ignores the cancel and returns its plan anyway: the
    // worker waits for it, and it is cancelled all the same.
    explain(&h, 1, &["gated", "select 2"], true);
    wait_logged(&probe, "explain analyze:gated");
    exec(&h, 2, &["select 3"]);
    wait_logged(&probe, "cancel");
    probe.open_gate();
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(
        matches!(
            &evs[..],
            [
                SessionEvent::Started {
                    run_id: 1,
                    index: 0,
                    ..
                },
                SessionEvent::Failed {
                    run_id: 1,
                    index: 0,
                    error: DbError::Cancelled,
                    ..
                },
                SessionEvent::Started {
                    run_id: 2,
                    index: 0,
                    ..
                },
                SessionEvent::Done {
                    run_id: 2,
                    index: 0,
                    ..
                },
            ]
        ),
        "{evs:?}"
    );
    assert_logged_before(&probe, "cancel", "explained:gated");
    assert_logged_before(&probe, "explained:gated", "execute:select 3");
    assert_eq!(probe.count("explain analyze:select 2"), 0);
    // One the cancel reaches fails, and the new run follows.
    explain(&h, 3, &["long"], false);
    wait_logged(&probe, "explain:long");
    exec(&h, 4, &["select 4"]);
    let evs = collect_until(&rx, |e| is_end(e, 4), TIMEOUT);
    assert!(
        matches!(
            &evs[..],
            [
                SessionEvent::Started { run_id: 3, .. },
                SessionEvent::Failed {
                    run_id: 3,
                    error: DbError::Cancelled,
                    ..
                },
                SessionEvent::Started { run_id: 4, .. },
                SessionEvent::Done { run_id: 4, .. },
            ]
        ),
        "{evs:?}"
    );
    assert_logged_before(&probe, "explained:long", "execute:select 4");
}

#[test]
fn explain_supersedes_explain() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    explain(&h, 1, &["long"], false);
    wait_logged(&probe, "explain:long");
    explain(&h, 2, &["select 2"], true);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(
        matches!(
            &evs[..],
            [
                SessionEvent::Started { run_id: 1, .. },
                SessionEvent::Failed {
                    run_id: 1,
                    error: DbError::Cancelled,
                    ..
                },
                SessionEvent::Started { run_id: 2, .. },
                SessionEvent::Plan { run_id: 2, .. },
                SessionEvent::Done { run_id: 2, .. },
            ]
        ),
        "{evs:?}"
    );
    assert_logged_before(&probe, "explained:long", "explain analyze:select 2");
}

/// On SQLite, so that the pending page is a real `SELECT`'s.
#[test]
fn explain_supersedes_pending_page() {
    let rt = Runtime::new().unwrap();
    let (_d, path) = make_db(&rt);
    let (h, rx) = start(&rt, &path);
    exec(&h, 1, &["SELECT x FROM n ORDER BY x"]);
    let page = collect_rows(&rx, 1, PAGE_SIZE);
    assert_eq!(row_count(&page, 1), PAGE_SIZE);
    explain(&h, 2, &["SELECT x FROM n WHERE x > 5"], false);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    // The pending page is discarded quietly: nothing more for run 1.
    match &evs[..] {
        [SessionEvent::Started { run_id: 2, .. }, SessionEvent::Plan {
            run_id: 2,
            index: 0,
            plan,
        }, done] => {
            assert_eq!(plan.raw.format, plan::PlanFormat::SqliteRows);
            assert_eq!(plan.roots.len(), 1, "{plan:?}");
            assert!(is_explain_done(done, 2, 0), "{done:?}");
        }
        _ => panic!("{evs:?}"),
    }
    assert_quiet(&rx);
}

#[test]
fn explain_queues_metadata_and_tx() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    explain(&h, 1, &["gated"], false);
    wait_logged(&probe, "explain:gated");
    h.send(SessionCommand::LoadMetadata {
        generation: 4,
        request: MetadataRequest::Schemas,
    });
    h.send(SessionCommand::Commit);
    h.send(SessionCommand::FetchMore);
    h.send(SessionCommand::ConfirmAbortTx);
    // The commands are waiting before the EXPLAIN can return.
    probe.open_gate();
    let evs = collect_until(&rx, is_tx_done, TIMEOUT);
    assert!(
        matches!(
            &evs[..],
            [
                SessionEvent::Started { run_id: 1, .. },
                SessionEvent::Plan { run_id: 1, .. },
                SessionEvent::Done { run_id: 1, .. },
                SessionEvent::Metadata { generation: 4, .. },
                SessionEvent::TxDone {
                    op: TxOp::Commit,
                    result: Ok(())
                },
            ]
        ),
        "{evs:?}"
    );
    assert_logged_before(&probe, "explained:gated", "commit");
    assert_eq!(probe.count("cancel"), 0, "{:?}", probe.log());
}

#[test]
fn close_during_explain_waits_for_driver() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx) = start_fake(&rt, fake, TxMode::Auto);
    // Ignores the cancel: the session is let go only once it returned.
    explain(&h, 1, &["gated", "select 2"], true);
    wait_logged(&probe, "explain analyze:gated");
    h.send(SessionCommand::Close);
    wait_logged(&probe, "cancel");
    probe.open_gate();
    // Nothing is reported after the statement started.
    assert!(
        matches!(
            &wait_stopped(&rx)[..],
            [SessionEvent::Started {
                run_id: 1,
                index: 0,
                ..
            }]
        ),
        "{:?}",
        probe.log()
    );
    assert_logged_before(&probe, "cancel", "explained:gated");
    assert_logged_before(&probe, "explained:gated", "drop");
    assert_eq!(probe.count("explain analyze:select 2"), 0);
}

/// An EXPLAIN that never returns, with a cancel that never completes: the
/// worker gives up and drops the session (closing the connection, so the
/// server undoes what the EXPLAIN wrapped).
#[tokio::test(start_paused = true)]
async fn hung_explain_cancel_closes_connection() {
    let (fake, probe) = FakeSession::new();
    let fake = fake.cancel(CancelMode::Hang);
    let (h, rx) = spawn_fake(&tokio::runtime::Handle::current(), fake, TxMode::Auto);
    until_paused(&rx, |e| matches!(e, SessionEvent::TxState { .. })).await;
    explain(&h, 1, &["hang", "select 2"], true);
    logged_paused(&probe, "explain analyze:hang").await;
    let t0 = tokio::time::Instant::now();
    h.send(SessionCommand::Cancel);
    let (evs, at) = until_paused(&rx, |e| matches!(e, SessionEvent::Disconnected { .. })).await;
    let waited = at - t0;
    assert!(
        waited >= CANCEL_TIMEOUT && waited < CANCEL_TIMEOUT + Duration::from_millis(200),
        "{waited:?}"
    );
    assert!(
        matches!(
            &evs[..],
            [
                SessionEvent::Started { index: 0, .. },
                SessionEvent::Failed {
                    error: DbError::Cancelled,
                    ..
                },
                SessionEvent::Disconnected {
                    error: DbError::CancelTimeout,
                    tx_lost: false
                },
            ]
        ),
        "{evs:?}"
    );
    logged_paused(&probe, "drop").await;
    assert_eq!(probe.count("explain analyze:select 2"), 0);
}

#[test]
fn latest_run_sent_while_connecting_wins_whatever_its_kind() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx, release) = spawn_connecting(&rt, fake);
    exec(&h, 1, &["select 1"]);
    explain(&h, 2, &["select 2"], false);
    assert_quiet(&rx);
    release.send(()).unwrap();
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(
        matches!(evs.last().unwrap(), SessionEvent::Done { run_id: 2, .. }),
        "{evs:?}"
    );
    assert_eq!(
        probe.log(),
        ["set_mode:Auto", "explain:select 2", "explained:select 2"]
    );
    let (fake, probe) = FakeSession::new();
    let (h, rx, release) = spawn_connecting(&rt, fake);
    explain(&h, 1, &["select 1"], false);
    exec(&h, 2, &["select 2"]);
    assert_quiet(&rx);
    release.send(()).unwrap();
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(
        matches!(evs.last().unwrap(), SessionEvent::Done { run_id: 2, .. }),
        "{evs:?}"
    );
    assert_eq!(probe.log(), ["set_mode:Auto", "execute:select 2"]);
}

// ---------------------------------------------------------------------------
// Commands sent while the session is connecting.

/// Spawns a worker whose connect hangs until `release` fires (or forever,
/// when it is dropped), then opens `fake`.
fn spawn_connecting(
    rt: &Runtime,
    fake: FakeSession,
) -> (SessionHandle, Events, tokio::sync::oneshot::Sender<()>) {
    let (tx, rx) = mpsc::channel();
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    let open =
        move || -> futures_util::future::BoxFuture<'static, Result<Box<dyn Session>, DbError>> {
            Box::pin(async move {
                if wait.await.is_err() {
                    std::future::pending::<()>().await;
                }
                Ok(Box::new(fake) as Box<dyn Session>)
            })
        };
    let h = spawn_session_with(rt.handle(), ID, open, tab_start(TxMode::Auto), tx);
    (h, rx, release)
}

#[test]
fn cancel_while_connecting_gives_up_the_attempt() {
    let rt = Runtime::new().unwrap();
    let (fake, _probe) = FakeSession::new();
    let (h, rx, _release) = spawn_connecting(&rt, fake);
    exec(&h, 1, &["select 1"]);
    assert_quiet(&rx);
    let t = Instant::now();
    h.send(SessionCommand::Cancel);
    let evs = wait_stopped(&rx);
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert_eq!(evs, [SessionEvent::ConnectFailed(DbError::Cancelled)]);
}

#[test]
fn close_or_dropped_handles_while_connecting_stop_the_worker() {
    let rt = Runtime::new().unwrap();
    let (fake, _probe) = FakeSession::new();
    let (h, rx, _release) = spawn_connecting(&rt, fake);
    h.send(SessionCommand::Close);
    assert_eq!(
        wait_stopped(&rx),
        [SessionEvent::ConnectFailed(DbError::Cancelled)]
    );
    let (fake, _probe) = FakeSession::new();
    let (h, rx, _release) = spawn_connecting(&rt, fake);
    drop(h);
    assert_eq!(
        wait_stopped(&rx),
        [SessionEvent::ConnectFailed(DbError::Cancelled)]
    );
}

#[test]
fn commands_sent_while_connecting_run_once_connected() {
    let rt = Runtime::new().unwrap();
    let (fake, probe) = FakeSession::new();
    let (h, rx, release) = spawn_connecting(&rt, fake);
    exec(&h, 1, &["select 1"]);
    h.send(SessionCommand::FetchMore);
    h.send(SessionCommand::UseDatabase("other".into()));
    h.send(SessionCommand::ConfirmAbortTx);
    exec(&h, 2, &["select 2"]);
    h.send(SessionCommand::Commit);
    assert_quiet(&rx);
    release.send(()).unwrap();
    let commit = |e: &SessionEvent| {
        matches!(
            e,
            SessionEvent::TxDone {
                op: TxOp::Commit,
                ..
            }
        )
    };
    let evs: Vec<_> = collect_until(&rx, commit, TIMEOUT)
        .into_iter()
        .filter(|e| !matches!(e, SessionEvent::TxState { .. }))
        .collect();
    // In the order sent, the commit sent after the latest run last.
    assert!(
        matches!(
            &evs[..],
            [
                SessionEvent::Connected { .. },
                SessionEvent::TxDone {
                    op: TxOp::UseDatabase,
                    result: Ok(())
                },
                SessionEvent::DatabaseChanged { .. },
                SessionEvent::Started { run_id: 2, .. },
                SessionEvent::Done { run_id: 2, .. },
                SessionEvent::TxDone {
                    op: TxOp::Commit,
                    result: Ok(())
                },
            ]
        ),
        "{evs:?}"
    );
    assert_eq!(probe.count("execute:select 1"), 0);
    assert_eq!(
        probe.log(),
        ["set_mode:Auto", "use:other", "execute:select 2", "commit"]
    );
}

/// A worker on the fake server at `host` (kind `kind`, no tunnel).
fn start_fake_server(rt: &Runtime, kind: DriverKind, host: &str) -> (SessionHandle, Events) {
    let (tx, rx) = mpsc::channel();
    let h = spawn(rt, fake_cfg(kind, host), tx);
    collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    (h, rx)
}

/// What was approved for a database runs there or not at all, whatever was sent before it: the
/// session answers where it is when its turn comes, and compares then.
#[test]
fn an_approved_statement_runs_only_in_its_database() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-approved";
    let (moves, rows) = (
        Arc::new(tokio::sync::Notify::new()),
        vec![vec![Value::Int(1)]; 600],
    );
    let server = register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host)
            .databases(&["app", "crm"])
            .hold_state(moves.clone())
            .respond(
                "select many",
                FakeExec::Rows {
                    columns: vec!["a".into()],
                    rows,
                },
            ),
    );
    let (h, rx) = start_fake_server(&rt, DriverKind::Mysql, host);
    let approved = |run_id, database: &str| SessionCommand::ExecuteIn {
        run_id,
        statement: format!("drop table t{run_id}"),
        wanted: Wanted::Exactly(Some(database.into())),
    };
    let located = |id, database: &str| SessionEvent::Located {
        id,
        place: Place::In(Some(database.into())),
    };
    let elsewhere = |run_id, database: &str| SessionEvent::Elsewhere {
        run_id,
        place: Place::In(Some(database.into())),
    };
    // Behind a `use` whose outcome is not known yet.
    exec(&h, 1, &["use crm"]);
    collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    h.send(SessionCommand::Locate { id: 7 });
    assert_quiet(&rx);
    moves.notify_one();
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::Located { .. }), TIMEOUT);
    let moved = SessionEvent::DatabaseChanged {
        database: Some("crm".into()),
    };
    assert_eq!(evs, [moved, located(7, "crm")]);
    // The yes was for another one: neither `Started` nor an end of its own.
    h.send(approved(2, "app"));
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::Elsewhere { .. }),
        TIMEOUT,
    );
    assert_eq!(evs, [elsewhere(2, "crm")]);
    h.send(approved(3, "crm"));
    collect_until(&rx, |e| is_end(e, 3), TIMEOUT);
    // A `USE` in the queue counts too.
    h.send(SessionCommand::UseDatabase("app".into()));
    h.send(approved(4, "crm"));
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::Elsewhere { .. }),
        TIMEOUT,
    );
    assert_eq!(evs.last(), Some(&elsewhere(4, "app")));
    // A result nobody reads on does not hold the answer back.
    exec(&h, 5, &["select many"]);
    collect_until(&rx, |e| matches!(e, SessionEvent::Rows { .. }), TIMEOUT);
    h.send(SessionCommand::Locate { id: 8 });
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::Located { .. }), TIMEOUT);
    assert_eq!(evs.last(), Some(&located(8, "app")));
    let ran = server.executed_in().into_iter();
    let dropped: Vec<_> = ran.filter(|(_, sql)| sql.starts_with("drop")).collect();
    assert_eq!(dropped, [(Some("crm".into()), "drop table t3".to_string())]);
}

/// After a `use` whose outcome the server did not tell, nobody knows where the session is: it
/// asks again before it answers, and while there is no answer nothing approved runs, whatever
/// database it was for.
#[test]
fn an_approved_statement_does_not_run_in_a_database_that_is_not_known() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-approved-unknown";
    let server = register_fake(
        DriverKind::Mysql,
        FakeBehaviour::new(host)
            .databases(&["app", "crm"])
            .fail_state_reads(0..5),
    );
    let (h, rx) = start_fake_server(&rt, DriverKind::Mysql, host);
    let approved = |run_id, database: Option<&str>| SessionCommand::ExecuteIn {
        run_id,
        statement: format!("drop table t{run_id}"),
        wanted: Wanted::Exactly(database.map(str::to_string)),
    };
    // The first read, right after the statement.
    exec(&h, 1, &["use crm"]);
    let of_database = |e: &SessionEvent| matches!(e, SessionEvent::DatabaseChanged { .. });
    let evs = collect_until(&rx, of_database, TIMEOUT);
    let unknown = SessionEvent::DatabaseChanged { database: None };
    assert_eq!(evs.last(), Some(&unknown));
    // The second one, the third, the fourth and the fifth.
    h.send(SessionCommand::Locate { id: 7 });
    h.send(approved(2, Some("app")));
    h.send(approved(3, None));
    h.send(SessionCommand::ExecuteIn {
        run_id: 5,
        statement: "drop table t5".into(),
        wanted: Wanted::Known,
    });
    let untold = || {
        let message = "the server does not say".into();
        Place::Unknown(DbError::Query {
            message,
            position: None,
        })
    };
    let elsewhere = |run_id| SessionEvent::Elsewhere {
        run_id,
        place: untold(),
    };
    let evs = collect_until(&rx, |e| *e == elsewhere(5), TIMEOUT);
    let located = |id, place| SessionEvent::Located { id, place };
    let first = located(7, untold());
    assert_eq!(evs, [first, elsewhere(2), elsewhere(3), elsewhere(5)]);
    // Then the server tells.
    h.send(SessionCommand::Locate { id: 8 });
    let in_crm = located(8, Place::In(Some("crm".into())));
    let evs = collect_until(&rx, |e| *e == in_crm, TIMEOUT);
    let known = SessionEvent::DatabaseChanged {
        database: Some("crm".into()),
    };
    assert_eq!(evs, [known, in_crm]);
    h.send(approved(4, Some("crm")));
    collect_until(&rx, |e| is_end(e, 4), TIMEOUT);
    h.send(SessionCommand::ExecuteIn {
        run_id: 6,
        statement: "drop table t6".into(),
        wanted: Wanted::Known,
    });
    collect_until(&rx, |e| is_end(e, 6), TIMEOUT);
    let ran = server.executed_in().into_iter();
    let dropped: Vec<_> = ran.filter(|(_, sql)| sql.starts_with("drop")).collect();
    let in_crm = |n| (Some("crm".to_string()), format!("drop table t{n}"));
    assert_eq!(dropped, [in_crm(4), in_crm(6)]);
}

/// A connection of `kind` to the fake server at `host`.
fn fake_cfg(kind: DriverKind, host: &str) -> ConnectionConfig {
    ConnectionConfig {
        id: host.into(),
        name: host.into(),
        group: None,
        kind,
        production: false,
        transactions: TxDefault::Default,
        ai_notice_accepted: false,
        ai_notice_accepted_for: Vec::new(),
        params: ConnectionParams::Network {
            host: host.into(),
            port: 5432,
            user: "u".into(),
            database: Some("app".into()),
            password: PasswordMode::None,
            tls: TlsMode::Prefer,
            tls_ca: None,
            ssh: None,
            docker: None,
            mongo: None,
        },
    }
}

/// A `read_only` spec reaches the driver as the target's `read_only`; a
/// normal spec does not.
#[test]
fn read_only_spec_reaches_the_driver() {
    let rt = Runtime::new().unwrap();
    for read_only in [true, false] {
        let host = format!("fake://worker-read-only-{read_only}");
        let server = register_fake(DriverKind::Postgres, FakeBehaviour::new(&host));
        let (tx, rx) = mpsc::channel();
        let spec = SessionSpec {
            config: fake_cfg(DriverKind::Postgres, &host),
            database: None,
            ctx: ctx(Path::new("/nonexistent/dbtui-tests")),
            timeout: Duration::from_secs(10),
            mode: TxMode::Auto,
            read_only,
            agent: false,
        };
        let _h = spawn_session(rt.handle(), ID, spec, tx);
        collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
        assert_eq!(server.connections(), 1);
        assert_eq!(server.read_only_seen(), read_only);
    }
    // A read-only session takes no manual transactions.
    let host = "fake://worker-read-only-manual";
    register_fake(DriverKind::Postgres, FakeBehaviour::new(host));
    let (tx, rx) = mpsc::channel();
    let spec = SessionSpec {
        config: fake_cfg(DriverKind::Postgres, host),
        database: None,
        ctx: ctx(Path::new("/nonexistent/dbtui-tests")),
        timeout: Duration::from_secs(10),
        mode: TxMode::Manual,
        read_only: true,
        agent: false,
    };
    let _h = spawn_session(rt.handle(), ID, spec, tx);
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::ConnectFailed(_)),
        TIMEOUT,
    );
    assert!(
        matches!(
            evs.last(),
            Some(SessionEvent::ConnectFailed(DbError::Unsupported(_)))
        ),
        "{evs:?}"
    );
}

fn next_metadata(rx: &Events) -> (MetadataRequest, Result<MetadataResponse, DbError>) {
    let evs = collect_until(rx, |e| matches!(e, SessionEvent::Metadata { .. }), TIMEOUT);
    match evs.into_iter().last() {
        Some(SessionEvent::Metadata {
            request, result, ..
        }) => (request, result),
        other => panic!("{other:?}"),
    }
}

#[test]
fn columns_and_search_path_requests() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-columns-search-path";
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .columns("public", "users", &[("id", "integer"), ("name", "text")])
            .columns("public", "accounts", &[("id", "uuid")])
            .search_path(&["app", "public"]),
    );
    let (h, rx) = start_fake_server(&rt, DriverKind::Postgres, host);

    h.send(SessionCommand::LoadMetadata {
        generation: 0,
        request: MetadataRequest::SearchPath,
    });
    let (request, result) = next_metadata(&rx);
    assert_eq!(request, MetadataRequest::SearchPath);
    assert_eq!(
        result,
        Ok(MetadataResponse::SearchPath(vec![
            "app".into(),
            "public".into()
        ]))
    );

    let ask = MetadataRequest::Columns {
        schema: "public".into(),
    };
    h.send(SessionCommand::LoadMetadata {
        generation: 0,
        request: ask.clone(),
    });
    let (request, result) = next_metadata(&rx);
    assert_eq!(request, ask);
    let Ok(MetadataResponse::Columns { schema, columns }) = result else {
        panic!("{result:?}");
    };
    assert_eq!(schema, "public");
    let shape: Vec<_> = columns
        .iter()
        .map(|t| {
            (
                t.table.as_str(),
                t.columns
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    // Ordered by table name, whatever the order they were declared in.
    assert_eq!(
        shape,
        [("accounts", vec!["id"]), ("users", vec!["id", "name"])]
    );
    assert_eq!(columns[1].columns[1].type_name, "text");
    assert_eq!(
        server.metadata_requests(),
        [MetadataRequest::SearchPath, ask]
    );
}

#[test]
fn fake_server_defaults_and_hold() {
    let rt = Runtime::new().unwrap();
    for (kind, host, want) in [
        (
            DriverKind::Postgres,
            "fake://worker-default-path-pg",
            vec!["public"],
        ),
        (DriverKind::Mysql, "fake://worker-default-path-my", vec![]),
    ] {
        register_fake(kind, FakeBehaviour::new(host));
        let (h, rx) = start_fake_server(&rt, kind, host);
        h.send(SessionCommand::LoadMetadata {
            generation: 0,
            request: MetadataRequest::SearchPath,
        });
        let (_, result) = next_metadata(&rx);
        assert_eq!(
            result,
            Ok(MetadataResponse::SearchPath(
                want.iter().map(|s| s.to_string()).collect()
            ))
        );
    }

    // `meta_hold` keeps every answer back until one signal per answer.
    let host = "fake://worker-meta-hold";
    let hold = Arc::new(tokio::sync::Notify::new());
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host).meta_hold(hold.clone()),
    );
    let (h, rx) = start_fake_server(&rt, DriverKind::Postgres, host);
    h.send(SessionCommand::LoadMetadata {
        generation: 0,
        request: MetadataRequest::Schemas,
    });
    assert_quiet(&rx);
    assert_eq!(server.metadata_requests(), [MetadataRequest::Schemas]);
    hold.notify_one();
    let (request, _) = next_metadata(&rx);
    assert_eq!(request, MetadataRequest::Schemas);
}

#[test]
fn metadata_echoes_generation() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-meta-generation";
    let hold = Arc::new(tokio::sync::Notify::new());
    register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .search_path(&["public"])
            .meta_hold(hold.clone()),
    );
    let (h, rx) = start_fake_server(&rt, DriverKind::Postgres, host);
    // Queued answers keep their own generation, in order.
    h.send(SessionCommand::LoadMetadata {
        generation: 7,
        request: MetadataRequest::Schemas,
    });
    h.send(SessionCommand::LoadMetadata {
        generation: 3,
        request: MetadataRequest::SearchPath,
    });
    let mut seen = Vec::new();
    for _ in 0..2 {
        hold.notify_one();
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::Metadata { .. }), TIMEOUT);
        match evs.into_iter().last() {
            Some(SessionEvent::Metadata {
                generation,
                request,
                result,
            }) => {
                assert!(result.is_ok(), "{result:?}");
                seen.push((generation, request));
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(
        seen,
        [
            (7, MetadataRequest::Schemas),
            (3, MetadataRequest::SearchPath)
        ]
    );
}

/// The `db::testing` fake answers EXPLAINs as scripted, records them, and
/// runs one until the worker's cancel reaches it.
#[test]
fn fake_server_explains_as_scripted() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-explain";
    let raw = RawPlan {
        format: plan::PlanFormat::SqliteRows,
        text: "2|0|SCAN t\n3|0|SEARCH u".into(),
        analyzed: false,
        notes: Vec::new(),
    };
    let gate = Arc::new(tokio::sync::Notify::new());
    let server = register_fake(
        DriverKind::Postgres,
        FakeBehaviour::new(host)
            .plan("select t", FakePlan::Plan(raw.clone()))
            .plan(
                "select nope",
                FakePlan::Fail(DbError::Query {
                    message: "no such column".into(),
                    position: Some(7),
                }),
            )
            .plan("select slow", FakePlan::UntilCancelled)
            .plan("select gated", FakePlan::Gated(gate.clone())),
    );
    let (h, rx) = start_fake_server(&rt, DriverKind::Postgres, host);
    explain(&h, 1, &["select t;", "select 2"], true);
    let evs = collect_until(&rx, |e| is_explain_done(e, 1, 1), TIMEOUT);
    assert!(
        evs.contains(&SessionEvent::Plan {
            run_id: 1,
            index: 0,
            plan: Box::new(plan::parse(raw)),
        }),
        "{evs:?}"
    );
    explain(&h, 2, &["select nope"], false);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Failed {
                error: DbError::Query {
                    position: Some(7),
                    ..
                },
                ..
            }
        ),
        "{evs:?}"
    );
    explain(&h, 3, &["select slow"], true);
    collect_until(&rx, |e| matches!(e, SessionEvent::Started { .. }), TIMEOUT);
    assert_quiet(&rx);
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 3), TIMEOUT);
    assert!(
        matches!(
            evs.last().unwrap(),
            SessionEvent::Failed {
                error: DbError::Cancelled,
                ..
            }
        ),
        "{evs:?}"
    );
    explain(&h, 4, &["select gated"], false);
    collect_until(&rx, |e| matches!(e, SessionEvent::Started { .. }), TIMEOUT);
    assert_quiet(&rx);
    gate.notify_one();
    let evs = collect_until(&rx, |e| is_end(e, 4), TIMEOUT);
    assert!(is_explain_done(evs.last().unwrap(), 4, 0), "{evs:?}");
    assert_eq!(
        server.explained(),
        [
            ("select t".to_string(), true),
            ("select 2".to_string(), true),
            ("select nope".to_string(), false),
            ("select slow".to_string(), true),
            ("select gated".to_string(), false),
        ]
    );
    assert!(server.executed().is_empty(), "{:?}", server.executed());
}

/// A MongoDB cursor followed by another statement delivers its first page
/// and is cut there: the session stops reading, the cursor is closed and
/// its generation's operations are killed, and the next statement runs.
#[test]
fn mongo_cursor_that_is_not_last_is_cut_after_the_first_page() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-cut";
    let server = register_fake_docs(FakeDocs::new(host).collection(
        "test",
        "big",
        (0..1200).map(|i| bson::doc! {"_id": i}).collect(),
    ));
    let mut cfg = fake_cfg(DriverKind::Mongodb, host);
    if let ConnectionParams::Network { database, user, .. } = &mut cfg.params {
        // No database: the session starts on `test`, as mongosh does.
        *database = None;
        user.clear();
    }
    let (tx, rx) = mpsc::channel();
    let h = spawn(&rt, cfg, tx);
    collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    exec(&h, 1, &["db.big.find()", "1"]);
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::Done { index: 1, .. }),
        TIMEOUT,
    );
    let done0 = evs
        .iter()
        .position(|e| matches!(e, SessionEvent::Done { index: 0, .. }))
        .expect("Done 0");
    match &evs[done0] {
        SessionEvent::Done {
            run_id: 1,
            summary,
            rows_fetched,
            ..
        } => {
            assert_eq!(summary.kind, StatementKind::Select);
            assert_eq!(summary.rows_affected, None);
            assert_eq!(*rows_fetched, PAGE_SIZE as u64);
        }
        other => panic!("{other:?}"),
    }
    // Exactly the first page, never marked complete (more documents exist).
    assert_eq!(row_count(&evs[..done0], 1), PAGE_SIZE);
    assert_eq!(last_complete(&evs[..done0]), Some(false));
    // The second statement ran.
    assert_eq!(
        all_rows(&evs[done0..], 1),
        vec![vec![Value::Int(1)]],
        "{evs:?}"
    );
    // The cursor was closed, and the cut killed the operations of its generation.
    assert_eq!(server.ops(), ["find test.big", "close test.big"]);
    assert_eq!(server.killed(), [server.comments()[0].clone()]);
    assert_quiet(&rx);
}

// ---------------------------------------------------------------------------
// Manual transactions on MongoDB.

/// What to open on the MongoDB server at `host`, on `test`, as an editor tab does, in `mode`.
fn mongo_tab(host: &str, mode: TxMode) -> SessionSpec {
    let mut config = fake_cfg(DriverKind::Mongodb, host);
    if let ConnectionParams::Network { database, user, .. } = &mut config.params {
        *database = None;
        user.clear();
    }
    SessionSpec {
        config,
        database: None,
        ctx: ConnectContext {
            attended: true,
            ..ctx(Path::new("/nonexistent/dbtui-tests"))
        },
        timeout: Duration::from_secs(10),
        mode,
        read_only: false,
        agent: false,
    }
}

/// The agent's session on the MongoDB server at `host`.
fn mongo_agent(host: &str, read_only: bool) -> SessionSpec {
    let tab = mongo_tab(host, TxMode::Auto);
    SessionSpec::agent(tab.config, None, read_only, tab.ctx, tab.timeout)
}

/// Spawns a worker on `spec`; what it reports until its session is open.
fn open_spec(rt: &Runtime, spec: SessionSpec) -> (SessionHandle, Events, Vec<SessionEvent>) {
    let (tx, rx) = mpsc::channel();
    let h = spawn_session(rt.handle(), ID, spec, tx);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    (h, rx, evs)
}

/// What a session on a MongoDB server reports once open; `manual_tx` as in
/// [`SessionEvent::Connected`].
fn mongo_opened(manual_tx: Option<bool>, mode: TxMode) -> [SessionEvent; 2] {
    [
        SessionEvent::Connected {
            version: ServerVersion::new(Product::Mongodb, "8.0.4".into()),
            has_database_level: false,
            database: Some("test".into()),
            manual_tx,
            tx_limit: (manual_tx == Some(true)).then_some(Duration::from_secs(60)),
        },
        tx_state(TxState::Idle, mode),
    ]
}

fn tx_state(state: TxState, mode: TxMode) -> SessionEvent {
    SessionEvent::TxState { state, mode }
}

/// A replica set at `host` with 1200 documents in `test.big`, and a tab on it in manual mode.
fn mongo_manual(rt: &Runtime, host: &str) -> (FakeDocsServer, SessionHandle, Events) {
    let big = (0..1200).map(|i| bson::doc! {"_id": i}).collect();
    let docs = FakeDocs::new(host)
        .replica_set()
        .collection("test", "big", big);
    let server = register_fake_docs(docs);
    let (h, rx, evs) = open_spec(rt, mongo_tab(host, TxMode::Manual));
    assert_eq!(evs, mongo_opened(Some(true), TxMode::Manual));
    (server, h, rx)
}

/// Runs `scripts`, the last of which ends in a cursor over `test.big`, until its first page is
/// full and it waits.
fn mongo_page(h: &SessionHandle, rx: &Events, scripts: &[&str]) {
    let last = scripts.len() as u64;
    for (run, script) in (1..).zip(scripts) {
        exec(h, run, &[script]);
        if run == last {
            collect_rows(rx, run, PAGE_SIZE);
            assert_quiet(rx);
        } else {
            collect_until(rx, |e| is_done(e, run), TIMEOUT);
        }
    }
}

/// The two ways a page comes to wait in a transaction with one document inserted: an earlier
/// statement opened it, or the one with the page did.
const PAGE_IN_TX: [&[&str]; 2] = [
    &["db.c.insertOne({_id: 1})", "db.big.find()"],
    &["db.c.insertOne({_id: 1}); db.big.find()"],
];

const IDLE_MANUAL: SessionEvent = SessionEvent::TxState {
    state: TxState::Idle,
    mode: TxMode::Manual,
};

fn run_9(script: &str) -> SessionCommand {
    SessionCommand::Execute {
        run_id: 9,
        statements: vec![script.into()],
    }
}

fn is_commit(e: &SessionEvent) -> bool {
    matches!(
        e,
        SessionEvent::TxDone {
            op: TxOp::Commit,
            ..
        }
    )
}

#[test]
fn a_tab_on_a_standalone_opens_in_autocommit() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-standalone";
    let server = register_fake_docs(FakeDocs::new(host));
    let (h, rx, evs) = open_spec(&rt, mongo_tab(host, TxMode::Manual));
    assert_eq!(evs, mongo_opened(Some(false), TxMode::Auto));
    // It writes at once.
    exec(&h, 1, &["db.c.insertOne({_id: 1})"]);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(is_done(evs.last().unwrap(), 1), "{evs:?}");
    assert_eq!(server.ops(), ["insertOne test.c"]);
    assert_quiet(&rx);
    // Asking for the manual mode later says why not, and changes nothing.
    h.send(SessionCommand::SetTxMode(TxMode::Manual));
    let evs = collect_until(&rx, is_tx_done, TIMEOUT);
    let why = "transactions on a standalone MongoDB server";
    assert_eq!(
        evs,
        [SessionEvent::TxDone {
            op: TxOp::SetMode,
            result: Err(DbError::Unsupported(why)),
        }]
    );
    assert_quiet(&rx);
}

/// A server with transactions says so in either mode, and the tab opens in the one asked for.
#[test]
fn a_tab_on_a_replica_set_opens_in_the_mode_asked_for() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-replica";
    register_fake_docs(FakeDocs::new(host).replica_set());
    for mode in [TxMode::Auto, TxMode::Manual] {
        let (_h, _rx, evs) = open_spec(&rt, mongo_tab(host, mode));
        assert_eq!(evs, mongo_opened(Some(true), mode));
    }
}

/// Spawns a worker on `spec`, whose session does not open; why.
fn open_fails(rt: &Runtime, spec: SessionSpec) -> DbError {
    let (tx, rx) = mpsc::channel();
    let _h = spawn_session(rt.handle(), ID, spec, tx);
    let mut evs = wait_stopped(&rx);
    match (evs.pop(), &evs[..]) {
        (Some(SessionEvent::ConnectFailed(e)), []) => e,
        (last, before) => panic!("{before:?} {last:?}"),
    }
}

/// A server that does not know the question (MongoDB before 4.4.2 has no `hello`) opens a tab in
/// autocommit, which does not need the answer. One that asked for manual mode does not write at
/// once instead: not knowing is not a no.
#[test]
fn a_tab_opens_without_the_answer_about_transactions_only_in_autocommit() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-no-hello";
    let unknown = DbError::Query {
        message: "no such command: 'hello'".into(),
        position: None,
    };
    register_fake_docs(FakeDocs::new(host).fail_tx_support(unknown.clone()));
    let (h, rx, evs) = open_spec(&rt, mongo_tab(host, TxMode::Auto));
    assert_eq!(evs, mongo_opened(None, TxMode::Auto));
    exec(&h, 1, &["db.c.insertOne({_id: 1})"]);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(is_done(evs.last().unwrap(), 1), "{evs:?}");
    assert_eq!(open_fails(&rt, mongo_tab(host, TxMode::Manual)), unknown);
    assert_eq!(open_fails(&rt, mongo_agent(host, false)), unknown);

    // A lost connection is lost for both.
    let host = "fake://worker-mongo-lost-hello";
    let lost = DbError::ConnectionLost("gone".into());
    register_fake_docs(FakeDocs::new(host).fail_tx_support(lost.clone()));
    for mode in [TxMode::Auto, TxMode::Manual] {
        assert_eq!(open_fails(&rt, mongo_tab(host, mode)), lost);
    }
}

/// The question waits for as long as a connection does, and then counts as failed.
#[test]
fn the_question_about_transactions_has_the_connect_timeout() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-held-hello";
    register_fake_docs(FakeDocs::new(host).hold_tx_support());
    let held = |mode, timeout| SessionSpec {
        timeout,
        ..mongo_tab(host, mode)
    };
    let short = Duration::from_millis(200);
    let (h, rx, evs) = open_spec(&rt, held(TxMode::Auto, short));
    assert_eq!(evs, mongo_opened(None, TxMode::Auto));
    // It is asked again when somebody wants the manual mode, no longer than that, and the
    // session goes on.
    h.send(SessionCommand::SetTxMode(TxMode::Manual));
    exec(&h, 1, &["db.c.insertOne({_id: 1})"]);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    let refused = SessionEvent::TxDone {
        op: TxOp::SetMode,
        result: Err(DbError::Timeout),
    };
    assert_eq!(evs[0], refused);
    assert!(is_done(evs.last().unwrap(), 1), "{evs:?}");
    let state = |e: &SessionEvent| matches!(e, SessionEvent::TxState { .. });
    assert!(!evs.iter().any(state), "{evs:?}");
    let failed = open_fails(&rt, held(TxMode::Manual, short));
    assert_eq!(failed, DbError::Timeout);
    // A cancel gives it up at once.
    let (tx, rx) = mpsc::channel();
    let spec = held(TxMode::Manual, Duration::from_secs(60));
    let h = spawn_session(rt.handle(), ID, spec, tx);
    assert_quiet(&rx);
    h.send(SessionCommand::Cancel);
    let cancelled = SessionEvent::ConnectFailed(DbError::Cancelled);
    assert_eq!(wait_stopped(&rx), [cancelled]);
}

#[test]
fn the_agent_never_falls_back_to_autocommit() {
    let rt = Runtime::new().unwrap();
    let standalone = "fake://worker-mongo-agent-standalone";
    let replica = "fake://worker-mongo-agent-replica";
    let servers = [
        register_fake_docs(FakeDocs::new(standalone)),
        register_fake_docs(FakeDocs::new(replica).replica_set()),
    ];
    // Without transactions it does not open, and says what to do.
    let (tx, rx) = mpsc::channel();
    let h = spawn_session(rt.handle(), ID, mongo_agent(standalone, false), tx);
    exec(&h, 1, &["db.c.insertOne({_id: 1})"]);
    let why = "writes by the AI agent on a standalone MongoDB server, which has no \
               transactions; use its read-only mode";
    let failed = SessionEvent::ConnectFailed(DbError::Unsupported(why));
    assert_eq!(wait_stopped(&rx), [failed]);
    // With them, what it writes waits in one.
    let (h, rx, evs) = open_spec(&rt, mongo_agent(replica, false));
    assert_eq!(evs, mongo_opened(Some(true), TxMode::Manual));
    exec(&h, 1, &["db.c.insertOne({_id: 1})"]);
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(is_done(evs.last().unwrap(), 1), "{evs:?}");
    assert_eq!(servers[1].ops(), ["begin", "insertOne test.c"]);
    // The one that only reads opens on either, and has no manual mode.
    for host in [standalone, replica] {
        let (_h, _rx, evs) = open_spec(&rt, mongo_agent(host, true));
        assert_eq!(evs, mongo_opened(Some(false), TxMode::Auto));
    }
    assert!(servers[0].ops().is_empty());
}

/// The question of the agent's session says what becomes of the transaction.
#[test]
fn a_question_about_leaving_the_transaction_says_so() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-agent-asks";
    let server = register_fake_docs(FakeDocs::new(host).replica_set());
    let (h, rx, _) = open_spec(&rt, mongo_agent(host, false));
    let mut run_id = 0;
    let mut ask = |js: &str, allow| {
        run_id += 1;
        exec(&h, run_id, &[js]);
        let is_question = |e: &SessionEvent| matches!(e, SessionEvent::ConfirmOp { .. });
        let evs = collect_until(&rx, is_question, TIMEOUT);
        let Some(SessionEvent::ConfirmOp {
            question,
            leaves_tx,
            saves_earlier,
            ..
        }) = evs.last()
        else {
            panic!("{evs:?}");
        };
        h.send(SessionCommand::ConfirmOpAnswer {
            run_id,
            question: *question,
            allow,
        });
        collect_until(&rx, |e| is_end(e, run_id), TIMEOUT);
        (*leaves_tx, *saves_earlier)
    };
    assert_eq!(ask("db.c.createIndex({a: 1})", true), (true, false));
    let js = "db.c.insertOne({_id: 1}); db.c.createIndex({b: 1})";
    assert_eq!(ask(js, true), (true, true));
    assert_eq!(server.docs("test", "c").len(), 1);
}

/// The log of a statement's writes comes before it runs, so it is there when the session never
/// says anything more: here the operation after an accepted commit hangs, and so does its cancel.
#[test]
fn the_log_of_the_writes_outlives_the_session() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-log";
    let docs = FakeDocs::new(host)
        .replica_set()
        .hold_write("test", "c", 2)
        .kill_ops_after("never");
    register_fake_docs(docs);
    let (h, rx, _) = open_spec(&rt, mongo_agent(host, false));
    exec(
        &h,
        1,
        &["db.c.insertOne({_id: 1}); db.c.createIndex({a: 1})"],
    );
    let evs = collect_until(
        &rx,
        |e| matches!(e, SessionEvent::ConfirmOp { .. }),
        TIMEOUT,
    );
    let Some(SessionEvent::Writes { run_id: 1, log }) = evs.get(1).cloned() else {
        panic!("{evs:?}");
    };
    let Some(SessionEvent::ConfirmOp { question, .. }) = evs.last().cloned() else {
        panic!("{evs:?}");
    };
    h.send(SessionCommand::ConfirmOpAnswer {
        run_id: 1,
        question,
        allow: true,
    });
    let started = Instant::now();
    while log.read().writes.len() < 2 {
        assert!(started.elapsed() < TIMEOUT);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.send(SessionCommand::Cancel);
    let gone = |e: &SessionEvent| matches!(e, SessionEvent::Disconnected { .. });
    collect_until(&rx, gone, CANCEL_TIMEOUT + TIMEOUT);
    let log = log.read();
    assert_eq!(log.txs, [TxFate::Committed]);
    let known: Vec<_> = log.writes.iter().map(|w| (w.tx, w.outcome)).collect();
    assert_eq!(
        known,
        [(Some(0), Outcome::Done), (None, Outcome::Unanswered)]
    );
}

/// An agent's session whose script `js` reads `test.big`, with the first 300 rows delivered and
/// the batch after them on its way: a page that is not full.
fn mongo_partial_page(
    rt: &Runtime,
    host: &str,
    js: &str,
) -> (FakeDocsServer, SessionHandle, Events) {
    let big = (0..1200).map(|i| bson::doc! {"_id": i}).collect();
    let docs = FakeDocs::new(host)
        .collection("test", "big", big)
        .replica_set()
        .hold_batch("test", "big", 4);
    let server = register_fake_docs(docs);
    let (h, rx, _) = open_spec(rt, mongo_agent(host, false));
    exec(&h, 1, &[js]);
    collect_rows(&rx, 1, 300);
    let started = Instant::now();
    while server.batches_asked("test.big") < 4 {
        assert!(started.elapsed() < TIMEOUT);
        std::thread::sleep(Duration::from_millis(5));
    }
    (server, h, rx)
}

const WRITES_AND_READS: &str = "{ db.c.insertOne({_id: 1}); db.big.find() }";

/// Stopping a result that is enough waits for the batch on its way, and says how the statement
/// left the transaction before it says that it ended.
#[test]
fn stopping_the_reading_keeps_the_transaction() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-stop-reading";
    let (server, h, rx) = mongo_partial_page(&rt, host, WRITES_AND_READS);
    // Another run's.
    h.send(SessionCommand::StopReading { run_id: 7 });
    assert_quiet(&rx);
    h.send(SessionCommand::StopReading { run_id: 1 });
    let evs = collect_until(&rx, |_| true, TIMEOUT);
    assert_eq!(evs, [SessionEvent::Draining { run_id: 1 }]);
    assert_quiet(&rx);
    server.answer_batches();
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert_eq!(evs[0], tx_state(TxState::Open, TxMode::Manual), "{evs:?}");
    assert!(
        matches!(&evs[1], SessionEvent::Done { rows_fetched: 300, summary, .. }
            if summary.kind == StatementKind::Insert),
        "{evs:?}"
    );
    assert_eq!(evs.len(), 2, "{evs:?}");
    assert!(server.killed().is_empty(), "{:?}", server.killed());
    // The cursor was closed, and the rest was not read.
    assert_eq!(server.ops().last().unwrap(), "close test.big");
    assert_eq!(server.batches_asked("test.big"), 4);
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, is_commit, TIMEOUT);
    assert_eq!(evs, [committed(Ok(()))]);
    assert_eq!(server.docs("test", "c").len(), 1);
}

/// While that batch does not come, a cancel is one: the transaction ends, with nobody asked.
#[test]
fn a_cancel_while_the_reading_stops_ends_the_transaction() {
    let rt = Runtime::new().unwrap();
    let rollback = SessionCommand::Rollback;
    for (i, cmd) in [SessionCommand::Cancel, rollback].into_iter().enumerate() {
        let host = format!("fake://worker-mongo-stop-cancel-{i}");
        let (server, h, rx) = mongo_partial_page(&rt, &host, WRITES_AND_READS);
        h.send(SessionCommand::StopReading { run_id: 1 });
        h.send(cmd.clone());
        let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
        let end = evs.last().unwrap();
        if cmd == SessionCommand::Cancel {
            let cancelled = DbError::Cancelled;
            assert!(
                matches!(end, SessionEvent::Failed { error, .. } if *error == cancelled),
                "{evs:?}"
            );
        } else {
            assert!(is_done(end, 1), "{evs:?}");
        }
        assert_eq!(server.killed().len(), 1);
        h.send(SessionCommand::Commit);
        collect_until(&rx, is_commit, TIMEOUT);
        assert!(server.docs("test", "c").is_empty());
    }
}

/// Without a transaction to lose, the batch is not waited for.
#[test]
fn stopping_a_read_outside_a_transaction_cancels_it() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-stop-outside";
    let (server, h, rx) = mongo_partial_page(&rt, host, "db.big.find()");
    h.send(SessionCommand::StopReading { run_id: 1 });
    let evs = collect_until(&rx, |e| is_end(e, 1), TIMEOUT);
    assert!(is_done(evs.last().unwrap(), 1), "{evs:?}");
    assert_eq!(server.killed().len(), 1);
}

#[test]
fn commit_behind_a_pending_page_commits() {
    let rt = Runtime::new().unwrap();
    for (i, scripts) in PAGE_IN_TX.into_iter().enumerate() {
        let (server, h, rx) = mongo_manual(&rt, &format!("fake://worker-mongo-commit-{i}"));
        mongo_page(&h, &rx, scripts);
        assert!(server.docs("test", "c").is_empty());
        h.send(SessionCommand::Commit);
        let evs = collect_until(&rx, is_tx_done, TIMEOUT);
        let run = scripts.len() as u64;
        let committed = SessionEvent::TxDone {
            op: TxOp::Commit,
            result: Ok(()),
        };
        assert_eq!(evs.last(), Some(&committed), "{evs:?}");
        assert_eq!(evs[0], SessionEvent::Draining { run_id: run }, "{evs:?}");
        // The page is the result: the statement did not fail.
        assert!(evs.iter().any(|e| is_done(e, run)), "{evs:?}");
        assert_eq!(collect_until(&rx, |_| true, TIMEOUT), [IDLE_MANUAL]);
        assert_eq!(server.docs("test", "c"), [bson::doc! {"_id": 1}]);
        assert!(server.killed().is_empty(), "{:?}", server.killed());
        // Released, not read to its end.
        assert!(server.batches("test.big") < 12);
        assert_eq!(server.ops().last().unwrap(), "commit");
    }
}

/// Whatever else releases a page (a cancel, another run, another database, the cut of a
/// statement that is not the last one) leaves the transaction open, and the commit keeps it.
#[test]
fn releasing_a_page_leaves_the_transaction_open() {
    let rt = Runtime::new().unwrap();
    let next = SessionCommand::Execute {
        run_id: 9,
        statements: vec!["db.c.countDocuments({})".into()],
    };
    let releases = [
        SessionCommand::Cancel,
        next,
        SessionCommand::UseDatabase("other".into()),
        // The mode changes, but the transaction is still there.
        SessionCommand::SetTxMode(TxMode::Auto),
    ];
    for (i, release) in releases.into_iter().enumerate() {
        for (j, scripts) in PAGE_IN_TX.into_iter().enumerate() {
            let host = format!("fake://worker-mongo-release-{i}-{j}");
            let (server, h, rx) = mongo_manual(&rt, &host);
            mongo_page(&h, &rx, scripts);
            h.send(release.clone());
            if matches!(release, SessionCommand::Execute { .. }) {
                // Another run cancels it, and with it the transaction, once it started.
                collect_until(&rx, |e| is_end(e, 9), TIMEOUT);
            }
            // In autocommit with the transaction still open, a page is as delicate.
            exec(&h, 10, &["db.getSiblingDB('test').big.find()"]);
            collect_rows(&rx, 10, PAGE_SIZE);
            h.send(SessionCommand::Commit);
            let evs = collect_until(&rx, is_commit, TIMEOUT);
            let committed = SessionEvent::TxDone {
                op: TxOp::Commit,
                result: Ok(()),
            };
            assert_eq!(evs.last(), Some(&committed), "{release:?} {evs:?}");
            assert_eq!(server.docs("test", "c"), [bson::doc! {"_id": 1}]);
            assert!(server.killed().is_empty(), "{release:?}");
        }
    }
    let (server, h, rx) = mongo_manual(&rt, "fake://worker-mongo-release-cut");
    let cut = [
        "db.c.insertOne({_id: 1}); db.big.find()",
        "db.c.insertOne({_id: 2})",
    ];
    exec(&h, 1, &cut);
    let evs = collect_until(
        &rx,
        |e| {
            matches!(
                e,
                SessionEvent::Done { index: 1, .. } | SessionEvent::Failed { .. }
            )
        },
        TIMEOUT,
    );
    assert!(is_done(evs.last().unwrap(), 1), "{evs:?}");
    h.send(SessionCommand::Commit);
    collect_until(&rx, is_commit, TIMEOUT);
    assert_eq!(server.docs("test", "c").len(), 2);
    assert!(server.killed().is_empty());
}

/// With no transaction open, manual mode has nothing to lose: a page is released by a cancel,
/// which reaches only its own statement.
#[test]
fn a_page_outside_a_transaction_is_cancelled_in_manual_mode() {
    let rt = Runtime::new().unwrap();
    let insert = SessionCommand::Execute {
        run_id: 2,
        statements: vec!["db.c.insertOne({_id: 1})".into()],
    };
    let releases = [SessionCommand::Cancel, insert, SessionCommand::Commit];
    for (i, release) in releases.into_iter().enumerate() {
        let (server, h, rx) = mongo_manual(&rt, &format!("fake://worker-mongo-outside-{i}"));
        mongo_page(&h, &rx, &["db.big.find()"]);
        let page = server.comments();
        let inserts = matches!(release, SessionCommand::Execute { .. });
        h.send(release);
        let mut evs = Vec::new();
        if inserts {
            evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
        }
        // The transaction that comes right after it is whole.
        h.send(SessionCommand::Commit);
        evs.extend(collect_until(&rx, is_commit, TIMEOUT));
        let committed = SessionEvent::TxDone {
            op: TxOp::Commit,
            result: Ok(()),
        };
        assert_eq!(evs.last(), Some(&committed), "{evs:?}");
        let draining = |e: &SessionEvent| matches!(e, SessionEvent::Draining { .. });
        assert!(!evs.iter().any(draining), "{evs:?}");
        assert_eq!(server.killed(), page);
        assert_eq!(server.docs("test", "c").len(), usize::from(inserts));
    }
}

/// A rollback does not wait for the page: it cancels, and nothing is kept.
#[test]
fn rollback_behind_a_pending_page_undoes_it() {
    let rt = Runtime::new().unwrap();
    for (i, scripts) in PAGE_IN_TX.into_iter().enumerate() {
        let (server, h, rx) = mongo_manual(&rt, &format!("fake://worker-mongo-undo-{i}"));
        mongo_page(&h, &rx, scripts);
        h.send(SessionCommand::Rollback);
        let evs = collect_until(&rx, is_tx_done, TIMEOUT);
        let undone = SessionEvent::TxDone {
            op: TxOp::Rollback,
            result: Ok(()),
        };
        assert_eq!(evs.last(), Some(&undone), "{evs:?}");
        assert!(server.docs("test", "c").is_empty());
        assert!(!server.ops().contains(&"commit".into()));
    }
}

#[test]
fn a_cancel_in_the_transaction_reports_failed() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-cancel";
    let docs = FakeDocs::new(host).replica_set().hold_write("test", "c", 2);
    let server = register_fake_docs(docs);
    let (h, rx, _) = open_spec(&rt, mongo_tab(host, TxMode::Manual));
    exec(&h, 1, &["db.c.insertOne({_id: 1})"]);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert_eq!(evs.last(), Some(&tx_state(TxState::Open, TxMode::Manual)));

    exec(&h, 2, &["db.c.insertOne({_id: 2})"]);
    let deadline = Instant::now() + TIMEOUT;
    while server.ops().len() < 3 {
        assert!(Instant::now() < deadline, "{:?}", server.ops());
        std::thread::sleep(Duration::from_millis(5));
    }
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    // The state comes first: whoever acts on the failure knows what it left.
    let [.., state, SessionEvent::Failed { error, .. }] = &evs[..] else {
        panic!("{evs:?}");
    };
    assert_eq!(state, &tx_state(TxState::Failed, TxMode::Manual));
    assert!(error.is_cancelled(), "{error:?}");

    // The commit undoes it and is an error, not a success with a warning.
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    let [SessionEvent::TxDone {
        op: TxOp::Commit,
        result: Err(DbError::Query { .. }),
    }, state] = &evs[..]
    else {
        panic!("{evs:?}");
    };
    assert_eq!(state, &IDLE_MANUAL);
    assert!(server.docs("test", "c").is_empty());
}

/// The same order on MongoDB: a commit saves the run sent before it, which waited for the old
/// page, and nothing of the one sent after.
#[test]
fn a_mongo_commit_waits_for_the_run_sent_before_it() {
    let rt = Runtime::new().unwrap();
    let ids = |server: &FakeDocsServer| -> Vec<i32> {
        let docs = server.docs("test", "c");
        docs.iter().map(|d| d.get_i32("_id").unwrap()).collect()
    };
    let insert = || run_9("db.c.insertOne({_id: 2})");
    let paged = || run_9("db.c.insertOne({_id: 2}); db.big.find()");
    let (commit, rollback) = (SessionCommand::Commit, SessionCommand::Rollback);
    let idle = TxState::Idle;
    for (i, (cmds, saved, state)) in [
        ([insert(), commit.clone()], vec![1, 2], idle),
        ([insert(), rollback.clone()], vec![], idle),
        ([paged(), commit.clone()], vec![1, 2], idle),
        ([commit, insert()], vec![1], TxState::Open),
    ]
    .into_iter()
    .enumerate()
    {
        for (j, scripts) in PAGE_IN_TX.into_iter().enumerate() {
            let host = format!("fake://worker-mongo-behind-{i}-{j}");
            let (server, h, rx) = mongo_manual(&rt, &host);
            mongo_page(&h, &rx, scripts);
            for cmd in cmds.clone() {
                h.send(cmd);
            }
            let mut left = cmds.len();
            let mut evs = collect_until(
                &rx,
                |e| {
                    left -= usize::from(is_tx_done(e) || is_end(e, 9));
                    left == 0
                },
                TIMEOUT,
            );
            evs.extend(rx.recv_timeout(QUIET).map(|(_, e)| e));
            assert!(evs.iter().any(|e| is_done(e, 9)), "{cmds:?} {evs:?}");
            let last = evs.iter().rev().find_map(|e| match e {
                SessionEvent::TxState { state, .. } => Some(*state),
                _ => None,
            });
            assert_eq!(
                (ids(&server), last),
                (saved.clone(), Some(state)),
                "{cmds:?}"
            );
        }
    }
}

/// A `Cancel` behind both drops the run and leaves the commit.
#[test]
fn a_mongo_cancel_drops_the_waiting_run_and_not_the_commit() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-behind-cancel";
    let big = (0..1200).map(|i| bson::doc! {"_id": i}).collect();
    // The page's own cancel is answered once somebody lists the databases.
    let docs = FakeDocs::new(host).replica_set();
    let docs = docs
        .collection("test", "big", big)
        .kill_ops_after("listDatabases");
    let server = register_fake_docs(docs);
    let (h, rx, _) = open_spec(&rt, mongo_tab(host, TxMode::Manual));
    mongo_page(&h, &rx, &["db.big.find()"]);
    let insert = run_9("db.c.insertOne({_id: 2})");
    for cmd in [insert, SessionCommand::Commit, SessionCommand::Cancel] {
        h.send(cmd);
    }
    let other = fake_docs_backend(host).unwrap();
    rt.block_on(other.list_databases("")).unwrap();
    let evs = collect_until(&rx, is_commit, TIMEOUT);
    let cancelled = |e: &SessionEvent| {
        matches!(
            e,
            SessionEvent::Failed {
                run_id: 9,
                error: DbError::Cancelled,
                ..
            }
        )
    };
    assert!(evs.iter().any(cancelled), "{evs:?}");
    assert!(!server.ops().contains(&"insertOne test.c".into()));
}

// ---------------------------------------------------------------------------
// A transaction the server ends by itself.

/// How long the servers below say that a transaction may stay open. A check comes a second
/// after that.
const LIFETIME: Duration = Duration::from_millis(50);

/// Longer than a check takes to come and to be given up.
const CHECKED: Duration = Duration::from_secs(6);

/// After this, a check that began before is given up.
const GIVEN_UP: Duration = Duration::from_millis(2300);

/// The server of `docs`, a replica set with [`LIFETIME`], and a tab on it with an insert in an
/// open transaction.
fn mongo_open_tx(rt: &Runtime, docs: FakeDocs) -> (FakeDocsServer, SessionHandle, Events) {
    let docs = docs.replica_set().tx_lifetime(LIFETIME);
    let host = docs.host().to_owned();
    let server = register_fake_docs(docs);
    let (h, rx, evs) = open_spec(rt, mongo_tab(&host, TxMode::Manual));
    let limit =
        matches!(evs[0], SessionEvent::Connected { tx_limit: Some(l), .. } if l == LIFETIME);
    assert!(limit, "{evs:?}");
    exec(&h, 1, &["db.c.insertOne({_id: 1})"]);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), TIMEOUT);
    assert_eq!(evs.last(), Some(&tx_state(TxState::Open, TxMode::Manual)));
    (server, h, rx)
}

/// Waits until the server got a check.
fn wait_check(server: &FakeDocsServer) {
    wait_op(server, "check test.c");
}

/// Waits until the server got `op`.
fn wait_op(server: &FakeDocsServer, op: &str) {
    let deadline = Instant::now() + CHECKED;
    while !server.ops().iter().any(|o| o == op) {
        assert!(Instant::now() < deadline, "{:?}", server.ops());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The error with the text of `msg`.
fn mongo_error(msg: Msg) -> DbError {
    DbError::Query {
        message: tr(msg).into(),
        position: None,
    }
}

fn committed(result: Result<(), DbError>) -> SessionEvent {
    SessionEvent::TxDone {
        op: TxOp::Commit,
        result,
    }
}

#[test]
fn an_expired_transaction_is_noticed_while_idle() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-expired";
    let (server, h, rx) = mongo_open_tx(&rt, FakeDocs::new(host));
    server.expire_tx();
    // Nobody sends anything.
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CHECKED);
    let notice = SessionEvent::TxNotice(Msg::MongoTxExpired);
    assert_eq!(evs, [notice, IDLE_MANUAL]);
    // A commit that comes now is not a success, and says so once.
    for result in [Err(mongo_error(Msg::MongoTxExpired)), Ok(())] {
        h.send(SessionCommand::Commit);
        assert_eq!(collect_until(&rx, is_commit, TIMEOUT), [committed(result)]);
    }
    assert!(server.docs("test", "c").is_empty());
    // The next transaction is as good as any.
    exec(&h, 2, &["db.c.insertOne({_id: 2})"]);
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, is_commit, TIMEOUT);
    assert_eq!(evs.last(), Some(&committed(Ok(()))), "{evs:?}");
    assert_eq!(server.docs("test", "c"), [bson::doc! {"_id": 2}]);
}

#[test]
fn a_longer_lifetime_keeps_the_transaction() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-alive";
    let (server, h, rx) = mongo_open_tx(&rt, FakeDocs::new(host));
    wait_check(&server);
    assert_quiet(&rx);
    // One is enough for a while.
    std::thread::sleep(LIFETIME + Duration::from_secs(1));
    let checks = server
        .ops()
        .iter()
        .filter(|op| *op == "check test.c")
        .count();
    assert_eq!(checks, 1);
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, is_commit, TIMEOUT);
    assert_eq!(evs, [committed(Ok(()))]);
    assert_eq!(server.docs("test", "c"), [bson::doc! {"_id": 1}]);
}

/// Neither a session without a transaction nor one whose transaction failed asks anything.
#[test]
fn only_an_open_transaction_is_checked() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-unchecked";
    let docs = FakeDocs::new(host).collection("test", "c", vec![bson::doc! {"_id": 0}]);
    let (server, h, rx) = mongo_open_tx(&rt, docs);
    exec(&h, 2, &["db.c.insertOne({_id: 0})"]);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    let failed = tx_state(TxState::Failed, TxMode::Manual);
    assert!(evs.contains(&failed), "{evs:?}");
    let checked = || server.ops().contains(&"check test.c".into());
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!checked());
    h.send(SessionCommand::Rollback);
    collect_until(&rx, |e| *e == IDLE_MANUAL, TIMEOUT);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!checked());
    assert_quiet(&rx);
}

#[test]
fn a_transaction_that_fails_in_the_check_is_undone() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-check-fails";
    let denied = DbError::Query {
        message: "not authorized".into(),
        position: None,
    };
    let (server, h, rx) = mongo_open_tx(&rt, FakeDocs::new(host).fail_tx_checks(denied));
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CHECKED);
    let notice = SessionEvent::TxNotice(Msg::MongoTxCheckFailed);
    assert_eq!(evs, [notice, IDLE_MANUAL]);
    assert_eq!(server.ops().last().unwrap(), "abort");
    h.send(SessionCommand::Commit);
    let why = trf(Msg::MongoTxUndone, &[("error", &"not authorized")]);
    let undone = DbError::Query {
        message: why,
        position: None,
    };
    let evs = collect_until(&rx, is_commit, TIMEOUT);
    assert_eq!(evs, [committed(Err(undone))]);
}

/// When the undoing fails too, nobody is told that it worked: the tab shows a failed
/// transaction, which the commit ends.
#[test]
fn a_check_that_cannot_undo_leaves_a_failed_transaction() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-check-stays";
    let error = |message: &str| DbError::Query {
        message: message.into(),
        position: None,
    };
    let docs = FakeDocs::new(host)
        .fail_tx_checks(error("not authorized"))
        .fail_abort(error("busy"));
    let (_server, h, rx) = mongo_open_tx(&rt, docs);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CHECKED);
    assert_eq!(evs, [tx_state(TxState::Failed, TxMode::Manual)]);
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, |e| *e == IDLE_MANUAL, TIMEOUT);
    assert!(
        matches!(
            &evs[0],
            SessionEvent::TxDone {
                op: TxOp::Commit,
                result: Err(_)
            }
        ),
        "{evs:?}"
    );
}

/// The commit comes while the check runs, or after it was given up without an answer.
#[test]
fn a_commit_during_the_check_says_nothing_was_saved() {
    let rt = Runtime::new().unwrap();
    for (host, answers) in [
        ("fake://worker-mongo-check-commit", true),
        ("fake://worker-mongo-check-commit-late", false),
    ] {
        let (server, h, rx) = mongo_open_tx(&rt, FakeDocs::new(host).hold_tx_checks());
        wait_check(&server);
        if !answers {
            std::thread::sleep(GIVEN_UP);
        }
        h.send(SessionCommand::Commit);
        // It ends the check too, in the first case before the commit is looked at.
        server.expire_tx();
        let evs = collect_until(&rx, is_commit, CHECKED);
        let expired = committed(Err(mongo_error(Msg::MongoTxExpired)));
        assert_eq!(evs.last(), Some(&expired), "{evs:?}");
        assert!(server.docs("test", "c").is_empty());
        let notice = evs.contains(&SessionEvent::TxNotice(Msg::MongoTxExpired));
        assert_eq!(notice, answers, "{evs:?}");
    }
}

/// A check given up without an answer is a read that changed nothing: the transaction is still
/// open, and the commit saves it.
#[test]
fn a_check_given_up_costs_nothing() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-check-late";
    let (server, h, rx) = mongo_open_tx(&rt, FakeDocs::new(host).hold_tx_checks());
    wait_check(&server);
    std::thread::sleep(GIVEN_UP);
    server.answer_tx_checks();
    assert_quiet(&rx);
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, is_commit, TIMEOUT);
    assert_eq!(evs, [committed(Ok(()))]);
    assert_eq!(server.docs("test", "c"), [bson::doc! {"_id": 1}]);
}

#[test]
fn a_stuck_check_does_not_hold_the_session() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-check-stuck";
    let (server, h, rx) = mongo_open_tx(&rt, FakeDocs::new(host).hold_tx_checks());
    wait_check(&server);
    let at = Instant::now();
    h.send(SessionCommand::Close);
    let left = rx.recv_timeout(Duration::from_secs(4));
    assert_eq!(left, Err(RecvTimeoutError::Disconnected));
    assert!(at.elapsed() < Duration::from_secs(3), "{:?}", at.elapsed());
}

#[test]
fn a_lost_connection_in_the_check_is_a_disconnect() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-check-lost";
    let error = DbError::ConnectionLost("gone".into());
    let docs = FakeDocs::new(host).fail_tx_checks(error.clone());
    let (_server, _h, rx) = mongo_open_tx(&rt, docs);
    let evs = collect_until(&rx, |e| !is_end(e, 1), CHECKED);
    let lost = SessionEvent::Disconnected {
        error,
        tx_lost: true,
    };
    assert_eq!(evs, [lost]);
    let left = rx.recv_timeout(TIMEOUT);
    assert_eq!(left, Err(RecvTimeoutError::Disconnected));
}

/// A page that waits keeps the session, and the check waits for it.
#[test]
fn a_waiting_page_puts_the_check_off() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-check-page";
    let big = (0..1200).map(|i| bson::doc! {"_id": i}).collect();
    let docs = FakeDocs::new(host).collection("test", "big", big);
    let (server, h, rx) = mongo_open_tx(&rt, docs);
    exec(&h, 2, &["db.big.find()"]);
    collect_rows(&rx, 2, PAGE_SIZE);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!server.ops().contains(&"check test.c".into()));
    h.send(SessionCommand::Cancel);
    wait_check(&server);
}

/// The server still runs a check that was given up. Cancelling the next statement ends that
/// statement alone: the check has a comment of its own, which starts as all of the session.
#[test]
fn a_cancel_after_a_check_given_up_costs_nothing() {
    let rt = Runtime::new().unwrap();
    let host = "fake://worker-mongo-check-cancel";
    let (server, h, rx) = mongo_open_tx(&rt, FakeDocs::new(host).hold_tx_checks());
    wait_check(&server);
    std::thread::sleep(GIVEN_UP);
    // The count is outside the transaction, and shows that the script runs.
    exec(&h, 2, &["db.c.estimatedDocumentCount(); while (true) {}"]);
    wait_op(&server, "count test.c");
    h.send(SessionCommand::Cancel);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    let cancelled = |e: &SessionEvent| {
        matches!(
            e,
            SessionEvent::Failed {
                error: DbError::Cancelled,
                ..
            }
        )
    };
    assert!(evs.iter().any(cancelled), "{evs:?}");
    assert_eq!(server.killed().len(), 1);
    let comments = server.comments();
    let tag = |c: &String| c.rsplit_once(':').unwrap().0.to_owned();
    assert!(
        comments.iter().all(|c| tag(c) == tag(&comments[0])),
        "{comments:?}"
    );
    server.answer_tx_checks();
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, is_commit, TIMEOUT);
    assert_eq!(evs, [committed(Ok(()))]);
    assert_eq!(server.docs("test", "c"), [bson::doc! {"_id": 1}]);
}

/// A tab whose check was given up while the server still runs it, with the commit that was not
/// sent because of it.
fn commit_not_sent(rt: &Runtime, host: &str) -> (FakeDocsServer, SessionHandle, Events) {
    let (server, h, rx) = mongo_open_tx(rt, FakeDocs::new(host).hold_tx_checks());
    wait_check(&server);
    std::thread::sleep(GIVEN_UP);
    let at = Instant::now();
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, is_commit, CHECKED);
    assert_eq!(
        evs,
        [committed(Err(mongo_error(Msg::MongoTxCommitNotSent)))]
    );
    assert!(at.elapsed() < Duration::from_secs(4), "{:?}", at.elapsed());
    // Still open, as nothing says otherwise.
    assert_quiet(&rx);
    assert!(!server.ops().contains(&"commit".into()));
    (server, h, rx)
}

#[test]
fn a_commit_behind_an_unanswered_check_can_be_tried_again() {
    let rt = Runtime::new().unwrap();
    let (server, h, rx) = commit_not_sent(&rt, "fake://worker-mongo-not-sent");
    server.answer_tx_checks();
    h.send(SessionCommand::Commit);
    let evs = collect_until(&rx, |e| *e == IDLE_MANUAL, TIMEOUT);
    assert_eq!(evs, [committed(Ok(())), IDLE_MANUAL]);
    assert_eq!(server.docs("test", "c"), [bson::doc! {"_id": 1}]);
}

#[test]
fn what_follows_a_commit_behind_an_unanswered_check_is_served_soon() {
    let rt = Runtime::new().unwrap();
    let (server, h, rx) = commit_not_sent(&rt, "fake://worker-mongo-not-sent-next");
    let at = Instant::now();
    h.send(SessionCommand::Commit);
    h.send(SessionCommand::Rollback);
    let evs = collect_until(&rx, |e| *e == IDLE_MANUAL, CHECKED);
    let undone = SessionEvent::TxDone {
        op: TxOp::Rollback,
        result: Ok(()),
    };
    let not_sent = committed(Err(mongo_error(Msg::MongoTxCommitNotSent)));
    assert_eq!(evs, [not_sent, undone, IDLE_MANUAL]);
    assert!(at.elapsed() < Duration::from_secs(4), "{:?}", at.elapsed());
    assert!(server.docs("test", "c").is_empty());

    let (_server, h, rx) = commit_not_sent(&rt, "fake://worker-mongo-not-sent-close");
    let at = Instant::now();
    h.send(SessionCommand::Commit);
    h.send(SessionCommand::Close);
    while rx.recv_timeout(CHECKED) != Err(RecvTimeoutError::Disconnected) {
        assert!(at.elapsed() < CHECKED);
    }
    assert!(at.elapsed() < Duration::from_secs(4), "{:?}", at.elapsed());
}
