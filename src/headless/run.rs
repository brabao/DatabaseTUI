//! Running the CLI's work on a database: one statement per call (on
//! MongoDB, one script), in its own transaction, bounded by a row limit, a
//! deadline and Ctrl+C; and the structure lookups (design §9).

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::time::Instant;

use super::access::{no_statement, Plan};
use super::target::Target;
use super::{CliError, ErrorCode};
use crate::db::mongo::engine::{is_cut_line, Log};
use crate::db::types::{
    Column, DriverKind, ExecSummary, ForeignKey, Product, SchemaInfo, SinkMsg, TableDetail,
    TableInfo, TxMode, Value, WriteCounts,
};
use crate::db::{open_session, ConnectContext, DbError, Release, Session};
use crate::i18n::{tr, trf, Msg};
use crate::lang::Language;
use crate::mongo::split_statements;

/// How long a cancelled statement, or the rollback of a script, may take
/// before the CLI gives up waiting for it.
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
    /// Whether what a MongoDB script wrote was all or nothing: `false` when some of it ran
    /// outside a transaction. `None` when it wrote nothing, and for SQL.
    pub atomic: Option<bool>,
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
                    atomic: None,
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
        atomic: None,
    })
}

/// Runs MongoDB script `script` on `session`, the result being the last
/// statement's: each statement [`split_statements`] finds, in order, in a
/// context fresh at the start and reset again at the end (whatever
/// happened). A statement before the last has its log kept and its result
/// dropped at the first column or row (the session then stops reading and
/// closes its cursor); the last one's result is the outcome, within
/// `limit`. The log of all the statements is kept up to
/// [`LOG_LIMIT`](crate::db::mongo::engine::LOG_LIMIT) bytes. The first
/// failing statement stops the script: its error says where in the script
/// it failed when the database said where in the statement, and carries
/// the log so far. The deadline and the interrupt hold for the whole
/// script, its commit included.
///
/// With `write` the script runs in one transaction where the server has
/// them, committed at its end; whatever else happens, a rollback is waited
/// for (up to [`STOP_GRACE`]): dropping the session would leave the
/// transaction, and its locks, to the server's own limit of 60 s. What ran
/// outside the transaction stays, and [`QueryOutcome::atomic`] or
/// [`CliError::atomic`] and [`say_what_stayed`] tell.
async fn run_script(
    session: &mut dyn Session,
    script: &str,
    write: bool,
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
    let mut result = Err(no_statement());
    let mut kept_line = None;
    let begun = if write {
        begin_script(session, deadline, interrupt.as_mut()).await
    } else {
        Ok(())
    };
    let started = Instant::now();
    match begun {
        Err(e) => result = Err(e),
        Ok(()) => {
            for (i, r) in ranges.iter().enumerate() {
                let mut collect = Collector::new(limit, i == last, &mut log);
                let summary = run_one(
                    session,
                    DriverKind::Mongodb,
                    &script[r.clone()],
                    !write,
                    &mut collect,
                    deadline,
                    interrupt.as_mut(),
                    |e| script_error(e, script, r.start),
                )
                .await;
                if summary.is_ok() {
                    collect.release();
                }
                let held = collect.kept_line;
                result = summary
                    .map(|summary| (collect.columns, collect.rows, collect.truncated, summary));
                if result.is_err() {
                    kept_line = held;
                    break;
                }
            }
        }
    }
    let elapsed = started.elapsed();
    if write {
        // The interrupt is polled again only if it has not fired: then the result is an error.
        if result.is_ok() {
            if let Err(e) = commit_script(session, deadline, interrupt.as_mut()).await {
                result = Err(e);
            }
        }
        if result.is_err() {
            let _ = tokio::time::timeout(STOP_GRACE, session.rollback()).await;
        }
    }
    // After the rollback, and before the reset clears them.
    let counts = session.write_counts();
    session.reset_context();
    let atomic = atomic(&counts, result.is_ok());
    if let Some(line) = kept_line.filter(|_| !stays(&counts)) {
        // Nothing stayed: it was the script that printed it.
        log.push(line);
    }
    let mut log = log.into_lines();
    match result {
        Ok((columns, rows, truncated, last)) => Ok(QueryOutcome {
            columns,
            rows,
            truncated,
            summary: if counts.done > 0 {
                ExecSummary {
                    kind: counts.kind.unwrap_or(last.kind),
                    rows_affected: counts.affected,
                    ..last
                }
            } else {
                last
            },
            elapsed,
            implicit_commit: false,
            log,
            atomic,
        }),
        Err(e) => {
            let e = say_what_stayed(e, &counts, &mut log);
            Err(e.with_log(log).with_atomic(atomic))
        }
    }
}

/// Puts the script about to run on `session` in a transaction, if the
/// server has them.
async fn begin_script<I: Future<Output = ()>>(
    session: &mut dyn Session,
    deadline: Instant,
    interrupt: Pin<&mut I>,
) -> Result<(), CliError> {
    match until(session.set_tx_mode(TxMode::Manual), deadline, interrupt).await? {
        Ok(()) | Err(DbError::Unsupported(_)) => Ok(()),
        Err(e) => Err(CliError::from_db(e)),
    }
}

/// Commits what the script wrote. After an error the transaction may still
/// be open on the server: the caller rolls it back.
async fn commit_script<I: Future<Output = ()>>(
    session: &mut dyn Session,
    deadline: Instant,
    interrupt: Pin<&mut I>,
) -> Result<(), CliError> {
    until(session.commit(), deadline, interrupt)
        .await?
        .map_err(CliError::from_db)
}

/// Waits for `work` until `deadline` passes or `interrupt` fires.
async fn until<T, I: Future<Output = ()>>(
    work: impl Future<Output = T>,
    deadline: Instant,
    interrupt: Pin<&mut I>,
) -> Result<T, CliError> {
    tokio::select! {
        biased;
        _ = interrupt => Err(Stop::Interrupted.error()),
        _ = tokio::time::sleep_until(deadline) => Err(Stop::Timeout.error()),
        done = work => Ok(done),
    }
}

/// Whether a script that wrote `counts` was all or nothing: every write of
/// one that succeeded was in the transaction, and nothing of one that
/// failed stayed. `None` when it wrote nothing, or nobody knows what
/// became of a commit.
fn atomic(counts: &WriteCounts, succeeded: bool) -> Option<bool> {
    if counts.started == 0 || counts.commit_unknown {
        return None;
    }
    Some(counts.outside == 0 && (succeeded || counts.kept == 0))
}

/// Whether a script that wrote `counts` and failed left something on the
/// server, or may have.
fn stays(counts: &WriteCounts) -> bool {
    counts.kept > 0 || counts.in_flight()
}

/// Says what a failed script left on the server: in the error of one that
/// was stopped or whose commit has no known outcome, else in the last line
/// of its log, even past the log's limit. The count is the script's, unlike
/// that of the line the session adds, which counts one statement and is
/// left out ([`Collector::kept_line`]).
fn say_what_stayed(mut e: CliError, counts: &WriteCounts, log: &mut Vec<String>) -> CliError {
    let in_flight = counts.in_flight();
    if stays(counts) {
        let n = &[("n", &counts.kept as &dyn std::fmt::Display)];
        if matches!(e.code, ErrorCode::Timeout | ErrorCode::Interrupted) {
            let msg = if in_flight {
                Msg::MongoCancelledInFlight
            } else {
                Msg::MongoCancelledAfterWrites
            };
            e.message = format!("{} {}", e.message, trf(msg, n));
        } else {
            let msg = if in_flight {
                Msg::MongoWritesKeptInFlight
            } else {
                Msg::MongoWritesKept
            };
            log.push(trf(msg, n));
        }
    }
    let unknown = tr(Msg::MongoCommitUnknown);
    if counts.commit_unknown && counts.started > 0 && !e.message.contains(unknown) {
        e.message = format!("{} {unknown}", e.message);
    }
    e
}

/// Whether `line` is the one a session ends a failed statement's log with,
/// whatever the count in it.
fn is_kept_line(line: &str) -> bool {
    [Msg::MongoWritesKept, Msg::MongoWritesKeptInFlight]
        .into_iter()
        .filter_map(|msg| tr(msg).split_once("{n}"))
        .any(|(before, after)| line.starts_with(before) && line.ends_with(after))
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
    loop {
        tokio::select! {
            biased;
            // Without the receiver a statement busy sending rows goes on, and stops.
            _ = &mut interrupt => {
                drop(rx.take());
                break Err(stop(&cancel, exec.as_mut(), Stop::Interrupted).await);
            }
            _ = tokio::time::sleep_until(deadline) => {
                drop(rx.take());
                break Err(stop(&cancel, exec.as_mut(), Stop::Timeout).await);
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
    /// The last line, when it reads as the one a session ends a failed
    /// statement's log with: out of `log`, whose limit could cut it, until
    /// the statement goes on ([`Collector::release`]) or fails.
    kept_line: Option<String>,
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
            kept_line: None,
        }
    }

    /// Puts the line held back in the log: the script printed it.
    fn release(&mut self) {
        if let Some(line) = self.kept_line.take() {
            self.printed += line.len();
            self.log.push(line);
        }
    }

    /// Adds a streamed message. Returns `true` when the rest is not wanted:
    /// this message went past the limit, or it is the first one of a result
    /// nobody wants.
    fn take(&mut self, msg: SinkMsg) -> bool {
        self.release();
        match msg {
            SinkMsg::Log(line) if is_kept_line(&line) => self.kept_line = Some(line),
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
mod tests {
    use super::*;
    use crate::config::connections::{
        ConnectionConfig, ConnectionParams, MongoParams, TlsMode, TxDefault,
    };
    use crate::db::mongo::engine::LOG_LIMIT;
    use crate::db::testing::{fake_mongo_config, register_fake_docs, FakeDocs, FakeDocsServer};
    use crate::db::types::{DriverKind, StatementKind, TxState, WriteCounts};
    use crate::headless::access::{decide_in, refused, WriteFlags};
    use crate::headless::error::{MONGO_USE_THE_APP, USE_ALLOW_PRODUCTION, USE_WRITE};
    use crate::i18n::{tr, trf, with_locale, Locale, Msg};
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

    /// Every route without permission; `mongo_refusals_have_the_sql_codes` has the ones with it.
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
        assert_eq!(e.hint.as_deref(), Some(USE_WRITE));
        assert_eq!(e.log, ["before"]);
        assert_eq!(e.atomic, None);
        // The barrier's refusal cannot be caught (spec decision 31): `catch` never runs.
        let e = mongo_run(
            "fake://run-writes",
            "try { db.c.insertOne({}) } catch (err) { print('caught') }",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert_eq!(e.hint.as_deref(), Some(USE_WRITE));
        assert!(e.log.is_empty(), "{:?}", e.log);
        // Nor does a write plan write on a session opened read-only.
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
            "db.c.insertOne({})",
            WRITE,
            None,
            later(),
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        // Nothing on the collection reached the server.
        assert!(
            srv.ops().iter().all(|op| !op.contains("loja.c")),
            "{:?}",
            srv.ops()
        );
    }

    /// `--write`.
    const FLAG: WriteFlags = WriteFlags {
        write: true,
        allow_production: false,
    };
    /// `--write --allow-production`.
    const BOTH: WriteFlags = WriteFlags {
        write: true,
        allow_production: true,
    };

    /// Runs `script` as the front ends do, with `flags`.
    async fn mongo_with(
        host: &str,
        production: bool,
        flags: WriteFlags,
        script: &str,
    ) -> Result<QueryOutcome, CliError> {
        let mut target = mongo_target(host);
        target.cfg.production = production;
        let plan = decide_in(Language::MongoShell, script, production, flags)?;
        run_query(&target, None, &ctx(), script, plan, None, later(), never())
            .await
            .map_err(|e| refused(e, production, flags))
    }

    /// Runs `script` with a write plan, within `limit`, `seconds` and `interrupt`.
    async fn mongo_write_until(
        host: &str,
        script: &str,
        limit: Option<usize>,
        seconds: u64,
        interrupt: impl Future<Output = ()>,
    ) -> Result<QueryOutcome, CliError> {
        run_query(
            &mongo_target(host),
            None,
            &ctx(),
            script,
            WRITE,
            limit,
            Instant::now() + Duration::from_secs(seconds),
            interrupt,
        )
        .await
    }

    /// Runs `script` with a write plan and all the time it needs.
    async fn mongo_write(host: &str, script: &str) -> Result<QueryOutcome, CliError> {
        mongo_write_until(host, script, None, 30, never()).await
    }

    /// Ends once `server` has `op` in its operations.
    async fn once(server: &FakeDocsServer, op: &str) {
        while !server.ops().iter().any(|o| o == op) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn server_error(message: &str) -> DbError {
        DbError::Query {
            message: message.into(),
            position: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_writes_commit_and_say_atomic() {
        let host = "fake://run-tx";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set());
        let mut s = connect(
            &mongo_target(host),
            None,
            &ctx(),
            Duration::from_secs(5),
            false,
        )
        .await
        .unwrap();
        let o = execute_on(
            s.as_mut(),
            DriverKind::Mongodb,
            "db.c.insertMany([{_id: 1}, {_id: 2}])\ndb.c.deleteOne({_id: 1})",
            WRITE,
            None,
            later(),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(o.atomic, Some(true));
        assert_eq!(o.summary.rows_affected, Some(3));
        assert_eq!(o.summary.kind, StatementKind::Delete, "the strongest");
        assert!(!o.implicit_commit);
        assert_eq!(o.log.len(), 2, "{:?}", o.log);
        assert!(o.log[0].contains("insertedIds"), "{:?}", o.log);
        assert!(o.log[1].contains("deletedCount"), "{:?}", o.log);
        assert_eq!(srv.docs("loja", "c"), [doc! {"_id": 2}]);
        let ops = ["begin", "insertMany loja.c", "deleteOne loja.c", "commit"];
        assert_eq!(srv.ops(), ops);
        // The session is left as new.
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(s.write_counts(), WriteCounts::default());
    }

    /// The write is not the last statement: the summary is still of the whole script.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_the_summary_is_of_the_whole_script() {
        let host = "fake://run-tx-summary";
        register_fake_docs(FakeDocs::new(host).replica_set());
        let o = mongo_write(host, "db.c.insertOne({_id: 1})\ndb.c.find()")
            .await
            .unwrap();
        assert_eq!(o.rows, [vec![Value::Int(1)]], "it reads what it wrote");
        assert_eq!(o.summary.kind, StatementKind::Insert);
        assert_eq!(o.summary.rows_affected, Some(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_failure_undoes_the_script() {
        for (i, second) in ["db.c.insertOne({_id: 0})", "nope()"].iter().enumerate() {
            let host = format!("fake://run-tx-failure-{i}");
            let before = vec![doc! {"_id": 0}];
            let srv = register_fake_docs(FakeDocs::new(&host).replica_set().collection(
                "loja",
                "c",
                before.clone(),
            ));
            let e = mongo_write(&host, &format!("db.c.insertOne({{_id: 1}})\n{second}"))
                .await
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::Database, "{second}: {e:?}");
            assert_eq!(e.atomic, Some(true), "{second}");
            assert_eq!(e.log.len(), 1, "nothing stayed, and nothing says so: {e:?}");
            assert_eq!(srv.docs("loja", "c"), before, "{second}");
            assert_eq!(srv.ops().last().unwrap(), "abort", "{second}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_caught_write_error_still_undoes_everything() {
        let host = "fake://run-tx-caught";
        let before = vec![doc! {"_id": 0}];
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().collection(
            "loja",
            "c",
            before.clone(),
        ));
        for script in [
            "try { db.c.insertOne({_id: 0}) } catch (e) {}; db.c.insertOne({_id: 1})",
            // The failure is the last thing the script does: only the commit can say it.
            "db.c.insertOne({_id: 1})\ntry { db.c.insertOne({_id: 0}) } catch (e) {}",
        ] {
            let e = mongo_write(host, script).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::Database, "{script}: {e:?}");
            assert!(e.message.contains("E11000"), "{script}: {e:?}");
            assert_eq!(e.atomic, Some(true), "{script}");
            assert_eq!(srv.docs("loja", "c"), before, "{script}");
        }
        assert!(!srv.ops().contains(&"commit".into()), "{:?}", srv.ops());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_standalone_says_not_atomic() {
        let host = "fake://run-alone";
        let srv = register_fake_docs(FakeDocs::new(host));
        let o = mongo_write(host, "db.c.insertOne({_id: 1})").await.unwrap();
        assert_eq!(o.atomic, Some(false));
        assert_eq!(o.summary.rows_affected, Some(1));
        let e = mongo_write(host, "db.c.insertOne({_id: 2})\nnope()")
            .await
            .unwrap_err();
        assert_eq!(e.atomic, Some(false));
        assert_eq!(srv.docs("loja", "c"), [doc! {"_id": 1}, doc! {"_id": 2}]);
        // One that fails halfway does not say what it changed: something may have stayed.
        let e = mongo_write(host, "db.c.insertOne({_id: 1})")
            .await
            .unwrap_err();
        assert_eq!(e.atomic, Some(false));
    }

    /// What stays counts the whole script, and is the last line of the log even when the
    /// log is full.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_error_says_what_stayed() {
        let host = "fake://run-kept";
        let lost = DbError::ConnectionLost("gone".into());
        register_fake_docs(
            FakeDocs::new(host)
                .fail_write("loja", "gone", 2, lost.clone())
                .fail_write("loja", "gone", 4, lost),
        );
        let kept = |msg, n: u64| trf(msg, &[("n", &n)]);
        // The engine's log is full; it is a few bytes short of it; the script's log is full
        // and the statement's is not.
        let full = format!("print('x'.repeat({}))", 2 * LOG_LIMIT);
        let nearly = format!("print('x'.repeat({}))", LOG_LIMIT - 10);
        for (script, msg, n) in [
            ("db.a.insertOne({}); nope()".into(), Msg::MongoWritesKept, 1),
            ("db.a.insertOne({})\nnope()".into(), Msg::MongoWritesKept, 1),
            (
                "db.a.insertOne({})\n{ db.a.insertOne({}); nope() }".into(),
                Msg::MongoWritesKept,
                2,
            ),
            (
                format!("{{ {full}; db.a.insertOne({{}}); nope() }}"),
                Msg::MongoWritesKept,
                1,
            ),
            (
                format!("{{ {nearly}; db.a.insertOne({{}}); nope() }}"),
                Msg::MongoWritesKept,
                1,
            ),
            (
                format!("{nearly}\n{nearly}\n{{ db.a.insertOne({{}}); nope() }}"),
                Msg::MongoWritesKept,
                1,
            ),
            (
                "{ db.gone.insertOne({}); db.gone.insertOne({}) }".into(),
                Msg::MongoWritesKeptInFlight,
                1,
            ),
            (
                format!("{{ {full}; db.gone.insertOne({{}}); db.gone.insertOne({{}}) }}"),
                Msg::MongoWritesKeptInFlight,
                1,
            ),
        ] {
            let short: String = script.chars().take(80).collect();
            let e = mongo_write(host, &script).await.unwrap_err();
            assert_eq!(e.log.last(), Some(&kept(msg, n)), "{short}");
            // Said once.
            let said = |line: &&String| (0..3).any(|n| **line == kept(msg, n));
            assert_eq!(e.log.iter().filter(said).count(), 1, "{short}");
            assert_eq!(e.atomic, Some(false), "{short}");
        }
        // The log has room for the start of the line only, and then for the count in it too.
        for room in [10, kept(Msg::MongoWritesKept, 1).len() - 5] {
            let script = format!(
                "var r = db.a.insertOne({{}})\nprint('x'.repeat({}))\n\
                 {{ db.a.insertOne({{}}); nope() }}",
                LOG_LIMIT - room
            );
            let e = mongo_write(host, &script).await.unwrap_err();
            let lines: Vec<&str> = e.log.iter().map(|l| l.trim_start_matches('x')).collect();
            assert_eq!(
                lines,
                ["", &kept(Msg::MongoWritesKept, 2)],
                "room for {room}"
            );
        }
        // A script that prints such a line keeps it.
        let line = kept(Msg::MongoWritesKept, 7);
        for rest in ["", "; print('b')", "; nope()"] {
            let script = format!("print({line:?}){rest}");
            let log = match mongo_write(host, &script).await {
                Ok(o) => o.log,
                Err(e) => e.log,
            };
            assert_eq!(log.first(), Some(&line), "{rest}");
        }
        // Nothing written, nothing said.
        let e = mongo_write(host, "print('a'); nope()").await.unwrap_err();
        assert_eq!((e.log, e.atomic), (vec!["a".into()], None));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_drop_in_a_script_is_not_atomic() {
        let host = "fake://run-drop-write";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().collection(
            "loja",
            "old",
            vec![doc! {"_id": 1}],
        ));
        let o = mongo_write(
            host,
            "db.c.insertOne({_id: 1})\ndb.old.drop()\ndb.c.insertOne({_id: 2})",
        )
        .await
        .unwrap();
        assert_eq!(o.atomic, Some(false));
        assert_eq!(o.summary.kind, StatementKind::Ddl);
        assert_eq!(o.summary.rows_affected, Some(2));
        // What the drop committed stays when the script fails later; the rest does not.
        let e = mongo_write(
            host,
            "db.c.insertOne({_id: 3}); db.old.drop(); db.c.insertOne({_id: 4}); nope()",
        )
        .await
        .unwrap_err();
        assert_eq!(e.atomic, Some(false));
        assert_eq!(
            e.log.last(),
            Some(&trf(Msg::MongoWritesKept, &[("n", &2)])),
            "the insert and the drop"
        );
        let ids: Vec<_> = srv.docs("loja", "c");
        assert_eq!(ids, [doc! {"_id": 1}, doc! {"_id": 2}, doc! {"_id": 3}]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_reading_script_has_no_atomic() {
        for replica in [true, false] {
            let host = format!("fake://run-reads-{replica}");
            let mut docs = FakeDocs::new(&host).collection("loja", "c", vec![doc! {"_id": 1}]);
            if replica {
                docs = docs.replica_set();
            }
            let srv = register_fake_docs(docs);
            let o = mongo_write(&host, "db.c.find()").await.unwrap();
            assert_eq!(o.atomic, None);
            assert_eq!(o.summary.kind, StatementKind::Select);
            assert_eq!(o.summary.rows_affected, None);
            assert_eq!(o.rows, [vec![Value::Int(1)]]);
            let e = mongo_write(&host, "db.c.findOne(); nope()")
                .await
                .unwrap_err();
            assert_eq!(e.atomic, None);
            // No transaction is left open.
            let count = |op: &str| srv.ops().iter().filter(|o| *o == op).count();
            assert_eq!(count("begin"), count("commit") + count("abort"));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_timeout_rolls_back() {
        for (i, script) in [
            // The deadline passes in a write, in JavaScript, in the first operation.
            "db.c.insertOne({_id: 1})\ndb.held.insertOne({})",
            "db.c.insertOne({_id: 1})\nwhile (true) {}",
            "db.held.insertOne({})",
        ]
        .iter()
        .enumerate()
        {
            let host = format!("fake://run-tx-timeout-{i}");
            // The first rollback fails: reaching `abort` takes the one awaited and the one
            // the reset leaves behind.
            let srv = register_fake_docs(
                FakeDocs::new(&host)
                    .replica_set()
                    .hold_write("loja", "held", 1)
                    .fail_abort(server_error("no abort")),
            );
            let e = mongo_write_until(&host, script, None, 2, never())
                .await
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::Timeout, "{script}: {e:?}");
            assert_eq!(e.message, "Timed out.", "{script}: nothing stayed");
            assert_eq!(e.atomic, Some(true), "{script}");
            assert!(srv.docs("loja", "c").is_empty(), "{script}");
            tokio::time::timeout(Duration::from_secs(5), once(&srv, "abort"))
                .await
                .unwrap_or_else(|_| panic!("{script}: {:?}", srv.ops()));
            assert!(!srv.ops().contains(&"commit".into()), "{script}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_interrupt_rolls_back() {
        let host = "fake://run-tx-interrupt";
        let srv = register_fake_docs(
            FakeDocs::new(host)
                .replica_set()
                .hold_write("loja", "held", 1),
        );
        let script = "db.c.insertOne({_id: 1})\ndb.held.insertOne({})";
        let held = once(&srv, "insertOne loja.held");
        let e = mongo_write_until(host, script, None, 30, held)
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Interrupted);
        assert_eq!(e.message, "Interrupted.");
        assert_eq!(e.atomic, Some(true));
        assert!(srv.docs("loja", "c").is_empty());
        assert_eq!(srv.ops().last().unwrap(), "abort");
    }

    /// The cancel request never answers: the rollback does not wait for it past the grace.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_cancel_without_an_answer_does_not_hold_the_rollback() {
        for (code, seconds) in [(ErrorCode::Timeout, 1), (ErrorCode::Interrupted, 30)] {
            let host = format!("fake://run-cancel-stuck-{seconds}");
            let srv = register_fake_docs(
                FakeDocs::new(&host)
                    .replica_set()
                    .hold_write("loja", "held", 1)
                    .kill_ops_after("never"),
            );
            let interrupt = async {
                if code == ErrorCode::Timeout {
                    never().await;
                }
                once(&srv, "insertOne loja.held").await;
            };
            let script = "db.c.insertOne({_id: 1}); db.held.insertOne({})";
            let run = mongo_write_until(&host, script, None, seconds, interrupt);
            let e = tokio::time::timeout(STOP_GRACE * 3, run)
                .await
                .expect("the cancel is bounded")
                .unwrap_err();
            assert_eq!((e.code, e.atomic), (code, Some(true)));
            assert!(srv.docs("loja", "c").is_empty());
            assert_eq!(srv.ops().last().unwrap(), "abort");
        }
    }

    /// The statement holds what the cancel request needs (a pool of one connection), so both
    /// go on together.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_cancel_waits_with_the_statement_not_for_it() {
        let host = "fake://run-cancel-pool";
        let srv = register_fake_docs(
            FakeDocs::new(host)
                .replica_set()
                .collection("loja", "big", vec![doc! {"_id": 1}])
                .hold_reads()
                .kill_ops_after("close loja.big"),
        );
        let stopped = std::cell::Cell::new(Instant::now());
        let interrupt = async {
            once(&srv, "find loja.big").await;
            stopped.set(Instant::now());
        };
        let script = "db.c.insertOne({_id: 1})\ndb.big.find()";
        let run = mongo_write_until(host, script, None, 30, interrupt);
        let e = tokio::time::timeout(STOP_GRACE * 3, run)
            .await
            .expect("the statement goes on")
            .unwrap_err();
        assert_eq!((e.code, e.atomic), (ErrorCode::Interrupted, Some(true)));
        let took = stopped.get().elapsed();
        assert!(took < STOP_GRACE / 2, "{took:?}");
        assert_eq!(srv.killed().len(), 1);
        assert_eq!(srv.ops().last().unwrap(), "abort");
    }

    /// Rows nobody takes any more do not keep a stopped statement, and its transaction, there.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_statement_stopped_while_it_sends_ends_at_once() {
        let host = "fake://run-stop-sending";
        let big = (0..5000).map(|i| doc! {"_id": i}).collect();
        let srv = register_fake_docs(
            FakeDocs::new(host)
                .replica_set()
                .collection("loja", "big", big),
        );
        let stopped = std::cell::Cell::new(Instant::now());
        // Looked at before each message is taken: by the second look the channel is full.
        let interrupt = std::future::poll_fn(|_| {
            if srv.batches("loja.big") < 5 {
                return std::task::Poll::Pending;
            }
            stopped.set(Instant::now());
            std::task::Poll::Ready(())
        });
        let script = "db.c.insertOne({_id: 1})\ndb.big.find()";
        let e = mongo_write_until(host, script, None, 30, interrupt)
            .await
            .unwrap_err();
        assert_eq!((e.code, e.atomic), (ErrorCode::Interrupted, Some(true)));
        let took = stopped.get().elapsed();
        assert!(took < STOP_GRACE / 2, "{took:?}");
        assert_eq!(srv.ops().last().unwrap(), "abort");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_nothing_runs_without_knowing_whether_there_are_transactions() {
        let host = "fake://run-hello-fails";
        let why = server_error("no hello");
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().fail_tx_support(why));
        let e = mongo_write(host, "print('a')\ndb.c.insertOne({})")
            .await
            .unwrap_err();
        assert_eq!((e.code, e.atomic), (ErrorCode::Database, None));
        assert_eq!(e.message, "no hello");
        assert!(e.log.is_empty(), "{:?}", e.log);
        assert!(srv.ops().is_empty(), "{:?}", srv.ops());
        // The deadline and Ctrl+C hold there too.
        for (code, seconds) in [(ErrorCode::Timeout, 1), (ErrorCode::Interrupted, 30)] {
            let host = format!("fake://run-hello-held-{seconds}");
            let srv = register_fake_docs(FakeDocs::new(&host).replica_set().hold_tx_support());
            let interrupt = async {
                if code == ErrorCode::Timeout {
                    never().await;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            };
            let run = mongo_write_until(&host, "db.c.insertOne({})", None, seconds, interrupt);
            let e = tokio::time::timeout(Duration::from_secs(10), run)
                .await
                .expect("the deadline holds")
                .unwrap_err();
            assert_eq!((e.code, e.atomic), (code, None));
            assert!(srv.ops().is_empty(), "{:?}", srv.ops());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_rollback_without_an_answer_is_given_up() {
        let host = "fake://run-abort-held";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().hold_abort());
        let started = Instant::now();
        let run = mongo_write(host, "db.c.insertOne({_id: 1})\nnope()");
        let e = tokio::time::timeout(STOP_GRACE * 3, run)
            .await
            .expect("the rollback is bounded")
            .unwrap_err();
        let took = started.elapsed();
        assert!(took >= STOP_GRACE && took < STOP_GRACE * 2, "{took:?}");
        assert_eq!((e.code, e.atomic), (ErrorCode::Database, Some(true)));
        assert!(e.message.contains("nope"), "{e:?}");
        assert!(srv.docs("loja", "c").is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_commit_failures_are_errors() {
        // A refusal: nothing stayed.
        let host = "fake://run-commit-refused";
        let why = server_error("WriteConflict");
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().fail_commit(1, why));
        let e = mongo_write(host, "print('a'); db.c.insertOne({_id: 1})")
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Database);
        assert_eq!(
            e.message,
            trf(Msg::MongoTxUndone, &[("error", &"WriteConflict")])
        );
        assert_eq!(e.atomic, Some(true));
        assert_eq!(e.log.len(), 2, "{:?}", e.log);
        assert!(srv.docs("loja", "c").is_empty());
        // No definite answer: nobody knows, and what is left of it is closed.
        let host = "fake://run-commit-lost";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().lose_commit(1));
        let e = mongo_write(host, "db.c.insertOne({_id: 1})")
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Database);
        assert_eq!(e.message, tr(Msg::MongoCommitUnknown));
        assert_eq!(e.atomic, None);
        assert_eq!(srv.ops().last().unwrap(), "abort");
        // A refused commit after one that worked.
        let host = "fake://run-commit-refused-second";
        let why = server_error("WriteConflict");
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().fail_commit(2, why));
        let e = mongo_write(
            host,
            "db.c.insertOne({_id: 1}); db.x.drop(); db.c.insertOne({_id: 2})",
        )
        .await
        .unwrap_err();
        assert_eq!(e.atomic, Some(false));
        let kept = trf(Msg::MongoWritesKept, &[("n", &2)]);
        assert_eq!(e.log.last(), Some(&kept), "the first insert and the drop");
        assert_eq!(srv.docs("loja", "c"), [doc! {"_id": 1}]);
    }

    /// The deadline or Ctrl+C in the middle of a commit, the script's own or the one a
    /// `drop` makes.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_held_commit_is_unknown() {
        for (i, script) in [
            "db.c.insertOne({_id: 1})",
            "db.c.insertOne({_id: 1})\ndb.x.drop()",
        ]
        .iter()
        .enumerate()
        {
            for (code, seconds) in [(ErrorCode::Timeout, 2), (ErrorCode::Interrupted, 30)] {
                let host = format!("fake://run-commit-held-{i}-{seconds}");
                let srv = register_fake_docs(FakeDocs::new(&host).replica_set().hold_commit(1));
                let interrupt = async {
                    if code == ErrorCode::Timeout {
                        never().await;
                    }
                    once(&srv, "commit").await;
                };
                let e = mongo_write_until(&host, script, None, seconds, interrupt)
                    .await
                    .unwrap_err();
                assert_eq!(e.code, code, "{script}: {e:?}");
                assert!(
                    e.message.ends_with(tr(Msg::MongoCommitUnknown)),
                    "{script}: {e:?}"
                );
                assert_eq!(e.atomic, None, "{script}");
                assert_eq!(srv.ops().last().unwrap(), "abort", "{script}");
            }
        }
    }

    /// Nothing was written: the commit that got no answer is nobody's worry.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_held_commit_of_a_reading_script_was_not_applied() {
        let host = "fake://run-commit-held-reads";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().hold_commit(1));
        let e = mongo_write_until(host, "db.c.findOne()", None, 30, once(&srv, "commit"))
            .await
            .unwrap_err();
        assert_eq!(e.message, "Interrupted.");
        assert_eq!(e.atomic, None);
        assert_eq!(srv.ops().last().unwrap(), "abort");
    }

    /// An unknown commit is said, once, whatever the script does with its error.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_unknown_commit_is_always_said() {
        for (i, script) in [
            "db.c.insertOne({}); db.x.drop()",
            "db.c.insertOne({}); try { db.x.drop() } catch (e) {}",
            "db.c.insertOne({}); try { db.x.drop() } catch (e) {}; nope()",
        ]
        .iter()
        .enumerate()
        {
            let host = format!("fake://run-commit-unknown-{i}");
            register_fake_docs(FakeDocs::new(&host).replica_set().lose_commit(1));
            let e = mongo_write(&host, script).await.unwrap_err();
            let said = e.message.matches(tr(Msg::MongoCommitUnknown)).count();
            assert_eq!(said, 1, "{script}: {e:?}");
            assert_eq!(e.atomic, None, "{script}");
        }
    }

    #[test]
    fn atomic_follows_the_counts() {
        let counts = |started, outside, kept, commit_unknown| WriteCounts {
            started,
            outside,
            kept,
            commit_unknown,
            ..WriteCounts::default()
        };
        for (counts, succeeded, failed) in [
            (counts(0, 0, 0, false), None, None),
            (counts(2, 0, 2, false), Some(true), Some(false)),
            (counts(2, 0, 0, false), Some(true), Some(true)),
            (counts(2, 1, 2, false), Some(false), Some(false)),
            // Sent outside, and nobody knows what it changed.
            (counts(1, 1, 0, false), Some(false), Some(false)),
            (counts(2, 1, 1, true), None, None),
        ] {
            assert_eq!(atomic(&counts, true), succeeded, "{counts:?}");
            assert_eq!(atomic(&counts, false), failed, "{counts:?}");
        }
    }

    /// Past the row limit the session stops reading by itself: a cancel would end the
    /// transaction, or leave a standalone script half done.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_truncated_result_still_commits() {
        let big: Vec<Document> = (0..5000).map(|i| doc! {"_id": i}).collect();
        for replica in [true, false] {
            for (i, script) in [
                "db.c.insertOne({_id: 1})\ndb.big.find()",
                "db.c.insertOne({_id: 1}); db.big.find()",
                "(db.c.insertOne({_id: 1}), db.big.find())",
            ]
            .iter()
            .enumerate()
            {
                let host = format!("fake://run-truncated-{replica}-{i}");
                let mut docs = FakeDocs::new(&host).collection("loja", "big", big.clone());
                if replica {
                    docs = docs.replica_set();
                }
                let srv = register_fake_docs(docs);
                let o = mongo_write_until(&host, script, Some(1), 30, never())
                    .await
                    .unwrap();
                assert!(o.truncated, "{host}");
                assert_eq!(o.rows, [vec![Value::Int(0)]], "{host}");
                assert_eq!(o.atomic, Some(replica), "{host}");
                assert_eq!(o.summary.rows_affected, Some(1), "{host}");
                assert_eq!(srv.docs("loja", "c"), [doc! {"_id": 1}], "{host}");
                assert!(srv.killed().is_empty(), "{host}: {:?}", srv.killed());
                // And it does stop: reading it all is 50 batches.
                assert!(srv.batches("loja.big") < 20, "{}", srv.batches("loja.big"));
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_standalone_timeout_counts_what_stayed() {
        for (i, script, msg) in [
            (
                0,
                "db.c.insertOne({_id: 1})\ndb.c.insertOne({_id: 2}); while (true) {}",
                Msg::MongoCancelledAfterWrites,
            ),
            // The statement that was running wrote nothing, and the log is full.
            (
                1,
                "db.c.insertMany([{_id: 1}]); db.c.insertOne({_id: 2})\n\
                 print('x'.repeat(2000000)); while (true) {}",
                Msg::MongoCancelledAfterWrites,
            ),
            (
                2,
                "db.c.insertOne({_id: 1})\n\
                 { db.c.insertOne({_id: 2}); db.held.insertOne({}) }",
                Msg::MongoCancelledInFlight,
            ),
        ] {
            let host = format!("fake://run-alone-timeout-{i}");
            let srv = register_fake_docs(FakeDocs::new(&host).hold_write("loja", "held", 1));
            let e = mongo_write_until(&host, script, None, 2, never())
                .await
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::Timeout, "{script}");
            let stayed = trf(msg, &[("n", &2)]);
            assert_eq!(e.message, format!("Timed out. {stayed}"), "{script}");
            assert_eq!(e.atomic, Some(false), "{script}");
            assert_eq!(srv.docs("loja", "c").len(), 2, "{script}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_refusals_have_the_sql_codes() {
        let host = "fake://run-codes";
        let srv =
            register_fake_docs(FakeDocs::new(host).collection("loja", "c", vec![doc! {"_id": 1}]));
        let none = WriteFlags::default();
        let (insert, drop) = ("db.c.insertOne({})", "db.c.drop()");
        let admin = "db.runCommand({fakeAdmin: 1})";
        for (production, flags, script, code, hint) in [
            (false, none, insert, ErrorCode::ReadOnly, USE_WRITE),
            (true, none, insert, ErrorCode::ReadOnly, USE_WRITE),
            (false, none, admin, ErrorCode::ReadOnly, USE_WRITE),
            (
                true,
                FLAG,
                insert,
                ErrorCode::Production,
                USE_ALLOW_PRODUCTION,
            ),
            (
                true,
                FLAG,
                drop,
                ErrorCode::Production,
                USE_ALLOW_PRODUCTION,
            ),
            (true, BOTH, drop, ErrorCode::Destructive, MONGO_USE_THE_APP),
            (true, BOTH, admin, ErrorCode::Rejected, MONGO_USE_THE_APP),
            (false, FLAG, admin, ErrorCode::Rejected, MONGO_USE_THE_APP),
        ] {
            let at = format!("{script} production={production} {flags:?}");
            let e = mongo_with(host, production, flags, script)
                .await
                .unwrap_err();
            assert_eq!((e.code, e.hint.as_deref()), (code, Some(hint)), "{at}");
            assert_eq!(e.atomic, None, "{at}");
        }
        assert!(USE_WRITE.contains("--write"));
        assert!(srv.ops().is_empty(), "{:?}", srv.ops());
        for production in [false, true] {
            for flags in [none, FLAG, BOTH] {
                let o = mongo_with(host, production, flags, "db.c.find()")
                    .await
                    .unwrap();
                assert_eq!(o.rows, [vec![Value::Int(1)]]);
            }
        }
        // What the flags allow runs.
        for (production, flags, script) in [
            (false, FLAG, insert),
            (true, BOTH, insert),
            (false, FLAG, drop),
        ] {
            mongo_with(host, production, flags, script).await.unwrap();
        }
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
