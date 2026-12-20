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
use crate::output::{HistoryStore, NewEntry, RunSource, RunStatus, HISTORY_CAP};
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
            let lang = Language::for_kind(target.cfg.kind);
            let plan = access::decide_in(
                lang,
                &sql,
                target.cfg.production,
                WriteFlags {
                    write,
                    allow_production,
                },
            )?;
            let at = Timestamp::now();
            let started = Instant::now();
            let result = run::run_query(
                &target,
                conn.database.as_deref(),
                &ctx,
                &sql,
                plan,
                limit,
                started + conn.timeout,
                interrupted(),
            )
            .await
            .map_err(|e| explain(e, &target, peers));
            let entry = history_entry(
                &target,
                conn.database.clone(),
                &sql,
                at,
                started.elapsed(),
                &result,
                RunSource::Cli,
            );
            if let Err(e) = record(&paths, entry).await {
                let _ = writeln!(err, "databasetui: warning: could not record history: {e}");
            }
            let outcome = result?;
            render::query(out, err, f, &outcome, limit, lang).map_err(io_error)
        }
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

/// The history entry of a `query` run (also of one that failed).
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
            classify(sql, lang),
            match e.code {
                ErrorCode::Timeout | ErrorCode::Interrupted => RunStatus::Cancelled,
                _ => RunStatus::Error,
            },
            None,
            false,
            Some(e.message.clone()),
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
    use crate::config::connections::{TlsMode, TxDefault};

    fn conn(name: &str, group: Option<&str>) -> ConnectionConfig {
        ConnectionConfig {
            id: name.into(),
            name: name.into(),
            group: group.map(str::to_owned),
            kind: DriverKind::Postgres,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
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
}
