//! Running the CLI's work on a database: one statement per call, in its
//! own transaction, bounded by a row limit, a deadline and Ctrl+C; and the
//! structure lookups (design §9).

use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

use super::access::Plan;
use super::target::{ensure_supported, Target};
use super::{CliError, ErrorCode};
use crate::db::types::{
    Column, DriverKind, ExecSummary, ForeignKey, SchemaInfo, SinkMsg, TableDetail, TableInfo,
    TxMode, Value,
};
use crate::db::{open_session, ConnectContext, DbError, Release, Session};

/// How long a cancelled statement may take to stop before the CLI gives up
/// waiting for it.
const STOP_GRACE: Duration = Duration::from_secs(5);

/// Why a run stopped early.
enum Stop {
    Timeout,
    Interrupted,
}

impl Stop {
    fn error(self) -> CliError {
        match self {
            Stop::Timeout => CliError::new(ErrorCode::Timeout, "Timed out.")
                .with_hint("Raise --timeout (seconds) or make the statement cheaper."),
            Stop::Interrupted => CliError::new(ErrorCode::Interrupted, "Interrupted."),
        }
    }
}

/// What a `query` returned.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryOutcome {
    /// Result columns (empty for a statement without a result set).
    pub columns: Vec<Column>,
    /// Rows, at most the limit.
    pub rows: Vec<Vec<Value>>,
    /// More rows existed than the limit.
    pub truncated: bool,
    /// The statement's summary.
    pub summary: ExecSummary,
    /// Time spent running the statement (connecting excluded).
    pub elapsed: Duration,
    /// The statement committed by itself (MySQL/MariaDB DDL).
    pub implicit_commit: bool,
}

/// What `describe` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Describe {
    /// Columns, indexes and outgoing foreign keys.
    pub detail: TableDetail,
    /// Foreign keys of other tables that reference this one.
    pub fks_to: Vec<ForeignKey>,
}

/// Opens a session on `target`.
pub async fn connect(
    target: &Target,
    database: Option<&str>,
    ctx: &ConnectContext,
    timeout: Duration,
    read_only: bool,
) -> Result<Box<dyn Session>, CliError> {
    // An ad-hoc `--url` target never went through `find_saved`.
    ensure_supported(&target.cfg)?;
    if timeout.is_zero() {
        return Err(Stop::Timeout.error());
    }
    open_session(&target.cfg, database, ctx, timeout, read_only)
        .await
        .map_err(|e| match e {
            DbError::Timeout => Stop::Timeout.error(),
            e => CliError::from_db(e),
        })
}

/// Runs one statement accepted by [`super::access::decide`] in a session
/// of its own.
#[allow(clippy::too_many_arguments)]
pub async fn run_query(
    target: &Target,
    database: Option<&str>,
    ctx: &ConnectContext,
    sql: &str,
    plan: Plan,
    limit: Option<usize>,
    deadline: Instant,
    interrupt: impl Future<Output = ()>,
) -> Result<QueryOutcome, CliError> {
    tokio::pin!(interrupt);
    let read_only = plan == Plan::ReadOnly;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let mut session = tokio::select! {
        biased;
        _ = &mut interrupt => return Err(Stop::Interrupted.error()),
        s = connect(target, database, ctx, remaining, read_only) => s?,
    };
    execute_on(
        session.as_mut(),
        target.cfg.kind,
        sql,
        plan,
        limit,
        deadline,
        interrupt,
    )
    .await
}

/// Runs one statement accepted by [`super::access::decide`] in `session`,
/// which is read-only for [`Plan::ReadOnly`] (it may have run statements
/// before). A write runs in its own transaction: committed when it
/// succeeds, rolled back otherwise.
pub async fn execute_on(
    session: &mut dyn Session,
    kind: DriverKind,
    sql: &str,
    plan: Plan,
    limit: Option<usize>,
    deadline: Instant,
    interrupt: impl Future<Output = ()>,
) -> Result<QueryOutcome, CliError> {
    tokio::pin!(interrupt);
    let read_only = plan == Plan::ReadOnly;
    if let Plan::Write { .. } = plan {
        session
            .set_tx_mode(TxMode::Manual)
            .await
            .map_err(CliError::from_db)?;
    }
    let cancel = session.cancel_handle();
    let cancel_on_limit = read_only && session.release_policy(sql) == Release::CancelThenDrain;
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let mut rx = Some(rx);
    let mut columns = Vec::new();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut truncated = false;
    let started = Instant::now();
    let result: Result<ExecSummary, CliError> = {
        let exec = session.execute(sql, tx);
        tokio::pin!(exec);
        loop {
            tokio::select! {
                biased;
                _ = &mut interrupt => break Err(stop(&cancel, exec.as_mut(), Stop::Interrupted).await),
                _ = tokio::time::sleep_until(deadline) => break Err(stop(&cancel, exec.as_mut(), Stop::Timeout).await),
                msg = async {
                    match rx.as_mut() {
                        Some(r) => r.recv().await,
                        None => std::future::pending().await,
                    }
                } => match msg {
                    Some(msg) => {
                        if take(msg, limit, &mut columns, &mut rows, &mut truncated) {
                            // A write is never cancelled (that would undo
                            // it): the session reads and drops the rest.
                            rx = None;
                            if cancel_on_limit {
                                tokio::spawn(cancel.start());
                            }
                        }
                    }
                    None => rx = None,
                },
                res = &mut exec => {
                    // What the session sent before it ended.
                    if let Some(r) = rx.as_mut() {
                        while let Ok(msg) = r.try_recv() {
                            if take(msg, limit, &mut columns, &mut rows, &mut truncated) {
                                break;
                            }
                        }
                    }
                    break match res {
                    Ok(summary) => Ok(summary),
                    Err(DbError::Cancelled) if truncated => Ok(ExecSummary {
                        kind: crate::lang::classify(sql, crate::lang::Language::for_kind(kind)),
                        rows_affected: None,
                        extra_results: 0,
                    }),
                    Err(e) => Err(CliError::from_db(e)),
                }},
            }
        }
    };
    let elapsed = started.elapsed();
    if let Plan::Write { implicit_commit } = plan {
        return match result {
            Ok(summary) => {
                session.commit().await.map_err(CliError::from_db)?;
                Ok(QueryOutcome {
                    columns,
                    rows,
                    truncated,
                    summary,
                    elapsed,
                    implicit_commit,
                })
            }
            Err(e) => {
                let _ = session.rollback().await;
                Err(e)
            }
        };
    }
    result.map(|summary| QueryOutcome {
        columns,
        rows,
        truncated,
        summary,
        elapsed,
        implicit_commit: false,
    })
}

/// Adds a streamed message to the result. Returns `true` when this message
/// went past the limit (the rest is not wanted).
fn take(
    msg: SinkMsg,
    limit: Option<usize>,
    columns: &mut Vec<Column>,
    rows: &mut Vec<Vec<Value>>,
    truncated: &mut bool,
) -> bool {
    match msg {
        SinkMsg::Columns(c) => *columns = c,
        // Printed text is ignored in this stage.
        SinkMsg::Log(_) => {}
        SinkMsg::MoreColumns(more) => {
            // Rows kept so far have no value for the new columns.
            let total = columns.len() + more.len();
            for row in rows.iter_mut() {
                row.resize(total, Value::Missing);
            }
            columns.extend(more);
        }
        SinkMsg::Rows(batch) => {
            for row in batch {
                if limit.is_some_and(|l| rows.len() >= l) {
                    *truncated = true;
                    return true;
                }
                rows.push(row);
            }
        }
    }
    false
}

/// Cancels the running statement and waits (a bounded time) for it to
/// stop, so that a write can then be rolled back.
async fn stop<F>(
    cancel: &crate::db::CancelHandle,
    exec: std::pin::Pin<&mut F>,
    why: Stop,
) -> CliError
where
    F: Future,
{
    let _ = cancel.cancel().await;
    let _ = tokio::time::timeout(STOP_GRACE, exec).await;
    why.error()
}

/// The schema used when none is given.
pub async fn default_schema(s: &mut dyn Session) -> Result<String, CliError> {
    let path = s.search_path().await.map_err(CliError::from_db)?;
    if let Some(first) = path.into_iter().next() {
        return Ok(first);
    }
    Ok(s.current_database().unwrap_or("main").to_owned())
}

/// Splits `schema.table` (`None` schema for a bare `table`).
pub fn split_table(arg: &str) -> (Option<&str>, &str) {
    match arg.split_once('.') {
        Some((schema, table)) => (Some(schema), table),
        None => (None, arg),
    }
}

/// The schemas of the connection.
pub async fn list_schemas(s: &mut dyn Session) -> Result<Vec<SchemaInfo>, CliError> {
    s.list_schemas().await.map_err(CliError::from_db)
}

/// The tables and views of `schema`.
pub async fn list_tables(s: &mut dyn Session, schema: &str) -> Result<Vec<TableInfo>, CliError> {
    s.list_tables(schema).await.map_err(CliError::from_db)
}

/// One table's detail and the foreign keys that reference it.
pub async fn describe(
    s: &mut dyn Session,
    schema: &str,
    table: &str,
) -> Result<Describe, CliError> {
    let detail = s
        .describe_table(schema, table)
        .await
        .map_err(CliError::from_db)?;
    if detail.columns.is_empty() {
        return Err(
            CliError::new(ErrorCode::Database, format!("No table '{schema}.{table}'."))
                .with_hint("List them with 'databasetui tables'."),
        );
    }
    let fks_to = s
        .foreign_keys(schema)
        .await
        .map_err(CliError::from_db)?
        .into_iter()
        .filter(|fk| fk.to_schema == schema && fk.to_table == table)
        .collect();
    Ok(Describe { detail, fks_to })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{ConnectionConfig, ConnectionParams, TxDefault};
    use crate::db::types::DriverKind;
    use crate::secrets::{MemorySecretStore, Secrets};
    use crate::ssh::{SshEnv, Tunnels};
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{ConnectOptions, Connection};
    use std::path::Path;
    use std::sync::Arc;

    const WRITE: Plan = Plan::Write {
        implicit_commit: false,
    };

    fn ctx() -> ConnectContext {
        let env = SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
        ConnectContext::headless(
            Secrets::new(Arc::new(MemorySecretStore::new())),
            Tunnels::new(env),
        )
    }

    fn target(path: &Path) -> Target {
        Target {
            cfg: ConnectionConfig {
                id: "t".into(),
                name: "t".into(),
                group: None,
                kind: DriverKind::Sqlite,
                production: false,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                params: ConnectionParams::Sqlite {
                    path: path.to_path_buf(),
                },
            },
            ad_hoc: false,
        }
    }

    async fn setup(dir: &Path) -> std::path::PathBuf {
        let p = dir.join("t.db");
        let mut c = SqliteConnectOptions::new()
            .filename(&p)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        for sql in [
            "create table t (a integer primary key, b text unique)",
            "insert into t (a, b) values (1,'x'),(2,'y'),(3,'z'),(4,'w'),(5,'v')",
            "create table child (id integer primary key, t_a integer references t(a))",
        ] {
            sqlx::query(sql).execute(&mut c).await.unwrap();
        }
        c.close().await.unwrap();
        p
    }

    async fn count(p: &Path, sql: &'static str) -> i64 {
        let mut c = SqliteConnectOptions::new()
            .filename(p)
            .connect()
            .await
            .unwrap();
        let n: i64 = sqlx::query_scalar(sql).fetch_one(&mut c).await.unwrap();
        c.close().await.unwrap();
        n
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    fn never() -> std::future::Pending<()> {
        std::future::pending()
    }

    #[tokio::test]
    async fn execute_on_reuses_a_session() {
        let d = tempfile::tempdir().unwrap();
        let t = target(&setup(d.path()).await);
        let mut s = connect(&t, None, &ctx(), Duration::from_secs(30), true)
            .await
            .unwrap();
        for _ in 0..2 {
            let o = execute_on(
                s.as_mut(),
                t.cfg.kind,
                "select count(*) from t",
                Plan::ReadOnly,
                None,
                later(),
                never(),
            )
            .await
            .unwrap();
            assert_eq!(o.rows, vec![vec![Value::Int(5)]]);
        }
    }

    #[tokio::test]
    async fn read_only_returns_rows_and_truncates() {
        let d = tempfile::tempdir().unwrap();
        let t = target(&setup(d.path()).await);
        let sql = "select a from t order by a";
        let o = run_query(
            &t,
            None,
            &ctx(),
            sql,
            Plan::ReadOnly,
            Some(3),
            later(),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(o.rows.len(), 3);
        assert!(o.truncated);
        assert_eq!(o.columns[0].name, "a");
        let o = run_query(
            &t,
            None,
            &ctx(),
            sql,
            Plan::ReadOnly,
            None,
            later(),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(o.rows.len(), 5);
        assert!(!o.truncated);
        let o = run_query(
            &t,
            None,
            &ctx(),
            sql,
            Plan::ReadOnly,
            Some(5),
            later(),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(o.rows.len(), 5);
        assert!(!o.truncated);
    }

    #[tokio::test]
    async fn read_only_session_refuses_write_even_if_plan_lies() {
        let d = tempfile::tempdir().unwrap();
        let p = setup(d.path()).await;
        let r = run_query(
            &target(&p),
            None,
            &ctx(),
            "insert into t (a, b) values (9, 'q')",
            Plan::ReadOnly,
            Some(10),
            later(),
            never(),
        )
        .await;
        assert!(r.is_err(), "{r:?}");
        assert_eq!(count(&p, "select count(*) from t").await, 5);
    }

    #[tokio::test]
    async fn write_commits() {
        let d = tempfile::tempdir().unwrap();
        let p = setup(d.path()).await;
        let o = run_query(
            &target(&p),
            None,
            &ctx(),
            "insert into t (a, b) values (9, 'q')",
            WRITE,
            Some(10),
            later(),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(o.summary.rows_affected, Some(1));
        assert_eq!(count(&p, "select count(*) from t where a = 9").await, 1);
    }

    #[tokio::test]
    async fn write_error_rolls_back() {
        let d = tempfile::tempdir().unwrap();
        let p = setup(d.path()).await;
        let r = run_query(
            &target(&p),
            None,
            &ctx(),
            "insert into t (a, b) values (10, 'new'), (11, 'x')",
            WRITE,
            Some(10),
            later(),
            never(),
        )
        .await;
        assert_eq!(r.unwrap_err().code, ErrorCode::Database);
        assert_eq!(count(&p, "select count(*) from t").await, 5);
    }

    #[tokio::test]
    async fn write_over_limit_still_commits() {
        let d = tempfile::tempdir().unwrap();
        let p = setup(d.path()).await;
        let sql = "insert into t (a, b) \
                   with recursive n(i) as (select 100 union all select i + 1 from n where i < 109) \
                   select i, 'r' || i from n returning a";
        let o = run_query(
            &target(&p),
            None,
            &ctx(),
            sql,
            WRITE,
            Some(3),
            later(),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(o.rows.len(), 3);
        assert!(o.truncated);
        assert_eq!(count(&p, "select count(*) from t where a >= 100").await, 10);
    }

    #[tokio::test]
    async fn deadline_passed_times_out() {
        let d = tempfile::tempdir().unwrap();
        let t = target(&setup(d.path()).await);
        let r = run_query(
            &t,
            None,
            &ctx(),
            "select 1",
            Plan::ReadOnly,
            None,
            Instant::now(),
            never(),
        )
        .await;
        assert_eq!(r.unwrap_err().code, ErrorCode::Timeout);
    }

    #[tokio::test]
    async fn interrupt_cancels() {
        let d = tempfile::tempdir().unwrap();
        let p = setup(d.path()).await;
        let r = run_query(
            &target(&p),
            None,
            &ctx(),
            "insert into t (a, b) values (9, 'q')",
            WRITE,
            None,
            later(),
            std::future::ready(()),
        )
        .await;
        assert_eq!(r.unwrap_err().code, ErrorCode::Interrupted);
        assert_eq!(count(&p, "select count(*) from t").await, 5);
    }

    #[tokio::test]
    async fn structure() {
        let d = tempfile::tempdir().unwrap();
        let t = target(&setup(d.path()).await);
        let mut s = connect(&t, None, &ctx(), Duration::from_secs(5), true)
            .await
            .unwrap();
        let s = s.as_mut();
        assert_eq!(default_schema(s).await.unwrap(), "main");
        assert!(list_schemas(s)
            .await
            .unwrap()
            .iter()
            .any(|x| x.name == "main"));
        let tables = list_tables(s, "main").await.unwrap();
        assert!(tables.iter().any(|x| x.name == "t"), "{tables:?}");
        let d = describe(s, "main", "t").await.unwrap();
        assert!(d.detail.columns.iter().any(|c| c.name == "b"));
        assert_eq!(d.fks_to.len(), 1);
        assert_eq!(d.fks_to[0].from_table, "child");
        assert_eq!(
            describe(s, "main", "nope").await.unwrap_err().code,
            ErrorCode::Database
        );
    }

    #[test]
    fn headless_collect_pads_rows() {
        let col = |name: &str| Column {
            name: name.into(),
            type_name: String::new(),
        };
        let (mut columns, mut rows, mut truncated) = (Vec::new(), Vec::new(), false);
        for msg in [
            SinkMsg::Columns(vec![col("a")]),
            SinkMsg::Rows(vec![vec![Value::Int(1)]]),
            SinkMsg::MoreColumns(vec![col("b")]),
            SinkMsg::Rows(vec![vec![Value::Int(2), Value::Text("x".into())]]),
        ] {
            assert!(!take(msg, None, &mut columns, &mut rows, &mut truncated));
        }
        assert_eq!(columns, [col("a"), col("b")]);
        assert_eq!(
            rows,
            [
                vec![Value::Int(1), Value::Missing],
                vec![Value::Int(2), Value::Text("x".into())]
            ]
        );
        assert!(!truncated);
        // The rendered table stays aligned.
        let table = crate::export::to_string(
            crate::export::Format::Csv,
            &crate::export::ExportOptions {
                headers: true,
                table: "t".into(),
                dialect: crate::sql::Dialect::Generic,
                documents: false,
            },
            &columns,
            &rows,
        );
        assert_eq!(table, "a,b\n1,\n2,x\n");
    }

    #[tokio::test]
    async fn connect_refuses_mongodb_before_anything_else() {
        let mut t = target(Path::new("/unused"));
        t.cfg.kind = DriverKind::Mongodb;
        // Even a zero timeout (which would be `Stop::Timeout`) loses to it.
        let e = connect(&t, None, &ctx(), Duration::ZERO, true)
            .await
            .err()
            .unwrap();
        assert_eq!(e, super::super::target::mongodb_unsupported());
    }

    #[test]
    fn splits_tables() {
        assert_eq!(split_table("public.orders"), (Some("public"), "orders"));
        assert_eq!(split_table("orders"), (None, "orders"));
    }
}
