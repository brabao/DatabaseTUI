//! Integration tests for the SQLite driver.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use databasetui::config::connections::{ConnectionConfig, ConnectionParams, TxDefault};
use databasetui::config::settings::MongoSettings;
use databasetui::db::types::*;
use databasetui::db::{
    driver_for, open_session, CancelHandle, ConnectContext, ConnectTarget, DbError, Session,
};
use databasetui::secrets::{MemorySecretStore, Secrets};
use databasetui::ssh::{SshEnv, Tunnels};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use tempfile::TempDir;
use tokio::sync::mpsc;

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

async fn open(path: PathBuf) -> Result<Box<dyn Session>, DbError> {
    open_as(path, false).await
}

/// Opens `path`, read-only when `read_only`.
async fn open_as(path: PathBuf, read_only: bool) -> Result<Box<dyn Session>, DbError> {
    let target = ConnectTarget {
        config: cfg(path),
        database: None,
        password: None,
        timeout: Duration::from_secs(10),
        via: None,
        read_only,
        agent: read_only,
        attended: false,
        mongo: MongoSettings::default(),
    };
    driver_for(DriverKind::Sqlite)
        .unwrap()
        .connect(&target)
        .await
}

async fn fixture() -> (TempDir, Box<dyn Session>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    let mut c = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    for sql in [
        "CREATE TABLE customers(id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
        "CREATE TABLE orders(id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), total REAL, note TEXT)",
        "CREATE INDEX idx_orders_customer ON orders(customer_id)",
        "CREATE VIEW v_totals AS SELECT customer_id, sum(total) t FROM orders GROUP BY 1",
        "INSERT INTO customers VALUES (1,'Ana'),(2,'Bia')",
        "INSERT INTO orders VALUES (1,1,10.5,'a'),(2,1,5.0,NULL),(3,2,7.25,'c')",
    ] {
        sqlx::query(sql).execute(&mut c).await.unwrap();
    }
    c.close().await.unwrap();
    let s = open(path).await.unwrap();
    (dir, s)
}

async fn run(s: &mut Box<dyn Session>, sql: &str) -> Result<(Vec<SinkMsg>, ExecSummary), DbError> {
    let (tx, mut rx) = mpsc::channel(1024);
    let summary = s.execute(sql, tx).await?;
    let mut msgs = Vec::new();
    while let Ok(m) = rx.try_recv() {
        msgs.push(m);
    }
    Ok((msgs, summary))
}

fn rows(msgs: &[SinkMsg]) -> Vec<Vec<Value>> {
    msgs.iter()
        .flat_map(|m| match m {
            SinkMsg::Rows(r) => r.clone(),
            _ => vec![],
        })
        .collect()
}

#[tokio::test]
async fn select_streams_columns_then_rows() {
    let (_d, mut s) = fixture().await;
    let (msgs, sum) = run(&mut s, "SELECT id, name FROM customers ORDER BY id")
        .await
        .unwrap();
    let SinkMsg::Columns(cols) = &msgs[0] else {
        panic!("first message must be Columns")
    };
    let names: Vec<_> = cols.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "name"]);
    assert_eq!(
        rows(&msgs),
        vec![
            vec![Value::Int(1), Value::Text("Ana".into())],
            vec![Value::Int(2), Value::Text("Bia".into())]
        ]
    );
    assert_eq!(sum.kind, StatementKind::Select);
    assert_eq!(sum.rows_affected, None);
}

#[tokio::test]
async fn rows_are_batched_by_100() {
    let (_d, mut s) = fixture().await;
    let (msgs, _) = run(
        &mut s,
        "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<250) SELECT x FROM c",
    )
    .await
    .unwrap();
    let sizes: Vec<usize> = msgs
        .iter()
        .filter_map(|m| match m {
            SinkMsg::Rows(r) => Some(r.len()),
            _ => None,
        })
        .collect();
    assert_eq!(sizes, [100, 100, 50]);
}

#[tokio::test]
async fn empty_select_still_reports_columns() {
    let (_d, mut s) = fixture().await;
    let (msgs, _) = run(&mut s, "SELECT id, name FROM customers WHERE 0")
        .await
        .unwrap();
    match &msgs[..] {
        [SinkMsg::Columns(c)] => assert_eq!(c.len(), 2),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn dml_reports_rows_affected() {
    let (_d, mut s) = fixture().await;
    let (_, sum) = run(&mut s, "UPDATE orders SET total = 0").await.unwrap();
    assert_eq!(
        sum,
        ExecSummary {
            kind: StatementKind::Update,
            rows_affected: Some(3),
            extra_results: 0,
        }
    );
}

#[tokio::test]
async fn invalid_sql_is_query_error() {
    let (_d, mut s) = fixture().await;
    match run(&mut s, "SELEC 1").await {
        Err(DbError::Query { message, .. }) => {
            assert!(message.contains("syntax error"), "{message}")
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn missing_file_is_connect_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nope.db");
    assert!(matches!(open(path.clone()).await, Err(DbError::Connect(_))));
    assert!(!path.exists());
}

#[tokio::test]
async fn metadata() {
    let (_d, mut s) = fixture().await;
    assert_eq!(
        s.list_schemas().await.unwrap(),
        vec![SchemaInfo {
            name: "main".into()
        }]
    );
    assert_eq!(s.list_databases().await.unwrap(), ["main"]);
    assert!(!s.has_database_level());
    let tables = s.list_tables("main").await.unwrap();
    let kind_of = |n: &str| tables.iter().find(|t| t.name == n).map(|t| t.kind);
    assert_eq!(kind_of("customers"), Some(TableType::Table));
    assert_eq!(kind_of("orders"), Some(TableType::Table));
    assert_eq!(kind_of("v_totals"), Some(TableType::View));

    let d = s.describe_table("main", "orders").await.unwrap();
    assert!(d.columns.iter().any(|c| c.name == "id" && c.primary_key));
    assert!(d
        .indexes
        .iter()
        .any(|i| i.name == "idx_orders_customer" && i.columns == ["customer_id"]));
    let fk = ForeignKey {
        name: None,
        from_schema: "main".into(),
        from_table: "orders".into(),
        from_columns: vec!["customer_id".into()],
        to_schema: "main".into(),
        to_table: "customers".into(),
        to_columns: vec!["id".into()],
    };
    assert_eq!(d.foreign_keys, vec![fk.clone()]);
    assert_eq!(s.foreign_keys("main").await.unwrap(), vec![fk]);
}

#[tokio::test]
async fn null_and_unicode_roundtrip() {
    let (_d, mut s) = fixture().await;
    run(&mut s, "INSERT INTO customers VALUES (3, 'José 🚀 東京')")
        .await
        .unwrap();
    let (m, _) = run(&mut s, "SELECT name FROM customers WHERE id = 3")
        .await
        .unwrap();
    assert_eq!(rows(&m), vec![vec![Value::Text("José 🚀 東京".into())]]);
    let (m, _) = run(&mut s, "SELECT note FROM orders WHERE id = 2")
        .await
        .unwrap();
    assert_eq!(rows(&m), vec![vec![Value::Null]]);
}

/// A query that takes minutes unless interrupted (bounded, so a lost
/// interrupt cannot hang the suite forever).
const LONG_QUERY: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c \
     WHERE x < 1000000000) SELECT count(*) FROM c";

/// Interrupts every 50 ms until `task` finishes, then returns its output.
/// (An interrupt sent before SQLite starts the statement is lost, so a single
/// one could leave the query running.)
async fn cancel_until_done<T>(handle: &CancelHandle, task: tokio::task::JoinHandle<T>) -> T {
    tokio::pin!(task);
    loop {
        handle.cancel().await.unwrap();
        tokio::select! {
            res = &mut task => return res.unwrap(),
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}

#[tokio::test]
async fn cancel_interrupts_long_query() {
    let (_d, mut s) = fixture().await;
    let handle = s.cancel_handle();
    let start = Instant::now();
    let task = tokio::spawn(async move { run(&mut s, LONG_QUERY).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let res = cancel_until_done(&handle, task).await;
    assert!(matches!(res, Err(DbError::Cancelled)), "{res:?}");
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn cancel_after_drop_is_noop() {
    let (_d, s) = fixture().await;
    let h = s.cancel_handle();
    drop(s);
    assert_eq!(h.cancel().await, Ok(()));
}

#[tokio::test]
async fn value_mapping_covers_storage_classes() {
    let (_d, mut s) = fixture().await;
    run(
        &mut s,
        "CREATE TABLE vals(i INTEGER, r REAL, t TEXT, b BLOB, n TEXT, d DATE, dt DATETIME, ts TIMESTAMP, dti DATETIME)",
    )
    .await
    .unwrap();
    run(
        &mut s,
        "INSERT INTO vals VALUES (42, 1.5, 'hi', x'dead', NULL, '2024-01-02', '2024-01-02 03:04:05', '2024-01-02T03:04:05Z', 1700000000)",
    )
    .await
    .unwrap();
    let (m, _) = run(&mut s, "SELECT * FROM vals").await.unwrap();
    assert_eq!(
        rows(&m),
        vec![vec![
            Value::Int(42),
            Value::Float(1.5),
            Value::Text("hi".into()),
            Value::Bytes(vec![0xde, 0xad]),
            Value::Null,
            Value::Date("2024-01-02".into()),
            Value::Timestamp("2024-01-02 03:04:05".into()),
            Value::Timestamp("2024-01-02T03:04:05Z".into()),
            Value::Int(1_700_000_000),
        ]]
    );
}

#[tokio::test]
async fn session_reusable_after_cancel() {
    let (_d, mut s) = fixture().await;
    let handle = s.cancel_handle();
    let task = tokio::spawn(async move {
        let r = run(&mut s, LONG_QUERY).await;
        (s, r)
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (mut s, res) = cancel_until_done(&handle, task).await;
    assert!(matches!(res, Err(DbError::Cancelled)), "{res:?}");
    let (m, _) = run(&mut s, "SELECT 1").await.unwrap();
    assert_eq!(rows(&m), vec![vec![Value::Int(1)]]);
}

#[tokio::test]
async fn session_reusable_after_sink_closed() {
    let (_d, mut s) = fixture().await;
    let (tx, rx) = mpsc::channel(1);
    drop(rx);
    let res = s
        .execute(
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<1000) SELECT x FROM c",
            tx,
        )
        .await;
    // The driver cannot tell why the consumer left: only the user's cancel
    // is `Cancelled`; here the statement simply ran to its end.
    assert!(res.is_ok(), "{res:?}");
    let (m, _) = run(&mut s, "SELECT 1").await.unwrap();
    assert_eq!(rows(&m), vec![vec![Value::Int(1)]]);
}

#[tokio::test]
async fn session_reusable_after_execute_dropped_mid_stream() {
    let (_d, mut s) = fixture().await;
    {
        let (tx, mut rx) = mpsc::channel(1);
        let exec = s.execute(
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<100000) SELECT x FROM c",
            tx,
        );
        tokio::pin!(exec);
        // Read the first rows, then abandon the statement half way.
        let mut batches = 0;
        while batches < 3 {
            tokio::select! {
                res = &mut exec => panic!("finished early: {res:?}"),
                msg = rx.recv() => {
                    if matches!(msg, Some(SinkMsg::Rows(_))) {
                        batches += 1;
                    }
                }
            }
        }
        drop(rx);
    }
    let (m, _) = run(&mut s, "SELECT count(*) FROM customers").await.unwrap();
    assert_eq!(rows(&m), vec![vec![Value::Int(2)]]);
}

#[tokio::test]
async fn tx_state_follows_begin_commit() {
    let (_d, mut s) = fixture().await;
    assert_eq!(s.tx_state(), TxState::Idle);
    run(&mut s, "BEGIN").await.unwrap();
    assert_eq!(s.tx_state(), TxState::Open);
    run(&mut s, "COMMIT").await.unwrap();
    assert_eq!(s.tx_state(), TxState::Idle);

    s.set_tx_mode(TxMode::Manual).await.unwrap();
    run(&mut s, "INSERT INTO customers VALUES (9, 'Zé')")
        .await
        .unwrap();
    assert_eq!(s.tx_state(), TxState::Open);
    s.rollback().await.unwrap();
    assert_eq!(s.tx_state(), TxState::Idle);
    let (m, _) = run(&mut s, "SELECT count(*) FROM customers WHERE id = 9")
        .await
        .unwrap();
    assert_eq!(rows(&m), vec![vec![Value::Int(0)]]);
    // That SELECT opened a new transaction (manual mode); commit closes it.
    assert_eq!(s.tx_state(), TxState::Open);
    s.commit().await.unwrap();
    assert_eq!(s.tx_state(), TxState::Idle);
    // Commit and rollback without a transaction are no-ops.
    s.commit().await.unwrap();
    s.rollback().await.unwrap();
    assert_eq!(s.tx_state(), TxState::Idle);

    // The user's own transaction control is never wrapped in a BEGIN.
    run(&mut s, "BEGIN").await.unwrap();
    assert_eq!(s.tx_state(), TxState::Open);
    run(&mut s, "INSERT INTO customers VALUES (10, 'Lu')")
        .await
        .unwrap();
    run(&mut s, "COMMIT").await.unwrap();
    assert_eq!(s.tx_state(), TxState::Idle);

    // Back in autocommit: statements commit on their own.
    s.set_tx_mode(TxMode::Auto).await.unwrap();
    run(&mut s, "DELETE FROM customers WHERE id = 10")
        .await
        .unwrap();
    assert_eq!(s.tx_state(), TxState::Idle);
}

#[tokio::test]
async fn manual_mode_leaves_vacuum_and_some_pragmas_outside_transactions() {
    let (_d, mut s) = fixture().await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    for sql in [
        "VACUUM",
        "PRAGMA foreign_keys = ON",
        "PRAGMA main.journal_mode = DELETE",
        "pragma locking_mode=NORMAL",
        "PRAGMA user_version",
        "PRAGMA table_info(customers)",
        "PRAGMA main.index_list('orders')",
        "PRAGMA foreign_key_list(orders)",
        "PRAGMA database_list",
    ] {
        run(&mut s, sql).await.unwrap();
        assert_eq!(s.tx_state(), TxState::Idle, "{sql}");
    }
}

/// `PRAGMA user_version` read back.
async fn user_version(s: &mut Box<dyn Session>) -> Value {
    let (m, _) = run(s, "PRAGMA user_version").await.unwrap();
    rows(&m)[0][0].clone()
}

#[tokio::test]
async fn manual_mode_wraps_other_pragma_writes() {
    let (_d, mut s) = fixture().await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    assert_eq!(user_version(&mut s).await, Value::Int(0));
    for sql in ["PRAGMA user_version = 5", "PRAGMA user_version(5)"] {
        run(&mut s, sql).await.unwrap();
        assert_eq!(s.tx_state(), TxState::Open, "{sql}");
        assert_eq!(user_version(&mut s).await, Value::Int(5));
        s.rollback().await.unwrap();
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(user_version(&mut s).await, Value::Int(0), "{sql}");
    }
}

#[tokio::test]
async fn failed_statement_rolls_back_the_automatic_begin() {
    let (_d, mut s) = fixture().await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    // A prepare error: the message is the user's, the BEGIN is undone.
    match run(&mut s, "selec 1").await {
        Err(DbError::Query { message, position }) => {
            assert!(message.contains("syntax error"), "{message}");
            assert_eq!(position, Some(0));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(s.tx_state(), TxState::Idle);
    // A run error too.
    let dup = run(&mut s, "INSERT INTO customers VALUES (1, 'dup')").await;
    assert!(matches!(dup, Err(DbError::Query { .. })), "{dup:?}");
    assert_eq!(s.tx_state(), TxState::Idle);
    // Inside a transaction already open, a failure leaves it open.
    run(&mut s, "INSERT INTO customers VALUES (7, 'Gi')")
        .await
        .unwrap();
    assert!(run(&mut s, "selec 1").await.is_err());
    assert_eq!(s.tx_state(), TxState::Open);
    s.commit().await.unwrap();
    let (m, _) = run(&mut s, "SELECT name FROM customers WHERE id = 7")
        .await
        .unwrap();
    assert_eq!(rows(&m), vec![vec![Value::Text("Gi".into())]]);
}

#[tokio::test]
async fn syntax_error_has_byte_position() {
    let (_d, mut s) = fixture().await;
    // Byte offsets, not char counts: "ação" is 4 chars and 6 bytes.
    // SQLite reports an unfinished statement without a token; the
    // position is then the end of the text.
    let cases = [
        ("select ação from", 18),
        ("\n  select ação from  ", 21),
        ("select ação, from customers", 15),
        ("  select ação, from customers", 17),
    ];
    for (sql, want) in cases {
        match run(&mut s, sql).await {
            Err(DbError::Query { position, .. }) => assert_eq!(position, Some(want), "{sql:?}"),
            other => panic!("{sql:?}: unexpected {other:?}"),
        }
    }
    assert_eq!(&"select ação, from customers"[15..19], "from");
    // An error that is not about a token has no position.
    run(&mut s, "CREATE TABLE u(a INTEGER UNIQUE)")
        .await
        .unwrap();
    run(&mut s, "INSERT INTO u VALUES (1)").await.unwrap();
    match run(&mut s, "INSERT INTO u VALUES (1)").await {
        Err(DbError::Query { position, .. }) => assert_eq!(position, None),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn open_session_password_modes_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.db");
    SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
    let env = SshEnv::isolated(std::path::Path::new("/nonexistent/dbtui-tests"));
    let ctx = ConnectContext::headless(secrets, Tunnels::new(env));
    let mut s = open_session(&cfg(path), None, &ctx, Duration::from_secs(10), false)
        .await
        .unwrap();
    assert_eq!(s.server_version().product, Product::Sqlite);
    assert!(!s.server_version().below_minimum());
    assert_eq!(s.cancel_retry(), Some(Duration::from_millis(50)));
    let (m, _) = run(&mut s, "SELECT 1").await.unwrap();
    assert_eq!(rows(&m), vec![vec![Value::Int(1)]]);
}

#[tokio::test]
async fn empty_result_reprepare_reports_error() {
    let (dir, mut s) = fixture().await;
    sqlx::query("CREATE TABLE gone(a INTEGER)")
        .execute(&mut raw_conn(&dir).await)
        .await
        .unwrap();
    // Cache the statement, then drop its table from another connection.
    run(&mut s, "select * from gone where 0").await.unwrap();
    sqlx::query("DROP TABLE gone")
        .execute(&mut raw_conn(&dir).await)
        .await
        .unwrap();
    let res = run(&mut s, "select * from gone where 0").await;
    assert!(matches!(res, Err(DbError::Query { .. })), "{res:?}");
}

async fn raw_conn(dir: &TempDir) -> sqlx::SqliteConnection {
    SqliteConnectOptions::new()
        .filename(dir.path().join("t.db"))
        .connect()
        .await
        .unwrap()
}

#[tokio::test]
async fn generated_columns_listed() {
    let (dir, mut s) = fixture().await;
    sqlx::query("CREATE TABLE g(a int, b int generated always as (a*2), c int generated always as (a+1) stored)")
        .execute(&mut raw_conn(&dir).await)
        .await
        .unwrap();
    let d = s.describe_table("main", "g").await.unwrap();
    let flags: Vec<_> = d
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.generated))
        .collect();
    assert_eq!(flags, [("a", false), ("b", true), ("c", true)]);
}

#[tokio::test]
async fn attached_schema_is_listed_and_used() {
    let (dir, mut s) = fixture().await;
    let other = dir.path().join("o.db");
    let mut c = SqliteConnectOptions::new()
        .filename(&other)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    sqlx::query("CREATE TABLE t(id INTEGER PRIMARY KEY, parent INTEGER REFERENCES t(id))")
        .execute(&mut c)
        .await
        .unwrap();
    c.close().await.unwrap();
    let quoted = other.display().to_string().replace('\'', "''");
    run(&mut s, &format!("attach '{quoted}' as other"))
        .await
        .unwrap();

    let names: Vec<_> = s
        .list_schemas()
        .await
        .unwrap()
        .into_iter()
        .map(|x| x.name)
        .collect();
    assert_eq!(names, ["main", "other"]);
    let tables = s.list_tables("other").await.unwrap();
    assert_eq!(
        tables
            .iter()
            .map(|t| (&*t.schema, &*t.name))
            .collect::<Vec<_>>(),
        [("other", "t")]
    );
    let d = s.describe_table("other", "t").await.unwrap();
    assert_eq!(d.columns.len(), 2);
    assert_eq!(d.foreign_keys.len(), 1);
    assert_eq!(s.foreign_keys("other").await.unwrap().len(), 1);
    // The main schema is unaffected.
    assert!(s
        .list_tables("main")
        .await
        .unwrap()
        .iter()
        .all(|t| t.name != "t"));
}

#[tokio::test]
async fn temp_schema_listed_only_when_it_has_objects() {
    let (_d, mut s) = fixture().await;
    let names = |v: Vec<SchemaInfo>| v.into_iter().map(|x| x.name).collect::<Vec<_>>();
    assert_eq!(names(s.list_schemas().await.unwrap()), ["main"]);
    run(&mut s, "create temp table tt(a int)").await.unwrap();
    assert_eq!(names(s.list_schemas().await.unwrap()), ["main", "temp"]);
    let tables = s.list_tables("temp").await.unwrap();
    assert_eq!(tables.iter().map(|t| &*t.name).collect::<Vec<_>>(), ["tt"]);
}

/// Runs `sql` with a sink whose receiver is already gone, the path the
/// worker takes when it releases a pending result.
async fn run_closed(s: &mut Box<dyn Session>, sql: &str) -> Result<ExecSummary, DbError> {
    let (tx, rx) = mpsc::channel(1);
    drop(rx);
    s.execute(sql, tx).await
}

#[tokio::test]
async fn deferred_fk_error_after_early_break_is_reported() {
    let (_d, mut s) = fixture().await;
    run(&mut s, "PRAGMA foreign_keys=ON").await.unwrap();
    run(&mut s, "create table p(id integer primary key)")
        .await
        .unwrap();
    run(
        &mut s,
        "create table c(p integer references p deferrable initially deferred)",
    )
    .await
    .unwrap();
    let res = run_closed(&mut s, "insert into c values (1) returning p").await;
    match res {
        Err(DbError::Query { message, .. }) => {
            assert!(message.contains("FOREIGN KEY"), "{message}");
        }
        other => panic!("expected a query error, got {other:?}"),
    }
}

#[tokio::test]
async fn returning_write_completed_still_done() {
    let (_d, mut s) = fixture().await;
    run(&mut s, "create table p(id integer primary key)")
        .await
        .unwrap();
    let summary = run_closed(&mut s, "insert into p values (1) returning id")
        .await
        .unwrap();
    assert_eq!(summary.rows_affected, Some(1));
}

/// Attaches an empty database file as `aux` and returns the file's raw
/// connection to build it with.
async fn attach_aux(dir: &TempDir, s: &mut Box<dyn Session>, setup: &[&'static str]) {
    let other = dir.path().join("aux.db");
    let mut c = SqliteConnectOptions::new()
        .filename(&other)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    for sql in setup {
        sqlx::query(*sql).execute(&mut c).await.unwrap();
    }
    c.close().await.unwrap();
    let quoted = other.display().to_string().replace('\'', "''");
    run(s, &format!("attach '{quoted}' as aux")).await.unwrap();
}

/// `(column, primary_key, generated)` of each column of a table.
type Cols<'a> = Vec<(&'a str, bool, bool)>;

/// `(table, columns)` of a whole-schema lookup.
fn shape(v: &[TableColumns]) -> Vec<(&str, Cols<'_>)> {
    v.iter()
        .map(|t| {
            (
                t.table.as_str(),
                t.columns
                    .iter()
                    .map(|c| (c.name.as_str(), c.primary_key, c.generated))
                    .collect(),
            )
        })
        .collect()
}

#[tokio::test]
async fn schema_columns_lists_every_table_in_order() {
    let (dir, mut s) = fixture().await;
    sqlx::query(
        "CREATE TABLE g(a int, b int generated always as (a*2), c int generated always as (a+1) stored)",
    )
    .execute(&mut raw_conn(&dir).await)
    .await
    .unwrap();
    let got = s.schema_columns("main").await.unwrap();
    assert_eq!(
        shape(&got),
        [
            (
                "customers",
                vec![("id", true, false), ("name", false, false)]
            ),
            (
                "g",
                vec![("a", false, false), ("b", false, true), ("c", false, true)]
            ),
            (
                "orders",
                vec![
                    ("id", true, false),
                    ("customer_id", false, false),
                    ("total", false, false),
                    ("note", false, false)
                ]
            ),
            (
                "v_totals",
                vec![("customer_id", false, false), ("t", false, false)]
            ),
        ]
    );
    let orders = &got[2].columns;
    assert_eq!(orders[2].type_name, "REAL");
    assert!(!got[0].columns[1].nullable, "name is NOT NULL");
    assert!(orders[3].nullable);

    attach_aux(
        &dir,
        &mut s,
        &[
            "CREATE TABLE zed(k INTEGER PRIMARY KEY, v TEXT)",
            "CREATE TABLE alpha(x int)",
            "CREATE VIEW vw AS SELECT k FROM zed",
        ],
    )
    .await;
    let aux = s.schema_columns("aux").await.unwrap();
    assert_eq!(
        shape(&aux),
        [
            ("alpha", vec![("x", false, false)]),
            ("vw", vec![("k", false, false)]),
            ("zed", vec![("k", true, false), ("v", false, false)]),
        ]
    );
}

#[tokio::test]
async fn fk_to_implicit_primary_key() {
    let (dir, mut s) = fixture().await;
    let mut c = raw_conn(&dir).await;
    for sql in [
        "create table p(a, b, primary key(b DESC, a))",
        "create table c(x, y, foreign key(x, y) references p)",
        "create table np(a, b)",
        "create table c2(x, foreign key(x) references np)",
        "create table c3(x, foreign key(x) references nosuch)",
    ] {
        sqlx::query(sql).execute(&mut c).await.unwrap();
    }
    let fk = |table: &str, fks: Vec<ForeignKey>| {
        let mut found: Vec<_> = fks.into_iter().filter(|f| f.from_table == table).collect();
        assert_eq!(found.len(), 1, "{table}");
        found.remove(0)
    };
    // The key's own order (b, then a), not the table's column order.
    let all = s.foreign_keys("main").await.unwrap();
    let c_fk = fk("c", all.clone());
    assert_eq!(c_fk.from_columns, ["x", "y"]);
    assert_eq!(c_fk.to_table, "p");
    assert_eq!(c_fk.to_columns, ["b", "a"]);
    assert_eq!(fk("c2", all.clone()).to_columns, ["rowid"]);
    // A missing parent has no columns to refer to (not `rowid`).
    assert!(fk("c3", all).to_columns.is_empty());
    let d = s.describe_table("main", "c").await.unwrap();
    assert_eq!(d.foreign_keys[0].to_columns, ["b", "a"]);
    // An explicit target is left alone.
    let explicit = s.describe_table("main", "orders").await.unwrap();
    assert_eq!(explicit.foreign_keys[0].to_columns, ["id"]);

    // The same in an attached database.
    attach_aux(
        &dir,
        &mut s,
        &[
            "create table p(a, b, primary key(a, b))",
            "create table c(x, y, foreign key(x, y) references p)",
        ],
    )
    .await;
    let d = s.describe_table("aux", "c").await.unwrap();
    assert_eq!(d.foreign_keys[0].to_columns, ["a", "b"]);
}

#[tokio::test]
async fn search_path_main_and_attached() {
    let (dir, mut s) = fixture().await;
    assert_eq!(s.search_path().await.unwrap(), ["main"]);
    attach_aux(&dir, &mut s, &["CREATE TABLE t(a)"]).await;
    assert_eq!(s.search_path().await.unwrap(), ["main", "aux"]);
    // `temp` joins, in SQLite's order, once it holds objects.
    run(&mut s, "create temp table tt(a int)").await.unwrap();
    assert_eq!(s.search_path().await.unwrap(), ["main", "temp", "aux"]);
}

/// Captures the `EXPLAIN QUERY PLAN` fixtures of `tests/fixtures/plan/sqlite/`.
///
/// Not a test: run it with `scripts/capture-plans.sh sqlite` (or
/// `cargo test --test sqlite_driver capture_sqlite_plans -- --ignored`).
/// It loads the shared schema and data into a temporary file, then writes
/// each query's plan rows as `id|parent|detail` lines. SQLite has no ANALYZE
/// form, so only `.estimate.txt` files are written.
#[tokio::test]
#[ignore = "regenerates tests/fixtures/plan/sqlite; run through scripts/capture-plans.sh"]
async fn capture_sqlite_plans() {
    use sqlx::Row;

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plan");
    let dir = TempDir::new().unwrap();
    let mut conn = SqliteConnectOptions::new()
        .filename(dir.path().join("plans.db"))
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    for file in ["schema.sql", "data.sqlite.sql"] {
        let sql = std::fs::read_to_string(root.join(file)).unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut conn)
            .await
            .unwrap();
    }
    let out = root.join("sqlite");
    std::fs::create_dir_all(&out).unwrap();
    for name in [
        "join",
        "aggregate_sort",
        "subquery",
        "cte",
        "union",
        "in_subquery",
        "update",
    ] {
        let sql =
            std::fs::read_to_string(root.join("queries").join(format!("{name}.sql"))).unwrap();
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
            .fetch_all(&mut conn)
            .await
            .unwrap();
        let lines: Vec<String> = rows
            .iter()
            .map(|r| {
                format!(
                    "{}|{}|{}",
                    r.get::<i64, _>("id"),
                    r.get::<i64, _>("parent"),
                    r.get::<String, _>("detail")
                )
            })
            .collect();
        std::fs::write(out.join(format!("{name}.estimate.txt")), lines.join("\n")).unwrap();
    }
}

#[tokio::test]
async fn explain_query_plan() {
    let (_d, mut s) = fixture().await;
    let raw = s
        .explain(
            "SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id WHERE c.id = 1",
            false,
        )
        .await
        .unwrap();
    assert_eq!(raw.format, databasetui::plan::PlanFormat::SqliteRows);
    assert!(!raw.analyzed);
    assert!(raw.notes.is_empty());
    // One `id|parent|detail` line per node.
    let lines: Vec<&str> = raw.text.lines().collect();
    assert!(lines.len() >= 2, "{}", raw.text);
    for line in &lines {
        let parts: Vec<&str> = line.splitn(3, '|').collect();
        assert_eq!(parts.len(), 3, "{line}");
        assert!(
            parts[0].parse::<i64>().is_ok() && parts[1].parse::<i64>().is_ok(),
            "{line}"
        );
    }
    assert!(!raw.text.ends_with('\n'));
    let plan = databasetui::plan::parse(raw);
    assert!(!plan.roots.is_empty(), "{plan:?}");

    // SQLite cannot measure a plan: ANALYZE gives the estimate, with a note,
    // and runs nothing.
    let raw = s.explain("DELETE FROM orders", true).await.unwrap();
    assert!(!raw.analyzed);
    assert_eq!(raw.notes, [databasetui::plan::PlanNote::NoAnalyze]);
    let (msgs, _) = run(&mut s, "SELECT count(*) FROM orders").await.unwrap();
    assert_eq!(rows(&msgs), vec![vec![Value::Int(3)]]);
    assert_eq!(s.tx_state(), TxState::Idle);

    // An error points into the statement, not into the EXPLAIN prefix.
    let sql = "SELECT nope FROM orders";
    match s.explain(sql, false).await {
        Err(DbError::Query {
            position: Some(p), ..
        }) => assert!(sql[p..].starts_with("nope"), "{p}"),
        other => panic!("{other:?}"),
    }
    // Several statements are refused: the second one would run for real.
    assert!(matches!(
        s.explain("SELECT 1; DELETE FROM orders", false).await,
        Err(DbError::Unsupported(_))
    ));
    let (msgs, _) = run(&mut s, "SELECT count(*) FROM orders").await.unwrap();
    assert_eq!(rows(&msgs), vec![vec![Value::Int(3)]]);
}

/// A read-only session (the AI agent's, design §5.2) opens the file
/// read-only: no write gets through, not even after the SQL turns
/// `query_only` off, and it never holds a transaction.
#[tokio::test]
async fn read_only_session_refuses_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ro.db");
    let mut c = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    sqlx::query("CREATE TABLE t(x)")
        .execute(&mut c)
        .await
        .unwrap();
    c.close().await.unwrap();

    let mut s = open_as(path.clone(), true).await.unwrap();
    let refused = |res: Result<(Vec<SinkMsg>, ExecSummary), DbError>| {
        assert!(matches!(res, Err(DbError::Query { .. })), "{res:?}");
    };
    refused(run(&mut s, "INSERT INTO t VALUES (1)").await);
    refused(run(&mut s, "CREATE TABLE u(y)").await);
    // Accepted or not, the PRAGMA cannot reopen the file for writing.
    let _ = run(&mut s, "PRAGMA query_only = 0").await;
    refused(run(&mut s, "INSERT INTO t VALUES (1)").await);
    let (msgs, _) = run(&mut s, "SELECT count(*) FROM t").await.unwrap();
    assert_eq!(rows(&msgs), vec![vec![Value::Int(0)]]);
    // A database attached later opens read-only as well.
    let other = dir.path().join("other.db");
    let attach = format!("ATTACH '{}' AS o", other.display());
    let _ = run(&mut s, &attach).await;
    refused(run(&mut s, "CREATE TABLE o.z(y)").await);
    let _ = run(&mut s, "DETACH o").await;
    assert!(!other.exists() || std::fs::metadata(&other).unwrap().len() == 0);
    // Refused before running: `VACUUM INTO` writes a new file even from a
    // read-only connection, and several statements at once.
    let copy = dir.path().join("copy.db");
    let unsupported = |res: Result<(Vec<SinkMsg>, ExecSummary), DbError>| {
        assert!(matches!(res, Err(DbError::Unsupported(_))), "{res:?}");
    };
    unsupported(run(&mut s, &format!("VACUUM INTO '{}'", copy.display())).await);
    assert!(!copy.exists());
    unsupported(run(&mut s, "SELECT 1; SELECT 2").await);

    // No transaction: none can be asked for, and one the SQL opens is
    // undone before `execute` returns.
    assert!(matches!(
        s.set_tx_mode(TxMode::Manual).await,
        Err(DbError::Unsupported(_))
    ));
    s.set_tx_mode(TxMode::Auto).await.unwrap();
    run(&mut s, "BEGIN").await.unwrap();
    assert_eq!(s.tx_state(), TxState::Idle);
    s.commit().await.unwrap();
    s.rollback().await.unwrap();

    // The file is unchanged for a normal session.
    let mut w = open(path).await.unwrap();
    let (msgs, _) = run(&mut w, "SELECT count(*) FROM t").await.unwrap();
    assert_eq!(rows(&msgs), vec![vec![Value::Int(0)]]);
    let (msgs, _) = run(
        &mut w,
        "SELECT count(*) FROM sqlite_master WHERE name = 'u'",
    )
    .await
    .unwrap();
    assert_eq!(rows(&msgs), vec![vec![Value::Int(0)]]);
    // And writable by it: the read-only session holds no lock.
    run(&mut w, "INSERT INTO t VALUES (2)").await.unwrap();
}
