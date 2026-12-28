//! PostgreSQL driver against the servers of `compose.yaml` (13 and 18):
//! connecting, TLS, authentication, types, paging, cancelling, error
//! positions, a lost connection, catalog metadata and transactions.
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh pg13 pg18`).

mod common;

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use databasetui::config::connections::{ConnectionParams, TlsMode};
use databasetui::db::types::*;
use databasetui::db::worker::*;
use databasetui::db::{open_agent_session, open_session, DbError, Session};
use databasetui::i18n::Msg;
use databasetui::plan::PlanFormat;
use tokio::runtime::Runtime;
use tokio::sync::mpsc as tmpsc;

use common::net::{config, config_tls, ctx, ctx_with, enabled, running, Target, PG};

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
    open_session(&config(t), None, &ctx(), CONNECT, false)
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
                SinkMsg::MoreColumns(_) => unreachable!("SQL drivers never send late columns"),
                SinkMsg::Log(_) => unreachable!("SQL drivers never print"),
                SinkMsg::Confirm(_) => unreachable!("SQL drivers never ask"),
                SinkMsg::Wrote(_) => unreachable!("SQL drivers never say it"),
                SinkMsg::Database(_) => unreachable!("SQL drivers never say it here"),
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
        ctx: ctx(),
        timeout: CONNECT,
        mode: TxMode::Auto,
        read_only: false,
        agent: false,
    };
    let h = spawn_session(rt.handle(), ID, spec, tx);
    let ev = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
    let SessionEvent::Connected {
        version,
        has_database_level,
        database,
        manual_tx: Some(true),
        tx_limit: None,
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

/// Waits until a statement containing `marker` is running on `t` (seen
/// from another connection) and returns its backend pid.
async fn wait_active(t: &Target, marker: &str) -> i64 {
    let mut s = open(t).await;
    // Split so this query never matches itself.
    let (head, tail) = marker.split_at(1);
    let sql = format!(
        "select pid::int8 from pg_stat_activity where state = 'active' \
         and query like '%{head}' || '{tail}%' and pid <> pg_backend_pid()"
    );
    let deadline = Instant::now() + CONNECT;
    loop {
        let (_, rows) = query(&mut s, &sql).await.unwrap();
        if let Some(Value::Int(pid)) = rows.first().map(|r| r[0].clone()) {
            return pid;
        }
        assert!(Instant::now() < deadline, "{marker} never showed up");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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
                let mut s = open_session(&config_tls(&t, mode), None, &ctx(), CONNECT, false)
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
            let res = open_session(&config(&t), None, &ctx_with("wrong-pw"), CONNECT, false).await;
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

        exec(&h, 2, "select pg_sleep(30), 'cancel-me'");
        collect_until(&rx, |e| matches!(e, SessionEvent::Started { .. }), CONNECT);
        // A cancel that reaches the server before the statement finds
        // nothing to cancel: wait until it runs.
        rt.block_on(wait_active(&t, "cancel-me"));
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

/// A result far too large to read to the end in a test: reading it all
/// would take minutes, so finishing within [`DISCARD_BOUND`] proves the
/// statement was cancelled on the server rather than drained.
const HUGE_SERIES: &str = "select generate_series(1, 1000000000)";

/// How long discarding a pending page of [`HUGE_SERIES`] may take: the
/// rows already in flight are still read, which is slow on a loaded CI
/// runner, but far below what draining the whole result would take.
const DISCARD_BOUND: Duration = Duration::from_secs(15);

#[test]
fn discard_pending_page_is_fast() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (h, rx, _) = start(&rt, &t);
        exec(&h, 1, HUGE_SERIES);
        collect_rows(&rx, 500);
        let at = Instant::now();
        exec(&h, 2, "select 1");
        let evs = collect_until(&rx, |e| is_end(e, 2), CONNECT);
        assert!(
            matches!(evs.last(), Some(SessionEvent::Done { .. })),
            "{evs:?}"
        );
        assert!(at.elapsed() < DISCARD_BOUND, "{:?}", at.elapsed());
    }
}

#[test]
fn manual_mode_pending_query_is_cancelled_not_drained() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (tx, rx) = mpsc::channel();
        let spec = SessionSpec {
            config: config(&t),
            database: None,
            ctx: ctx(),
            timeout: CONNECT,
            mode: TxMode::Manual,
            read_only: false,
            agent: false,
        };
        let h = spawn_session(rt.handle(), ID, spec, tx);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert!(
            matches!(
                evs.last(),
                Some(SessionEvent::TxState {
                    state: TxState::Idle,
                    mode: TxMode::Manual
                })
            ),
            "{evs:?}"
        );
        exec(&h, 1, HUGE_SERIES);
        collect_rows(&rx, 500);
        let at = Instant::now();
        exec(&h, 2, "select 1");
        let evs = collect_until(
            &rx,
            |e| matches!(e, SessionEvent::Started { run_id: 2, .. }),
            CONNECT,
        );
        // Cancelled, not drained: the transaction held only the session's
        // BEGIN, which was rolled back, so the state never left Idle.
        assert!(
            !evs.iter().any(|e| matches!(
                e,
                SessionEvent::Draining { .. } | SessionEvent::TxState { .. }
            )),
            "{evs:?}"
        );
        let evs = collect_until(&rx, |e| is_end(e, 2), CONNECT);
        assert!(
            matches!(evs.last(), Some(SessionEvent::Done { .. })),
            "{evs:?}"
        );
        assert!(at.elapsed() < DISCARD_BOUND, "{:?}", at.elapsed());
        // `select 1` runs in a new transaction of its own; rolling it back
        // ends Idle.
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert!(
            matches!(
                evs.last(),
                Some(SessionEvent::TxState {
                    state: TxState::Open,
                    ..
                })
            ),
            "{evs:?}"
        );
        h.send(SessionCommand::Rollback);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert!(
            matches!(
                evs.last(),
                Some(SessionEvent::TxState {
                    state: TxState::Idle,
                    ..
                })
            ),
            "{evs:?}"
        );
    }
}

#[test]
fn client_copy_is_refused() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            for sql in ["copy (select 1) to stdout", "COPY pg_class FROM STDIN"] {
                match query(&mut s, sql).await {
                    Err(DbError::Refused(Msg::CopyClientUnsupported)) => {}
                    other => panic!("{}: {sql}: {other:?}", t.name),
                }
            }
            // Nothing was sent: the session is fine.
            assert_eq!(one_row(&mut s, "select 1").await, [Value::Int(1)]);
            assert_eq!(s.tx_state(), TxState::Idle);
        }
    });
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
            let pid = wait_active(&t, "terminate-me").await;
            let mut killer = open(&t).await;
            let sql = format!("select pg_terminate_backend({pid})");
            assert_eq!(one_row(&mut killer, &sql).await, [Value::Bool(true)]);
            Instant::now()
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

/// Starts a worker on `t` in `mode` and waits for the first `TxState`.
fn start_mode(rt: &Runtime, t: &Target, mode: TxMode) -> (SessionHandle, Events) {
    let (tx, rx) = mpsc::channel();
    let spec = SessionSpec {
        config: config(t),
        database: None,
        ctx: ctx(),
        timeout: CONNECT,
        mode,
        read_only: false,
        agent: false,
    };
    let h = spawn_session(rt.handle(), ID, spec, tx);
    let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
    assert!(
        matches!(evs.last(), Some(SessionEvent::TxState { state: TxState::Idle, mode: m }) if *m == mode),
        "{}: {evs:?}",
        t.name
    );
    (h, rx)
}

/// Runs `sql` (one or more statements, autocommit) on a new connection to
/// `t`, panicking on error.
async fn setup(t: &Target, sql: &[&str]) {
    let mut s = open(t).await;
    for stmt in sql {
        query(&mut s, stmt)
            .await
            .unwrap_or_else(|e| panic!("{}: {stmt}: {e}", t.name));
    }
}

/// The number of rows of `table`, counted on a new connection.
async fn count(t: &Target, table: &str) -> i64 {
    let mut s = open(t).await;
    match one_row(&mut s, &format!("select count(*) from {table}")).await[..] {
        [Value::Int(n)] => n,
        ref other => panic!("{other:?}"),
    }
}

fn tx_state_is(e: &SessionEvent, want: TxState) -> bool {
    matches!(e, SessionEvent::TxState { state, .. } if *state == want)
}

fn last_tx_state(evs: &[SessionEvent]) -> Option<TxState> {
    evs.iter().rev().find_map(|e| match e {
        SessionEvent::TxState { state, .. } => Some(*state),
        _ => None,
    })
}

#[test]
fn metadata_lists() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            setup(
                &t,
                &[
                    "drop schema if exists s cascade",
                    "create schema s",
                    "create table s.p(id int primary key)",
                    "create table s.c(id int, p_id int references s.p(id), \
                     g int generated always as (id*2) stored)",
                    "create index ci on s.c(p_id)",
                    "create view s.v as select 1",
                ],
            )
            .await;
            let mut s = open(&t).await;
            let dbs = s.list_databases().await.unwrap();
            assert!(dbs.iter().any(|d| d == "dbtui"), "{dbs:?}");
            assert!(dbs.iter().any(|d| d == "other"), "{dbs:?}");
            assert!(!dbs.iter().any(|d| d.starts_with("template")), "{dbs:?}");
            let mut sorted = dbs.clone();
            sorted.sort();
            assert_eq!(dbs, sorted);

            let schemas: Vec<String> = s
                .list_schemas()
                .await
                .unwrap()
                .into_iter()
                .map(|x| x.name)
                .collect();
            assert!(schemas.iter().any(|n| n == "s"), "{schemas:?}");
            assert!(schemas.iter().any(|n| n == "public"), "{schemas:?}");
            assert!(
                !schemas
                    .iter()
                    .any(|n| n.starts_with("pg_") || n == "information_schema"),
                "{schemas:?}"
            );

            let tables = s.list_tables("s").await.unwrap();
            let table = |name: &str, kind| TableInfo {
                schema: "s".into(),
                name: name.into(),
                kind,
                partition_of: None,
            };
            assert_eq!(
                tables,
                [
                    table("c", TableType::Table),
                    table("p", TableType::Table),
                    table("v", TableType::View)
                ]
            );

            let d = s.describe_table("s", "c").await.unwrap();
            assert_eq!(d.table, table("c", TableType::Table));
            let cols: Vec<_> = d
                .columns
                .iter()
                .map(|c| (c.name.as_str(), c.type_name.as_str(), c.generated))
                .collect();
            assert_eq!(
                cols,
                [
                    ("id", "integer", false),
                    ("p_id", "integer", false),
                    ("g", "integer", true)
                ]
            );
            assert!(d.columns.iter().all(|c| c.nullable && !c.primary_key));
            assert_eq!(
                d.indexes,
                [IndexInfo {
                    name: "ci".into(),
                    columns: vec!["p_id".into()],
                    unique: false,
                    ..Default::default()
                }]
            );
            let fk = ForeignKey {
                name: Some("c_p_id_fkey".into()),
                from_schema: "s".into(),
                from_table: "c".into(),
                from_columns: vec!["p_id".into()],
                to_schema: "s".into(),
                to_table: "p".into(),
                to_columns: vec!["id".into()],
            };
            assert_eq!(d.foreign_keys, std::slice::from_ref(&fk));
            assert_eq!(s.foreign_keys("s").await.unwrap(), [fk]);

            let p = s.describe_table("s", "p").await.unwrap();
            assert_eq!(p.columns.len(), 1);
            assert!(p.columns[0].primary_key && !p.columns[0].nullable);
            assert_eq!(p.indexes.len(), 1);
            assert!(p.indexes[0].unique, "{:?}", p.indexes);
            assert!(p.foreign_keys.is_empty());

            let v = s.describe_table("s", "v").await.unwrap();
            assert_eq!(v.table.kind, TableType::View);
            assert_eq!(v.columns.len(), 1);

            match s.describe_table("s", "nope").await {
                Err(DbError::Query { message, .. }) => {
                    assert!(message.contains("nope"), "{message}")
                }
                other => panic!("{}: {other:?}", t.name),
            }
            assert_eq!(s.tx_state(), TxState::Idle);
        }
    });
}

#[test]
fn metadata_keeps_the_transaction() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            setup(
                &t,
                &[
                    "drop table if exists it_meta_tx",
                    "create table it_meta_tx(id int)",
                ],
            )
            .await;
            let mut s = open(&t).await;
            query(&mut s, "begin").await.unwrap();
            query(&mut s, "insert into it_meta_tx values (1)")
                .await
                .unwrap();
            assert_eq!(s.tx_state(), TxState::Open);
            // A failing lookup inside the transaction does not abort it.
            assert!(matches!(
                s.describe_table("public", "it_nope").await,
                Err(DbError::Query { .. })
            ));
            assert_eq!(s.tx_state(), TxState::Open);
            // One that succeeds sees the transaction's own work.
            let d = s.describe_table("public", "it_meta_tx").await.unwrap();
            assert_eq!(d.columns[0].name, "id");
            assert_eq!(one_row(&mut s, "select 1").await, [Value::Int(1)]);
            s.commit().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            assert_eq!(count(&t, "it_meta_tx").await, 1);

            // In a failed transaction a lookup fails and changes nothing.
            query(&mut s, "begin").await.unwrap();
            assert!(query(&mut s, "select 1/0").await.is_err());
            assert_eq!(s.tx_state(), TxState::Failed);
            assert!(s.list_schemas().await.is_err());
            assert_eq!(s.tx_state(), TxState::Failed);
            s.rollback().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            assert!(!s.list_schemas().await.unwrap().is_empty());
        }
    });
}

#[test]
fn manual_mode_commit_and_rollback() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(setup(
            &t,
            &[
                "drop table if exists it_manual",
                "create table it_manual(id int)",
            ],
        ));
        let (h, rx) = start_mode(&rt, &t, TxMode::Auto);
        h.send(SessionCommand::SetTxMode(TxMode::Manual));
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert!(evs.contains(&SessionEvent::TxDone {
            op: TxOp::SetMode,
            result: Ok(())
        }));

        exec(&h, 1, "insert into it_manual values (1)");
        let evs = collect_until(&rx, |e| tx_state_is(e, TxState::Open), CONNECT);
        assert!(
            evs.iter().any(|e| matches!(e, SessionEvent::Done { .. })),
            "{evs:?}"
        );
        h.send(SessionCommand::Rollback);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert!(evs.contains(&SessionEvent::TxDone {
            op: TxOp::Rollback,
            result: Ok(())
        }));
        assert_eq!(last_tx_state(&evs), Some(TxState::Idle));
        assert_eq!(rt.block_on(count(&t, "it_manual")), 0);

        exec(&h, 2, "insert into it_manual values (2)");
        collect_until(&rx, |e| tx_state_is(e, TxState::Open), CONNECT);
        // Not visible elsewhere before the commit.
        assert_eq!(rt.block_on(count(&t, "it_manual")), 0);
        h.send(SessionCommand::Commit);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert!(evs.contains(&SessionEvent::TxDone {
            op: TxOp::Commit,
            result: Ok(())
        }));
        assert_eq!(last_tx_state(&evs), Some(TxState::Idle));
        assert!(
            !evs.iter().any(|e| matches!(e, SessionEvent::TxNotice(_))),
            "{evs:?}"
        );
        assert_eq!(rt.block_on(count(&t, "it_manual")), 1);
    }
}

#[test]
fn failed_transaction_state() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(setup(
            &t,
            &[
                "drop table if exists it_failed",
                "create table it_failed(id int)",
            ],
        ));
        let (h, rx) = start_mode(&rt, &t, TxMode::Auto);
        h.send(SessionCommand::Execute {
            run_id: 1,
            statements: vec![
                "begin".into(),
                "insert into it_failed values (1)".into(),
                "select 1/0".into(),
            ],
        });
        // The state the failure left comes before the failure itself.
        let evs = collect_until(
            &rx,
            |e| matches!(e, SessionEvent::Failed { index: 2, .. }),
            CONNECT,
        );
        let state = evs.iter().position(|e| tx_state_is(e, TxState::Failed));
        assert_eq!(state, Some(evs.len() - 2), "{evs:?}");
        h.send(SessionCommand::Commit);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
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
        assert_eq!(rt.block_on(count(&t, "it_failed")), 0);
    }
}

#[test]
fn manual_mode_vacuum() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(setup(
            &t,
            &[
                "drop table if exists it_vacuum",
                "create table it_vacuum(id int)",
            ],
        ));
        let (h, rx) = start_mode(&rt, &t, TxMode::Manual);
        exec(&h, 1, "vacuum it_vacuum");
        let evs = collect_until(&rx, |e| is_end(e, 1), CONNECT);
        assert!(
            matches!(evs.last(), Some(SessionEvent::Done { .. })),
            "{}: {evs:?}",
            t.name
        );
        // Still Idle: no TxState follows.
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "{}",
            t.name
        );

        exec(&h, 2, "insert into it_vacuum values (1)");
        collect_until(&rx, |e| tx_state_is(e, TxState::Open), CONNECT);
        exec(&h, 3, "vacuum it_vacuum");
        let evs = collect_until(&rx, |e| is_end(e, 3), CONNECT);
        assert!(
            matches!(
                evs.last(),
                Some(SessionEvent::Failed {
                    error: DbError::Refused(Msg::TxBlocksStatement),
                    ..
                })
            ),
            "{evs:?}"
        );
        // Nothing reached the server: the transaction is still open.
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        h.send(SessionCommand::Commit);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert!(evs.contains(&SessionEvent::TxDone {
            op: TxOp::Commit,
            result: Ok(())
        }));
        assert_eq!(rt.block_on(count(&t, "it_vacuum")), 1);
    }
}

#[test]
fn manual_mode_pending_page_commit() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(setup(
            &t,
            &[
                "drop table if exists it_pending",
                "create table it_pending(id int)",
            ],
        ));
        let (h, rx) = start_mode(&rt, &t, TxMode::Manual);
        exec(&h, 1, "insert into it_pending values (1)");
        collect_until(&rx, |e| tx_state_is(e, TxState::Open), CONNECT);
        exec(&h, 2, "select generate_series(1, 2000)");
        collect_rows(&rx, 500);
        h.send(SessionCommand::Commit);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert_eq!(evs[0], SessionEvent::Draining { run_id: 2 }, "{evs:?}");
        assert!(evs.contains(&SessionEvent::TxDone {
            op: TxOp::Commit,
            result: Ok(())
        }));
        assert_eq!(last_tx_state(&evs), Some(TxState::Idle));
        assert_eq!(rt.block_on(count(&t, "it_pending")), 1);
    }
}

#[test]
fn second_database_session() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open_session(&config(&t), Some("other"), &ctx(), CONNECT, false)
                .await
                .unwrap_or_else(|e| panic!("{}: {e}", t.name));
            assert_eq!(s.current_database(), Some("other"));
            assert_eq!(
                one_row(&mut s, "select current_database()").await,
                [Value::Text("other".into())]
            );
            let d = open(&t).await;
            assert_eq!(d.current_database(), Some("dbtui"));
        }
    });
}

#[test]
fn metadata_orders_key_columns() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            setup(
                &t,
                &[
                    "drop schema if exists s2 cascade",
                    "create schema s2",
                    "create table s2.p(a int, b int, primary key (b, a))",
                    "create table s2.c(x int, y int, \
                     constraint c_fk foreign key (y, x) references s2.p(b, a))",
                    "create index ce on s2.c((x + 1), y) include (x)",
                    "create table s2.part(id int) partition by range (id)",
                    "create materialized view s2.mv as select 1 as one",
                    r#"create table s2."Odd ""x"" T"(id int)"#,
                ],
            )
            .await;
            let mut s = open(&t).await;
            let kinds: Vec<_> = s
                .list_tables("s2")
                .await
                .unwrap()
                .into_iter()
                .map(|x| (x.name, x.kind))
                .collect();
            assert_eq!(
                kinds,
                [
                    ("Odd \"x\" T".to_string(), TableType::Table),
                    ("c".to_string(), TableType::Table),
                    ("mv".to_string(), TableType::View),
                    ("p".to_string(), TableType::Table),
                    ("part".to_string(), TableType::Table)
                ]
            );
            let d = s.describe_table("s2", "c").await.unwrap();
            assert_eq!(d.foreign_keys.len(), 1);
            let fk = &d.foreign_keys[0];
            assert_eq!(fk.name.as_deref(), Some("c_fk"));
            assert_eq!(fk.from_columns, ["y", "x"]);
            assert_eq!(fk.to_columns, ["b", "a"]);
            assert_eq!(d.indexes[0].name, "ce");
            assert_eq!(d.indexes[0].columns, ["(x + 1)", "y"]);
            let p = s.describe_table("s2", "p").await.unwrap();
            assert!(p.columns.iter().all(|c| c.primary_key));
            assert_eq!(p.indexes[0].columns, ["b", "a"]);
            // Names that need quoting are not a problem.
            let odd = s.describe_table("s2", "Odd \"x\" T").await.unwrap();
            assert_eq!(odd.columns[0].name, "id");
        }
    });
}

/// `(table, [(column, type, nullable, primary_key, generated)])` of a
/// whole-schema lookup.
type ColumnShape = Vec<(String, Vec<(String, String, bool, bool, bool)>)>;

fn column_shape(v: &[TableColumns]) -> ColumnShape {
    v.iter()
        .map(|t| {
            let cols = t
                .columns
                .iter()
                .map(|c| {
                    (
                        c.name.clone(),
                        c.type_name.clone(),
                        c.nullable,
                        c.primary_key,
                        c.generated,
                    )
                })
                .collect();
            (t.table.clone(), cols)
        })
        .collect()
}

fn col(
    name: &str,
    ty: &str,
    nullable: bool,
    pk: bool,
    generated: bool,
) -> (String, String, bool, bool, bool) {
    (name.into(), ty.into(), nullable, pk, generated)
}

#[test]
fn schema_columns_and_search_path() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            // A role of its own: the servers are shared by parallel tests,
            // so the search path of the test role is not ours to change.
            let role = format!("it_sp_{}", std::process::id());
            setup(
                &t,
                &[
                    "drop schema if exists app cascade",
                    "create schema app",
                    "create table app.ev(id int, at timestamptz, note text) partition by range (id)",
                    "create table app.ev_2026_01 partition of app.ev for values from (1) to (100)",
                    "create table app.ev_2026_02 partition of app.ev for values from (100) to (200)",
                    "create table app.plain(a int primary key, g int generated always as (a*2) stored)",
                    "create view app.v as select a from app.plain",
                    &format!("drop role if exists {role}"),
                    &format!("create role {role} login password 'it-pw'"),
                    &format!("alter role {role} set search_path = app, public"),
                    &format!("grant usage on schema app to {role}"),
                ],
            )
            .await;
            let mut s = open(&t).await;

            let got = s.schema_columns("app").await.unwrap();
            assert_eq!(
                column_shape(&got),
                [
                    (
                        "ev".to_string(),
                        vec![
                            col("id", "integer", true, false, false),
                            col("at", "timestamp with time zone", true, false, false),
                            col("note", "text", true, false, false),
                        ]
                    ),
                    (
                        "plain".to_string(),
                        vec![
                            col("a", "integer", false, true, false),
                            col("g", "integer", true, false, true),
                        ]
                    ),
                    (
                        "v".to_string(),
                        vec![col("a", "integer", true, false, false)]
                    ),
                ],
                "{}",
                t.name
            );
            assert!(s.schema_columns("it_nope").await.unwrap().is_empty());

            // The partitions are tables, each with its parent.
            let tables: Vec<_> = s
                .list_tables("app")
                .await
                .unwrap()
                .into_iter()
                .map(|x| (x.name, x.partition_of))
                .collect();
            let parent = Some("ev".to_string());
            assert_eq!(
                tables,
                [
                    ("ev".to_string(), None),
                    ("ev_2026_01".to_string(), parent.clone()),
                    ("ev_2026_02".to_string(), parent),
                    ("plain".to_string(), None),
                    ("v".to_string(), None),
                ],
                "{}",
                t.name
            );

            // The test role's own search path has no `app`.
            assert_eq!(s.search_path().await.unwrap(), ["public"]);
            let mut cfg = config(&t);
            if let ConnectionParams::Network { user, .. } = &mut cfg.params {
                *user = role.clone();
            }
            let mut r = open_session(&cfg, None, &ctx_with("it-pw"), CONNECT, false)
                .await
                .unwrap_or_else(|e| panic!("{}: {e}", t.name));
            let path = r.search_path().await;
            drop(r);
            setup(
                &t,
                &[
                    "drop schema if exists app cascade",
                    &format!("drop owned by {role}"),
                    &format!("drop role {role}"),
                ],
            )
            .await;
            assert_eq!(path.unwrap(), ["app", "public"], "{}", t.name);
        }
    });
}

/// A metadata lookup that fails after the tracker believes a transaction
/// is open, though the server has none: the lookup's `SAVEPOINT` is
/// refused (`25P01`), so it runs on its own, and its error is reported
/// without touching anything else. (PostgreSQL never leaves a tracker in
/// [`TxState::Unknown`], so this is the way to the savepoint's "no
/// transaction after all" branch; the open-transaction branch is covered
/// by `metadata_keeps_the_transaction`.)
#[test]
fn metadata_unknown_branch() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            query(&mut s, "begin").await.unwrap();
            // The first statement is a SELECT, so the tracker misses the
            // COMMIT that follows it.
            query(&mut s, "select 1; commit").await.unwrap();
            assert_eq!(s.tx_state(), TxState::Open, "{}", t.name);

            let err = s.describe_table("public", "it_nope").await;
            assert!(matches!(err, Err(DbError::Query { .. })), "{err:?}");
            // The error left the state as it was, and the session works.
            assert_eq!(s.tx_state(), TxState::Open, "{}", t.name);
            assert!(!s.list_schemas().await.unwrap().is_empty());
            assert_eq!(one_row(&mut s, "select 1").await, [Value::Int(1)]);
            s.rollback().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
        }
    });
}

/// The `v` values of `table` in `id` order, read through `s`.
async fn values(s: &mut Box<dyn Session>, table: &str) -> Vec<Vec<Value>> {
    let sql = format!("select id, v from {table} order by id");
    query(s, &sql)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .1
}

/// `(1, 'a'), (2, 'b')` as [`values`] returns them.
fn ab() -> Vec<Vec<Value>> {
    vec![
        vec![Value::Int(1), Value::Text("a".into())],
        vec![Value::Int(2), Value::Text("b".into())],
    ]
}

/// Creates `table(id int primary key, v text, n int)` holding `(1, 'a')`
/// and `(2, 'b')`.
async fn explain_table(t: &Target, table: &str) {
    setup(
        t,
        &[
            &format!("drop table if exists {table}"),
            &format!("create table {table}(id int primary key, v text, n int)"),
            &format!("insert into {table} values (1, 'a', 1), (2, 'b', 2)"),
        ],
    )
    .await;
}

/// Waits until a statement containing `needle` is running on `t`.
async fn wait_running(t: &Target, needle: &str) {
    let mut s = open(t).await;
    // Split so this query never matches itself.
    let (head, tail) = needle.split_at(1);
    let sql = format!(
        "select pid::int8 from pg_stat_activity where state = 'active' \
         and query like '%' || '{head}' || '{tail}%' and pid <> pg_backend_pid()"
    );
    let deadline = Instant::now() + CONNECT;
    while query(&mut s, &sql).await.unwrap().1.is_empty() {
        assert!(Instant::now() < deadline, "{needle} never showed up");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn explain_estimate_and_analyze() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_forms").await;
            let mut s = open(&t).await;
            for analyze in [false, true] {
                let raw = s
                    .explain("select * from it_explain_forms where id = 1", analyze)
                    .await
                    .unwrap_or_else(|e| panic!("{}: {e}", t.name));
                assert_eq!(raw.format, PlanFormat::PostgresJson, "{}", t.name);
                assert_eq!(raw.analyzed, analyze, "{}", t.name);
                assert!(raw.notes.is_empty(), "{:?}", raw.notes);
                let plan = databasetui::plan::parse(raw);
                assert_eq!(plan.roots.len(), 1, "{}: {plan:?}", t.name);
                assert_eq!(plan.analyzed, analyze, "{}", t.name);
                assert_eq!(s.tx_state(), TxState::Idle);
            }
        }
    });
}

#[test]
fn analyze_write_is_undone() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_write").await;
            let mut s = open(&t).await;
            let raw = s
                .explain("update it_explain_write set v = 'x'", true)
                .await
                .unwrap_or_else(|e| panic!("{}: {e}", t.name));
            assert!(raw.analyzed);
            // The plan measured the update: it ran.
            assert!(raw.text.contains("\"Actual Rows\""), "{}", raw.text);
            assert_eq!(s.tx_state(), TxState::Idle);
            assert_eq!(values(&mut s, "it_explain_write").await, ab());
            assert_eq!(values(&mut open(&t).await, "it_explain_write").await, ab());
            // Several statements are refused: the second would run outside
            // the EXPLAIN (and a COMMIT among them would end the undo).
            assert!(matches!(
                s.explain("select 1; delete from it_explain_write", true)
                    .await,
                Err(DbError::Unsupported(_))
            ));
            // A delete, estimated or analyzed, deletes nothing.
            for analyze in [false, true] {
                s.explain("delete from it_explain_write", analyze)
                    .await
                    .unwrap();
                assert_eq!(count(&t, "it_explain_write").await, 2);
                assert_eq!(s.tx_state(), TxState::Idle);
            }
        }
    });
}

#[test]
fn analyze_write_inside_open_tx_keeps_user_write() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_tx").await;
            let mut s = open(&t).await;
            s.set_tx_mode(TxMode::Manual).await.unwrap();
            query(&mut s, "insert into it_explain_tx values (3, 'c', 3)")
                .await
                .unwrap();
            assert_eq!(s.tx_state(), TxState::Open);
            s.explain("delete from it_explain_tx", true)
                .await
                .unwrap_or_else(|e| panic!("{}: {e}", t.name));
            assert_eq!(s.tx_state(), TxState::Open);
            // The user's insert is still in the transaction; the delete is not.
            let mut want = ab();
            want.push(vec![Value::Int(3), Value::Text("c".into())]);
            assert_eq!(values(&mut s, "it_explain_tx").await, want);
            assert_eq!(count(&t, "it_explain_tx").await, 2);
            s.rollback().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            assert_eq!(values(&mut s, "it_explain_tx").await, ab());
        }
    });
}

#[test]
fn analyze_error_is_undone() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_err").await;
            // Row 1 is updated before row 2 divides by zero.
            let failing = "update it_explain_err set n = 10 / (id - 2)";
            let mut s = open(&t).await;
            match s.explain(failing, true).await {
                Err(DbError::Query { message, .. }) => {
                    assert!(message.contains("division by zero"), "{message}")
                }
                other => panic!("{}: {other:?}", t.name),
            }
            assert_eq!(s.tx_state(), TxState::Idle);
            assert_eq!(
                one_row(&mut s, "select sum(n) from it_explain_err").await,
                [Value::Int(3)]
            );

            // Inside an open transaction: it stays open and usable, with
            // the user's work.
            query(&mut s, "begin").await.unwrap();
            query(&mut s, "insert into it_explain_err values (3, 'c', 3)")
                .await
                .unwrap();
            assert!(s.explain(failing, true).await.is_err());
            assert_eq!(s.tx_state(), TxState::Open);
            assert_eq!(
                one_row(&mut s, "select sum(n) from it_explain_err").await,
                [Value::Int(6)]
            );
            s.commit().await.unwrap();
            assert_eq!(count(&t, "it_explain_err").await, 3);

            // A transaction the server already aborted stays failed: the
            // savepoint is refused, as any statement would be.
            query(&mut s, "begin").await.unwrap();
            assert!(query(&mut s, "select 1/0").await.is_err());
            assert_eq!(s.tx_state(), TxState::Failed);
            match s.explain("select 1", true).await {
                Err(DbError::Query { message, .. }) => {
                    assert!(message.contains("aborted"), "{message}")
                }
                other => panic!("{}: {other:?}", t.name),
            }
            assert_eq!(s.tx_state(), TxState::Failed);
            s.rollback().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
        }
    });
}

#[test]
fn analyze_cancelled_is_undone() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_cancel").await;
            // The update writes every row before the first sleep.
            let slow = "with w as (update it_explain_cancel set v = 'x' returning id) \
                        select pg_sleep(5) from w";
            let mut s = open(&t).await;
            for manual in [false, true] {
                if manual {
                    s.set_tx_mode(TxMode::Manual).await.unwrap();
                    query(&mut s, "insert into it_explain_cancel values (3, 'c', 3)")
                        .await
                        .unwrap();
                }
                let before = s.tx_state();
                let cancel = s.cancel_handle();
                let at = Instant::now();
                let canceller = async {
                    wait_running(&t, "it_explain_cancel set v").await;
                    cancel.cancel().await.unwrap();
                };
                let (res, ()) = tokio::join!(s.explain(slow, true), canceller);
                assert!(
                    matches!(res, Err(DbError::Cancelled)),
                    "{}: {res:?}",
                    t.name
                );
                assert!(at.elapsed() < Duration::from_secs(5), "{:?}", at.elapsed());
                assert_eq!(s.tx_state(), before);
                let mut want = ab();
                if manual {
                    want.push(vec![Value::Int(3), Value::Text("c".into())]);
                }
                assert_eq!(values(&mut s, "it_explain_cancel").await, want);
                assert_eq!(count(&t, "it_explain_cancel").await, 2);
            }
            s.rollback().await.unwrap();
            assert_eq!(values(&mut s, "it_explain_cancel").await, ab());
        }
    });
}

/// A new run while an EXPLAIN runs inside an open transaction (what the
/// app no longer asks about): the worker cancels the EXPLAIN, which goes
/// back to its savepoint only; the user's transaction stays open with its
/// work, and the new run sees it.
#[test]
fn rerun_cancels_explain_keeps_tx() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(explain_table(&t, "it_rerun_explain"));
        let (h, rx) = start_mode(&rt, &t, TxMode::Auto);
        exec(&h, 1, "begin");
        collect_until(&rx, |e| tx_state_is(e, TxState::Open), CONNECT);
        exec(&h, 2, "insert into it_rerun_explain values (3, 'c', 3)");
        collect_until(&rx, |e| is_end(e, 2), CONNECT);
        for analyze in [false, true] {
            let run = if analyze { 4 } else { 3 };
            let slow = format!(
                "select pg_sleep(5) from it_rerun_explain where id = {}",
                run - 2
            );
            h.send(SessionCommand::Explain {
                run_id: run,
                statements: vec![slow],
                analyze,
            });
            if analyze {
                rt.block_on(wait_running(&t, "pg_sleep(5) from it_rerun_explain"));
            } else {
                // A plain EXPLAIN plans and ends at once: the new run
                // follows it right away, wherever it is.
                collect_until(
                    &rx,
                    |e| matches!(e, SessionEvent::Started { run_id, .. } if *run_id == run),
                    CONNECT,
                );
            }
            let at = Instant::now();
            exec(&h, 10 + run, "select count(*) from it_rerun_explain");
            let evs = collect_until(&rx, |e| is_end(e, 10 + run), CONNECT);
            assert!(at.elapsed() < Duration::from_secs(4), "{:?}", at.elapsed());
            if analyze {
                assert!(
                    evs.iter().any(|e| matches!(
                        e,
                        SessionEvent::Failed { run_id, error: DbError::Cancelled, .. } if *run_id == run
                    )),
                    "{}: {evs:?}",
                    t.name
                );
            }
            assert!(
                evs.iter().any(|e| matches!(e, SessionEvent::Rows { rows, .. } if rows == &[vec![Value::Int(3)]])),
                "{}: the insert is still there: {evs:?}",
                t.name
            );
            assert!(
                matches!(evs.last(), Some(SessionEvent::Done { .. })),
                "{}: {evs:?}",
                t.name
            );
            assert!(
                !evs.iter()
                    .any(|e| matches!(e, SessionEvent::TxState { .. })),
                "{}: the state stays Open: {evs:?}",
                t.name
            );
        }
        exec(&h, 20, "commit");
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert_eq!(last_tx_state(&evs), Some(TxState::Idle), "{}", t.name);
        assert_eq!(rt.block_on(count(&t, "it_rerun_explain")), 3);
    }
}

/// Cancels that land anywhere in an EXPLAIN inside an open transaction
/// never cost the user's transaction: the cancel follows the EXPLAIN after
/// a delay that sweeps across the statement and its undo. (A cancel cannot
/// be timed onto the opening savepoint from here, since the side connection
/// takes longer than its round trip; the driver's unit test
/// `cancels_never_reach_the_explain_wrapper` covers it.)
#[test]
fn explain_cancel_anywhere_keeps_tx() {
    const ROUNDS: u64 = 50;
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(explain_table(&t, "it_explain_cancel_sweep"));
        let (h, rx) = start_mode(&rt, &t, TxMode::Auto);
        exec(&h, 1, "begin");
        collect_until(&rx, |e| tx_state_is(e, TxState::Open), CONNECT);
        exec(
            &h,
            2,
            "insert into it_explain_cancel_sweep values (3, 'c', 3)",
        );
        collect_until(&rx, |e| is_end(e, 2), CONNECT);
        let mut cancelled = 0;
        for i in 0..ROUNDS {
            let run = 10 + i;
            h.send(SessionCommand::Explain {
                run_id: run,
                statements: vec![
                    "select pg_sleep(0.002) from it_explain_cancel_sweep where id = 1".into(),
                ],
                analyze: i % 2 == 1,
            });
            collect_until(
                &rx,
                |e| matches!(e, SessionEvent::Started { run_id, .. } if *run_id == run),
                CONNECT,
            );
            std::thread::sleep(Duration::from_micros(i * 60));
            h.send(SessionCommand::Cancel);
            let evs = collect_until(&rx, |e| is_end(e, run), CONNECT);
            assert!(
                !evs.iter()
                    .any(|e| matches!(e, SessionEvent::TxState { .. })),
                "{} round {i}: the state stays Open: {evs:?}",
                t.name
            );
            match evs.last() {
                Some(SessionEvent::Failed {
                    error: DbError::Cancelled,
                    ..
                }) => cancelled += 1,
                Some(SessionEvent::Done { .. }) => {}
                other => panic!("{} round {i}: {other:?} in {evs:?}", t.name),
            }
        }
        // Some cancels took effect (the rest came after the plan).
        assert!(cancelled > 0, "{}", t.name);
        exec(
            &h,
            100,
            "select count(*) from it_explain_cancel_sweep where id = 3",
        );
        let evs = collect_until(&rx, |e| is_end(e, 100), CONNECT);
        assert!(
            evs.iter().any(
                |e| matches!(e, SessionEvent::Rows { rows, .. } if rows == &[vec![Value::Int(1)]])
            ),
            "{}: the insert is still there: {evs:?}",
            t.name
        );
        exec(&h, 101, "commit");
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert_eq!(last_tx_state(&evs), Some(TxState::Idle), "{}", t.name);
        assert_eq!(rt.block_on(count(&t, "it_explain_cancel_sweep")), 3);
    }
}

#[test]
fn explain_error_position_is_relative_to_sql() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_pos").await;
            let mut s = open(&t).await;
            let sql = "select nope from it_explain_pos";
            for analyze in [false, true] {
                match s.explain(sql, analyze).await {
                    Err(DbError::Query {
                        position: Some(p), ..
                    }) => assert!(sql[p..].starts_with("nope"), "{}: {p}", t.name),
                    other => panic!("{}: {other:?}", t.name),
                }
                assert_eq!(s.tx_state(), TxState::Idle);
            }
            assert_eq!(one_row(&mut s, "select 1").await, [Value::Int(1)]);
        }
    });
}

async fn open_read_only(t: &Target) -> Box<dyn Session> {
    open_session(&config(t), None, &ctx(), CONNECT, true)
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", t.name))
}

/// A read-only session (the AI agent's, design §5.2): the server refuses
/// every write, none survives, and the session stays usable (a cancel
/// included) with no transaction of its own.
#[test]
fn read_only_session_never_writes() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_read_only").await;
            setup(
                &t,
                &[
                    "drop table if exists it_read_only_new",
                    "drop sequence if exists it_read_only_seq",
                    "create sequence it_read_only_seq",
                ],
            )
            .await;
            let mut s = open_read_only(&t).await;
            for sql in [
                "insert into it_read_only values (3, 'c', 3)",
                "update it_read_only set v = 'x' where id = 1",
                "with d as (delete from it_read_only returning *) select * from d",
                "create table it_read_only_new(x int)",
                "select nextval('it_read_only_seq')",
                // Read-write mode can only be set before the first query.
                "do $$ begin set transaction read write; \
                 insert into it_read_only values (3, 'c', 3); end $$",
                "select set_config('transaction_read_only', 'off', false)",
            ] {
                let res = query(&mut s, sql).await;
                assert!(
                    matches!(res, Err(DbError::Query { .. })),
                    "{}: {sql}: {res:?}",
                    t.name
                );
                assert_eq!(s.tx_state(), TxState::Idle, "{}: {sql}", t.name);
            }
            // Several statements are refused: a COMMIT among them would
            // end the read-only transaction before the next one.
            let res = query(
                &mut s,
                "commit; insert into it_read_only values (4, 'd', 4)",
            )
            .await;
            assert!(matches!(res, Err(DbError::Unsupported(_))), "{res:?}");
            // A statement ending the transaction leaves nothing open.
            query(&mut s, "commit").await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            // An error still points into the statement.
            let sql = "select nope from it_read_only";
            match query(&mut s, sql).await {
                Err(DbError::Query {
                    position: Some(p), ..
                }) => assert!(sql[p..].starts_with("nope"), "{}: {p}", t.name),
                other => panic!("{}: {other:?}", t.name),
            }

            // Nothing changed, as a normal session sees it.
            let mut w = open(&t).await;
            assert_eq!(values(&mut w, "it_read_only").await, ab());
            assert_eq!(
                one_row(&mut w, "select to_regclass('it_read_only_new') is null").await,
                [Value::Bool(true)]
            );
            assert_eq!(
                one_row(&mut w, "select is_called from it_read_only_seq").await,
                [Value::Bool(false)]
            );
            assert_eq!(one_row(&mut s, "select 1").await, [Value::Int(1)]);

            // No transaction can be opened or ended by the caller.
            assert!(matches!(
                s.set_tx_mode(TxMode::Manual).await,
                Err(DbError::Unsupported(_))
            ));
            s.set_tx_mode(TxMode::Auto).await.unwrap();
            s.commit().await.unwrap();
            s.rollback().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);

            // A cancel stops the statement; the session stays usable and
            // read-only.
            let slow = "select pg_sleep(5) -- it_read_only_sleep";
            let cancel = s.cancel_handle();
            let at = Instant::now();
            let canceller = async {
                wait_running(&t, "it_read_only_sleep").await;
                cancel.cancel().await.unwrap();
            };
            let (res, ()) = tokio::join!(query(&mut s, slow), canceller);
            assert!(
                matches!(res, Err(DbError::Cancelled)),
                "{}: {res:?}",
                t.name
            );
            assert!(at.elapsed() < Duration::from_secs(5), "{:?}", at.elapsed());
            assert_eq!(s.tx_state(), TxState::Idle);
            // The next statement gets its own handle, as the worker makes
            // one per statement (the old one's request would count).
            let _ = s.cancel_handle();
            assert_eq!(one_row(&mut s, "select 1").await, [Value::Int(1)]);
            let res = query(&mut s, "insert into it_read_only values (3, 'c', 3)").await;
            assert!(matches!(res, Err(DbError::Query { .. })), "{res:?}");
            assert_eq!(count(&t, "it_read_only").await, 2);
        }
    });
}

/// Cancels landing anywhere in a read-only statement (on its `BEGIN READ
/// ONLY`, the statement or its `ROLLBACK`) never report a transaction,
/// and never let a write through.
#[test]
fn read_only_cancel_anywhere() {
    const ROUNDS: u64 = 40;
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(explain_table(&t, "it_read_only_sweep"));
        let (tx, rx) = mpsc::channel();
        let spec = SessionSpec {
            config: config(&t),
            database: None,
            ctx: ctx(),
            timeout: CONNECT,
            mode: TxMode::Auto,
            read_only: true,
            agent: false,
        };
        let h = spawn_session(rt.handle(), ID, spec, tx);
        collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        let mut cancelled = 0;
        for i in 0..ROUNDS {
            let run = 10 + i;
            exec(
                &h,
                run,
                "select pg_sleep(0.002) from it_read_only_sweep where id = 1",
            );
            collect_until(
                &rx,
                |e| matches!(e, SessionEvent::Started { run_id, .. } if *run_id == run),
                CONNECT,
            );
            std::thread::sleep(Duration::from_micros(i * 60));
            h.send(SessionCommand::Cancel);
            let evs = collect_until(&rx, |e| is_end(e, run), CONNECT);
            assert!(
                !evs.iter()
                    .any(|e| matches!(e, SessionEvent::TxState { .. })),
                "{} round {i}: the state stays Idle: {evs:?}",
                t.name
            );
            match evs.last() {
                Some(SessionEvent::Failed {
                    error: DbError::Cancelled,
                    ..
                }) => cancelled += 1,
                Some(SessionEvent::Done { .. }) => {}
                other => panic!("{} round {i}: {other:?} in {evs:?}", t.name),
            }
        }
        assert!(cancelled > 0, "{}", t.name);
        // Still read-only, with no transaction left open: a write fails
        // and a query runs.
        exec(&h, 100, "insert into it_read_only_sweep values (3, 'c', 3)");
        let evs = collect_until(&rx, |e| is_end(e, 100), CONNECT);
        assert!(
            matches!(
                evs.last(),
                Some(SessionEvent::Failed {
                    error: DbError::Query { .. },
                    ..
                })
            ),
            "{}: {evs:?}",
            t.name
        );
        exec(&h, 101, "select count(*) from it_read_only_sweep");
        let evs = collect_until(&rx, |e| is_end(e, 101), CONNECT);
        assert!(
            evs.iter().any(
                |e| matches!(e, SessionEvent::Rows { rows, .. } if rows == &[vec![Value::Int(2)]])
            ),
            "{}: {evs:?}",
            t.name
        );
    }
}

/// What the agent could get past the guard on a server with
/// `standard_conforming_strings` off: the lexer reads `'\''` as the string
/// `\` and a second string, the server as the string `'` and two more
/// statements.
const SCS_EXPLOIT: &str = "SELECT '\\''; COMMIT; DELETE FROM it_agent_one; -- '";

/// The rows of every event in `evs`.
fn rows_of(evs: &[SessionEvent]) -> Vec<Vec<Value>> {
    evs.iter()
        .filter_map(|e| match e {
            SessionEvent::Rows { rows, .. } => Some(rows.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// The AI agent's sessions, opened as the app opens them
/// ([`SessionSpec::agent`]) on a database whose sessions start with
/// `standard_conforming_strings` off, in both modes: the session turns it
/// on, so the statement is read as the lexer reads it (one string) and
/// deletes nothing.
#[test]
fn agent_sessions_pin_standard_conforming_strings() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(async {
            setup(
                &t,
                &[
                    "drop database if exists it_scs_off with (force)",
                    "create database it_scs_off",
                    "alter database it_scs_off set standard_conforming_strings = off",
                ],
            )
            .await;
            let mut s = open_session(&config(&t), Some("it_scs_off"), &ctx(), CONNECT, false)
                .await
                .unwrap();
            assert_eq!(
                one_row(&mut s, "show standard_conforming_strings").await,
                [Value::Text("off".into())],
                "{}: the setup",
                t.name
            );
            for sql in [
                "create table it_agent_one(id int primary key)",
                "insert into it_agent_one values (1), (2)",
            ] {
                query(&mut s, sql).await.unwrap();
            }
        });
        for read_only in [true, false] {
            let (tx, rx) = mpsc::channel();
            let spec = SessionSpec::agent(
                config(&t),
                Some("it_scs_off".into()),
                read_only,
                ctx(),
                CONNECT,
            );
            let h = spawn_session(rt.handle(), ID, spec, tx);
            collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
            let checks: [(u64, &str); 3] = [
                (1, SCS_EXPLOIT),
                (2, "select count(*) from it_agent_one"),
                (3, "show standard_conforming_strings"),
            ];
            let mut outcomes = Vec::new();
            for (run, sql) in checks {
                exec(&h, run, sql);
                outcomes.push(collect_until(&rx, |e| is_end(e, run), CONNECT));
            }
            let who = format!("{} read_only={read_only}", t.name);
            // One statement, as the lexer reads it: a single string.
            assert_eq!(
                rows_of(&outcomes[0]),
                [[Value::Text(
                    "\\'; COMMIT; DELETE FROM it_agent_one; -- ".into()
                )]],
                "{who}: {:?}",
                outcomes[0]
            );
            assert_eq!(rows_of(&outcomes[1]), [[Value::Int(2)]], "{who}");
            assert_eq!(rows_of(&outcomes[2]), [[Value::Text("on".into())]], "{who}");
            h.send(SessionCommand::Close);
            rt.block_on(async {
                let mut s = open_session(&config(&t), Some("it_scs_off"), &ctx(), CONNECT, false)
                    .await
                    .unwrap();
                assert_eq!(
                    one_row(&mut s, "select count(*) from it_agent_one").await,
                    [Value::Int(2)],
                    "{who}"
                );
            });
        }
    }
}

/// Past a changed `standard_conforming_strings` (which the guard refuses,
/// but a function could still change), the server itself refuses a second
/// statement on an agent session, in both modes.
#[test]
fn agent_sessions_let_the_server_count_statements() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            setup(
                &t,
                &[
                    "drop table if exists it_agent_count",
                    "create table it_agent_count(id int primary key)",
                    "insert into it_agent_count values (1), (2)",
                    "create or replace function it_agent_scs_off() returns int \
                     language plpgsql as $$ begin \
                     perform set_config('standard_conforming_strings', 'off', false); \
                     return 1; end $$",
                ],
            )
            .await;
            let exploit = "SELECT '\\''; DELETE FROM it_agent_count; -- '";
            for read_only in [true, false] {
                let who = format!("{} read_only={read_only}", t.name);
                let mut s = open_agent_session(&config(&t), None, &ctx(), CONNECT, read_only)
                    .await
                    .unwrap_or_else(|e| panic!("{who}: {e}"));
                if !read_only {
                    s.set_tx_mode(TxMode::Manual).await.unwrap();
                    query(&mut s, "select it_agent_scs_off()").await.unwrap();
                    let res = query(&mut s, exploit).await;
                    assert!(res.is_err(), "{who}: {res:?}");
                    s.rollback().await.unwrap();
                } else {
                    // The read-only transaction undoes the setting with the
                    // statement: the next one is read with it on again, as
                    // the lexer reads it (one string).
                    query(&mut s, "select it_agent_scs_off()").await.unwrap();
                    let res = query(&mut s, exploit).await;
                    assert_eq!(
                        res.map(|(_, rows)| rows).ok(),
                        Some(vec![vec![Value::Text(
                            "\\'; DELETE FROM it_agent_count; -- ".into()
                        )]]),
                        "{who}"
                    );
                }
                assert_eq!(count(&t, "it_agent_count").await, 2, "{who}");
            }
        }
    });
}

/// Runs `sql` as run `run` on `h` and returns its events up to its end.
fn run_to_end(h: &SessionHandle, rx: &Events, run: u64, sql: &str) -> Vec<SessionEvent> {
    exec(h, run, sql);
    collect_until(rx, |e| is_end(e, run), CONNECT)
}

/// The AI agent's Free mode (ruling R9): each statement runs under a
/// savepoint, so a statement that fails, or is cancelled (the agent's
/// time limit, or the rows past its cap), undoes only itself; the
/// transaction stays open, and the writes before and after it commit.
#[test]
fn agent_free_mode_error_undoes_only_the_statement() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(setup(
            &t,
            &[
                "drop table if exists it_agent_tx",
                "create table it_agent_tx(id int primary key)",
            ],
        ));
        let (tx, rx) = mpsc::channel();
        let spec = SessionSpec::agent(config(&t), None, false, ctx(), CONNECT);
        let h = spawn_session(rt.handle(), ID, spec, tx);
        collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        let ends_with = |evs: &[SessionEvent], done: bool| {
            let last = evs
                .iter()
                .rev()
                .find(|e| matches!(e, SessionEvent::Done { .. } | SessionEvent::Failed { .. }));
            if done {
                matches!(last, Some(SessionEvent::Done { .. }))
            } else {
                matches!(last, Some(SessionEvent::Failed { .. }))
            }
        };
        let evs = run_to_end(&h, &rx, 1, "insert into it_agent_tx values (1)");
        assert!(ends_with(&evs, true), "{}: {evs:?}", t.name);
        // A typo.
        let evs = run_to_end(&h, &rx, 2, "insert into it_agent_tx valuez (2)");
        assert!(ends_with(&evs, false), "{}: {evs:?}", t.name);
        // A duplicate key: an error that ran part of the way.
        let evs = run_to_end(&h, &rx, 3, "insert into it_agent_tx values (3), (1)");
        assert!(ends_with(&evs, false), "{}: {evs:?}", t.name);
        // Cancelled while running (the agent's time limit).
        exec(&h, 4, "insert into it_agent_tx select 4 from pg_sleep(30)");
        collect_until(
            &rx,
            |e| matches!(e, SessionEvent::Started { run_id: 4, .. }),
            CONNECT,
        );
        rt.block_on(wait_running(&t, "pg_sleep(30)"));
        h.send(SessionCommand::Cancel);
        let evs = collect_until(&rx, |e| is_end(e, 4), CONNECT);
        assert!(
            evs.iter().any(|e| matches!(
                e,
                SessionEvent::Failed {
                    error: DbError::Cancelled,
                    ..
                }
            )),
            "{}: {evs:?}",
            t.name
        );
        // Cancelled past the agent's row cap, after the first page.
        exec(
            &h,
            5,
            "select g from generate_series(1, 200000) g, it_agent_tx",
        );
        collect_until(&rx, |e| matches!(e, SessionEvent::Rows { .. }), CONNECT);
        h.send(SessionCommand::Cancel);
        collect_until(&rx, |e| is_end(e, 5), CONNECT);
        // The transaction is still open and usable.
        let evs = run_to_end(&h, &rx, 6, "insert into it_agent_tx values (6)");
        assert!(ends_with(&evs, true), "{}: {evs:?}", t.name);
        assert!(
            !evs.iter().any(|e| tx_state_is(e, TxState::Failed)),
            "{}: {evs:?}",
            t.name
        );
        assert_eq!(
            rt.block_on(count(&t, "it_agent_tx")),
            0,
            "not committed yet"
        );
        h.send(SessionCommand::Commit);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxDone { .. }), CONNECT);
        assert!(
            evs.contains(&SessionEvent::TxDone {
                op: TxOp::Commit,
                result: Ok(())
            }),
            "{}: {evs:?}",
            t.name
        );
        rt.block_on(async {
            let mut s = open(&t).await;
            assert_eq!(
                query(&mut s, "select id from it_agent_tx order by id")
                    .await
                    .unwrap()
                    .1,
                [[Value::Int(1)], [Value::Int(6)]],
                "{}",
                t.name
            );
        });
        h.send(SessionCommand::Close);
    }
}

/// The AI agent's sessions bound their lock waits and idle transactions
/// (`lock_timeout` 10 s, `idle_in_transaction_session_timeout` 10 min);
/// the editor's keep the server's defaults. On a database whose own
/// limits are stricter, those stay, and a Free-mode transaction left idle
/// past them is rolled back by the server, which the session reports as a
/// lost connection (SQLSTATE `25P03`), not as a statement error.
#[test]
fn agent_sessions_bound_lock_waits_and_idle_transactions() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(async {
            setup(
                &t,
                &[
                    "drop database if exists it_strict_limits with (force)",
                    "create database it_strict_limits",
                    "alter database it_strict_limits set lock_timeout = '2s'",
                    "alter database it_strict_limits \
                     set idle_in_transaction_session_timeout = '2s'",
                ],
            )
            .await;
            let mut s = open(&t).await;
            assert_eq!(
                one_row(&mut s, "show lock_timeout").await,
                [Value::Text("0".into())],
                "{}: the editor's session",
                t.name
            );
            let mut s = open_session(
                &config(&t),
                Some("it_strict_limits"),
                &ctx(),
                CONNECT,
                false,
            )
            .await
            .unwrap();
            query(&mut s, "create table it_idle(id int primary key)")
                .await
                .unwrap();
        });
        let settings = "select current_setting('lock_timeout'), \
                        current_setting('idle_in_transaction_session_timeout')";
        for (database, want) in [
            (None, ["10s", "10min"]),
            (Some("it_strict_limits"), ["2s", "2s"]),
        ] {
            let who = format!("{} {database:?}", t.name);
            let (tx, rx) = mpsc::channel();
            let spec =
                SessionSpec::agent(config(&t), database.map(Into::into), false, ctx(), CONNECT);
            let h = spawn_session(rt.handle(), ID, spec, tx);
            collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
            let evs = run_to_end(&h, &rx, 1, settings);
            assert_eq!(
                rows_of(&evs),
                [want.map(|v| Value::Text(v.into()))],
                "{who}: {evs:?}"
            );
            if database.is_none() {
                h.send(SessionCommand::Close);
                continue;
            }
            let evs = run_to_end(&h, &rx, 2, "insert into it_idle values (1)");
            assert!(
                evs.iter().any(|e| matches!(e, SessionEvent::Done { .. })),
                "{who}: {evs:?}"
            );
            std::thread::sleep(Duration::from_secs(4));
            let evs = run_to_end(&h, &rx, 3, "select 1");
            assert!(
                evs.iter().any(|e| matches!(
                    e,
                    SessionEvent::Failed {
                        error: DbError::ConnectionLost(_),
                        ..
                    }
                )),
                "{who}: {evs:?}"
            );
            rt.block_on(async {
                let mut s = open_session(
                    &config(&t),
                    Some("it_strict_limits"),
                    &ctx(),
                    CONNECT,
                    false,
                )
                .await
                .unwrap();
                assert_eq!(
                    one_row(&mut s, "select count(*) from it_idle").await,
                    [Value::Int(0)],
                    "{who}: rolled back"
                );
            });
            h.send(SessionCommand::Close);
        }
    }
}
