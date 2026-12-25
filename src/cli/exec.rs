//! Runs a CLI command: loads the saved connections, resolves the target
//! and its password, runs the work through [`crate::headless`], prints it
//! with [`super::render`] and records `query` runs in the history.

use std::future::Future;
use std::io::{self, IsTerminal, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use tokio::time::Instant;

use super::render;
use super::{Command, ConnArgs, OutFormat, SqlSource, TargetSpec};
use crate::config::connections::{
    group_key, ConnectionConfig, ConnectionParams, ConnectionStore, PasswordMode,
};
use crate::db::types::DriverKind;
use crate::db::ConnectContext;
use crate::headless::access::{self, WriteFlags};
use crate::headless::run::{self, QueryOutcome};
use crate::headless::target::{self, Target};
use crate::headless::{self, password, CliError, ErrorCode};
use crate::i18n::{self, Locale};
use crate::lang::{classify, Language};
use crate::output::{may_have_stayed, HistoryStore, NewEntry, RunSource, RunStatus, HISTORY_CAP};
use crate::paths::AppPaths;
use crate::secrets::{KeyringStore, Secrets};
use crate::ssh::env::SshEnv;
use crate::ssh::Tunnels;

/// Runs `cmd` and returns the process exit code.
pub fn run(cmd: Command) -> i32 {
    if let Command::Mcp(args) = cmd {
        return crate::mcp::run(args);
    }
    i18n::init(Locale::En);
    let format = render::effective_format(cmd.format(), io::stdout().is_terminal());
    let stdout = io::stdout();
    let stderr = io::stderr();
    let mut out = stdout.lock();
    let mut err = stderr.lock();
    let result = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt.block_on(dispatch(cmd, format, &mut out, &mut err)),
        Err(e) => Err(CliError::new(
            ErrorCode::Database,
            format!("cannot start the async runtime: {e}"),
        )),
    };
    match result {
        Ok(()) => 0,
        Err(e) if e.code == ErrorCode::Usage && e.message == BROKEN_PIPE => 0,
        Err(e) => {
            let _ = render::error(&mut out, &mut err, format, &e);
            let _ = out.flush();
            e.code.exit_code()
        }
    }
}

/// Marks an output error caused by the reader going away (`| head`): not
/// an error for the user.
const BROKEN_PIPE: &str = "\u{0}broken pipe";

/// An output error as a CLI error.
fn io_error(e: io::Error) -> CliError {
    if e.kind() == io::ErrorKind::BrokenPipe {
        CliError::new(ErrorCode::Usage, BROKEN_PIPE)
    } else {
        CliError::new(ErrorCode::Database, format!("cannot write the output: {e}"))
    }
}

async fn dispatch(
    cmd: Command,
    f: OutFormat,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CliError> {
    if let Command::Connections { group, .. } = &cmd {
        let paths =
            AppPaths::locate().map_err(|e| CliError::new(ErrorCode::Connection, e.to_string()))?;
        let store = load_store(&paths)?;
        let shown = connections_in(&store.connections, group.as_deref())?;
        return render::connections(out, f, &shown).map_err(io_error);
    }
    let paths =
        AppPaths::resolve().map_err(|e| CliError::new(ErrorCode::Connection, e.to_string()))?;
    let store = load_store(&paths)?;
    let peers: &[ConnectionConfig] = &store.connections;
    match cmd {
        Command::Connections { .. } | Command::Mcp(_) => unreachable!("handled above"),
        Command::Schemas { conn, .. } => {
            let mut w = Work::open(&paths, &store, peers, &conn, &mut *err).await?;
            let s = w
                .bounded(|s| Box::pin(async move { run::list_schemas(s).await }))
                .await?;
            render::schemas(out, f, &s).map_err(io_error)
        }
        Command::Tables { conn, schema, .. } => {
            let mut w = Work::open(&paths, &store, peers, &conn, &mut *err).await?;
            let t = w
                .bounded(move |s| {
                    Box::pin(async move {
                        let schema = match schema {
                            Some(x) => x,
                            None => run::default_schema(s).await?,
                        };
                        run::list_tables(s, &schema).await
                    })
                })
                .await?;
            render::tables(out, f, &t).map_err(io_error)
        }
        Command::Describe { conn, table, .. } => {
            let mut w = Work::open(&paths, &store, peers, &conn, &mut *err).await?;
            let lang = Language::for_kind(w.target.cfg.kind);
            let d = w
                .bounded(move |s| {
                    Box::pin(async move {
                        let (schema, name) = run::split_name(lang, &table);
                        let schema = match schema {
                            Some(x) => x.to_owned(),
                            None => run::default_schema(s).await?,
                        };
                        run::describe(s, &schema, name).await
                    })
                })
                .await?;
            render::describe(out, f, &d).map_err(io_error)
        }
        Command::Query {
            conn,
            sql,
            limit,
            write,
            allow_production,
            ..
        } => {
            let sql = read_sql(&sql)?;
            let (target, ctx) = prepare(&paths, &store, peers, &conn, &mut *err)?;
            let query = Query {
                paths: &paths,
                peers,
                target: &target,
                ctx: &ctx,
                database: conn.database,
                sql: &sql,
                flags: WriteFlags {
                    write,
                    allow_production,
                },
                limit,
                timeout: conn.timeout,
            };
            query.run(f, out, err).await
        }
    }
}

/// One `query` on a connection ready to open.
struct Query<'a> {
    paths: &'a AppPaths,
    peers: &'a [ConnectionConfig],
    target: &'a Target,
    ctx: &'a ConnectContext,
    /// `-d`.
    database: Option<String>,
    sql: &'a str,
    flags: WriteFlags,
    limit: Option<usize>,
    timeout: Duration,
}

impl Query<'_> {
    /// Decides whether the statement may run, runs it, records it in the history and prints
    /// its result.
    async fn run(
        self,
        f: OutFormat,
        out: &mut dyn Write,
        err: &mut dyn Write,
    ) -> Result<(), CliError> {
        let Query {
            paths,
            peers,
            target,
            ctx,
            database,
            sql,
            flags,
            limit,
            timeout,
        } = self;
        let lang = Language::for_kind(target.cfg.kind);
        let production = target.cfg.production;
        let plan = access::decide_in(lang, sql, production, flags)?;
        let at = Timestamp::now();
        let started = Instant::now();
        let result = run::run_query(
            target,
            database.as_deref(),
            ctx,
            sql,
            plan,
            limit,
            started + timeout,
            interrupted(),
        )
        .await
        .map_err(|e| explain(access::refused(e, production, flags), target, peers));
        let entry = history_entry(
            target,
            database,
            sql,
            at,
            started.elapsed(),
            &result,
            RunSource::Cli,
        );
        if let Err(e) = record(paths, entry).await {
            let _ = writeln!(err, "databasetui: warning: could not record history: {e}");
        }
        render::query(out, err, f, &result?, limit, lang).map_err(io_error)
    }
}

/// Reads `connections.toml` (a missing file is an empty list).
pub(crate) fn load_store(paths: &AppPaths) -> Result<ConnectionStore, CliError> {
    ConnectionStore::load(paths.config_dir.join("connections.toml"))
        .map_err(|e| CliError::new(ErrorCode::Connection, format!("{e:#}")))
}

/// The SQL of `query`.
fn read_sql(src: &SqlSource) -> Result<String, CliError> {
    match src {
        SqlSource::Arg(s) => Ok(s.clone()),
        SqlSource::Stdin => {
            if io::stdin().is_terminal() {
                return Err(CliError::new(
                    ErrorCode::Usage,
                    "'-' reads the SQL from standard input, which is a terminal here",
                )
                .with_hint("Pipe the SQL in, or pass it as an argument."));
            }
            let mut s = String::new();
            io::stdin().read_to_string(&mut s).map_err(|e| {
                CliError::new(ErrorCode::Usage, format!("cannot read standard input: {e}"))
            })?;
            Ok(s)
        }
        SqlSource::File(p) => std::fs::read_to_string(p).map_err(|e| {
            CliError::new(
                ErrorCode::Usage,
                format!("cannot read '{}': {e}", p.display()),
            )
        }),
    }
}

/// The saved connections `connections` lists: all, or those of `group`
/// (any case; an error when no connection is in it).
fn connections_in(
    conns: &[ConnectionConfig],
    group: Option<&str>,
) -> Result<Vec<ConnectionConfig>, CliError> {
    let Some(g) = group else {
        return Ok(conns.to_vec());
    };
    target::check_group(conns, g)?;
    let key = group_key(g);
    Ok(conns.iter().filter(|c| c.in_group(&key)).cloned().collect())
}

/// The first line of standard input (for `--password-stdin`).
fn read_password_line() -> Result<String, CliError> {
    if io::stdin().is_terminal() {
        return Err(CliError::new(
            ErrorCode::Usage,
            "--password-stdin reads the password from standard input, which is a terminal here",
        )
        .with_hint("Pipe it in: printf '%s\\n' \"$PASSWORD\" | databasetui ..."));
    }
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| CliError::new(ErrorCode::Usage, format!("cannot read standard input: {e}")))?;
    let trimmed = line.trim_end_matches(['\n', '\r']);
    Ok(trimmed.to_owned())
}

/// The target of `conn`, with its password put where the connection will
/// find it, and the connection context. A MongoDB target reads `[mongodb]`
/// from `config.toml`, writing its warnings to `err`; other targets never
/// read it.
fn prepare(
    paths: &AppPaths,
    store: &ConnectionStore,
    peers: &[ConnectionConfig],
    conn: &ConnArgs,
    err: &mut dyn Write,
) -> Result<(Target, ConnectContext), CliError> {
    let mut target = match &conn.target {
        TargetSpec::Saved(key) => {
            let cfg = target::find_saved(&store.connections, key, conn.group.as_deref())?;
            Target {
                cfg: cfg.clone(),
                ad_hoc: false,
            }
        }
        TargetSpec::Url { url, production } => Target {
            cfg: target::parse_url(url, *production)?,
            ad_hoc: true,
        },
    };
    let stdin_line = if conn.password_stdin {
        Some(read_password_line()?)
    } else {
        None
    };
    let secret = match password::resolve(&target, peers, stdin_line, &process_env) {
        Ok(s) => s,
        // An ad-hoc connection may need no password (trust, peer): try
        // without one; a refusal then says which variable to set.
        Err(e) if target.ad_hoc && e.code == ErrorCode::PasswordRequired => {
            if let ConnectionParams::Network { password, .. } = &mut target.cfg.params {
                *password = PasswordMode::None;
            }
            None
        }
        Err(e) => return Err(e),
    };
    let secrets = Secrets::new(Arc::new(KeyringStore::new()));
    if let Some(s) = secret {
        secrets.remember(&target.cfg.id, s);
    }
    let mut ctx = ConnectContext::headless(secrets, Tunnels::new(SshEnv::from_process()));
    if target.cfg.kind == DriverKind::Mongodb {
        ctx.mongo = headless::mongo_settings(&paths.config_dir, err);
    }
    Ok((target, ctx))
}

/// A variable of the process environment, `None` when unset or empty.
fn process_env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

/// Puts the password of a saved connection where its session will find
/// it: from `DATABASETUI_PASSWORD_<NAME>` into `secrets`, or nothing when
/// the keyring holds it (the MCP server, which has no standard input to
/// read one from).
pub(crate) fn resolve_secret(
    target: &Target,
    peers: &[ConnectionConfig],
    secrets: &Secrets,
) -> Result<(), CliError> {
    if let Some(s) = password::resolve(target, peers, None, &process_env)? {
        secrets.remember(&target.cfg.id, s);
    }
    Ok(())
}

/// Adds what to do to errors the CLI user can act on.
fn explain(e: CliError, target: &Target, peers: &[ConnectionConfig]) -> CliError {
    match e.code {
        ErrorCode::PasswordRequired => password::missing(target, peers),
        ErrorCode::Connection if target.ad_hoc && e.hint.is_none() => e.with_hint(format!(
            "If the server needs a password, set {} or pass --password-stdin.",
            password::URL_PASSWORD_VAR
        )),
        ErrorCode::Ssh if e.hint.is_none() => e.with_hint(
            "The CLI answers no SSH questions: use ssh-agent or a key without a passphrase, \
             and a host already in known_hosts.",
        ),
        _ => e,
    }
}

/// Resolves when Ctrl+C is pressed (never, if the signal cannot be
/// watched).
async fn interrupted() {
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

type BoxFut<'a, T> = std::pin::Pin<Box<dyn Future<Output = Result<T, CliError>> + 'a>>;

/// A connected structure lookup, bounded by `--timeout` and Ctrl+C.
struct Work {
    target: Target,
    peers: Vec<ConnectionConfig>,
    session: Box<dyn crate::db::Session>,
    deadline: Instant,
}

impl Work {
    async fn open(
        paths: &AppPaths,
        store: &ConnectionStore,
        peers: &[ConnectionConfig],
        conn: &ConnArgs,
        err: &mut dyn Write,
    ) -> Result<Work, CliError> {
        let (target, ctx) = prepare(paths, store, peers, conn, err)?;
        let deadline = Instant::now() + conn.timeout;
        let connect = run::connect(&target, conn.database.as_deref(), &ctx, conn.timeout, true);
        let session = tokio::select! {
            biased;
            _ = interrupted() => return Err(CliError::new(ErrorCode::Interrupted, "Interrupted.")),
            s = connect => s.map_err(|e| explain(e, &target, peers))?,
        };
        Ok(Work {
            target,
            peers: peers.to_vec(),
            session,
            deadline,
        })
    }

    async fn bounded<T>(
        &mut self,
        f: impl for<'a> FnOnce(&'a mut dyn crate::db::Session) -> BoxFut<'a, T>,
    ) -> Result<T, CliError> {
        let deadline = self.deadline;
        let res = tokio::select! {
            biased;
            _ = interrupted() => Err(CliError::new(ErrorCode::Interrupted, "Interrupted.")),
            _ = tokio::time::sleep_until(deadline) => Err(CliError::new(ErrorCode::Timeout, "Timed out.")
                .with_hint("Raise --timeout (seconds).")),
            r = f(self.session.as_mut()) => r,
        };
        res.map_err(|e| explain(e, &self.target, &self.peers))
    }
}

/// The history entry of a `query` run (also of one that failed). Its time is the one the result
/// says; `elapsed`, how long the whole call took, is for one that failed, which says none.
pub(crate) fn history_entry(
    target: &Target,
    database: Option<String>,
    sql: &str,
    at: Timestamp,
    elapsed: Duration,
    result: &Result<QueryOutcome, CliError>,
    source: RunSource,
) -> NewEntry {
    let lang = Language::for_kind(target.cfg.kind);
    let elapsed = result.as_ref().map_or(elapsed, |o| o.elapsed);
    let (kind, status, rows, partial, error) = match result {
        Ok(o) => (
            o.summary.kind,
            RunStatus::Ok,
            if o.columns.is_empty() {
                o.summary.rows_affected
            } else {
                Some(o.rows.len() as u64)
            },
            o.truncated,
            None,
        ),
        Err(e) => (
            e.kind.unwrap_or_else(|| classify(sql, lang)),
            match e.code {
                ErrorCode::Timeout | ErrorCode::Interrupted => RunStatus::Cancelled,
                _ => RunStatus::Error,
            },
            None,
            false,
            Some(history_error(e)),
        ),
    };
    NewEntry {
        at,
        connection_id: target.cfg.id.clone(),
        connection_name: target.cfg.name.clone(),
        sql: sql.to_owned(),
        kind,
        status,
        rows,
        partial,
        duration_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
        error,
        tab_key: None,
        stmt_offset: None,
        error_pos: None,
        database,
        source,
    }
}

/// The error text the history keeps: the message, which says so when what a script wrote may
/// have stayed.
fn history_error(e: &CliError) -> String {
    if e.may_have_stayed() {
        may_have_stayed(&e.message)
    } else {
        e.message.clone()
    }
}

/// Appends `entry` to the TUI's history file.
pub(crate) async fn record(paths: &AppPaths, entry: NewEntry) -> anyhow::Result<()> {
    let path: &Path = &paths.data_dir.join("history.sqlite");
    let mut store = HistoryStore::open(path, HISTORY_CAP).await?;
    store.append(entry).await?;
    store.close().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{MongoParams, TlsMode, TxDefault};
    use crate::db::testing::{fake_mongo_config, register_fake_docs, FakeDocs};
    use crate::secrets::MemorySecretStore;

    /// The history of a failed MongoDB script: the kind of what it sent, and on the first
    /// line, the one the Output panel shows, that something may have stayed.
    #[test]
    fn history_says_what_a_failed_script_may_have_left() {
        use crate::db::types::StatementKind::{Insert, Select};
        let note = i18n::tr(i18n::Msg::HistoryMayHaveStayed);
        let target = mongo_target("fake://cli-history", false);
        let entry = |e: CliError| {
            let script = "db.c.insertOne({})";
            let failed = Err(e);
            history_entry(
                &target,
                None,
                script,
                Timestamp::now(),
                Duration::ZERO,
                &failed,
                RunSource::Cli,
            )
        };
        let error = |code, kind, atomic, stayed| {
            CliError::new(code, "first\nsecond")
                .with_kind(kind)
                .with_atomic(atomic)
                .with_stayed(stayed)
        };
        let noted = format!("first{note}\nsecond");
        for (code, kind, atomic, stayed, stored_kind, stored) in [
            // Something ran outside a transaction.
            (
                ErrorCode::Database,
                Some(Insert),
                Some(false),
                true,
                Insert,
                noted.as_str(),
            ),
            // The one write, outside a transaction, changed nothing.
            (
                ErrorCode::Database,
                Some(Insert),
                Some(false),
                false,
                Insert,
                "first\nsecond",
            ),
            // A commit without an answer.
            (
                ErrorCode::Database,
                Some(Insert),
                None,
                true,
                Insert,
                noted.as_str(),
            ),
            (
                ErrorCode::Timeout,
                Some(Insert),
                Some(false),
                true,
                Insert,
                noted.as_str(),
            ),
            // All undone.
            (
                ErrorCode::Database,
                Some(Insert),
                Some(true),
                false,
                Insert,
                "first\nsecond",
            ),
            // Nothing was sent.
            (
                ErrorCode::ReadOnly,
                None,
                None,
                false,
                Select,
                "first\nsecond",
            ),
        ] {
            let got = entry(error(code, kind, atomic, stayed));
            assert_eq!(
                (got.kind, got.error.as_deref()),
                (stored_kind, Some(stored)),
                "{code:?} {kind:?} {atomic:?} {stayed}"
            );
        }
    }

    fn conn(name: &str, group: Option<&str>) -> ConnectionConfig {
        ConnectionConfig {
            id: name.into(),
            name: name.into(),
            group: group.map(str::to_owned),
            kind: DriverKind::Postgres,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: "h".into(),
                port: 5432,
                user: "u".into(),
                database: None,
                password: PasswordMode::Keyring,
                tls: TlsMode::Prefer,
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        }
    }

    #[test]
    fn connections_of_a_group() {
        let all = vec![
            conn("a", Some("Vebi")),
            conn("b", None),
            conn("c", Some("vebi")),
        ];
        let names = |v: Vec<ConnectionConfig>| v.into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(
            names(connections_in(&all, Some("VEBI")).unwrap()),
            ["a", "c"]
        );
        assert_eq!(names(connections_in(&all, None).unwrap()), ["a", "b", "c"]);
        let e = connections_in(&all, Some("nada")).unwrap_err();
        assert_eq!(e.code, ErrorCode::Connection);
        assert_eq!(e.message, "No connection group named 'nada'.");
    }

    /// A MongoDB connection to the fake document server at `host`, on database `loja`.
    fn mongo_target(host: &str, production: bool) -> Target {
        let mut cfg = fake_mongo_config(host);
        cfg.production = production;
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

    /// `query` against a fake server, as `dispatch` runs it: the exit code, standard output
    /// and standard error, the error printed as `run` prints it.
    async fn query_in(
        f: OutFormat,
        target: &Target,
        flags: WriteFlags,
        script: &str,
    ) -> (i32, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let ctx = headless();
        let query = Query {
            paths: &paths,
            peers: &[],
            target,
            ctx: &ctx,
            database: None,
            sql: script,
            flags,
            limit: None,
            timeout: Duration::from_secs(30),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = match query.run(f, &mut out, &mut err).await {
            Ok(()) => 0,
            Err(e) => {
                render::error(&mut out, &mut err, f, &e).unwrap();
                e.code.exit_code()
            }
        };
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    /// The history has the time the result says: the query's, not the cancel's after it.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_history_has_the_time_of_the_result() {
        let host = "fake://cli-cut-time";
        let docs = (0..5000).map(|i| bson::doc! {"_id": i}).collect();
        let fake = FakeDocs::new(host).collection("loja", "c", docs);
        register_fake_docs(fake.kill_ops_after("never"));
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let target = mongo_target(host, false);
        let query = Query {
            paths: &paths,
            peers: &[],
            target: &target,
            ctx: &headless(),
            database: None,
            sql: "db.c.find()",
            flags: WriteFlags::default(),
            limit: Some(1),
            timeout: Duration::from_secs(2),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let started = Instant::now();
        query
            .run(OutFormat::Json, &mut out, &mut err)
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_secs(2));
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        let path = dir.path().join("history.sqlite");
        let mut store = HistoryStore::open(&path, HISTORY_CAP).await.unwrap();
        let entries = store.recent(1).await.unwrap();
        assert_eq!(v["elapsed_ms"], entries[0].duration_ms, "{v}");
    }

    /// Paths of their own in `dir`.
    fn paths_in(dir: &Path) -> AppPaths {
        AppPaths {
            config_dir: dir.join("config"),
            data_dir: dir.to_owned(),
            workspace_dir: dir.join("workspace"),
        }
    }

    fn headless() -> ConnectContext {
        ConnectContext::headless(
            Secrets::new(Arc::new(MemorySecretStore::new())),
            Tunnels::new(SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"))),
        )
    }

    /// [`query_in`] JSON: everything is on standard output.
    async fn mongo_query(
        target: &Target,
        flags: WriteFlags,
        script: &str,
    ) -> (i32, serde_json::Value) {
        let (code, out, err) = query_in(OutFormat::Json, target, flags, script).await;
        assert_eq!(err, "");
        (code, serde_json::from_str(&out).unwrap())
    }

    const WRITE: WriteFlags = WriteFlags {
        write: true,
        allow_production: false,
    };
    const BOTH: WriteFlags = WriteFlags {
        write: true,
        allow_production: true,
    };

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_write_on_production_needs_allow_production() {
        let host = "fake://cli-production";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set());
        let target = mongo_target(host, true);
        let script = "db.c.insertOne({_id: 1})";
        let (code, v) = mongo_query(&target, WRITE, script).await;
        assert_eq!(
            (code, v["error"]["code"].as_str()),
            (3, Some("production")),
            "{v}"
        );
        assert!(
            v["error"]["hint"]
                .as_str()
                .unwrap()
                .contains("--allow-production"),
            "{v}"
        );
        assert!(v["error"].get("atomic").is_none(), "{v}");
        assert!(srv.docs("loja", "c").is_empty());
        // The same exit code as SQL's refusal.
        let sql = access::decide(
            "insert into t values (1)",
            crate::sql::Dialect::Postgres,
            true,
            WRITE,
        )
        .unwrap_err();
        assert_eq!((sql.code.as_str(), sql.code.exit_code()), ("production", 3));
        let (code, v) = mongo_query(&target, BOTH, script).await;
        assert_eq!((code, &v["atomic"]), (0, &serde_json::json!(true)), "{v}");
        assert_eq!(v["rows_affected"], 1);
        assert_eq!(srv.docs("loja", "c").len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_refusals_have_sql_codes() {
        let host = "fake://cli-refusals";
        register_fake_docs(FakeDocs::new(host));
        let none = WriteFlags::default();
        for (production, flags, script, code) in [
            (false, none, "db.c.insertOne({})", "read_only"),
            (true, none, "db.c.insertOne({})", "read_only"),
            (true, BOTH, "db.c.drop()", "destructive"),
            (false, WRITE, "db.adminCommand({shutdown: 1})", "rejected"),
        ] {
            let (exit, v) = mongo_query(&mongo_target(host, production), flags, script).await;
            assert_eq!(
                (exit, v["error"]["code"].as_str()),
                (3, Some(code)),
                "{script} {v}"
            );
        }
    }

    /// The write of `query --help`, on a server without transactions.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_write_without_transactions_says_not_atomic() {
        let host = "fake://cli-alone";
        let srv = register_fake_docs(FakeDocs::new(host).collection(
            "loja",
            "orders",
            vec![bson::doc! {"_id": 1, "status": "new"}],
        ));
        let target = mongo_target(host, false);
        let script = r#"db.orders.updateOne({_id: 1}, {$set: {status: "paid"}})"#;
        let (code, v) = mongo_query(&target, WRITE, script).await;
        assert_eq!((code, &v["atomic"]), (0, &serde_json::json!(false)), "{v}");
        assert_eq!(
            srv.docs("loja", "orders"),
            [bson::doc! {"_id": 1, "status": "paid"}]
        );
        let (code, v) = mongo_query(
            &target,
            WRITE,
            "db.orders.insertOne({_id: 2}); db.orders.insertOne({_id: 2})",
        )
        .await;
        assert_eq!(
            (code, &v["error"]["atomic"]),
            (1, &serde_json::json!(false)),
            "{v}"
        );
        // In text it says what may have stayed, but not when nothing did.
        let stayed = "Some of what the script wrote before the error may have stayed.";
        for (script, said) in [
            ("db.orders.insertOne({_id: 1})", false),
            ("db.orders.insertOne({_id: 9}); nope()", true),
        ] {
            let (code, out, err) = query_in(OutFormat::Table, &target, WRITE, script).await;
            assert_eq!((code, out.as_str()), (1, ""), "{script}");
            assert_eq!(err.contains(stayed), said, "{script}: {err}");
        }
        // The table of a script that ends in a read.
        let script = "db.orders.insertOne({_id: 3})\ndb.orders.find({}, {_id: 1})";
        let (code, out, err) = query_in(OutFormat::Table, &target, WRITE, script).await;
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        assert!(
            out.lines().last().unwrap().starts_with("Note: not atomic:"),
            "{out}"
        );
    }

    /// The columns of the `SELECT`, in its order, in every format; a row without one of them
    /// has it too, as `null`.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_select_in_every_format() {
        let host = "fake://cli-select";
        let docs = vec![bson::doc! {"b": 1}, bson::doc! {"b": 2, "a": "x"}];
        register_fake_docs(FakeDocs::new(host).answer_aggregate("loja", "c", docs));
        let target = mongo_target(host, true);
        let flags = WriteFlags::default();
        let script = "const x = 1\nprint('oi')\nSELECT a, b FROM c";
        let (code, out, err) = query_in(OutFormat::Json, &target, flags, script).await;
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let rows = r#"[{"a":null,"b":1},{"a":"x","b":2}]"#;
        assert_eq!(v["rows"].to_string(), rows);
        assert_eq!(v["log"], serde_json::json!(["oi"]));
        let (code, out, err) = query_in(OutFormat::Csv, &target, flags, script).await;
        assert_eq!((code, err.as_str()), (0, "oi\n"), "{out}");
        assert_eq!(out.replace('\r', ""), "a,b\n,1\nx,2\n");
        let (code, out, _) = query_in(OutFormat::Table, &target, flags, script).await;
        assert_eq!(code, 0);
        let head = out.lines().nth(1).unwrap();
        assert!(head.find('a') < head.find('b'), "{out}");
        // `SELECT *` has what each document has.
        let (_, v) = mongo_query(&target, flags, "SELECT * FROM c").await;
        assert_eq!(v["rows"][0].to_string(), r#"{"b":1}"#);
    }

    /// The note goes where the log goes, and never among the rows.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_select_with_no_rows_says_why() {
        let host = "fake://cli-select-none";
        register_fake_docs(FakeDocs::new(host).answer_aggregate("loja", "c", vec![]));
        let target = mongo_target(host, false);
        let flags = WriteFlags::default();
        let sql = "SELECT a FROM c WHERE a = '2026-01-01'";
        let (code, v) = mongo_query(&target, flags, sql).await;
        assert_eq!((code, &v["rows"]), (0, &serde_json::json!([])), "{v}");
        let log = v["log"].as_array().unwrap();
        assert_eq!(log.len(), 1, "{v}");
        let (code, out, err) = query_in(OutFormat::Csv, &target, flags, sql).await;
        assert_eq!((code, out.trim_end()), (0, "a"));
        assert_eq!(err.trim_end(), log[0].as_str().unwrap());
    }

    /// `query --file` with a file that starts with a byte order mark.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_select_in_a_file_with_a_byte_order_mark() {
        let host = "fake://cli-select-mark";
        let docs = vec![bson::doc! {"a": 1}];
        register_fake_docs(FakeDocs::new(host).answer_aggregate("loja", "c", docs));
        let target = mongo_target(host, false);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.sql");
        let query = async |text: &str| {
            std::fs::write(&path, text).unwrap();
            let script = read_sql(&SqlSource::File(path.clone())).unwrap();
            mongo_query(&target, WriteFlags::default(), &script).await
        };
        let (code, v) = query("\u{feff}SELECT a FROM c;\n").await;
        assert_eq!(
            (code, v["rows"].to_string()),
            (0, r#"[{"a":1}]"#.into()),
            "{v}"
        );
        // The mark counts in the column, as any character before the statement.
        let sql = "SELECT a FROM c WHERE COUNT(*) > 1";
        let column = sql.find("COUNT").unwrap() + 1;
        for (text, column) in [(sql.into(), column), (format!("\u{feff}{sql}"), column + 1)] {
            let (code, v) = query(&text).await;
            let message = v["error"]["message"].as_str().unwrap();
            let end = format!("(line 1, column {column})");
            assert!(code == 1 && message.ends_with(&end), "{text:?}: {v}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_sql_that_is_not_a_select_is_refused() {
        let host = "fake://cli-other-sql";
        let srv = register_fake_docs(FakeDocs::new(host));
        let target = mongo_target(host, false);
        for (sql, word) in OTHER_SQL {
            let (code, v) = mongo_query(&target, WRITE, sql).await;
            assert_eq!((code, &v["error"]["code"]), (1, &"database".into()), "{v}");
            let message = v["error"]["message"].as_str().unwrap();
            let text = crate::mongo::sql::SqlErrorKind::OtherStatement(word).message();
            assert_eq!(message, format!("{text} (line 1, column 1)"));
            assert_eq!(v["error"].get("hint"), None, "{v}");
        }
        assert!(!srv.ops().iter().any(|op| op.contains("loja.c")));
    }

    const OTHER_SQL: [(&str, &str); 8] = [
        ("INSERT INTO c (a) VALUES (1)", "INSERT"),
        ("UPDATE c SET a = 1", "UPDATE"),
        ("DELETE FROM c", "DELETE"),
        ("CREATE TABLE c (a INT)", "CREATE"),
        ("DROP TABLE c", "DROP"),
        ("ALTER TABLE c ADD b INT", "ALTER"),
        ("TRUNCATE TABLE c", "TRUNCATE"),
        ("EXPLAIN SELECT a FROM c", "EXPLAIN"),
    ];
}
