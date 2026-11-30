//! Integration tests for the SQLite driver.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use databasetui::config::connections::{ConnectionConfig, ConnectionParams, TxDefault};
use databasetui::db::types::*;
use databasetui::db::{driver_for, CancelHandle, DbError, Session};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use tempfile::TempDir;
use tokio::sync::mpsc;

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

async fn open(path: PathBuf) -> Result<Box<dyn Session>, DbError> {
    driver_for(DriverKind::Sqlite)
        .unwrap()
        .connect(&cfg(path))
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
            rows_affected: Some(3)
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
        handle.cancel();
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
    h.cancel();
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
    assert!(matches!(res, Err(DbError::Cancelled)), "{res:?}");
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
