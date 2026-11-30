//! PostgreSQL driver against the servers of `compose.yaml` (13 and 18):
//! connecting, TLS, authentication, types, paging, cancelling, error
//! positions and a lost connection. Skipped unless `DBTUI_IT=1` (run
//! `scripts/it.sh pg13 pg18`).

mod common;

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use databasetui::config::connections::TlsMode;
use databasetui::db::types::*;
use databasetui::db::worker::*;
use databasetui::db::{open_session, DbError, Session};
use tokio::runtime::Runtime;
use tokio::sync::mpsc as tmpsc;

use common::net::{config, config_tls, enabled, running, secrets, secrets_with, Target, PG};

const CONNECT: Duration = Duration::from_secs(10);
const ID: SessionId = 1;

type Events = Receiver<(SessionId, SessionEvent)>;

/// The running PostgreSQL targets, or none when the tests are skipped.
fn targets() -> Vec<Target> {
    if enabled() {
        running(&PG)
    } else {
        Vec::new()
    }
}

/// The major version a target runs, from its service name (`pg13` -> 13).
fn major(t: &Target) -> u32 {
    t.name.trim_start_matches("pg").parse().unwrap()
}

async fn open(t: &Target) -> Box<dyn Session> {
    open_session(&config(t), None, &secrets(), CONNECT)
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", t.name))
}

/// Runs `sql` and returns its columns (if any) and rows.
async fn query(
    s: &mut Box<dyn Session>,
    sql: &str,
) -> Result<(Option<Vec<Column>>, Vec<Vec<Value>>), DbError> {
    let (tx, mut rx) = tmpsc::channel(4);
    let collect = async move {
        let (mut cols, mut rows) = (None, Vec::new());
        while let Some(m) = rx.recv().await {
            match m {
                SinkMsg::Columns(c) => cols = Some(c),
                SinkMsg::Rows(r) => rows.extend(r),
            }
        }
        (cols, rows)
    };
    let (res, out) = tokio::join!(s.execute(sql, tx), collect);
    res.map(|_| out)
}

async fn one_row(s: &mut Box<dyn Session>, sql: &str) -> Vec<Value> {
    let (_, mut rows) = query(s, sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    assert_eq!(rows.len(), 1, "{sql}");
    rows.remove(0)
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

/// Starts a worker on `t` and waits for `Connected` and the first `TxState`.
fn start(rt: &Runtime, t: &Target) -> (SessionHandle, Events, ServerVersion) {
    let (tx, rx) = mpsc::channel();
    let spec = SessionSpec {
        config: config(t),
        database: None,
        secrets: secrets(),
        timeout: CONNECT,
        mode: TxMode::Auto,
    };
    let h = spawn_session(rt.handle(), ID, spec, tx);
    let ev = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
    let SessionEvent::Connected {
        version,
        has_database_level,
        database,
    } = &ev[0]
    else {
        panic!("{}: {ev:?}", t.name);
    };
    assert!(has_database_level);
    assert_eq!(database.as_deref(), Some("dbtui"));
    (h, rx, version.clone())
}

fn exec(h: &SessionHandle, run_id: u64, sql: &str) {
    h.send(SessionCommand::Execute {
        run_id,
        statements: vec![sql.to_string()],
    });
}

fn rows_in(evs: &[SessionEvent]) -> usize {
    evs.iter()
        .map(|e| match e {
            SessionEvent::Rows { rows, .. } => rows.len(),
            _ => 0,
        })
        .sum()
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

fn is_end(e: &SessionEvent, run: u64) -> bool {
    matches!(e, SessionEvent::Done { run_id, .. } | SessionEvent::Failed { run_id, .. } if *run_id == run)
}

#[test]
fn connects_and_reports_version() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (_h, _rx, version) = start(&rt, &t);
        assert_eq!(version.product, Product::Postgres, "{}", t.name);
        assert_eq!(version.numeric.map(|n| n.0), Some(major(&t)), "{version:?}");
        assert!(!version.below_minimum());
    }
}

#[test]
fn tls_require_connects() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let ssl = "select ssl from pg_stat_ssl where pid = pg_backend_pid()";
            for (mode, want) in [(TlsMode::Require, true), (TlsMode::Disable, false)] {
                let mut s = open_session(&config_tls(&t, mode), None, &secrets(), CONNECT)
                    .await
                    .unwrap_or_else(|e| panic!("{} {mode:?}: {e}", t.name));
                assert_eq!(one_row(&mut s, ssl).await, [Value::Bool(want)], "{mode:?}");
            }
        }
    });
}

#[test]
fn wrong_password_is_auth_failed() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let res = open_session(&config(&t), None, &secrets_with("wrong-pw"), CONNECT).await;
            match res {
                Err(DbError::AuthFailed(m)) => {
                    assert!(m.contains("authentication failed"), "{m}");
                    assert!(!m.contains("wrong-pw"), "{m}");
                }
                Err(e) => panic!("{}: {e:?}", t.name),
                Ok(_) => panic!("{}: connected with a wrong password", t.name),
            }
        }
    });
}

#[test]
fn types_round_trip() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            let sql = r#"select 1::int, 2::bigint, 1.5::float8, 12.30::numeric, true, 'a'::text,
                '\x00ff'::bytea, '{"a":1}'::jsonb, gen_random_uuid(), date '2024-01-02',
                time '10:00', timestamptz '2024-01-02 10:00+00', null"#;
            let (cols, rows) = query(&mut s, sql).await.unwrap();
            let types: Vec<String> = cols.unwrap().into_iter().map(|c| c.type_name).collect();
            assert_eq!(types[0], "INT4");
            let r = &rows[0];
            assert_eq!(r[0], Value::Int(1));
            assert_eq!(r[1], Value::Int(2));
            assert_eq!(r[2], Value::Float(1.5));
            assert_eq!(r[3], Value::Decimal("12.30".into()));
            assert_eq!(r[4], Value::Bool(true));
            assert_eq!(r[5], Value::Text("a".into()));
            assert_eq!(r[6], Value::Bytes(vec![0, 255]));
            assert_eq!(r[7], Value::Json(r#"{"a": 1}"#.into()));
            assert!(
                matches!(&r[8], Value::Uuid(u) if u.len() == 36),
                "{:?}",
                r[8]
            );
            assert_eq!(r[9], Value::Date("2024-01-02".into()));
            assert_eq!(r[10], Value::Time("10:00:00".into()));
            assert!(
                matches!(&r[11], Value::Timestamp(ts) if ts.starts_with("2024-01-02")),
                "{:?}",
                r[11]
            );
            assert_eq!(r[12], Value::Null);
        }
    });
}

#[test]
fn odd_values() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            let row = one_row(&mut s, "select repeat('9', 1000)::numeric").await;
            assert!(
                matches!(&row[0], Value::Decimal(d) if d.len() == 1000 && d.bytes().all(|b| b == b'9')),
                "{:?}",
                row[0]
            );
            let row = one_row(
                &mut s,
                "select 'NaN'::float8, 'infinity'::date, array[1,2], '(1,2)'::point",
            )
            .await;
            assert_eq!(row[0].display(), "NaN");
            assert!(matches!(row[0], Value::Float(f) if f.is_nan()));
            assert_eq!(row[1], Value::Date("infinity".into()));
            assert_eq!(row[2], Value::Other("{1,2}".into()));
            assert_eq!(row[3], Value::Other("(1,2)".into()));

            // An enum created (and dropped) by the test itself.
            query(&mut s, "begin").await.unwrap();
            query(&mut s, "create type it_mood as enum ('happy')")
                .await
                .unwrap();
            let row = one_row(&mut s, "select 'happy'::it_mood").await;
            assert_eq!(row, [Value::Other("happy".into())]);
            query(&mut s, "rollback").await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);

            // No columns at all.
            let (cols, rows) = query(&mut s, "select;").await.unwrap();
            assert_eq!(cols, Some(vec![]));
            assert_eq!(rows, vec![Vec::<Value>::new()]);
            // No rows: the columns still come.
            let (cols, rows) = query(&mut s, "select 1 as a where false").await.unwrap();
            assert_eq!(cols.unwrap()[0].name, "a");
            assert!(rows.is_empty());
        }
    });
}

#[test]
fn manual_mode_failed_auto_begin_stays_idle() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            s.set_tx_mode(TxMode::Manual).await.unwrap();
            assert!(query(&mut s, "select 1/0").await.is_err());
            // The BEGIN the session sent for it was rolled back.
            assert_eq!(s.tx_state(), TxState::Idle);
            // The next statement runs in a transaction the session opens:
            // `now()` is the time of that BEGIN, not of the statement.
            let in_tx = "select now() <> statement_timestamp()";
            assert_eq!(one_row(&mut s, in_tx).await, [Value::Bool(true)]);
            assert_eq!(s.tx_state(), TxState::Open);
            s.rollback().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
        }
    });
}

#[test]
fn paging_and_cancel() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (h, rx, _) = start(&rt, &t);
        exec(&h, 1, "select generate_series(1, 1200)");
        let evs = collect_rows(&rx, 500);
        assert!(matches!(&evs[0], SessionEvent::Started { .. }), "{evs:?}");
        assert_eq!(rows_in(&evs), 500);
        // The page is full: nothing more until FetchMore.
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        h.send(SessionCommand::FetchMore);
        assert_eq!(rows_in(&collect_rows(&rx, 500)), 500);
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        h.send(SessionCommand::FetchMore);
        let evs = collect_until(&rx, |e| is_end(e, 1), CONNECT);
        assert_eq!(rows_in(&evs), 200);
        assert!(evs
            .iter()
            .any(|e| matches!(e, SessionEvent::Rows { complete: true, .. })));
        assert!(
            matches!(
                evs.last(),
                Some(SessionEvent::Done {
                    rows_fetched: 1200,
                    ..
                })
            ),
            "{evs:?}"
        );

        exec(&h, 2, "select pg_sleep(30)");
        collect_until(&rx, |e| matches!(e, SessionEvent::Started { .. }), CONNECT);
        // Let the statement reach the server: a cancel that arrives first
        // finds nothing to cancel.
        std::thread::sleep(Duration::from_millis(500));
        let at = Instant::now();
        h.send(SessionCommand::Cancel);
        let evs = collect_until(&rx, |e| is_end(e, 2), CONNECT);
        assert!(
            matches!(
                evs.last(),
                Some(SessionEvent::Failed {
                    error: DbError::Cancelled,
                    ..
                })
            ),
            "{evs:?}"
        );
        assert!(at.elapsed() < Duration::from_secs(3), "{:?}", at.elapsed());

        exec(&h, 3, "select 1");
        let evs = collect_until(&rx, |e| is_end(e, 3), CONNECT);
        assert!(
            matches!(evs.last(), Some(SessionEvent::Done { .. })),
            "{evs:?}"
        );
    }
}

#[test]
fn discard_pending_page_is_fast() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (h, rx, _) = start(&rt, &t);
        exec(&h, 1, "select generate_series(1, 5000000)");
        collect_rows(&rx, 500);
        let at = Instant::now();
        exec(&h, 2, "select 1");
        let evs = collect_until(&rx, |e| is_end(e, 2), CONNECT);
        assert!(
            matches!(evs.last(), Some(SessionEvent::Done { .. })),
            "{evs:?}"
        );
        assert!(at.elapsed() < Duration::from_secs(3), "{:?}", at.elapsed());
    }
}

#[test]
fn error_position_after_multibyte() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            let sql = "select 'ação', from x";
            match query(&mut s, sql).await {
                Err(DbError::Query {
                    position: Some(p),
                    message,
                }) => {
                    assert!(message.contains("syntax error"), "{message}");
                    // `from` is where PostgreSQL stops: right after ", ".
                    assert_eq!(p, sql.find(',').unwrap() + 2);
                    assert!(sql[p..].starts_with("from"), "{}", &sql[..p]);
                }
                other => panic!("{}: {other:?}", t.name),
            }
            // The session is still usable.
            assert_eq!(one_row(&mut s, "select 1").await, [Value::Int(1)]);
        }
    });
}

#[test]
fn server_restart_reports_disconnected() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (h, rx, _) = start(&rt, &t);
        exec(&h, 1, "select pg_sleep(30), 'terminate-me'");
        collect_until(&rx, |e| matches!(e, SessionEvent::Started { .. }), CONNECT);
        let at = rt.block_on(async {
            let mut killer = open(&t).await;
            let deadline = Instant::now() + CONNECT;
            loop {
                let (_, rows) = query(
                    &mut killer,
                    "select pg_terminate_backend(pid) from pg_stat_activity \
                     where query like '%terminate' || '-me%' and pid <> pg_backend_pid()",
                )
                .await
                .unwrap();
                if rows.iter().any(|r| r[0] == Value::Bool(true)) {
                    return Instant::now();
                }
                assert!(Instant::now() < deadline, "the statement never showed up");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        let evs = collect_until(
            &rx,
            |e| matches!(e, SessionEvent::Disconnected { .. }),
            CONNECT,
        );
        assert!(at.elapsed() < Duration::from_secs(3), "{:?}", at.elapsed());
        assert!(
            evs.iter().any(|e| matches!(
                e,
                SessionEvent::Failed {
                    error: DbError::ConnectionLost(_),
                    ..
                }
            )),
            "{evs:?}"
        );
        assert!(
            matches!(
                evs.last(),
                Some(SessionEvent::Disconnected {
                    error: DbError::ConnectionLost(_),
                    tx_lost: false
                })
            ),
            "{evs:?}"
        );
        drop(h);
    }
}
