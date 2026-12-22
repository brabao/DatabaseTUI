//! Running the CLI's work on a database: one statement per call, in its
//! own transaction, bounded by a row limit, a deadline and Ctrl+C; and the
//! structure lookups (design §9).

use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

use super::access::{no_statement, Plan};
use super::error::MONGO_WRITES_LATER;
use super::target::Target;
use super::{CliError, ErrorCode};
use crate::db::mongo::engine::{is_cut_line, Log};
use crate::db::types::{
    Column, DriverKind, ExecSummary, ForeignKey, Product, SchemaInfo, SinkMsg, TableDetail,
    TableInfo, TxMode, Value,
};
use crate::db::{open_session, ConnectContext, DbError, Release, Session};
use crate::lang::Language;
use crate::mongo::split_statements;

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
    /// What a MongoDB script printed, all its statements together, up to
    /// [`LOG_LIMIT`](crate::db::mongo::engine::LOG_LIMIT) bytes (empty for
    /// SQL).
    pub log: Vec<String>,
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

/// Whether [`run_query`] opens its session read-only for `plan` on a `kind`
/// connection: for a read-only plan, and always on MongoDB, which is never
/// written to here.
fn opens_read_only(kind: DriverKind, plan: Plan) -> bool {
    plan == Plan::ReadOnly || Language::for_kind(kind) == Language::MongoShell
}

/// Runs what [`super::access::decide_in`] accepted in a session of its
/// own (see [`execute_on`]).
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
    let read_only = opens_read_only(target.cfg.kind, plan);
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

/// Runs what [`super::access::decide_in`] accepted in `session`, which is
/// read-only for [`Plan::ReadOnly`] (it may have run statements before).
/// SQL is one statement; a write runs in its own transaction: committed
/// when it succeeds, rolled back otherwise. MongoDB is a script, always
/// read-only (a write plan never reaches the session): every statement
/// runs on `session` in a fresh context, and the result is the last one's.
pub async fn execute_on(
    session: &mut dyn Session,
    kind: DriverKind,
    sql: &str,
    plan: Plan,
    limit: Option<usize>,
    deadline: Instant,
    interrupt: impl Future<Output = ()>,
) -> Result<QueryOutcome, CliError> {
    if Language::for_kind(kind) == Language::MongoShell {
        return match plan {
            Plan::ReadOnly => run_script(session, sql, limit, deadline, interrupt).await,
            Plan::Write { .. } => Err(CliError::new(
                ErrorCode::ReadOnly,
                "MongoDB runs read-only here.",
            )
            .with_hint(MONGO_WRITES_LATER)),
        };
    }
    tokio::pin!(interrupt);
    let read_only = plan == Plan::ReadOnly;
    if let Plan::Write { .. } = plan {
        session
            .set_tx_mode(TxMode::Manual)
            .await
            .map_err(CliError::from_db)?;
    }
    // SQL prints nothing.
    let mut log = Log::default();
    let mut collect = Collector::new(limit, true, &mut log);
    let started = Instant::now();
    let result = run_one(
        session,
        kind,
        sql,
        read_only,
        &mut collect,
        deadline,
        interrupt.as_mut(),
        CliError::from_db,
    )
    .await;
    let elapsed = started.elapsed();
    let Collector {
        columns,
        rows,
        truncated,
        ..
    } = collect;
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
                    log: Vec::new(),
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
        log: Vec::new(),
    })
}

/// Runs MongoDB script `script` read-only on `session`, the result being
/// the last statement's: each statement [`split_statements`] finds, in order, in a
/// context fresh at the start and reset again at the end (whatever
/// happened). A statement before the last has its log kept and its result
/// dropped at the first column or row (the session then stops reading and
/// closes its cursor); the last one's result is the outcome, within
/// `limit`. The log of all the statements is kept up to
/// [`LOG_LIMIT`](crate::db::mongo::engine::LOG_LIMIT) bytes. The first
/// failing statement stops the script: its error says where in the script
/// it failed when the database said where in the statement, and carries
/// the log so far. The deadline and the interrupt hold for the whole
/// script.
async fn run_script(
    session: &mut dyn Session,
    script: &str,
    limit: Option<usize>,
    deadline: Instant,
    interrupt: impl Future<Output = ()>,
) -> Result<QueryOutcome, CliError> {
    let ranges = split_statements(script);
    let Some(last) = ranges.len().checked_sub(1) else {
        return Err(no_statement());
    };
    tokio::pin!(interrupt);
    session.reset_context();
    let mut log = Log::default();
    let started = Instant::now();
    let mut result = Err(no_statement());
    for (i, r) in ranges.iter().enumerate() {
        let mut collect = Collector::new(limit, i == last, &mut log);
        let summary = run_one(
            session,
            DriverKind::Mongodb,
            &script[r.clone()],
            true,
            &mut collect,
            deadline,
            interrupt.as_mut(),
            |e| script_error(e, script, r.start),
        )
        .await;
        result = summary.map(|summary| (collect.columns, collect.rows, collect.truncated, summary));
        if result.is_err() {
            break;
        }
    }
    session.reset_context();
    let log = log.into_lines();
    match result {
        Ok((columns, rows, truncated, summary)) => Ok(QueryOutcome {
            columns,
            rows,
            truncated,
            summary,
            elapsed: started.elapsed(),
            implicit_commit: false,
            log,
        }),
        Err(e) => Err(e.with_log(log)),
    }
}

/// The error of a script's statement that starts at byte `start` of
/// `script`: with the line and column (1-based, the column in characters)
/// in the script of the position the database gave, a byte offset in the
/// statement.
fn script_error(e: DbError, script: &str, start: usize) -> CliError {
    let before = match &e {
        DbError::Query {
            position: Some(p), ..
        } => script.get(..start + p),
        _ => None,
    };
    let mut error = CliError::from_db(e);
    if let Some(before) = before {
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        error.message = format!("{} (line {line}, column {column})", error.message);
    }
    error
}

/// Runs one statement on `session`, its messages going to `collect`,
/// until it ends, `deadline` passes or `interrupt` fires (then it is
/// cancelled). A database error becomes a CLI error through `db_error`.
#[allow(clippy::too_many_arguments)]
async fn run_one<I: Future<Output = ()>>(
    session: &mut dyn Session,
    kind: DriverKind,
    sql: &str,
    read_only: bool,
    collect: &mut Collector<'_>,
    deadline: Instant,
    mut interrupt: std::pin::Pin<&mut I>,
    db_error: impl Fn(DbError) -> CliError,
) -> Result<ExecSummary, CliError> {
    let cancel = session.cancel_handle();
    let cancel_on_limit =
        read_only && collect.result && session.release_policy(sql) == Release::CancelThenDrain;
    // A result nobody wants is dropped at its first message: a small buffer
    // keeps what the session reads before it sees that.
    let (tx, rx) = tokio::sync::mpsc::channel(if collect.result { 8 } else { 1 });
    let mut rx = Some(rx);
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
                    if collect.take(msg) {
                        // A write is never cancelled (that would undo it),
                        // nor a statement before the last of a script: the
                        // session reads and drops the rest, or stops reading
                        // once it sees the receiver gone.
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
                        if collect.take(msg) {
                            break;
                        }
                    }
                }
                break match res {
                    Ok(summary) => Ok(summary),
                    Err(DbError::Cancelled) if collect.truncated => Ok(ExecSummary {
                        kind: crate::lang::classify(sql, Language::for_kind(kind)),
                        rows_affected: None,
                        extra_results: 0,
                    }),
                    Err(DbError::CancelledAfterWrites { kind, affected, .. })
                        if collect.truncated =>
                    {
                        Ok(ExecSummary {
                            kind,
                            rows_affected: affected,
                            extra_results: 0,
                        })
                    }
                    Err(e) => Err(db_error(e)),
                };
            },
        }
    }
}

/// What a run keeps of the messages one statement sends.
struct Collector<'a> {
    /// The most rows kept.
    limit: Option<usize>,
    /// The statement's result is wanted (SQL, or the last statement of a
    /// script); otherwise nothing past its log is.
    result: bool,
    /// Result columns.
    columns: Vec<Column>,
    /// Rows, at most the limit.
    rows: Vec<Vec<Value>>,
    /// More rows existed than the limit.
    truncated: bool,
    /// The log of the whole script.
    log: &'a mut Log,
    /// The bytes of log this statement sent so far.
    printed: usize,
}

impl<'a> Collector<'a> {
    fn new(limit: Option<usize>, result: bool, log: &'a mut Log) -> Self {
        Collector {
            limit,
            result,
            columns: Vec::new(),
            rows: Vec::new(),
            truncated: false,
            log,
            printed: 0,
        }
    }

    /// Adds a streamed message. Returns `true` when the rest is not wanted:
    /// this message went past the limit, or it is the first one of a result
    /// nobody wants.
    fn take(&mut self, msg: SinkMsg) -> bool {
        match msg {
            SinkMsg::Log(line) => {
                // A statement the engine cut by itself cuts the script's
                // log there too, with one cut line.
                if is_cut_line(&line, self.printed) {
                    self.log.cut();
                } else {
                    self.printed += line.len();
                    self.log.push(line);
                }
            }
            // Nobody is there to answer: dropping the question is a no.
            SinkMsg::Confirm(question) => drop(question),
            _ if !self.result => return true,
            SinkMsg::Columns(c) => self.columns = c,
            SinkMsg::MoreColumns(more) => {
                // Rows kept so far have no value for the new columns.
                let total = self.columns.len() + more.len();
                for row in self.rows.iter_mut() {
                    row.resize(total, Value::Missing);
                }
                self.columns.extend(more);
            }
            SinkMsg::Rows(batch) => {
                for row in batch {
                    if self.limit.is_some_and(|l| self.rows.len() >= l) {
                        self.truncated = true;
                        return true;
                    }
                    self.rows.push(row);
                }
            }
        }
        false
    }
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

/// The schema (if given) and the table of `arg` in language `lang`: SQL
/// splits `schema.table` ([`split_table`]); a MongoDB collection name is
/// taken whole, dots included, and its database comes from elsewhere
/// (names with dots, such as `logs.2026`, are common, and guessing where
/// to cut would be wrong without a word).
pub fn split_name(lang: Language, arg: &str) -> (Option<&str>, &str) {
    match lang {
        Language::Sql(_) => split_table(arg),
        Language::MongoShell => (None, arg),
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
    // An empty collection has no fields; a missing one is already an error.
    if detail.columns.is_empty() && s.server_version().product != Product::Mongodb {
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
    use crate::config::connections::{
        ConnectionConfig, ConnectionParams, MongoParams, TlsMode, TxDefault,
    };
    use crate::db::mongo::engine::LOG_LIMIT;
    use crate::db::testing::{fake_mongo_config, register_fake_docs, FakeDocs};
    use crate::db::types::DriverKind;
    use crate::headless::error::MONGO_WRITES_LATER;
    use crate::i18n::{tr, with_locale, Locale, Msg};
    use crate::secrets::{MemorySecretStore, Secrets};
    use crate::sql::Dialect;
    use crate::ssh::{SshEnv, Tunnels};
    use bson::{doc, Document};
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

    /// Nobody answers here, and the statement goes on to say so itself, even
    /// when its result is not wanted.
    #[test]
    fn a_question_is_a_no() {
        use crate::db::mongo::barrier::OpClass;
        use crate::db::types::OpQuestion;
        for result in [true, false] {
            let mut log = Log::default();
            let mut c = Collector::new(None, result, &mut log);
            let (question, mut answer) =
                OpQuestion::new("db.c.drop".into(), OpClass::Destructive, "x".into());
            assert!(!c.take(SinkMsg::Confirm(question)));
            let closed = tokio::sync::oneshot::error::TryRecvError::Closed;
            assert_eq!(answer.try_recv(), Err(closed));
        }
    }

    #[test]
    fn headless_collect_pads_rows() {
        let col = |name: &str| Column {
            name: name.into(),
            type_name: String::new(),
        };
        let mut log = Log::default();
        let mut c = Collector::new(None, true, &mut log);
        for msg in [
            SinkMsg::Columns(vec![col("a")]),
            SinkMsg::Rows(vec![vec![Value::Int(1)]]),
            SinkMsg::MoreColumns(vec![col("b")]),
            SinkMsg::Rows(vec![vec![Value::Int(2), Value::Text("x".into())]]),
        ] {
            assert!(!c.take(msg));
        }
        let Collector {
            columns,
            rows,
            truncated,
            ..
        } = c;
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

    #[test]
    fn splits_tables() {
        assert_eq!(split_table("public.orders"), (Some("public"), "orders"));
        assert_eq!(split_table("orders"), (None, "orders"));
    }

    /// A MongoDB connection to the fake document server at `host`, on database `loja`.
    fn mongo_target(host: &str) -> Target {
        let mut cfg = fake_mongo_config(host);
        let ConnectionParams::Network {
            database,
            tls,
            mongo,
            ..
        } = &mut cfg.params
        else {
            unreachable!("a MongoDB connection is a network one")
        };
        *database = Some("loja".into());
        *tls = TlsMode::Disable;
        *mongo = Some(MongoParams::default());
        Target { cfg, ad_hoc: false }
    }

    /// Runs `script` read-only on a session of its own.
    async fn mongo_run(
        host: &str,
        script: &str,
        limit: Option<usize>,
    ) -> Result<QueryOutcome, CliError> {
        run_query(
            &mongo_target(host),
            None,
            &ctx(),
            script,
            Plan::ReadOnly,
            limit,
            Instant::now() + Duration::from_secs(10),
            never(),
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_script_returns_the_last_result_and_the_whole_log() {
        register_fake_docs(FakeDocs::new("fake://run-script").collection(
            "loja",
            "c",
            vec![doc! {"_id": 1, "n": 2}],
        ));
        let o = mongo_run(
            "fake://run-script",
            "print('a'); var k = 1\nprint('b', k)\ndb.c.find()",
            None,
        )
        .await
        .unwrap();
        assert_eq!(o.log, ["a", "b 1"]);
        assert_eq!(
            o.columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["_id", "n"]
        );
        assert_eq!(o.rows, [vec![Value::Int(1), Value::Int(2)]]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_earlier_cursor_is_dropped() {
        let docs: Vec<Document> = (0..5000).map(|i| doc! {"_id": i}).collect();
        let srv = register_fake_docs(
            FakeDocs::new("fake://run-drop")
                .collection("loja", "a", docs)
                .collection("loja", "b", vec![doc! {"_id": "b"}]),
        );
        let o = mongo_run(
            "fake://run-drop",
            "db.a.find(); print('x'); db.b.find()",
            None,
        )
        .await
        .unwrap();
        assert_eq!(o.log, ["x"]);
        assert_eq!(o.rows, [vec![Value::Text("b".into())]]);
        // The cursor on `a` was dropped after a few batches: reading it all is 50 batches of
        // 100. (`close loja.a` alone proves nothing: the fake records it on every drop.) A
        // few: the engine may peek one document, and one batch may be in flight at the drop.
        assert!(srv.batches("loja.a") < 10, "{}", srv.batches("loja.a"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_each_call_starts_a_fresh_context() {
        register_fake_docs(FakeDocs::new("fake://run-fresh"));
        // On one session (as the MCP's cache): `execute_on` twice.
        let mut s = connect(
            &mongo_target("fake://run-fresh"),
            None,
            &ctx(),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
        execute_on(
            s.as_mut(),
            DriverKind::Mongodb,
            "var x = 1; use outro",
            Plan::ReadOnly,
            None,
            later(),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(
            s.current_database(),
            Some("loja"),
            "the end of a script resets too"
        );
        let e = execute_on(
            s.as_mut(),
            DriverKind::Mongodb,
            "x",
            Plan::ReadOnly,
            None,
            later(),
            never(),
        )
        .await
        .unwrap_err();
        assert!(e.message.contains("x is not defined"), "{e:?}");
        // The reset at the start alone: `y` is defined straight on the session, where
        // the next statement still sees it, and then `execute_on` does not.
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        s.execute("var y = 1", tx).await.unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        s.execute("y", tx).await.unwrap();
        let e = execute_on(
            s.as_mut(),
            DriverKind::Mongodb,
            "y",
            Plan::ReadOnly,
            None,
            later(),
            never(),
        )
        .await
        .unwrap_err();
        assert!(e.message.contains("y is not defined"), "{e:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_writes_are_refused_by_every_route() {
        let srv =
            register_fake_docs(FakeDocs::new("fake://run-writes").collection("loja", "c", vec![]));
        let e = mongo_run(
            "fake://run-writes",
            "print('before'); db.c.insertOne({a: 1})",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert_eq!(e.hint.as_deref(), Some(MONGO_WRITES_LATER));
        assert_eq!(e.log, ["before"]);
        // The barrier's refusal cannot be caught (spec decision 31): `catch` never runs.
        let e = mongo_run(
            "fake://run-writes",
            "try { db.c.insertOne({}) } catch (err) { print('caught') }",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert_eq!(e.hint.as_deref(), Some(MONGO_WRITES_LATER));
        assert!(e.log.is_empty(), "{:?}", e.log);
        // A write plan never reaches the session.
        let mut s = connect(
            &mongo_target("fake://run-writes"),
            None,
            &ctx(),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
        let e = execute_on(
            s.as_mut(),
            DriverKind::Mongodb,
            "db.c.find()",
            WRITE,
            None,
            later(),
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert_eq!(e.hint.as_deref(), Some(MONGO_WRITES_LATER));
        // Nothing on the collection reached the server.
        assert!(
            srv.ops().iter().all(|op| !op.contains("loja.c")),
            "{:?}",
            srv.ops()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_script_errors_say_line_and_column_and_keep_the_log() {
        register_fake_docs(FakeDocs::new("fake://run-error"));
        let e = mongo_run("fake://run-error", "print('ok')\n  nope()", None)
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Database);
        assert!(e.message.ends_with("(line 2, column 3)"), "{}", e.message);
        assert_eq!(e.log, ["ok"]);
    }

    #[test]
    fn a_mongo_session_always_opens_read_only() {
        let write = Plan::Write {
            implicit_commit: false,
        };
        assert!(opens_read_only(DriverKind::Mongodb, write));
        assert!(opens_read_only(DriverKind::Mongodb, Plan::ReadOnly));
        assert!(opens_read_only(DriverKind::Postgres, Plan::ReadOnly));
        assert!(!opens_read_only(DriverKind::Postgres, write));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_script_log_is_capped() {
        register_fake_docs(FakeDocs::new("fake://run-log"));
        // Each statement stays under the engine's own cap; together they do not.
        let script = "print('x'.repeat(600000))\nprint('y'.repeat(600000))\nprint('z')\n1";
        let o = mongo_run("fake://run-log", script, None).await.unwrap();
        let bytes: usize = o.log.iter().map(String::len).sum();
        assert!(bytes <= LOG_LIMIT + 64, "{bytes}");
        // Translated text: the locale is process-wide in lib tests and may turn pt-BR
        // midway (another test sets it).
        let cut = [Locale::En, Locale::PtBr].map(|l| with_locale(l, || tr(Msg::MongoOutputCut)));
        assert!(
            cut.contains(&o.log.last().unwrap().as_str()),
            "{:?}",
            o.log.last()
        );
        assert_eq!(
            o.log.iter().filter(|l| cut.contains(&l.as_str())).count(),
            1
        );
        assert!(!o.log.iter().any(|l| l == "z"), "nothing after the cut");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_statement_cut_by_the_engine_cuts_the_script_once() {
        register_fake_docs(FakeDocs::new("fake://run-log-one"));
        // The first statement alone goes past the engine's cap, which keeps 1 + 4 × 262143
        // bytes (the next emoji would split): the engine's cut line, three bytes from the
        // limit, must not leave its `…` in the script's log before a second cut line.
        let script = "print('a' + '😀'.repeat(300000))\nprint('z')\n1";
        let o = mongo_run("fake://run-log-one", script, None).await.unwrap();
        let cut = [Locale::En, Locale::PtBr].map(|l| with_locale(l, || tr(Msg::MongoOutputCut)));
        assert_eq!(
            o.log.len(),
            2,
            "the kept part and one cut line: {:?}",
            &o.log[1..]
        );
        assert_eq!(o.log[0].len(), LOG_LIMIT - 3);
        assert!(cut.contains(&o.log[1].as_str()), "{:?}", o.log[1]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_describe_takes_the_collection_name_whole() {
        register_fake_docs(
            FakeDocs::new("fake://run-describe")
                .collection("outro", "a.b", vec![doc! {"_id": 1, "x": "y"}])
                .collection("loja", "vazia", vec![]),
        );
        let mut s = connect(
            &mongo_target("fake://run-describe"),
            Some("outro"),
            &ctx(),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
        let (schema, name) = split_name(Language::MongoShell, "a.b");
        assert_eq!((schema, name), (None, "a.b"));
        let db = default_schema(s.as_mut()).await.unwrap();
        assert_eq!(db, "outro");
        let d = describe(s.as_mut(), &db, name).await.unwrap();
        assert_eq!(
            d.detail
                .columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["_id", "x"]
        );
        // An empty collection is not "No table".
        assert!(describe(s.as_mut(), "loja", "vazia")
            .await
            .unwrap()
            .detail
            .columns
            .is_empty());
        assert_eq!(
            split_name(Language::Sql(Dialect::Postgres), "public.t"),
            (Some("public"), "t")
        );
    }
}
