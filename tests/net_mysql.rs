//! MySQL and MariaDB driver against the servers of `compose.yaml` (MySQL
//! 8.0 and 8.4, MariaDB 10.6 and 11.4): connecting, product detection,
//! the server's own session defaults, TLS, authentication, types, several
//! result sets, paging, cancelling, error positions and a lost connection.
//! Skipped unless `DBTUI_IT=1` (run
//! `scripts/it.sh mysql80 mysql84 mariadb106 mariadb114`).

mod common;

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use databasetui::config::connections::{ConnectionConfig, TlsMode};
use databasetui::db::types::*;
use databasetui::db::worker::*;
use databasetui::db::{open_session, DbError, Session};
use tokio::runtime::Runtime;
use tokio::sync::mpsc as tmpsc;

use common::net::{config, config_tls, enabled, running, secrets, secrets_with, Target, MY};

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
    open_session(&config(t), None, &secrets(), CONNECT)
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
            let res = open_session(&config(&t), None, &secrets_with("wrong-pw"), CONNECT).await;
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
                let mut s = open_session(&config_tls(&t, mode), None, &secrets(), CONNECT)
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
