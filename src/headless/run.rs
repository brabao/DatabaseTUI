//! Running the CLI's work on a database: one statement per call (on
//! MongoDB, one script), in its own transaction, bounded by a row limit, a
//! deadline and Ctrl+C; and the structure lookups (design §9).

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::time::Instant;

use super::access::Plan;
use super::script::run_script;
pub(crate) use super::script::take_what_stayed;
use super::script::{is_kept_line, is_partial_line};
use super::target::Target;
use super::{CliError, ErrorCode};
use crate::db::mongo::engine::{is_cut_line, Log};
use crate::db::types::{
    Column, DriverKind, ExecSummary, ForeignKey, Product, SchemaInfo, SinkMsg, TableDetail,
    TableInfo, TxMode, Value,
};
use crate::db::{open_session, ConnectContext, DbError, Release, Session};
use crate::lang::Language;

/// How long a cancelled statement, or the rollback of a script, may take
/// before the CLI or the MCP server gives up waiting for it.
pub(crate) const STOP_GRACE: Duration = Duration::from_secs(5);

/// Why a run stopped early.
pub(super) enum Stop {
    Timeout,
    Interrupted,
}

impl Stop {
    pub(super) fn error(self) -> CliError {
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
    /// Whether what a MongoDB script wrote was all or nothing: `false` when some of it ran
    /// outside a transaction. `None` when it wrote nothing, and for SQL.
    pub atomic: Option<bool>,
    /// The cancel of the rest of a result cut at the limit did not complete: it could stop
    /// whatever the session runs next, so the session is to be closed.
    pub cancel_pending: bool,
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

/// Runs what [`super::access::decide_in`] accepted in `session`, which is
/// read-only for [`Plan::ReadOnly`] (it may have run statements before).
/// SQL is one statement; a write runs in its own transaction: committed
/// when it succeeds, rolled back otherwise. MongoDB is a script,
/// each statement run on `session` in a fresh context, and the result is
/// the last one's; a write plan runs it in one transaction where the
/// server has them, and the session's barrier refuses what the connection
/// does not take.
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
        let write = plan != Plan::ReadOnly;
        return run_script(session, sql, write, limit, deadline, interrupt).await;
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
    let elapsed = collect.ended.duration_since(started);
    let Collector {
        columns,
        rows,
        truncated,
        cancel_pending,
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
                    atomic: None,
                    cancel_pending,
                })
            }
            Err(e) => {
                let _ = session.rollback().await;
                Err(e)
            }
        };
    }
    let result = result.map_err(|e| e.with_cancel_pending(cancel_pending));
    result.map(|summary| QueryOutcome {
        columns,
        rows,
        truncated,
        summary,
        elapsed,
        implicit_commit: false,
        log: Vec::new(),
        atomic: None,
        cancel_pending,
    })
}

/// Runs one statement on `session`, its messages going to `collect`,
/// until it ends, `deadline` passes or `interrupt` fires (then it is
/// cancelled). A database error becomes a CLI error through `db_error`.
/// The cancel of a result cut at the limit is waited for too, within
/// [`STOP_GRACE`], the deadline and the interrupt ([`Collector::cancel_pending`]);
/// [`Collector::ended`] is from before that wait.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_one<I: Future<Output = ()>>(
    session: &mut dyn Session,
    kind: DriverKind,
    sql: &str,
    read_only: bool,
    collect: &mut Collector<'_>,
    deadline: Instant,
    mut interrupt: Pin<&mut I>,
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
    // The cancel of what is past the limit; one still there at the end is
    // dropped, so it is not sent after this returns.
    let mut cut = tokio::task::JoinSet::new();
    let result = loop {
        tokio::select! {
            biased;
            // Without the receiver a statement busy sending rows goes on, and stops.
            _ = &mut interrupt => {
                drop(rx.take());
                return Err(stop(&cancel, exec.as_mut(), Stop::Interrupted).await);
            }
            _ = tokio::time::sleep_until(deadline) => {
                drop(rx.take());
                return Err(stop(&cancel, exec.as_mut(), Stop::Timeout).await);
            }
            msg = async {
                match rx.as_mut() {
                    Some(r) => r.recv().await,
                    None => std::future::pending().await,
                }
            } => match msg {
                Some(msg) => {
                    if collect.take(msg) {
                        // A write is never cancelled (that would undo it, or
                        // leave it half done), nor a statement before the
                        // last of a script: the session reads and drops the
                        // rest, or stops reading once it sees the receiver
                        // gone.
                        rx = None;
                        if cancel_on_limit {
                            cut.spawn(cancel.start());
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
                    Err(e) => Err(db_error(e)),
                };
            },
        }
    };
    // The wait below is not the statement's.
    collect.ended = Instant::now();
    if !cut.is_empty() {
        let grace = deadline.min(Instant::now() + STOP_GRACE);
        collect.cancel_pending = tokio::select! {
            biased;
            _ = cut.join_next() => false,
            _ = interrupt => true,
            _ = tokio::time::sleep_until(grace) => true,
        };
    }
    result
}

/// What a run keeps of the messages one statement sends.
pub(super) struct Collector<'a> {
    /// The most rows kept.
    limit: Option<usize>,
    /// The statement's result is wanted (SQL, or the last statement of a
    /// script); otherwise nothing past its log is.
    result: bool,
    /// Result columns.
    pub(super) columns: Vec<Column>,
    /// Rows, at most the limit.
    pub(super) rows: Vec<Vec<Value>>,
    /// More rows existed than the limit.
    pub(super) truncated: bool,
    /// The cancel of the rest of the result did not complete
    /// ([`QueryOutcome::cancel_pending`]).
    pub(super) cancel_pending: bool,
    /// When the statement ended, before the wait for the cancel of the rest of its result; its
    /// start until then, and when it was stopped.
    pub(super) ended: Instant,
    /// The log of the whole script.
    log: &'a mut Log,
    /// The bytes of log this statement sent so far.
    printed: usize,
    /// The last lines, when they read as the ones a session ends a failed
    /// statement's log with (the count, what may be partial, or both in
    /// this order): out of `log`, whose limit could cut them, until the
    /// statement goes on ([`Collector::release`]) or fails.
    pub(super) held: Vec<String>,
}

impl<'a> Collector<'a> {
    pub(super) fn new(limit: Option<usize>, result: bool, log: &'a mut Log) -> Self {
        Collector {
            limit,
            result,
            columns: Vec::new(),
            rows: Vec::new(),
            truncated: false,
            cancel_pending: false,
            ended: Instant::now(),
            log,
            printed: 0,
            held: Vec::new(),
        }
    }

    /// Puts the lines held back in the log: the script printed them.
    pub(super) fn release(&mut self) {
        for line in std::mem::take(&mut self.held) {
            self.printed += line.len();
            self.log.push(line);
        }
    }

    /// Adds a streamed message. Returns `true` when the rest is not wanted:
    /// this message went past the limit, or it is the first one of a result
    /// nobody wants.
    fn take(&mut self, msg: SinkMsg) -> bool {
        let second = matches!(&msg, SinkMsg::Log(line) if is_partial_line(line))
            && matches!(&self.held[..], [first] if is_kept_line(first));
        if !second {
            self.release();
        }
        match msg {
            SinkMsg::Log(line) if is_kept_line(&line) || is_partial_line(&line) => {
                self.held.push(line)
            }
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
            // The counts of the whole script say it.
            SinkMsg::Wrote(_) => {}
            // The session knows it, and nothing here waits for a person.
            SinkMsg::Database(_) => {}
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

/// Cancels the running statement and waits for it to stop and for the
/// cancel to complete, both within [`STOP_GRACE`], so that a write can then
/// be rolled back. They go on together: the statement may hold what the
/// cancel waits for (the only connection of a pool). What has not completed
/// by then is dropped, so no cancel is sent after this returns.
async fn stop<F>(cancel: &crate::db::CancelHandle, exec: Pin<&mut F>, why: Stop) -> CliError
where
    F: Future,
{
    let cancelled = cancel.start();
    let _ = tokio::time::timeout(STOP_GRACE, async { tokio::join!(cancelled, exec) }).await;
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
pub(super) mod tests {
    use super::*;
    use crate::config::connections::{
        ConnectionConfig, ConnectionParams, MongoParams, TlsMode, TxDefault,
    };
    use crate::db::testing::{fake_mongo_config, register_fake_docs, FakeDocs};
    use crate::db::types::DriverKind;
    use crate::secrets::{MemorySecretStore, Secrets};
    use crate::sql::Dialect;
    use crate::ssh::{SshEnv, Tunnels};
    use bson::doc;
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{ConnectOptions, Connection};
    use std::path::Path;
    use std::sync::Arc;

    pub(in crate::headless) const WRITE: Plan = Plan::Write {
        implicit_commit: false,
    };

    pub(in crate::headless) fn ctx() -> ConnectContext {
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
                ai_notice_accepted_for: Vec::new(),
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

    pub(in crate::headless) fn later() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    pub(in crate::headless) fn never() -> std::future::Pending<()> {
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
        assert_eq!(o.atomic, None, "only MongoDB says it");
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
        let e = r.unwrap_err();
        assert_eq!((e.code, e.atomic), (ErrorCode::Database, None));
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
    pub(in crate::headless) fn mongo_target(host: &str) -> Target {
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
