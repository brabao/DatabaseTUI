//! Integration tests for the session worker (paging, ordering, cancellation).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use databasetui::config::connections::{ConnectionConfig, ConnectionParams, TxDefault};
use databasetui::db::types::*;
use databasetui::db::worker::*;
use databasetui::db::DbError;
use databasetui::secrets::{MemorySecretStore, Secrets};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use tempfile::TempDir;
use tokio::runtime::Runtime;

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
        kind: DriverKind::Sqlite,
        production: false,
        transactions: TxDefault::Default,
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
    let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
    spawn_session(rt.handle(), ID, cfg, secrets, Duration::from_secs(10), tx)
}

/// Spawns a worker on `path` and waits for `Connected`.
fn start(rt: &Runtime, path: &Path) -> (SessionHandle, Events) {
    let (tx, rx) = mpsc::channel();
    let h = spawn(rt, cfg(path.to_path_buf()), tx);
    assert_eq!(h.id, ID);
    let ev = collect_until(&rx, |_| true, TIMEOUT);
    assert!(
        matches!(&ev[0], SessionEvent::Connected { version, has_database_level: false } if version.product == Product::Sqlite),
        "{ev:?}"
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
    h.send(SessionCommand::LoadMetadata(MetadataRequest::Tables {
        schema: "main".into(),
    }));
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::Metadata { .. }), TIMEOUT);
    match evs.last().unwrap() {
        SessionEvent::Metadata {
            request: MetadataRequest::Tables { .. },
            result: Ok(MetadataResponse::Tables { schema, tables }),
        } => {
            assert_eq!(schema, "main");
            assert_eq!(tables.len(), 1);
            assert_eq!(tables[0].name, "n");
        }
        other => panic!("{other:?}"),
    }
    h.send(SessionCommand::LoadMetadata(MetadataRequest::Table {
        schema: "main".into(),
        table: "n".into(),
    }));
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::Metadata { .. }), TIMEOUT);
    assert!(
        matches!(evs.last().unwrap(), SessionEvent::Metadata { request: MetadataRequest::Table { .. }, result: Ok(MetadataResponse::Table(d)) } if d.columns.len() == 1),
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
    h.send(SessionCommand::LoadMetadata(MetadataRequest::Schemas));
    assert_quiet(&rx);

    // Discarding the pending run releases the queued request before the new run starts.
    exec(&h, 2, &["SELECT 42"]);
    let evs = collect_until(&rx, |e| is_end(e, 2), TIMEOUT);
    assert!(
        matches!(&evs[0], SessionEvent::Metadata { request: MetadataRequest::Schemas, result: Ok(MetadataResponse::Schemas(s)) } if s[0].name == "main"),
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
