//! MySQL and MariaDB driver against the servers of `compose.yaml` (MySQL
//! 8.0 and 8.4, MariaDB 10.6 and 11.4): connecting, product detection,
//! the server's own session defaults, TLS, authentication, types, several
//! result sets, paging, cancelling, error positions, a lost connection,
//! `information_schema` metadata, transactions (autocommit and manual,
//! implicit commits, `CALL`) and the server sync after `SET autocommit`
//! and `USE`.
//! Skipped unless `DBTUI_IT=1` (run
//! `scripts/it.sh mysql80 mysql84 mariadb106 mariadb114`).

mod common;

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use databasetui::config::connections::{ConnectionConfig, ConnectionParams, TlsMode};
use databasetui::db::types::*;
use databasetui::db::worker::*;
use databasetui::db::{open_agent_session, open_session, DbError, Session};
use databasetui::plan::{PlanFormat, PlanNote};
use tokio::runtime::Runtime;
use tokio::sync::mpsc as tmpsc;

use common::net::{config, config_tls, ctx, ctx_with, enabled, running, Target, MY, PASSWORD};

const CONNECT: Duration = Duration::from_secs(10);
const ID: SessionId = 1;

type Events = Receiver<(SessionId, SessionEvent)>;

/// The running MySQL and MariaDB targets, or none when the tests are
/// skipped.
fn targets() -> Vec<Target> {
    if enabled() {
        running(&MY)
    } else {
        Vec::new()
    }
}

/// The product a target runs.
fn product(t: &Target) -> Product {
    match t.kind {
        DriverKind::Mariadb => Product::Mariadb,
        _ => Product::Mysql,
    }
}

/// The `(major, minor)` version a target runs, from its service name
/// (`mysql84` -> 8.4, `mariadb114` -> 11.4).
fn major_minor(t: &Target) -> (u32, u32) {
    let digits = t.name.trim_start_matches(char::is_alphabetic);
    let (major, minor) = digits.split_at(digits.len() - 1);
    (major.parse().unwrap(), minor.parse().unwrap())
}

async fn open(t: &Target) -> Box<dyn Session> {
    open_session(&config(t), None, &ctx(), CONNECT, false)
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", t.name))
}

/// The columns (if any), rows and summary of running `sql`.
type Outcome = (Option<Vec<Column>>, Vec<Vec<Value>>, ExecSummary);

/// Runs `sql` and returns its columns, rows and summary.
async fn run(s: &mut Box<dyn Session>, sql: &str) -> Result<Outcome, DbError> {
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
    let (res, (cols, rows)) = tokio::join!(s.execute(sql, tx), collect);
    res.map(|summary| (cols, rows, summary))
}

/// Runs `sql` and returns its columns (if any) and rows.
async fn query(
    s: &mut Box<dyn Session>,
    sql: &str,
) -> Result<(Option<Vec<Column>>, Vec<Vec<Value>>), DbError> {
    run(s, sql).await.map(|(cols, rows, _)| (cols, rows))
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

/// Starts a worker on `cfg` and waits for `Connected` and the first
/// `TxState`.
fn start_with(rt: &Runtime, cfg: ConnectionConfig) -> (SessionHandle, Events, ServerVersion) {
    let (tx, rx) = mpsc::channel();
    let name = cfg.name.clone();
    let spec = SessionSpec {
        config: cfg,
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
        panic!("{name}: {ev:?}");
    };
    // The "database" of MySQL is the schema.
    assert!(!has_database_level);
    assert_eq!(database.as_deref(), Some("dbtui"));
    (h, rx, version.clone())
}

fn start(rt: &Runtime, t: &Target) -> (SessionHandle, Events, ServerVersion) {
    start_with(rt, config(t))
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

/// Waits until a statement starting with `prefix` is running on `t` (seen
/// from another connection of the same user) and returns its connection id.
async fn wait_active(t: &Target, prefix: &str) -> i64 {
    let mut s = open(t).await;
    // Split so this query never matches itself.
    let (head, tail) = prefix.split_at(1);
    let sql = format!(
        "select id from information_schema.processlist \
         where info like concat('{head}', '{tail}%') and id <> connection_id()"
    );
    let deadline = Instant::now() + CONNECT;
    loop {
        let (_, rows) = query(&mut s, &sql).await.unwrap();
        if let Some(Value::Int(id)) = rows.first().map(|r| r[0].clone()) {
            return id;
        }
        assert!(Instant::now() < deadline, "{prefix} never showed up");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn connects_and_detects_product() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (_h, _rx, version) = start(&rt, &t);
        assert_eq!(version.product, product(&t), "{}: {version:?}", t.name);
        // The real version, never the `5.5.5-` of MariaDB's handshake.
        let (major, minor) = major_minor(&t);
        let numeric = version.numeric.unwrap();
        assert_eq!((numeric.0, numeric.1), (major, minor), "{version:?}");
        assert!(!version.below_minimum());
        assert!(!version.differs_from(t.kind), "{version:?}");

        // A connection marked MySQL that reaches MariaDB (and the other
        // way round) follows the server, and says so.
        let mut cfg = config(&t);
        cfg.kind = match t.kind {
            DriverKind::Mariadb => DriverKind::Mysql,
            _ => DriverKind::Mariadb,
        };
        let (_h, _rx, version) = start_with(&rt, cfg.clone());
        assert_eq!(version.product, product(&t), "{}: {version:?}", t.name);
        assert!(version.differs_from(cfg.kind), "{version:?}");
    }
}

#[test]
fn server_defaults_kept() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            // `||` is OR under the server's default `sql_mode`: no
            // PIPES_AS_CONCAT.
            assert_eq!(
                one_row(&mut s, "select 'a' || 'b'").await,
                [Value::Int(0)],
                "{}",
                t.name
            );
            let row = one_row(&mut s, "select @@session.time_zone, @@global.time_zone").await;
            assert_eq!(row[0], row[1], "{}", t.name);
            let row = one_row(&mut s, "select @@session.sql_mode, @@global.sql_mode").await;
            assert_eq!(row[0], row[1], "{}", t.name);
            let row = one_row(&mut s, "select @@character_set_client").await;
            assert_eq!(row, [Value::Text("utf8mb4".into())], "{}", t.name);
        }
    });
}

#[test]
fn types_round_trip() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            let sql = "select 1, cast(18446744073709551615 as unsigned), 1.5e0, 12.30, \
                x'00ff', json_object('a',1), date '2024-01-02', time '10:00:00', \
                timestamp '2024-01-02 10:00:00', null, 'ação'";
            let (cols, rows, _) = run(&mut s, sql).await.unwrap();
            let types: Vec<String> = cols.unwrap().into_iter().map(|c| c.type_name).collect();
            assert_eq!(types[1], "BIGINT UNSIGNED", "{types:?}");
            let r = &rows[0];
            assert_eq!(r[0], Value::Int(1));
            assert_eq!(r[1], Value::Decimal("18446744073709551615".into()));
            assert_eq!(r[2], Value::Float(1.5));
            assert_eq!(r[3], Value::Decimal("12.30".into()));
            assert_eq!(r[4], Value::Bytes(vec![0, 255]));
            // MariaDB's JSON is LONGTEXT on the wire: without the extended
            // metadata (which sqlx does not ask for) it is plain text.
            let json = r#"{"a": 1}"#.to_string();
            match product(&t) {
                Product::Mysql => assert_eq!(r[5], Value::Json(json)),
                _ => assert_eq!(r[5], Value::Text(json)),
            }
            assert_eq!(r[6], Value::Date("2024-01-02".into()));
            assert_eq!(r[7], Value::Time("10:00:00".into()));
            assert_eq!(r[8], Value::Timestamp("2024-01-02 10:00:00".into()));
            assert_eq!(r[9], Value::Null);
            assert_eq!(r[10], Value::Text("ação".into()));
        }
    });
}

#[test]
fn odd_values_and_multi_results() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            // A bit-value literal is a binary string; geometry comes as
            // SRID + WKB, always shown in hex (even when, as for POINT(2 3),
            // the bytes happen to be valid UTF-8).
            let row = one_row(&mut s, "select b'101', st_geomfromtext('POINT(2 3)')").await;
            assert_eq!(row[0], Value::Bytes(vec![5]), "{}", t.name);
            assert_eq!(
                row[1],
                Value::Other("0x00000000010100000000000000000000400000000000000840".into()),
                "{}",
                t.name
            );
            // TINYINT(1) stays an integer, as the server says; BIT shows in
            // hex; text in a `_bin` collation is text, a BLOB bytes.
            query(&mut s, "drop temporary table if exists it_odd")
                .await
                .unwrap();
            query(
                &mut s,
                "create temporary table it_odd (b tinyint(1), u tinyint unsigned, \
                 y year, e enum('x','y'), c varchar(5) collate utf8mb4_bin, bl blob, \
                 bt bit(10))",
            )
            .await
            .unwrap();
            query(
                &mut s,
                "insert into it_odd values (1, 255, 2024, 'y', 'ab', 'zz', b'101')",
            )
            .await
            .unwrap();
            let row = one_row(&mut s, "select * from it_odd").await;
            assert_eq!(
                row,
                [
                    Value::Int(1),
                    Value::Int(255),
                    Value::Int(2024),
                    Value::Text("y".into()),
                    Value::Text("ab".into()),
                    Value::Bytes(b"zz".to_vec()),
                    Value::Other("0x0005".into()),
                ],
                "{}",
                t.name
            );
            // No rows: the columns still come.
            let (cols, rows) = query(&mut s, "select 1 as a from dual where false")
                .await
                .unwrap();
            assert_eq!(cols.unwrap()[0].name, "a");
            assert!(rows.is_empty());

            // Two result sets: the first goes to the grid, the second is
            // counted; the OK packet that ends the CALL is not a result.
            query(&mut s, "drop procedure if exists it_two")
                .await
                .unwrap();
            query(
                &mut s,
                "create procedure it_two() begin select 1; select 2; end",
            )
            .await
            .unwrap();
            let (cols, rows, summary) = run(&mut s, "call it_two()").await.unwrap();
            assert_eq!(cols.map(|c| c.len()), Some(1), "{}", t.name);
            assert_eq!(rows, vec![vec![Value::Int(1)]], "{}", t.name);
            assert_eq!(summary.extra_results, 1, "{}", t.name);
            // A procedure without result sets has no extra ones.
            query(&mut s, "drop procedure if exists it_none")
                .await
                .unwrap();
            query(&mut s, "create procedure it_none() begin set @x = 1; end")
                .await
                .unwrap();
            let (cols, rows, summary) = run(&mut s, "call it_none()").await.unwrap();
            assert_eq!((cols, rows.len(), summary.extra_results), (None, 0, 0));
            // The session is still usable.
            assert_eq!(one_row(&mut s, "select 3").await, [Value::Int(3)]);
            let (_, _, summary) = run(&mut s, "select 4").await.unwrap();
            assert_eq!(summary.extra_results, 0);
        }
    });
}

/// The `Level`, `Code` and `Message` rows of `SHOW WARNINGS`.
async fn warnings(s: &mut Box<dyn Session>) -> Vec<Vec<Value>> {
    query(s, "show warnings").await.unwrap().1
}

#[test]
fn server_diagnostics_kept() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            // A query with rows: its warning is there to read.
            query(&mut s, "select cast('abc' as signed)").await.unwrap();
            let w = warnings(&mut s).await;
            assert!(
                matches!(&w[..], [r] if r[2].display().contains("Truncated")),
                "{}: {w:?}",
                t.name
            );
            // A statement without a result set: nothing runs after it that
            // would replace its warning.
            query(&mut s, "do cast('abc' as signed)").await.unwrap();
            let w = warnings(&mut s).await;
            assert!(
                matches!(&w[..], [r] if r[2].display().contains("Truncated")),
                "{}: {w:?}",
                t.name
            );
            // Nor an error of a prepare the server refuses (1295 for
            // `USE`). Whether `USE` and `SET` clear the earlier warning is
            // the server's business (MariaDB keeps it after `USE`).
            for sql in ["use dbtui", "set @x = 1"] {
                query(&mut s, sql).await.unwrap();
                let w = warnings(&mut s).await;
                assert!(
                    w.iter().all(|r| r[0] != Value::Text("Error".into())),
                    "{}: {sql}: {w:?}",
                    t.name
                );
            }
        }
    });
}

#[test]
fn error_position_is_the_line_start() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            let sql = "select 'ação',\n  from x";
            match query(&mut s, sql).await {
                Err(DbError::Query {
                    position: Some(p),
                    message,
                }) => {
                    assert!(message.contains("at line 2"), "{message}");
                    assert_eq!(p, sql.find('\n').unwrap() + 1, "{}", t.name);
                }
                other => panic!("{}: {other:?}", t.name),
            }
            // An error without a line has no position.
            match query(&mut s, "select no_such_column").await {
                Err(DbError::Query { position: None, .. }) => {}
                other => panic!("{}: {other:?}", t.name),
            }
            assert_eq!(one_row(&mut s, "select 1").await, [Value::Int(1)]);
        }
    });
}

/// Rows `1..=1200` from recursive CTEs that stay under MySQL's default
/// `cte_max_recursion_depth` (1000).
const ROWS_1200: &str =
    "with recursive s(n) as (select 0 union all select n + 1 from s where n < 39) \
     select a.n * 30 + b.n + 1 from s a, s b where b.n < 30";

#[test]
fn paging_and_cancel() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (h, rx, _) = start(&rt, &t);
        exec(&h, 1, ROWS_1200);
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

        // MySQL answers a SLEEP interrupted by KILL QUERY with the row `1`
        // and no error; MariaDB fails it with 1317. Both are a cancel.
        exec(&h, 2, "select sleep(30)");
        collect_until(&rx, |e| matches!(e, SessionEvent::Started { .. }), CONNECT);
        // A cancel that reaches the server before the statement finds
        // nothing to cancel: wait until it runs.
        rt.block_on(wait_active(&t, "select sleep(30)"));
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
            "{}: {evs:?}",
            t.name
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
fn interrupted_query_without_cancel_is_an_error() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            // A KILL QUERY the session did not ask for is the server's
            // error, not a cancel. A recursive CTE fails with 1317 on
            // both products.
            let mut s = open(&t).await;
            // A CTE name of its own, so no other test's statement matches.
            let sql = "with recursive it_kill(n) as (select 1 union all select n + 1 \
                       from it_kill where n < 900) select count(*) from it_kill a, it_kill b, it_kill c";
            let killer = async {
                let id = wait_active(&t, "with recursive it_kill(n)").await;
                let mut k = open(&t).await;
                query(&mut k, &format!("kill query {id}")).await.unwrap();
            };
            let (res, ()) = tokio::join!(query(&mut s, sql), killer);
            match res {
                Err(DbError::Query { message, .. }) => {
                    assert!(message.contains("interrupted"), "{message}")
                }
                other => panic!("{}: {other:?}", t.name),
            }
            assert_eq!(one_row(&mut s, "select 1").await, [Value::Int(1)]);
        }
    });
}

#[test]
fn killed_connection_reports_disconnected() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (h, rx, _) = start(&rt, &t);
        exec(&h, 1, "select sleep(30) as it_lose_me");
        collect_until(&rx, |e| matches!(e, SessionEvent::Started { .. }), CONNECT);
        let at = rt.block_on(async {
            let id = wait_active(&t, "select sleep(30) as it_lose_me").await;
            let mut killer = open(&t).await;
            query(&mut killer, &format!("kill connection {id}"))
                .await
                .unwrap();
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
            "{}: {evs:?}",
            t.name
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

#[test]
fn discard_pending_page_is_fast() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (h, rx, _) = start(&rt, &t);
        exec(
            &h,
            1,
            "with recursive s(n) as (select 1 union all select n + 1 from s where n < 1000) \
             select a.n, b.n, c.n from s a, s b, s c limit 5000000",
        );
        collect_rows(&rx, 500);
        let at = Instant::now();
        exec(&h, 2, "select 1");
        let evs = collect_until(&rx, |e| is_end(e, 2), CONNECT);
        assert!(
            matches!(evs.last(), Some(SessionEvent::Done { .. })),
            "{}: {evs:?}",
            t.name
        );
        assert!(at.elapsed() < Duration::from_secs(3), "{:?}", at.elapsed());
    }
}

#[test]
fn wrong_password_is_auth_failed() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let res = open_session(&config(&t), None, &ctx_with("wrong-pw"), CONNECT, false).await;
            match res {
                Err(DbError::AuthFailed(m)) => {
                    assert!(m.contains("Access denied"), "{m}");
                    assert!(!m.contains("wrong-pw"), "{m}");
                }
                Err(e) => panic!("{}: {e:?}", t.name),
                Ok(_) => panic!("{}: connected with a wrong password", t.name),
            }
        }
    });
}

#[test]
fn tls_require_connects() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let cipher = "show session status like 'Ssl_cipher'";
            for (mode, tls) in [(TlsMode::Require, true), (TlsMode::Disable, false)] {
                let mut s = open_session(&config_tls(&t, mode), None, &ctx(), CONNECT, false)
                    .await
                    .unwrap_or_else(|e| panic!("{} {mode:?}: {e}", t.name));
                let row = one_row(&mut s, cipher).await;
                let Value::Text(c) = &row[1] else {
                    panic!("{row:?}")
                };
                assert_eq!(!c.is_empty(), tls, "{} {mode:?}: {c:?}", t.name);
            }
        }
    });
}

/// A session on `t` as `root`, for what user `dbtui` may not do (create
/// databases, grant).
async fn admin(t: &Target) -> Box<dyn Session> {
    let mut cfg = config(t);
    if let ConnectionParams::Network { user, .. } = &mut cfg.params {
        *user = "root".into();
    }
    // See `compose.yaml`.
    let password = match product(t) {
        Product::Mysql => "dbtui-root",
        _ => PASSWORD,
    };
    open_session(&cfg, None, &ctx_with(password), CONNECT, false)
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", t.name))
}

/// Runs `sql` on `s`, in order, panicking on error.
async fn run_all(t: &Target, s: &mut Box<dyn Session>, sql: &[&str]) {
    for stmt in sql {
        query(s, stmt)
            .await
            .unwrap_or_else(|e| panic!("{}: {stmt}: {e}", t.name));
    }
}

/// Runs `sql` (autocommit) as user `dbtui` on a new connection to `t`.
async fn setup(t: &Target, sql: &[&str]) {
    run_all(t, &mut open(t).await, sql).await;
}

/// Creates database `db` (dropping it first) as `root` and lets `dbtui`
/// use it.
async fn fresh_database(t: &Target, db: &str) {
    let quoted = format!("`{}`", db.replace('`', "``"));
    run_all(
        t,
        &mut admin(t).await,
        &[
            &format!("drop database if exists {quoted}"),
            &format!("create database {quoted}"),
            &format!("grant all on {quoted}.* to 'dbtui'@'%'"),
        ],
    )
    .await;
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

fn last_tx_state(evs: &[SessionEvent]) -> Option<(TxState, TxMode)> {
    evs.iter().rev().find_map(|e| match e {
        SessionEvent::TxState { state, mode } => Some((*state, *mode)),
        _ => None,
    })
}

/// Runs `statements` as one run and collects its events until the worker
/// reported the state after its last statement. The marker is a metadata
/// lookup sent right after, which waits for the run and changes nothing.
fn exec_run(h: &SessionHandle, rx: &Events, run_id: u64, statements: &[&str]) -> Vec<SessionEvent> {
    h.send(SessionCommand::Execute {
        run_id,
        statements: statements.iter().map(|s| s.to_string()).collect(),
    });
    h.send(SessionCommand::LoadMetadata {
        generation: 0,
        request: MetadataRequest::Schemas,
    });
    let evs = collect_until(rx, |e| matches!(e, SessionEvent::Metadata { .. }), CONNECT);
    assert!(evs.iter().any(|e| is_end(e, run_id)), "{evs:?}");
    evs
}

#[test]
fn metadata_lists() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            fresh_database(&t, "it_meta").await;
            setup(
                &t,
                &[
                    "create table it_meta.p(id int primary key)",
                    // The index makes the FK need no index of its own.
                    "create table it_meta.c(id int, p_id int, \
                     g int generated always as (id*2) stored, \
                     d timestamp null default current_timestamp, \
                     index ci (p_id), \
                     constraint c_p_id_fkey foreign key (p_id) references it_meta.p(id))",
                    "create view it_meta.v as select 1 as one",
                ],
            )
            .await;
            let mut s = open(&t).await;
            let schemas: Vec<String> = s
                .list_schemas()
                .await
                .unwrap()
                .into_iter()
                .map(|x| x.name)
                .collect();
            assert!(schemas.iter().any(|n| n == "dbtui"), "{schemas:?}");
            assert!(schemas.iter().any(|n| n == "it_meta"), "{schemas:?}");
            for system in ["mysql", "sys", "performance_schema", "information_schema"] {
                assert!(!schemas.iter().any(|n| n == system), "{schemas:?}");
            }
            let mut sorted = schemas.clone();
            sorted.sort();
            assert_eq!(schemas, sorted);
            // The "database" of MySQL is the schema. (Other tests create
            // databases meanwhile: only membership and order are checked.)
            let dbs = s.list_databases().await.unwrap();
            assert!(dbs.iter().any(|n| n == "dbtui"), "{dbs:?}");
            assert!(dbs.iter().any(|n| n == "it_meta"), "{dbs:?}");
            assert!(!dbs.iter().any(|n| n == "mysql"), "{dbs:?}");
            let mut sorted = dbs.clone();
            sorted.sort();
            assert_eq!(dbs, sorted);

            let tables = s.list_tables("it_meta").await.unwrap();
            let table = |name: &str, kind| TableInfo {
                schema: "it_meta".into(),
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

            let d = s.describe_table("it_meta", "c").await.unwrap();
            assert_eq!(d.table, table("c", TableType::Table));
            // MariaDB keeps the display width of integers; MySQL 8 dropped it.
            let int = match product(&t) {
                Product::Mysql => "int",
                _ => "int(11)",
            };
            let cols: Vec<_> = d
                .columns
                .iter()
                .map(|c| (c.name.as_str(), c.type_name.as_str(), c.generated))
                .collect();
            // `DEFAULT_GENERATED` (a default expression) is not generated.
            assert_eq!(
                cols,
                [
                    ("id", int, false),
                    ("p_id", int, false),
                    ("g", int, true),
                    ("d", "timestamp", false)
                ],
                "{}",
                t.name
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
                from_schema: "it_meta".into(),
                from_table: "c".into(),
                from_columns: vec!["p_id".into()],
                to_schema: "it_meta".into(),
                to_table: "p".into(),
                to_columns: vec!["id".into()],
            };
            assert_eq!(d.foreign_keys, std::slice::from_ref(&fk));
            assert_eq!(s.foreign_keys("it_meta").await.unwrap(), [fk]);

            let p = s.describe_table("it_meta", "p").await.unwrap();
            assert_eq!(p.columns.len(), 1);
            assert!(p.columns[0].primary_key && !p.columns[0].nullable);
            assert_eq!(p.indexes.len(), 1);
            assert!(p.indexes[0].unique, "{:?}", p.indexes);
            assert!(p.foreign_keys.is_empty());

            let v = s.describe_table("it_meta", "v").await.unwrap();
            assert_eq!(v.table.kind, TableType::View);
            assert_eq!(v.columns.len(), 1);

            match s.describe_table("it_meta", "nope").await {
                Err(DbError::Query { message, .. }) => {
                    assert!(message.contains("nope"), "{message}")
                }
                other => panic!("{}: {other:?}", t.name),
            }
            assert_eq!(s.tx_state(), TxState::Idle);
            // Nothing of the session changed.
            assert_eq!(s.current_database(), Some("dbtui"));
            assert_eq!(
                one_row(&mut s, "select @@autocommit, database()").await,
                [Value::Int(1), Value::Text("dbtui".into())]
            );
        }
    });
}

#[test]
fn metadata_composite_keys_in_order() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            fresh_database(&t, "it_meta2").await;
            setup(
                &t,
                &[
                    "create table it_meta2.p(a int, b int, primary key (b, a))",
                    "create table it_meta2.c(x int, y int, \
                     unique index cu (y, x), \
                     constraint c_fk foreign key (y, x) references it_meta2.p(b, a))",
                ],
            )
            .await;
            let mut s = open(&t).await;
            let p = s.describe_table("it_meta2", "p").await.unwrap();
            assert_eq!(
                p.indexes,
                [IndexInfo {
                    name: "PRIMARY".into(),
                    columns: vec!["b".into(), "a".into()],
                    unique: true,
                    ..Default::default()
                }]
            );
            assert!(p.columns.iter().all(|c| c.primary_key));
            let c = s.describe_table("it_meta2", "c").await.unwrap();
            assert_eq!(c.foreign_keys.len(), 1, "{:?}", c.foreign_keys);
            let fk = &c.foreign_keys[0];
            assert_eq!(fk.from_columns, ["y", "x"]);
            assert_eq!(fk.to_columns, ["b", "a"]);
            assert_eq!(c.indexes[0].columns, ["y", "x"]);
            // A unique key named like the foreign key is not part of it.
            setup(
                &t,
                &[
                    "create table it_meta2.q(id int primary key)",
                    "create table it_meta2.u(x int, unique key fk_x (x), \
                     constraint fk_x foreign key (x) references it_meta2.q(id))",
                ],
            )
            .await;
            let u = s.describe_table("it_meta2", "u").await.unwrap();
            assert_eq!(u.foreign_keys.len(), 1, "{:?}", u.foreign_keys);
            assert_eq!(u.foreign_keys[0].from_columns, ["x"], "{}", t.name);
            assert_eq!(u.foreign_keys[0].to_columns, ["id"], "{}", t.name);
            let all = s.foreign_keys("it_meta2").await.unwrap();
            let fx = all.iter().find(|k| k.from_table == "u").unwrap();
            assert_eq!(fx.from_columns, ["x"], "{}", t.name);
            // A functional key part (MySQL) shows as its expression.
            if product(&t) == Product::Mysql {
                setup(&t, &["create index fx on it_meta2.c((x + 1))"]).await;
                let c = s.describe_table("it_meta2", "c").await.unwrap();
                let fx = c.indexes.iter().find(|i| i.name == "fx").unwrap();
                assert!(
                    matches!(&fx.columns[..], [e] if e.contains('x') && e.contains('1')),
                    "{fx:?}"
                );
            }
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
            query(&mut s, "start transaction").await.unwrap();
            query(&mut s, "insert into it_meta_tx values (1)")
                .await
                .unwrap();
            assert_eq!(s.tx_state(), TxState::Open);
            // A failing lookup inside the transaction does not end it.
            assert!(matches!(
                s.describe_table("dbtui", "it_nope").await,
                Err(DbError::Query { .. })
            ));
            assert!(!s.list_schemas().await.unwrap().is_empty());
            assert_eq!(s.tx_state(), TxState::Open);
            assert_eq!(count(&t, "it_meta_tx").await, 0);
            s.commit().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            assert_eq!(count(&t, "it_meta_tx").await, 1);

            // Manual mode with no transaction: a lookup leaves none behind
            // (on MySQL, reading information_schema would take a snapshot
            // the next statements would read from).
            s.set_tx_mode(TxMode::Manual).await.unwrap();
            s.list_tables("dbtui").await.unwrap();
            s.describe_table("dbtui", "it_meta_tx").await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            setup(&t, &["insert into it_meta_tx values (2)"]).await;
            assert_eq!(
                one_row(&mut s, "select count(*) from it_meta_tx").await,
                [Value::Int(2)],
                "{}",
                t.name
            );
            assert_eq!(s.tx_state(), TxState::Open);
            // A lookup inside that transaction keeps it.
            s.list_tables("dbtui").await.unwrap();
            assert_eq!(s.tx_state(), TxState::Open);
            s.rollback().await.unwrap();
            assert_eq!(
                one_row(&mut s, "select @@autocommit").await,
                [Value::Int(0)]
            );
        }
    });
}

#[test]
fn implicit_commit_ends_tx() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(setup(
            &t,
            &[
                "drop table if exists it_implicit, it_implicit_z",
                "create table it_implicit(id int)",
            ],
        ));
        let (h, rx, _) = start(&rt, &t);
        let evs = exec_run(
            &h,
            &rx,
            1,
            &[
                "start transaction",
                "insert into it_implicit values (1)",
                "create table it_implicit_z(a int)",
            ],
        );
        assert!(evs.iter().any(|e| tx_state_is(e, TxState::Open)), "{evs:?}");
        assert_eq!(
            last_tx_state(&evs),
            Some((TxState::Idle, TxMode::Auto)),
            "{}: {evs:?}",
            t.name
        );
        assert_eq!(rt.block_on(count(&t, "it_implicit")), 1);
    }
}

#[test]
fn manual_mode_select_opens() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        let (h, rx, _) = start(&rt, &t);
        h.send(SessionCommand::SetTxMode(TxMode::Manual));
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert!(
            evs.contains(&SessionEvent::TxDone {
                op: TxOp::SetMode,
                result: Ok(())
            }),
            "{}: {evs:?}",
            t.name
        );
        assert_eq!(last_tx_state(&evs), Some((TxState::Idle, TxMode::Manual)));

        let evs = exec_run(&h, &rx, 1, &["select @@autocommit"]);
        assert!(
            evs.iter().any(|e| matches!(
                e,
                SessionEvent::Rows { rows, .. } if rows == &[vec![Value::Int(0)]]
            )),
            "{}: {evs:?}",
            t.name
        );
        assert_eq!(last_tx_state(&evs), Some((TxState::Open, TxMode::Manual)));

        h.send(SessionCommand::Rollback);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert!(evs.contains(&SessionEvent::TxDone {
            op: TxOp::Rollback,
            result: Ok(())
        }));
        assert_eq!(last_tx_state(&evs), Some((TxState::Idle, TxMode::Manual)));

        // Back to autocommit.
        h.send(SessionCommand::SetTxMode(TxMode::Auto));
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert_eq!(last_tx_state(&evs), Some((TxState::Idle, TxMode::Auto)));
        let evs = exec_run(&h, &rx, 2, &["select @@autocommit"]);
        assert!(
            evs.iter().any(|e| matches!(
                e,
                SessionEvent::Rows { rows, .. } if rows == &[vec![Value::Int(1)]]
            )),
            "{}: {evs:?}",
            t.name
        );
        assert!(
            !evs.iter()
                .any(|e| matches!(e, SessionEvent::TxState { .. })),
            "{evs:?}"
        );
    }
}

#[test]
fn switching_to_auto_commits() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            setup(
                &t,
                &[
                    "drop table if exists it_to_auto",
                    "create table it_to_auto(id int)",
                ],
            )
            .await;
            let mut s = open(&t).await;
            s.set_tx_mode(TxMode::Manual).await.unwrap();
            query(&mut s, "insert into it_to_auto values (1)")
                .await
                .unwrap();
            assert_eq!(s.tx_state(), TxState::Open);
            assert_eq!(count(&t, "it_to_auto").await, 0);
            // `SET autocommit = 1` commits the open transaction.
            s.set_tx_mode(TxMode::Auto).await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            assert_eq!(count(&t, "it_to_auto").await, 1);
        }
    });
}

#[test]
fn user_set_autocommit_syncs_mode() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(setup(
            &t,
            &[
                "drop table if exists it_user_ac",
                "create table it_user_ac(id int)",
            ],
        ));
        let (h, rx, _) = start(&rt, &t);
        let evs = exec_run(&h, &rx, 1, &["set autocommit = 0"]);
        assert_eq!(
            last_tx_state(&evs),
            Some((TxState::Idle, TxMode::Manual)),
            "{}: {evs:?}",
            t.name
        );
        let evs = exec_run(&h, &rx, 2, &["insert into it_user_ac values (1)"]);
        assert_eq!(last_tx_state(&evs), Some((TxState::Open, TxMode::Manual)));
        assert_eq!(rt.block_on(count(&t, "it_user_ac")), 0);
        // `SET autocommit = 1` commits.
        let evs = exec_run(&h, &rx, 3, &["SET @@session.autocommit = ON"]);
        assert_eq!(
            last_tx_state(&evs),
            Some((TxState::Idle, TxMode::Auto)),
            "{}: {evs:?}",
            t.name
        );
        assert_eq!(rt.block_on(count(&t, "it_user_ac")), 1);
        // A value the app cannot read: the sync tells, and switching to
        // autocommit settles the transaction the server committed.
        exec_run(&h, &rx, 4, &["set autocommit = 0"]);
        let evs = exec_run(&h, &rx, 5, &["insert into it_user_ac values (2)"]);
        assert_eq!(last_tx_state(&evs), Some((TxState::Open, TxMode::Manual)));
        let evs = exec_run(&h, &rx, 6, &["set @it_one = 1", "set autocommit = @it_one"]);
        assert_eq!(
            last_tx_state(&evs),
            Some((TxState::Idle, TxMode::Auto)),
            "{}: {evs:?}",
            t.name
        );
        assert_eq!(rt.block_on(count(&t, "it_user_ac")), 2);
    }
}

#[test]
fn use_changes_database() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(fresh_database(&t, "it_d2"));
        let (h, rx, _) = start(&rt, &t);
        let evs = exec_run(&h, &rx, 1, &["use it_d2"]);
        assert!(
            evs.contains(&SessionEvent::DatabaseChanged {
                database: Some("it_d2".into())
            }),
            "{}: {evs:?}",
            t.name
        );
        // A `USE` that fails changes nothing.
        let evs = exec_run(&h, &rx, 2, &["use it_no_such_db"]);
        assert!(
            !evs.iter()
                .any(|e| matches!(e, SessionEvent::DatabaseChanged { .. })),
            "{evs:?}"
        );
        h.send(SessionCommand::UseDatabase("dbtui".into()));
        let evs = collect_until(
            &rx,
            |e| matches!(e, SessionEvent::DatabaseChanged { .. }),
            CONNECT,
        );
        assert!(
            evs.contains(&SessionEvent::TxDone {
                op: TxOp::UseDatabase,
                result: Ok(())
            }),
            "{evs:?}"
        );
        assert_eq!(
            evs.last(),
            Some(&SessionEvent::DatabaseChanged {
                database: Some("dbtui".into())
            })
        );
        let evs = exec_run(&h, &rx, 3, &["select database()"]);
        assert!(
            evs.iter().any(|e| matches!(
                e,
                SessionEvent::Rows { rows, .. } if rows == &[vec![Value::Text("dbtui".into())]]
            )),
            "{evs:?}"
        );
    }
    // On the session: `current_database`, and a name with a backtick.
    rt.block_on(async {
        for t in targets() {
            fresh_database(&t, "it_`q").await;
            let mut s = open(&t).await;
            assert_eq!(s.current_database(), Some("dbtui"));
            s.use_database("it_`q").await.unwrap();
            assert_eq!(s.current_database(), Some("it_`q"));
            assert_eq!(
                one_row(&mut s, "select database()").await,
                [Value::Text("it_`q".into())]
            );
            assert!(matches!(
                s.use_database("it_no_such_db").await,
                Err(DbError::Query { .. })
            ));
            assert_eq!(s.current_database(), Some("it_`q"));
            // A `USE` of the user's syncs.
            query(&mut s, "use dbtui").await.unwrap();
            assert!(s.sync_after());
            let synced = s.sync_state().await.unwrap();
            assert_eq!(synced.database.as_deref(), Some("dbtui"));
            assert_eq!(synced.mode, None);
            assert_eq!(s.current_database(), Some("dbtui"));
            query(&mut s, "select 1").await.unwrap();
            assert!(!s.sync_after());
        }
    });
}

#[test]
fn call_leaving_tx_open() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(setup(
            &t,
            &[
                "drop table if exists it_call_tx",
                "create table it_call_tx(id int)",
                "drop procedure if exists it_call_open",
                "create procedure it_call_open() \
                 begin start transaction; insert into it_call_tx values (1); end",
            ],
        ));
        let (h, rx, _) = start(&rt, &t);
        let evs = exec_run(&h, &rx, 1, &["call it_call_open()"]);
        // MariaDB reports `@@in_transaction`; MySQL cannot tell.
        let want = match product(&t) {
            Product::Mariadb => TxState::Open,
            _ => TxState::Unknown,
        };
        assert_eq!(
            last_tx_state(&evs),
            Some((want, TxMode::Auto)),
            "{}: {evs:?}",
            t.name
        );
        h.send(SessionCommand::Rollback);
        let evs = collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
        assert_eq!(last_tx_state(&evs), Some((TxState::Idle, TxMode::Auto)));
        assert_eq!(rt.block_on(count(&t, "it_call_tx")), 0);
    }
}

#[test]
fn failed_end_keeps_the_transaction() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            setup(
                &t,
                &[
                    "drop table if exists it_end_tx",
                    "create table it_end_tx(id int)",
                ],
            )
            .await;
            let mut s = open(&t).await;
            s.set_tx_mode(TxMode::Manual).await.unwrap();
            query(&mut s, "insert into it_end_tx values (1)")
                .await
                .unwrap();
            assert_eq!(s.tx_state(), TxState::Open);
            // `END` is a syntax error here: the transaction stays.
            assert!(matches!(
                query(&mut s, "end").await,
                Err(DbError::Query { .. })
            ));
            assert_eq!(s.tx_state(), TxState::Open, "{}", t.name);
            // So a lookup does not roll it back.
            s.describe_table("dbtui", "it_end_tx").await.unwrap();
            assert_eq!(s.tx_state(), TxState::Open);
            s.commit().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            assert_eq!(count(&t, "it_end_tx").await, 1, "{}", t.name);
        }
    });
}

/// The `(table, column, primary_key, generated)` of a whole-schema lookup,
/// flattened.
fn flat_columns(v: &[TableColumns]) -> Vec<(String, String, bool, bool)> {
    v.iter()
        .flat_map(|t| {
            t.columns
                .iter()
                .map(|c| (t.table.clone(), c.name.clone(), c.primary_key, c.generated))
        })
        .collect()
}

#[test]
fn schema_columns_and_database() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            fresh_database(&t, "it_cols").await;
            setup(
                &t,
                &[
                    "create table it_cols.zed(k int primary key, v varchar(20) not null, \
                     g int generated always as (k*2) stored)",
                    "create table it_cols.alpha(x int, y text)",
                    "create view it_cols.vw as select k, v from it_cols.zed",
                ],
            )
            .await;
            let mut s = open(&t).await;
            let got = s.schema_columns("it_cols").await.unwrap();
            let name = |c: &(&str, &str, bool, bool)| (c.0.to_string(), c.1.to_string(), c.2, c.3);
            let want: Vec<_> = [
                ("alpha", "x", false, false),
                ("alpha", "y", false, false),
                ("vw", "k", false, false),
                ("vw", "v", false, false),
                ("zed", "k", true, false),
                ("zed", "v", false, false),
                ("zed", "g", false, true),
            ]
            .iter()
            .map(name)
            .collect();
            assert_eq!(flat_columns(&got), want, "{}", t.name);
            let zed = &got[2].columns;
            assert_eq!(zed[1].type_name, "varchar(20)", "{}", t.name);
            assert!(!zed[1].nullable && zed[2].nullable, "{}", t.name);
            assert!(s.schema_columns("it_nope").await.unwrap().is_empty());

            // The search path is the session's database.
            assert_eq!(s.search_path().await.unwrap(), ["dbtui"]);
            s.use_database("it_cols").await.unwrap();
            assert_eq!(s.search_path().await.unwrap(), ["it_cols"]);
            // With no database there is none.
            let mut cfg = config(&t);
            if let ConnectionParams::Network { database, .. } = &mut cfg.params {
                *database = None;
            }
            let mut bare = open_session(&cfg, None, &ctx(), CONNECT, false)
                .await
                .unwrap_or_else(|e| panic!("{}: {e}", t.name));
            assert_eq!(bare.search_path().await.unwrap(), Vec::<String>::new());
        }
    });
}

/// A metadata lookup fails in manual mode while the tracker is in
/// [`TxState::Unknown`] (after a `CALL`): the error is reported and the
/// user's transaction is left alone (no `ROLLBACK` to close what the
/// lookup may have started, as when the state is known to be idle).
#[test]
fn metadata_unknown_branch() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            setup(
                &t,
                &[
                    "drop table if exists it_unknown",
                    "create table it_unknown(id int)",
                    "drop procedure if exists it_unknown_open",
                    "create procedure it_unknown_open() insert into it_unknown values (1)",
                ],
            )
            .await;
            let mut s = open(&t).await;
            s.set_tx_mode(TxMode::Manual).await.unwrap();
            // Makes every lookup fail (`ER_TOO_BIG_SELECT`), as it fails
            // for no other reason on a healthy server.
            query(&mut s, "set session max_join_size = 1")
                .await
                .unwrap();
            query(&mut s, "call it_unknown_open()").await.unwrap();
            assert_eq!(s.tx_state(), TxState::Unknown, "{}", t.name);

            let err = s.schema_columns("dbtui").await;
            assert!(
                matches!(err, Err(DbError::Query { .. })),
                "{}: {err:?}",
                t.name
            );
            assert_eq!(s.tx_state(), TxState::Unknown, "{}", t.name);
            // The procedure's row is still part of the open transaction.
            assert_eq!(count(&t, "it_unknown").await, 0);
            s.commit().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            assert_eq!(count(&t, "it_unknown").await, 1, "{}", t.name);
        }
    });
}

/// The `id` and `v` values of `table` in `id` order, read through `s`.
async fn values(s: &mut Box<dyn Session>, table: &str) -> Vec<Vec<Value>> {
    let sql = format!("select id, v from {table} order by id");
    query(s, &sql)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .1
}

/// `(1, 'a'), (2, 'b')` as [`values`] returns them, plus `(3, 'c')` when
/// `with_c`.
fn ab(with_c: bool) -> Vec<Vec<Value>> {
    let mut v = vec![
        vec![Value::Int(1), Value::Text("a".into())],
        vec![Value::Int(2), Value::Text("b".into())],
    ];
    if with_c {
        v.push(vec![Value::Int(3), Value::Text("c".into())]);
    }
    v
}

/// Creates `table(id, v, n)` holding `(1, 'a', 1)` and `(2, 'b', 2)`, an
/// empty `{table}_log`, and (as `root`, since binary logging keeps `dbtui`
/// from creating functions on MySQL) the functions `{table}_touch()`,
/// which inserts into the log and returns 1, and `{table}_fail()`, which
/// inserts into the log and then fails with `boom`. A query calling them
/// writes even under MySQL's `EXPLAIN ANALYZE`, which runs no update of its
/// own.
async fn explain_table(t: &Target, table: &str) {
    setup(
        t,
        &[
            &format!("drop table if exists {table}, {table}_log"),
            &format!("create table {table}(id int primary key, v varchar(10), n int)"),
            &format!("insert into {table} values (1, 'a', 1), (2, 'b', 2)"),
            &format!("create table {table}_log(id int)"),
        ],
    )
    .await;
    run_all(
        t,
        &mut admin(t).await,
        &[
            &format!("drop function if exists dbtui.{table}_touch"),
            &format!(
                "create function dbtui.{table}_touch() returns int deterministic modifies sql data \
                 begin insert into dbtui.{table}_log values (1); return 1; end"
            ),
            &format!("drop function if exists dbtui.{table}_fail"),
            &format!(
                "create function dbtui.{table}_fail() returns int deterministic modifies sql data \
                 begin insert into dbtui.{table}_log values (2); \
                 signal sqlstate '45000' set message_text = 'boom'; return 1; end"
            ),
        ],
    )
    .await;
}

/// The rows of `{table}_log` seen through `s`.
async fn log_rows(s: &mut Box<dyn Session>, table: &str) -> i64 {
    match one_row(s, &format!("select count(*) from {table}_log")).await[..] {
        [Value::Int(n)] => n,
        ref other => panic!("{other:?}"),
    }
}

/// Waits until a statement containing `needle` is running on `t`.
async fn wait_running(t: &Target, needle: &str) {
    let mut s = open(t).await;
    // Split so this query never matches itself.
    let (head, tail) = needle.split_at(1);
    let sql = format!(
        "select id from information_schema.processlist \
         where info like concat('%', '{head}', '{tail}%') and id <> connection_id()"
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
                assert_eq!(raw.analyzed, analyze, "{}", t.name);
                assert!(raw.notes.is_empty(), "{:?}", raw.notes);
                let plan = databasetui::plan::parse(raw);
                assert!(!plan.roots.is_empty(), "{}: {plan:?}", t.name);
                assert_eq!(plan.analyzed, analyze, "{}", t.name);
                assert_eq!(s.tx_state(), TxState::Idle);
            }
        }
    });
}

#[test]
fn format_by_version() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            let mut s = open(&t).await;
            let want = match product(&t) {
                Product::Mariadb => PlanFormat::MariadbJson,
                _ => PlanFormat::MysqlTree,
            };
            for analyze in [false, true] {
                let raw = s.explain("select 1", analyze).await.unwrap();
                assert_eq!(raw.format, want, "{}", t.name);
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
            for sql in [
                // MariaDB runs the update; MySQL measures it without writing.
                "update it_explain_write set v = 'x'",
                "select * from it_explain_write where it_explain_write_touch() = 1",
            ] {
                let raw = s
                    .explain(sql, true)
                    .await
                    .unwrap_or_else(|e| panic!("{}: {sql}: {e}", t.name));
                // MySQL has no tree for a single-table UPDATE: its JSON
                // estimate comes back instead (see
                // `single_table_dml_falls_back_to_json`).
                let estimate_only = product(&t) == Product::Mysql && sql.starts_with("update");
                assert_eq!(raw.analyzed, !estimate_only, "{}: {sql}", t.name);
                assert_eq!(s.tx_state(), TxState::Idle, "{}", t.name);
                assert_eq!(values(&mut s, "it_explain_write").await, ab(false));
                assert_eq!(log_rows(&mut s, "it_explain_write").await, 0, "{}", t.name);
                assert_eq!(log_rows(&mut open(&t).await, "it_explain_write").await, 0);
            }
            // Several statements are refused: the second would run outside
            // the EXPLAIN (and a COMMIT among them would end the undo).
            assert!(matches!(
                s.explain("select 1; delete from it_explain_write", true)
                    .await,
                Err(DbError::Unsupported(_))
            ));
            assert_eq!(count(&t, "it_explain_write").await, 2);
            // Still in autocommit: the next write commits on its own.
            assert_eq!(
                one_row(&mut s, "select @@autocommit").await,
                [Value::Int(1)]
            );
            query(&mut s, "insert into it_explain_write_log values (9)")
                .await
                .unwrap();
            assert_eq!(log_rows(&mut open(&t).await, "it_explain_write").await, 1);
        }
    });
}

#[test]
fn single_table_dml_falls_back_to_json() {
    // MySQL's tree has no single-table UPDATE or DELETE (and on 8.0 no
    // INSERT ... VALUES): it answers `<not executable by iterator
    // executor>`, so the JSON estimate is asked for instead. MariaDB has
    // its own JSON forms and keeps them.
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_dml").await;
            let mut s = open(&t).await;
            for sql in [
                "update it_explain_dml set v = 'x' where id = 1",
                "delete from it_explain_dml where id = 2",
            ] {
                for analyze in [false, true] {
                    let raw = s
                        .explain(sql, analyze)
                        .await
                        .unwrap_or_else(|e| panic!("{}: {sql}: {e}", t.name));
                    assert_eq!(s.tx_state(), TxState::Idle, "{}", t.name);
                    assert_eq!(values(&mut s, "it_explain_dml").await, ab(false));
                    if product(&t) == Product::Mariadb {
                        assert_eq!(raw.format, PlanFormat::MariadbJson, "{}", t.name);
                        assert_eq!(raw.analyzed, analyze, "{}", t.name);
                        continue;
                    }
                    assert_eq!(raw.format, PlanFormat::MysqlJson, "{}: {sql}", t.name);
                    assert!(!raw.analyzed, "{}: {sql}", t.name);
                    assert!(raw.text.contains("\"query_block\""), "{}", raw.text);
                    let want = if analyze {
                        vec![PlanNote::NoAnalyze]
                    } else {
                        Vec::new()
                    };
                    assert_eq!(raw.notes, want, "{}: {sql}", t.name);
                    let plan = databasetui::plan::parse(raw);
                    assert!(plan.notes.contains(&PlanNote::NoTree), "{plan:?}");
                    assert!(!plan.analyzed);
                }
            }
            assert_eq!(count(&t, "it_explain_dml").await, 2);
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
            for sql in [
                "delete from it_explain_tx",
                "select * from it_explain_tx where it_explain_tx_touch() = 1",
            ] {
                s.explain(sql, true)
                    .await
                    .unwrap_or_else(|e| panic!("{}: {sql}: {e}", t.name));
                assert_eq!(s.tx_state(), TxState::Open);
                // The user's insert is still in the (uncommitted)
                // transaction; the EXPLAIN's writes are not.
                assert_eq!(values(&mut s, "it_explain_tx").await, ab(true));
                assert_eq!(log_rows(&mut s, "it_explain_tx").await, 0);
                assert_eq!(count(&t, "it_explain_tx").await, 2, "{}", t.name);
            }
            s.rollback().await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            assert_eq!(values(&mut s, "it_explain_tx").await, ab(false));
        }
    });
}

#[test]
fn analyze_error_is_undone() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_err").await;
            let mut failing = vec![(
                "select * from it_explain_err where it_explain_err_fail() = 1",
                "boom",
            )];
            if product(&t) == Product::Mariadb {
                // Row 1 is updated before row 2 divides by zero.
                failing.push((
                    "update it_explain_err set n = 10 / (id - 2)",
                    "Division by 0",
                ));
            }
            let mut s = open(&t).await;
            for (sql, error) in &failing {
                match s.explain(sql, true).await {
                    Err(DbError::Query { message, .. }) => {
                        assert!(message.contains(error), "{}: {message}", t.name)
                    }
                    other => panic!("{}: {sql}: {other:?}", t.name),
                }
                assert_eq!(s.tx_state(), TxState::Idle);
                assert_eq!(
                    one_row(&mut s, "select n from it_explain_err where id = 1").await,
                    [Value::Int(1)]
                );
                assert_eq!(log_rows(&mut s, "it_explain_err").await, 0);
            }

            // Inside an open transaction: it stays open and usable, with
            // the user's work.
            query(&mut s, "start transaction").await.unwrap();
            query(&mut s, "insert into it_explain_err values (3, 'c', 3)")
                .await
                .unwrap();
            for (sql, _) in &failing {
                assert!(s.explain(sql, true).await.is_err());
                assert_eq!(s.tx_state(), TxState::Open);
                assert_eq!(values(&mut s, "it_explain_err").await, ab(true));
                assert_eq!(
                    one_row(&mut s, "select n from it_explain_err where id = 1").await,
                    [Value::Int(1)]
                );
                assert_eq!(log_rows(&mut s, "it_explain_err").await, 0);
                assert_eq!(count(&t, "it_explain_err").await, 2);
            }
            s.commit().await.unwrap();
            assert_eq!(count(&t, "it_explain_err").await, 3);
        }
    });
}

#[test]
fn analyze_cancelled_is_undone() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_cancel").await;
            // MariaDB updates row 1, then sleeps on row 2 (a killed SLEEP
            // fails the statement there). MySQL's EXPLAIN ANALYZE runs no
            // update, and a killed SLEEP is no error on it: a long
            // recursive CTE is.
            let (slow, needle) = match product(&t) {
                Product::Mariadb => (
                    "update it_explain_cancel set v = 'x' where id = 1 or sleep(5) = 0",
                    "it_explain_cancel set v",
                ),
                _ => (
                    "with recursive it_explain_cte(n) as (select 1 union all select n + 1 \
                     from it_explain_cte where n < 900) \
                     select count(*) from it_explain_cte a, it_explain_cte b, it_explain_cte c",
                    "it_explain_cte(n)",
                ),
            };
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
                    wait_running(&t, needle).await;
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
                assert_eq!(values(&mut s, "it_explain_cancel").await, ab(manual));
                assert_eq!(count(&t, "it_explain_cancel").await, 2);
            }
            s.rollback().await.unwrap();
            assert_eq!(values(&mut s, "it_explain_cancel").await, ab(false));
        }
    });
}

#[test]
fn analyze_write_in_manual_idle() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_manual").await;
            let mut s = open(&t).await;
            let id = match one_row(&mut s, "select connection_id()").await[..] {
                [Value::Int(n)] => n,
                ref other => panic!("{other:?}"),
            };
            s.set_tx_mode(TxMode::Manual).await.unwrap();
            assert_eq!(s.tx_state(), TxState::Idle);
            for sql in [
                "select * from it_explain_manual where it_explain_manual_touch() = 1",
                "update it_explain_manual set v = 'x'",
            ] {
                let raw = s
                    .explain(sql, true)
                    .await
                    .unwrap_or_else(|e| panic!("{}: {sql}: {e}", t.name));
                // MySQL's single-table UPDATE gets the JSON estimate.
                let estimate_only = product(&t) == Product::Mysql && sql.starts_with("update");
                assert_eq!(raw.analyzed, !estimate_only, "{}: {sql}", t.name);
                assert_eq!(s.tx_state(), TxState::Idle, "{}", t.name);
                // The server transaction the savepoint started is ended too
                // (rolling back to a savepoint frees its locks, so only the
                // server's own transaction flag shows it). Read before any
                // statement of the session starts a new one.
                match product(&t) {
                    Product::Mariadb => assert_eq!(
                        one_row(&mut s, "select @@in_transaction").await,
                        [Value::Int(0)],
                        "{}: {sql}",
                        t.name
                    ),
                    _ => {
                        let q = format!(
                            "select count(*) from performance_schema.events_transactions_current \
                             where state = 'ACTIVE' and thread_id = (select thread_id from \
                             performance_schema.threads where processlist_id = {id})"
                        );
                        assert_eq!(
                            one_row(&mut admin(&t).await, &q).await,
                            [Value::Int(0)],
                            "{}: {sql}",
                            t.name
                        );
                    }
                }
                assert_eq!(values(&mut s, "it_explain_manual").await, ab(false));
                assert_eq!(log_rows(&mut s, "it_explain_manual").await, 0, "{}", t.name);
                s.rollback().await.unwrap();
            }
            assert_eq!(log_rows(&mut open(&t).await, "it_explain_manual").await, 0);
            assert_eq!(count(&t, "it_explain_manual").await, 2);
        }
    });
}

#[test]
fn analyze_never_commits_an_untracked_transaction() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_call").await;
            setup(
                &t,
                &[
                    "drop procedure if exists it_explain_open",
                    "create procedure it_explain_open() \
                     begin start transaction; insert into it_explain_call values (3, 'c', 3); end",
                ],
            )
            .await;
            let mut s = open(&t).await;
            // Without a sync the session cannot know the procedure left a
            // transaction open (MariaDB's tracker even says Idle).
            query(&mut s, "call it_explain_open()").await.unwrap();
            let before = s.tx_state();
            s.explain("select * from it_explain_call", true)
                .await
                .unwrap_or_else(|e| panic!("{}: {e}", t.name));
            assert_eq!(s.tx_state(), before);
            // A START TRANSACTION would have committed the insert.
            assert_eq!(count(&t, "it_explain_call").await, 2, "{}", t.name);
            query(&mut s, "rollback").await.unwrap();
            assert_eq!(values(&mut s, "it_explain_call").await, ab(false));
        }
    });
}

#[test]
fn explain_error_position_is_relative_to_sql() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_explain_pos").await;
            let mut s = open(&t).await;
            let sql = "select 1 from it_explain_pos\nwhere wher x";
            for analyze in [false, true] {
                match s.explain(sql, analyze).await {
                    Err(DbError::Query {
                        position: Some(p), ..
                    }) => assert!(sql[p..].starts_with("where"), "{}: {p}", t.name),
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

/// A read-only session (the AI agent's, design §5.2): only queries and
/// `USE` run, the server refuses a write a query makes (through a
/// function, or MySQL's `WITH ... DELETE`), and none survives. Everything
/// else is refused before it runs, what would end the read-only
/// transaction included (an implicit commit, `CALL`, `SET autocommit`,
/// `PREPARE`/`EXECUTE`, a second statement).
#[test]
fn read_only_session_never_writes() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            explain_table(&t, "it_read_only").await;
            setup(&t, &["drop table if exists it_read_only_new"]).await;
            let mut s = open_read_only(&t).await;
            // Writes that reach the server (a query's own first word): the
            // read-only transaction refuses them.
            for sql in [
                "select it_read_only_touch()",
                "with x as (select 1 as id) \
                 delete it_read_only from it_read_only join x using (id)",
            ] {
                let res = query(&mut s, sql).await;
                assert!(
                    matches!(res, Err(DbError::Query { .. })),
                    "{}: {sql}: {res:?}",
                    t.name
                );
                assert_eq!(s.tx_state(), TxState::Idle, "{}: {sql}", t.name);
            }
            // Only queries and USE run: many other statements end the
            // read-only transaction before they write (an implicit commit,
            // a procedure's COMMIT, SET autocommit, or the EXECUTE of a
            // prepared one, which MySQL commits on even when PREPARE ran in
            // a read-only transaction).
            for sql in [
                "insert into it_read_only values (3, 'c', 3)",
                "update it_read_only set v = 'x' where id = 1",
                "delete from it_read_only",
                "create table it_read_only_new(x int)",
                "create temporary table it_read_only_tmp(x int)",
                "set autocommit = 1",
                "set session transaction read write",
                "set @x = 1",
                "call it_read_only_nothing()",
                "prepare it_ro_stmt from 'create table it_read_only_new(x int)'",
                "execute it_ro_stmt",
                "execute immediate 'create table it_read_only_new(x int)'",
                "do it_read_only_touch()",
                "install plugin it_ro_nothing soname 'nothing.so'",
                "begin not atomic insert into it_read_only values (4, 'd', 4); end",
                "commit",
                "commit; insert into it_read_only values (4, 'd', 4)",
                "/*! insert into it_read_only values (4, 'd', 4) */",
            ] {
                let res = query(&mut s, sql).await;
                assert!(
                    matches!(res, Err(DbError::Unsupported(_))),
                    "{}: {sql}: {res:?}",
                    t.name
                );
            }
            assert_eq!(s.tx_state(), TxState::Idle);
            // Queries of every allowed kind run.
            for sql in [
                "with x as (select 1) select * from x",
                "show tables",
                "describe it_read_only",
                "desc it_read_only",
                "explain select * from it_read_only",
                "  -- a comment first\n(select 1) union (select 2)",
                "use dbtui",
            ] {
                query(&mut s, sql)
                    .await
                    .unwrap_or_else(|e| panic!("{}: {sql}: {e}", t.name));
            }
            assert!(s.sync_after(), "USE still asks for the sync");
            s.sync_state().await.unwrap();
            assert_eq!(s.current_database(), Some("dbtui"));
            assert_eq!(s.tx_state(), TxState::Idle);

            // Nothing changed, as a normal session sees it.
            let mut w = open(&t).await;
            assert_eq!(values(&mut w, "it_read_only").await, ab(false));
            assert_eq!(log_rows(&mut w, "it_read_only").await, 0);
            assert_eq!(
                one_row(
                    &mut w,
                    "select count(*) from information_schema.tables \
                     where table_schema = database() and table_name = 'it_read_only_new'"
                )
                .await,
                [Value::Int(0)]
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
            let res = query(&mut s, "select it_read_only_touch()").await;
            assert!(matches!(res, Err(DbError::Query { .. })), "{res:?}");
            assert_eq!(count(&t, "it_read_only").await, 2);
        }
    });
}

/// What the agent once got past the read-only session and the guard: the
/// lexer read `"\"'"` as an identifier ending at the second `"`, the
/// server as a string, so the server ran SELECT, COMMIT and DELETE.
const SPLIT_EXPLOIT: &str = "SELECT \"\\\"'\"; COMMIT; DELETE FROM it_agent_one; -- '";

/// The AI agent's sessions, opened as the app opens them
/// ([`SessionSpec::agent`]), in both modes: the statement that split
/// differently on the server is refused and deletes nothing, the session's
/// `sql_mode` has neither `ANSI_QUOTES` nor `NO_BACKSLASH_ESCAPES`, and a
/// `"` string reads as the lexer reads it.
#[test]
fn agent_sessions_refuse_what_the_server_splits() {
    let rt = Runtime::new().unwrap();
    for t in targets() {
        rt.block_on(setup(
            &t,
            &[
                "drop table if exists it_agent_one",
                "create table it_agent_one(id int primary key)",
                "insert into it_agent_one values (1), (2)",
            ],
        ));
        for read_only in [true, false] {
            let (tx, rx) = mpsc::channel();
            let spec = SessionSpec::agent(config(&t), None, read_only, ctx(), CONNECT);
            assert!(spec.agent);
            let h = spawn_session(rt.handle(), ID, spec, tx);
            collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
            let checks: [(u64, &str); 4] = [
                (1, SPLIT_EXPLOIT),
                (2, "select count(*) from it_agent_one"),
                (3, "select @@session.sql_mode"),
                (4, "select \"a\\\"b\", 'c\\'d'"),
            ];
            let mut outcomes = Vec::new();
            for (run, sql) in checks {
                exec(&h, run, sql);
                outcomes.push(collect_until(&rx, |e| is_end(e, run), CONNECT));
            }
            let who = format!("{} read_only={read_only}", t.name);
            assert!(
                matches!(outcomes[0].last(), Some(SessionEvent::Failed { .. })),
                "{who}: {:?}",
                outcomes[0]
            );
            let rows = |evs: &[SessionEvent]| -> Vec<Vec<Value>> {
                evs.iter()
                    .filter_map(|e| match e {
                        SessionEvent::Rows { rows, .. } => Some(rows.clone()),
                        _ => None,
                    })
                    .flatten()
                    .collect()
            };
            assert_eq!(rows(&outcomes[1]), [[Value::Int(2)]], "{who}");
            let mode = format!("{:?}", rows(&outcomes[2]));
            assert!(
                !mode.contains("ANSI_QUOTES") && !mode.contains("NO_BACKSLASH_ESCAPES"),
                "{who}: {mode}"
            );
            assert_eq!(
                rows(&outcomes[3]),
                [[Value::Text("a\"b".into()), Value::Text("c'd".into())]],
                "{who}"
            );
            h.send(SessionCommand::Close);
            assert_eq!(rt.block_on(count(&t, "it_agent_one")), 2, "{who}");
        }
    }
}

/// Past a changed `sql_mode` (which the guard refuses, but a routine could
/// still change), the server itself refuses a second statement on an
/// agent session: the lexer reads `'\'; ...` as one string, a server with
/// `NO_BACKSLASH_ESCAPES` as a string and a DELETE. Statements the server
/// cannot prepare (`USE`) still run.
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
                ],
            )
            .await;
            let mut s = open_agent_session(&config(&t), None, &ctx(), CONNECT, false)
                .await
                .unwrap_or_else(|e| panic!("{}: {e}", t.name));
            s.set_tx_mode(TxMode::Manual).await.unwrap();
            query(
                &mut s,
                "set session sql_mode = concat(@@sql_mode, ',NO_BACKSLASH_ESCAPES')",
            )
            .await
            .unwrap();
            let res = query(&mut s, "select '\\'; delete from it_agent_count; -- '").await;
            assert!(res.is_err(), "{}: {res:?}", t.name);
            assert_eq!(
                one_row(&mut s, "select count(*) from it_agent_count").await,
                [Value::Int(2)],
                "{}",
                t.name
            );
            query(&mut s, "use dbtui")
                .await
                .unwrap_or_else(|e| panic!("{}: {e}", t.name));
            s.rollback().await.unwrap();
            assert_eq!(count(&t, "it_agent_count").await, 2, "{}", t.name);
        }
    });
}

/// The AI agent's sessions, in both modes, wait at most 10 seconds for a
/// lock (`innodb_lock_wait_timeout`, `lock_wait_timeout`) and, on MariaDB,
/// have the server end a transaction left idle for 10 minutes
/// (`idle_transaction_timeout`); the editor's keep the server's defaults.
#[test]
fn agent_sessions_bound_lock_waits_and_idle_transactions() {
    let rt = Runtime::new().unwrap();
    let limits = "select cast(concat(@@session.innodb_lock_wait_timeout, ' ', \
                  @@session.lock_wait_timeout) as char)";
    let idle = "select cast(@@session.idle_transaction_timeout as char)";
    for t in targets() {
        let mariadb = product(&t) == Product::Mariadb;
        rt.block_on(async {
            let mut s = open(&t).await;
            // The servers' defaults: `lock_wait_timeout` is a year on
            // MySQL, a day on MariaDB.
            let defaults = if mariadb { "50 86400" } else { "50 31536000" };
            assert_eq!(
                one_row(&mut s, limits).await,
                [Value::Text(defaults.into())],
                "{}: the editor's session",
                t.name
            );
        });
        for read_only in [true, false] {
            let who = format!("{} read_only={read_only}", t.name);
            let (tx, rx) = mpsc::channel();
            let spec = SessionSpec::agent(config(&t), None, read_only, ctx(), CONNECT);
            let h = spawn_session(rt.handle(), ID, spec, tx);
            collect_until(&rx, |e| matches!(e, SessionEvent::TxState { .. }), CONNECT);
            let mut checks = vec![(1, limits, "10 10")];
            if mariadb {
                checks.push((2, idle, "600"));
            }
            for (run, sql, want) in checks {
                exec(&h, run, sql);
                let evs = collect_until(&rx, |e| is_end(e, run), CONNECT);
                let rows: Vec<Vec<Value>> = evs
                    .iter()
                    .filter_map(|e| match e {
                        SessionEvent::Rows { rows, .. } => Some(rows.clone()),
                        _ => None,
                    })
                    .flatten()
                    .collect();
                assert_eq!(rows, [[Value::Text(want.into())]], "{who}: {evs:?}");
            }
            h.send(SessionCommand::Close);
        }
    }
}

/// When the server does not say where a `USE` left the session, the old name is not kept as if
/// it were sure: the session asks again until the server says.
#[test]
fn a_use_whose_outcome_is_not_told_leaves_no_name() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        for t in targets() {
            fresh_database(&t, "it_untold").await;
            let mut s = open(&t).await;
            // Every read of the server gives no row.
            query(&mut s, "set sql_select_limit = 0").await.unwrap();
            query(&mut s, "use it_untold").await.unwrap();
            assert_eq!(s.current_database(), Some("dbtui"));
            for _ in 0..2 {
                assert!(s.sync_after(), "{}", t.name);
                s.sync_state().await.unwrap_err();
                assert_eq!(s.current_database(), None, "{}", t.name);
            }
            query(&mut s, "set sql_select_limit = default")
                .await
                .unwrap();
            assert!(s.sync_after(), "{}", t.name);
            s.sync_state().await.unwrap();
            assert_eq!(s.current_database(), Some("it_untold"), "{}", t.name);
            assert!(!s.sync_after(), "{}", t.name);
            // A choice says where it goes.
            query(&mut s, "set sql_select_limit = 0").await.unwrap();
            query(&mut s, "use it_untold").await.unwrap();
            s.sync_state().await.unwrap_err();
            s.use_database("dbtui").await.unwrap();
            assert_eq!(s.current_database(), Some("dbtui"), "{}", t.name);
            query(&mut s, "select 1").await.unwrap();
            assert!(!s.sync_after(), "{}", t.name);
        }
    });
}
