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

use super::access::{plan, refused, Plan};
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
    /// Read by each call while it runs: who gets to write it has waited for all of them.
    pub running: Arc<tokio::sync::RwLock<()>>,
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

    /// `query` (`execute = false`) or `execute`. Only a write plan writes, on a
    /// session of its own; the cached ones are opened read-only.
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
        let plan = plan(&sql, lang, target.cfg.production, execute, &self.policy)?;
        let at = Timestamp::now();
        let started = Instant::now();
        let result: Result<QueryOutcome, CliError> = match plan {
            Plan::ReadOnly => {
                let sql = sql.clone();
                let ct = ct.clone();
                self.sessions
                    .with_read_unless(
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
                        |outcome| outcome.cancel_pending,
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
        .map_err(|e| {
            let e = refused(e, lang, target.cfg.production, execute, &self.policy);
            explain(e, &target, &v.connections)
        });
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
        let _running = self.running.read().await;
        Ok(self.run(call, context.ct).await.into())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::db::testing::{
        register_fake, register_fake_docs, FakeBehaviour, FakeDocs, FakeDocsServer, FakeExec,
        FakeServer,
    };
    use crate::db::types::{DriverKind, Value};
    use crate::db::ConnectContext;
    use crate::i18n::{trf, with_locale, Locale, Msg};
    use crate::output::{HistoryStore, HISTORY_CAP};
    use crate::secrets::{MemorySecretStore, Secrets};
    use crate::ssh::{SshEnv, Tunnels};
    use bson::doc;
    use serde_json::json;
    use std::path::Path;
    use tokio::sync::Notify;

    /// A server over a `connections.toml` with one MongoDB connection,
    /// `mongo`, to the fake document server at `host`.
    pub(crate) fn server(host: &str, write: bool) -> (tempfile::TempDir, Server) {
        server_on(host, write, false, false)
    }

    /// [`server`] with `--allow-production` and a connection marked `production`.
    fn server_on(
        host: &str,
        write: bool,
        allow_production: bool,
        production: bool,
    ) -> (tempfile::TempDir, Server) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::under(dir.path()).unwrap();
        std::fs::write(
            paths.config_dir.join("connections.toml"),
            format!(
                "[[connection]]\nid = \"m1\"\nname = \"mongo\"\nkind = \"mongodb\"\n\
                 host = \"{host}\"\nport = 27017\nuser = \"\"\npassword = \"none\"\n\
                 database = \"loja\"\nproduction = {production}\n"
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
                allow_production,
                max_rows: 1000,
            },
            paths,
            only: vec![],
            groups: vec![],
            group_names: vec![],
            timeout: Duration::from_secs(5),
            sessions: Arc::new(Sessions::new(ctx, super::super::IDLE)),
            running: Arc::default(),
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

    fn execute(script: &str) -> Call {
        Call::Execute {
            conn: conn("mongo"),
            sql: script.into(),
            limit: 10,
        }
    }

    async fn call(s: &Server, call: Call) -> Result<Json, CliError> {
        s.dispatch(call, CancellationToken::new()).await
    }

    /// Nothing on collection `loja.c`, or an administrative command, reached the server.
    #[track_caller]
    fn assert_untouched(srv: &FakeDocsServer) {
        assert!(
            srv.ops()
                .iter()
                .all(|op| !op.contains("loja.c") && !op.contains("shutdown")),
            "{:?}",
            srv.ops()
        );
    }

    /// The kind, status and source of each history entry, oldest first.
    async fn history(s: &Server) -> Vec<(String, String, String)> {
        use sqlx::{ConnectOptions, Connection};
        let mut c = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(s.paths.data_dir.join("history.sqlite"))
            .connect()
            .await
            .unwrap();
        let rows = sqlx::query_as("select kind, status, source from history order by id")
            .fetch_all(&mut c)
            .await
            .unwrap();
        c.close().await.unwrap();
        rows
    }

    /// A server with one PostgreSQL connection, `pg`, to a fake at `host` whose cancels wait
    /// for `hold`; `select n` has more rows than the run reads ahead, so a limit cancels it.
    fn sql_server(host: &str, hold: &Arc<Notify>) -> (tempfile::TempDir, Server, FakeServer) {
        let rows = (0..2000).map(|n| vec![Value::Int(n)]).collect();
        let columns = vec!["n".into()];
        let fake = register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new(host)
                .respond("select n", FakeExec::Rows { columns, rows })
                .cancel_hold(Arc::clone(hold)),
        );
        let (dir, s) = server(host, false);
        std::fs::write(
            s.paths.config_dir.join("connections.toml"),
            format!(
                "[[connection]]\nid = \"p1\"\nname = \"pg\"\nkind = \"postgres\"\n\
                 host = \"{host}\"\nport = 5432\nuser = \"u\"\npassword = \"none\"\n\
                 database = \"app\"\n"
            ),
        )
        .unwrap();
        (dir, s, fake)
    }

    fn first_rows(sql: &str) -> Call {
        Call::Query {
            conn: conn("pg"),
            sql: sql.into(),
            limit: 3,
        }
    }

    /// The cancel of a result cut at the limit is over before the kept session runs
    /// anything else: a late one would stop that.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_cancel_of_a_cut_result_is_waited_for() {
        let hold = Arc::new(Notify::new());
        let (_d, s, fake) = sql_server("fake://mcp-late-cancel", &hold);
        let release = async {
            // Longer than the call takes by itself, its history entry included.
            tokio::time::sleep(Duration::from_secs(1)).await;
            hold.notify_one();
        };
        let (v, ()) = tokio::join!(call(&s, first_rows("select n")), release);
        let v = v.unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 3, "{v}");
        assert_eq!(fake.cancels(), 1, "the call ended before its cancel");
        // The wait is not time the query took.
        assert!(v["elapsed_ms"].as_u64().unwrap() < 900, "{v}");
        let path = s.paths.data_dir.join("history.sqlite");
        let mut store = HistoryStore::open(&path, HISTORY_CAP).await.unwrap();
        let entries = store.recent(1).await.unwrap();
        assert_eq!(v["elapsed_ms"], entries[0].duration_ms, "{v}");
        store.close().await.unwrap();
        // Nothing to cancel, nothing to wait for; and the session is the same.
        let v = call(&s, first_rows("select 1")).await.unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!((fake.cancels(), s.sessions.opened()), (1, 1));
    }

    /// One that never ends takes the session with it, and not the rows.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancel_that_hangs_costs_the_session() {
        let hold = Arc::new(Notify::new());
        let (_d, mut s, fake) = sql_server("fake://mcp-stuck-cancel", &hold);
        s.timeout = Duration::from_millis(500);
        let v = call(&s, first_rows("select n")).await.unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 3, "{v}");
        let v = call(&s, first_rows("select 1")).await.unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(
            s.sessions.opened(),
            2,
            "the next call has a session of its own"
        );
        // The one given up on is not sent later either.
        hold.notify_one();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(fake.cancels(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_execute_writes() {
        let srv = register_fake_docs(FakeDocs::new("fake://mcp-write").replica_set().collection(
            "loja",
            "c",
            vec![],
        ));
        let (_d, s) = server("fake://mcp-write", true);
        let v = call(&s, execute("db.c.insertOne({_id: 1})")).await.unwrap();
        assert_eq!(v["atomic"], json!(true), "{v}");
        assert_eq!(v["rows_affected"], json!(1), "{v}");
        assert!(v["log"][0].as_str().unwrap().contains("insertedId"), "{v}");
        assert_eq!(srv.docs("loja", "c"), [doc! {"_id": 1}]);
        assert_eq!(s.sessions.opened(), 0, "a write has a session of its own");
        let v = call(&s, query("db.c.find()")).await.unwrap();
        assert_eq!(v["rows"], json!([{"_id": 1}]));
        assert_eq!(v.get("atomic"), None, "{v}");
        // The kept read session does not serve a write.
        call(&s, execute("db.c.insertOne({_id: 2})")).await.unwrap();
        assert_eq!(s.sessions.opened(), 1);
        assert_eq!(srv.docs("loja", "c").len(), 2);
        let v = call(&s, query("db.c.find()")).await.unwrap();
        assert_eq!(v["rows"], json!([{"_id": 1}, {"_id": 2}]));
        assert_eq!(s.sessions.opened(), 1, "the kept session sees both");
        let h = history(&s).await;
        let want = |kind: &str| (kind.to_owned(), "ok".to_owned(), "mcp".to_owned());
        let kinds = ["insert", "select", "insert", "select"];
        assert_eq!(h, kinds.map(want));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_query_never_writes() {
        let srv =
            register_fake_docs(FakeDocs::new("fake://mcp-query").collection("loja", "c", vec![]));
        for (write, hint) in [(true, "execute tool"), (false, "without --write")] {
            let (_d, s) = server_on("fake://mcp-query", write, write, false);
            for script in [
                "db.c.insertOne({a: 1})",
                "try { db.c.insertOne({a: 1}) } catch (e) { print('caught') }",
            ] {
                let e = call(&s, query(script)).await.unwrap_err();
                assert_eq!(e.code, ErrorCode::ReadOnly, "{e:?}");
                assert!(e.hint.as_deref().unwrap().contains(hint), "{e:?}");
                assert!(!e.hint.as_deref().unwrap().contains("again with"), "{e:?}");
                assert!(e.log.is_empty(), "{e:?}");
                assert_eq!(e.atomic, None);
            }
        }
        assert_untouched(&srv);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_execute_on_production() {
        let srv = register_fake_docs(FakeDocs::new("fake://mcp-prod").replica_set().collection(
            "loja",
            "c",
            vec![],
        ));
        let (_d, s) = server_on("fake://mcp-prod", true, false, true);
        for script in ["db.c.insertOne({})", "db.c.drop()"] {
            let e = call(&s, execute(script)).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::Production, "{e:?}");
            let hint = e.hint.as_deref().unwrap();
            assert!(hint.contains("start it with --allow-production"), "{hint}");
        }
        assert_untouched(&srv);

        let (_d, s) = server_on("fake://mcp-prod", true, true, true);
        for (script, code, hint) in [
            (
                "db.c.drop()",
                ErrorCode::Destructive,
                "never run on production through MCP",
            ),
            (
                "try { db.c.deleteMany({}) } catch (e) {}",
                ErrorCode::Destructive,
                "never run on production through MCP",
            ),
            (
                "db.adminCommand({shutdown: 1})",
                ErrorCode::Rejected,
                "never run through MCP",
            ),
        ] {
            let e = call(&s, execute(script)).await.unwrap_err();
            assert_eq!(e.code, code, "{e:?}");
            assert!(e.hint.as_deref().unwrap().contains(hint), "{e:?}");
        }
        assert_untouched(&srv);
        let v = call(&s, execute("db.c.insertOne({_id: 1})")).await.unwrap();
        assert_eq!(v["atomic"], json!(true), "{v}");
        assert_eq!(srv.docs("loja", "c").len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_administrative_is_refused_outside_production() {
        let srv = register_fake_docs(FakeDocs::new("fake://mcp-admin"));
        let (_d, s) = server("fake://mcp-admin", true);
        let e = call(&s, execute("db.adminCommand({shutdown: 1})"))
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Rejected, "{e:?}");
        assert!(e.hint.as_deref().unwrap().contains("through MCP"), "{e:?}");
        assert_untouched(&srv);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_error_says_atomic() {
        let script = "db.c.insertOne({_id: 1}); db.c.insertOne({_id: 1})";
        for (host, replica_set) in [("fake://mcp-atomic-tx", true), ("fake://mcp-alone", false)] {
            let mut docs = FakeDocs::new(host).collection("loja", "c", vec![]);
            if replica_set {
                docs = docs.replica_set();
            }
            let srv = register_fake_docs(docs);
            let (_d, s) = server(host, true);
            let r = s.run(execute(script), CancellationToken::new()).await;
            let v = r.structured_content.unwrap();
            assert_eq!(v["error"]["atomic"], json!(replica_set), "{v}");
            assert_eq!(srv.docs("loja", "c").len(), usize::from(!replica_set));
            let h = history(&s).await;
            let want = ("insert".to_owned(), "error".to_owned(), "mcp".to_owned());
            assert_eq!(h, [want]);
        }
    }

    /// The history of a write that changed nothing is a plain error, with a transaction or not.
    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_a_failed_write_that_left_nothing_is_a_plain_error() {
        let host = "fake://mcp-nothing-stayed";
        register_fake_docs(FakeDocs::new(host).collection("loja", "c", vec![doc! {"_id": 1}]));
        let (_d, s) = server(host, true);
        let e = call(&s, execute("db.c.insertOne({_id: 1})"))
            .await
            .unwrap_err();
        assert_eq!(e.atomic, Some(false));
        assert!(!e.may_have_stayed());
        let e = call(&s, execute("db.c.insertOne({_id: 2}); nope()"))
            .await
            .unwrap_err();
        assert!(e.may_have_stayed());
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

    /// A read, in a server that may not write too, with the columns that it names.
    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_select() {
        let host = "fake://mcp-select";
        let docs = vec![doc! {"b": 1}, doc! {"b": 2, "a": "x"}];
        register_fake_docs(FakeDocs::new(host).answer_aggregate("loja", "c", docs));
        for (write, production) in [(false, true), (true, false)] {
            let (_d, s) = server_on(host, write, write, production);
            let v = call(&s, query("SELECT a, b FROM c")).await.unwrap();
            let rows = r#"[{"a":null,"b":1},{"a":"x","b":2}]"#;
            assert_eq!(v["rows"].to_string(), rows);
            assert_eq!(v["columns"][0]["name"], "a", "{v}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mcp_mongo_sql_that_is_not_a_select_is_refused() {
        let host = "fake://mcp-other-sql";
        let srv = register_fake_docs(FakeDocs::new(host));
        let (_d, s) = server(host, true);
        for (sql, word) in [
            ("INSERT INTO c (a) VALUES (1)", "INSERT"),
            ("UPDATE c SET a = 1", "UPDATE"),
            ("DELETE FROM c", "DELETE"),
            ("CREATE TABLE c (a INT)", "CREATE"),
            ("DROP TABLE c", "DROP"),
            ("ALTER TABLE c ADD b INT", "ALTER"),
            ("TRUNCATE TABLE c", "TRUNCATE"),
            ("EXPLAIN SELECT a FROM c", "EXPLAIN"),
        ] {
            for tool in [query(sql), execute(sql)] {
                let e = call(&s, tool).await.unwrap_err();
                let text = crate::mongo::sql::SqlErrorKind::OtherStatement(word).message();
                assert_eq!(e.message, format!("{text} (line 1, column 1)"));
                assert_eq!(e.code, ErrorCode::Database);
            }
        }
        assert_untouched(&srv);
    }
}
