//! The MCP handler: lists the tools and runs a call through the access
//! rules, the session cache and the history (design §6–§10).

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::Value as Json;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::access::{plan, Plan};
use super::reply;
use super::sessions::Sessions;
use super::tools::{self, Call, Conn, Policy};
use crate::cli::exec::{history_entry, load_store, record, resolve_secret};
use crate::config::connections::{group_key, ConnectionConfig};
use crate::headless::password;
use crate::headless::run::{self, QueryOutcome};
use crate::headless::target::{check_group, find_saved, Target};
use crate::headless::{CliError, ErrorCode};
use crate::lang::Language;
use crate::output::RunSource;
use crate::paths::AppPaths;

/// The MCP server's state, shared by every call.
pub struct Server {
    /// What the server was started to allow.
    pub policy: Policy,
    /// Where `connections.toml` and the history are.
    pub paths: AppPaths,
    /// `--connections`, as connection ids (empty: every connection).
    pub only: Vec<String>,
    /// `--group`, as group keys (empty: every group). Applied to the file
    /// as it is at each call.
    pub groups: Vec<String>,
    /// The display names of `--group`'s groups, for the instructions.
    pub group_names: Vec<String>,
    /// `--timeout`.
    pub timeout: Duration,
    /// The read-only sessions.
    pub sessions: Arc<Sessions>,
}

/// The saved connections a call sees. They are also the peers of the
/// password variables: a connection the server does not show can neither
/// collide with them nor be named in a hint.
struct Visible {
    connections: Vec<ConnectionConfig>,
}

/// Adds what to do to errors the agent (or the user who configures the
/// server) can act on.
fn explain(e: CliError, target: &Target, peers: &[ConnectionConfig]) -> CliError {
    match e.code {
        ErrorCode::PasswordRequired => password::missing_for_mcp(target, peers),
        ErrorCode::Ssh if e.hint.is_none() => e.with_hint(
            "The MCP server answers no SSH questions: use ssh-agent or a key without a \
             passphrase, and a host already in known_hosts.",
        ),
        _ => e,
    }
}

/// The hints of a failed connection lookup, for an agent: it passes
/// `group` and calls `list_connections`, it has no command line.
fn lookup_hint(e: CliError) -> CliError {
    let hint = match e.code {
        ErrorCode::Usage => "Pass group, or the id from list_connections.",
        ErrorCode::Connection if e.message.starts_with("No connection group") => {
            "Call list_connections without group to see the groups."
        }
        _ => "Call list_connections to see the connections this server can use.",
    };
    e.with_hint(hint)
}

impl Server {
    fn visible(&self) -> Result<Visible, CliError> {
        let store = load_store(&self.paths)?;
        let connections = store
            .connections
            .into_iter()
            .filter(|c| self.only.is_empty() || self.only.contains(&c.id))
            .filter(|c| self.groups.is_empty() || self.groups.iter().any(|g| c.in_group(g)))
            .collect();
        Ok(Visible { connections })
    }

    /// The target of `conn`, with its password where the session will
    /// find it.
    fn target(&self, v: &Visible, conn: &Conn) -> Result<Target, CliError> {
        let cfg = find_saved(&v.connections, &conn.connection, conn.group.as_deref())
            .map_err(lookup_hint)?;
        let target = Target {
            cfg: cfg.clone(),
            ad_hoc: false,
        };
        resolve_secret(&target, &v.connections, &self.sessions.ctx().secrets)
            .map_err(|e| explain(e, &target, &v.connections))?;
        Ok(target)
    }

    async fn run(&self, call: Call, ct: CancellationToken) -> CallToolResult {
        match self.dispatch(call, ct).await {
            Ok(v) => reply::ok(v),
            Err(e) => reply::err(&e),
        }
    }

    async fn dispatch(&self, call: Call, ct: CancellationToken) -> Result<Json, CliError> {
        let deadline = Instant::now() + self.timeout;
        let v = self.visible()?;
        match call {
            Call::ListConnections { group } => {
                let shown: Vec<ConnectionConfig> = match group {
                    None => v.connections,
                    Some(g) => {
                        check_group(&v.connections, &g).map_err(lookup_hint)?;
                        let key = group_key(&g);
                        v.connections
                            .into_iter()
                            .filter(|c| c.in_group(&key))
                            .collect()
                    }
                };
                Ok(reply::connections(&shown, &self.policy))
            }
            Call::ListSchemas { conn } => {
                let t = self.target(&v, &conn)?;
                let s = self
                    .lookup(&t, &v, &conn, deadline, &ct, |s| {
                        Box::pin(async move { run::list_schemas(s).await })
                    })
                    .await?;
                Ok(reply::schemas(&s))
            }
            Call::ListTables { conn, schema } => {
                let t = self.target(&v, &conn)?;
                let tables = self
                    .lookup(&t, &v, &conn, deadline, &ct, move |s| {
                        let schema = schema.clone();
                        Box::pin(async move {
                            let schema = match schema {
                                Some(x) => x,
                                None => run::default_schema(s).await?,
                            };
                            run::list_tables(s, &schema).await
                        })
                    })
                    .await?;
                Ok(reply::tables(&tables))
            }
            Call::Describe {
                conn,
                table,
                schema,
            } => {
                let t = self.target(&v, &conn)?;
                let lang = Language::for_kind(t.cfg.kind);
                let d = self
                    .lookup(&t, &v, &conn, deadline, &ct, move |s| {
                        let (schema, table) = match &schema {
                            Some(x) => (Some(x.clone()), table.clone()),
                            None => {
                                let (sc, tb) = run::split_name(lang, &table);
                                (sc.map(str::to_owned), tb.to_owned())
                            }
                        };
                        Box::pin(async move {
                            let schema = match schema {
                                Some(x) => x,
                                None => run::default_schema(s).await?,
                            };
                            run::describe(s, &schema, &table).await
                        })
                    })
                    .await?;
                Ok(reply::describe(&d))
            }
            Call::Query { conn, sql, limit } => {
                self.statement(&v, &conn, sql, limit, false, deadline, &ct)
                    .await
            }
            Call::Execute { conn, sql, limit } => {
                self.statement(&v, &conn, sql, limit, true, deadline, &ct)
                    .await
            }
        }
    }

    /// A structure lookup on the cached read-only session, bounded by the
    /// deadline and the cancel.
    async fn lookup<T: Send + 'static>(
        &self,
        target: &Target,
        v: &Visible,
        conn: &Conn,
        deadline: Instant,
        ct: &CancellationToken,
        mut f: impl for<'a> FnMut(&'a mut dyn crate::db::Session) -> super::sessions::BoxFut<'a, T>,
    ) -> Result<T, CliError> {
        let r = self
            .sessions
            .with_read(
                target,
                conn.database.as_deref(),
                deadline,
                ct.clone().cancelled_owned(),
                |s| {
                    let work = f(s);
                    let ct = ct.clone();
                    Box::pin(async move {
                        tokio::select! {
                            biased;
                            _ = ct.cancelled() => Err(CliError::new(ErrorCode::Interrupted, "Interrupted.")),
                            _ = tokio::time::sleep_until(deadline) => Err(CliError::new(ErrorCode::Timeout, "Timed out.")
                                .with_hint("The server's --timeout limits each call.")),
                            r = work => r,
                        }
                    })
                },
            )
            .await;
        r.map_err(|e| explain(e, target, &v.connections))
    }

    /// `query` (`execute = false`) or `execute`, which only reads on
    /// MongoDB.
    #[allow(clippy::too_many_arguments)]
    async fn statement(
        &self,
        v: &Visible,
        conn: &Conn,
        sql: String,
        limit: usize,
        execute: bool,
        deadline: Instant,
        ct: &CancellationToken,
    ) -> Result<Json, CliError> {
        let target = self.target(v, conn)?;
        let kind = target.cfg.kind;
        let lang = Language::for_kind(kind);
        // MongoDB always plans read-only: it runs on the cached session.
        let plan = plan(&sql, lang, target.cfg.production, execute, &self.policy)?;
        let at = Timestamp::now();
        let started = Instant::now();
        let result: Result<QueryOutcome, CliError> = match plan {
            Plan::ReadOnly => {
                let sql = sql.clone();
                let ct = ct.clone();
                self.sessions
                    .with_read(
                        &target,
                        conn.database.as_deref(),
                        deadline,
                        ct.clone().cancelled_owned(),
                        move |s| {
                            let sql = sql.clone();
                            let ct = ct.clone();
                            Box::pin(async move {
                                run::execute_on(
                                    s,
                                    kind,
                                    &sql,
                                    Plan::ReadOnly,
                                    Some(limit),
                                    deadline,
                                    ct.cancelled_owned(),
                                )
                                .await
                            })
                        },
                    )
                    .await
            }
            Plan::Write { .. } => {
                run::run_query(
                    &target,
                    conn.database.as_deref(),
                    self.sessions.ctx(),
                    &sql,
                    plan,
                    Some(limit),
                    deadline,
                    ct.clone().cancelled_owned(),
                )
                .await
            }
        }
        .map_err(|e| explain(e, &target, &v.connections));
        let entry = history_entry(
            &target,
            conn.database.clone(),
            &sql,
            at,
            started.elapsed(),
            &result,
            RunSource::Mcp,
        );
        if let Err(e) = record(&self.paths, entry).await {
            eprintln!("databasetui: warning: could not record history: {e}");
        }
        result.map(|o| reply::query(o, lang))
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "databasetui",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(tools::instructions(&self.policy, &self.group_names))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools::tools(&self.policy)))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let call = tools::parse(&request.name, request.arguments.as_ref(), &self.policy)
            .map_err(|m| ErrorData::invalid_params(m, None))?;
        Ok(self.run(call, context.ct).await.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::{register_fake_docs, FakeDocs};
    use crate::db::ConnectContext;
    use crate::i18n::{trf, with_locale, Locale, Msg};
    use crate::secrets::{MemorySecretStore, Secrets};
    use crate::ssh::{SshEnv, Tunnels};
    use bson::doc;
    use serde_json::json;
    use std::path::Path;

    /// A server over a `connections.toml` with one MongoDB connection,
    /// `mongo`, to the fake document server at `host`.
    fn server(host: &str, write: bool) -> (tempfile::TempDir, Server) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::under(dir.path()).unwrap();
        std::fs::write(
            paths.config_dir.join("connections.toml"),
            format!(
                "[[connection]]\nid = \"m1\"\nname = \"mongo\"\nkind = \"mongodb\"\n\
                 host = \"{host}\"\nport = 27017\nuser = \"\"\npassword = \"none\"\n\
                 database = \"loja\"\n"
            ),
        )
        .unwrap();
        let env = SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
        let ctx = ConnectContext::headless(
            Secrets::new(Arc::new(MemorySecretStore::new())),
            Tunnels::new(env),
        );
        let s = Server {
            policy: Policy {
                write,
                allow_production: false,
                max_rows: 1000,
            },
            paths,
            only: vec![],
            groups: vec![],
            group_names: vec![],
            timeout: Duration::from_secs(5),
            sessions: Arc::new(Sessions::new(ctx, super::super::IDLE)),
        };
        (dir, s)
    }

    fn conn(name: &str) -> Conn {
        Conn {
            connection: name.into(),
            database: None,
            group: None,
        }
    }

    fn query(script: &str) -> Call {
        Call::Query {
            conn: conn("mongo"),
            sql: script.into(),
            limit: 10,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_script_on_the_cached_session_is_fresh_each_call() {
        let _srv = register_fake_docs(FakeDocs::new("fake://mcp-fresh").collection(
            "loja",
            "c",
            vec![doc! {"_id": 1}],
        ));
        let (_d, s) = server("fake://mcp-fresh", false);
        let v = s
            .dispatch(
                query("var x = 1; use outro; print(db.getName())"),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        // `use` logs its own line, translated: the locale of lib tests is
        // process-wide, and whichever test runs first may set pt-BR.
        let log = v["log"].as_array().unwrap();
        assert_eq!(log.len(), 2, "{v}");
        assert_eq!(log[1], "outro");
        let switched =
            |l: Locale| with_locale(l, || trf(Msg::MongoSwitchedDb, &[("name", &"outro")]));
        assert!(
            log[0] == switched(Locale::En) || log[0] == switched(Locale::PtBr),
            "{v}"
        );
        let e = s
            .dispatch(query("x"), CancellationToken::new())
            .await
            .unwrap_err();
        assert!(e.message.contains("x is not defined"), "{e:?}");
        let v = s
            .dispatch(query("db.c.find()"), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(v["rows"], json!([{"_id": 1}]));
        assert_eq!(s.sessions.opened(), 1, "one cached session");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_execute_only_reads() {
        let srv =
            register_fake_docs(FakeDocs::new("fake://mcp-exec").collection("loja", "c", vec![]));
        let (_d, s) = server("fake://mcp-exec", true);
        let e = s
            .dispatch(
                Call::Execute {
                    conn: conn("mongo"),
                    sql: "db.c.insertOne({a: 1})".into(),
                    limit: 10,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert_eq!(
            e.hint.as_deref(),
            Some(crate::headless::error::MONGO_WRITES_LATER)
        );
        assert!(
            srv.ops().iter().all(|op| !op.contains("loja.c")),
            "{:?}",
            srv.ops()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_describe_takes_the_name_whole() {
        register_fake_docs(FakeDocs::new("fake://mcp-describe").collection(
            "outro",
            "a.b",
            vec![doc! {"_id": 1, "k": 2}],
        ));
        let (_d, s) = server("fake://mcp-describe", false);
        let v = s
            .dispatch(
                Call::Describe {
                    conn: conn("mongo"),
                    table: "a.b".into(),
                    schema: Some("outro".into()),
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(v["columns"].as_array().unwrap().len(), 2, "{v}");
        // Without schema, the database is the session's: never collection
        // `b` of a database `a`.
        let v = s
            .dispatch(
                Call::Describe {
                    conn: Conn {
                        connection: "mongo".into(),
                        database: Some("outro".into()),
                        group: None,
                    },
                    table: "a.b".into(),
                    schema: None,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(v["columns"].as_array().unwrap().len(), 2, "{v}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_infinite_loop_times_out_and_the_next_call_works() {
        register_fake_docs(FakeDocs::new("fake://mcp-loop"));
        let (_d, mut s) = server("fake://mcp-loop", false);
        s.timeout = Duration::from_secs(1);
        let e = s
            .dispatch(query("while (true) {}"), CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Timeout);
        s.timeout = Duration::from_secs(5);
        assert!(s
            .dispatch(query("1"), CancellationToken::new())
            .await
            .is_ok());
        assert_eq!(s.sessions.opened(), 2, "the timed-out session was replaced");
    }
}
