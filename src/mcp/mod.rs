//! `databasetui mcp`: the saved connections served to MCP clients over
//! standard input and output, on the same core as the CLI
//! ([`crate::headless`]). Design: `docs/superpowers/specs/2026-12-10-mcp-local-design.md`.

pub mod access;
pub mod reply;
pub mod server;
pub mod sessions;
pub mod tools;

use std::io::IsTerminal;
use std::sync::Arc;
use std::time::Duration;

use rmcp::ServiceExt;

use crate::cli::exec::load_store;
use crate::cli::McpArgs;
use crate::db::ConnectContext;
use crate::headless::target::find_saved;
use crate::i18n::{self, Locale};
use crate::paths::AppPaths;
use crate::secrets::{KeyringStore, Secrets};
use crate::ssh::env::SshEnv;
use crate::ssh::Tunnels;

/// How long a cached session may stay unused before it is closed.
pub const IDLE: Duration = Duration::from_secs(600);

/// Runs the server until its input closes; returns the exit code.
pub fn run(args: McpArgs) -> i32 {
    i18n::init(Locale::En);
    let fail = |code: i32, msg: String| {
        eprintln!("databasetui: {msg}");
        code
    };
    let paths = match AppPaths::resolve() {
        Ok(p) => p,
        Err(e) => return fail(1, e.to_string()),
    };
    let store = match load_store(&paths) {
        Ok(s) => s,
        Err(e) => return fail(1, e.message),
    };
    let mut only = Vec::new();
    for name in &args.connections {
        match find_saved(&store.connections, name, None) {
            Ok(c) => only.push(c.id.clone()),
            Err(e) => return fail(2, format!("--connections: {}", e.message)),
        }
    }
    if std::io::stdin().is_terminal() {
        eprintln!(
            "databasetui: this is an MCP server: it reads JSON-RPC on standard input. Register \
             it in an MCP client instead (databasetui mcp --help). Ctrl+D ends it."
        );
    }
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => return fail(1, format!("cannot start the async runtime: {e}")),
    };
    let code = rt.block_on(async move {
        let ctx = ConnectContext::headless(
            Secrets::new(Arc::new(KeyringStore::new())),
            Tunnels::new(SshEnv::from_process()),
        );
        let server = server::Server {
            policy: tools::Policy {
                write: args.write,
                allow_production: args.allow_production,
                max_rows: args.max_rows,
            },
            paths,
            only,
            timeout: args.timeout,
            sessions: Arc::new(sessions::Sessions::new(ctx, IDLE)),
        };
        let service = match server.serve(rmcp::transport::stdio()).await {
            Ok(s) => s,
            Err(e) => return fail(1, format!("MCP: {e}")),
        };
        match service.waiting().await {
            Ok(_) => 0,
            Err(e) => fail(1, format!("MCP: {e}")),
        }
    });
    // A pending read of standard input would hold the runtime's shutdown.
    rt.shutdown_timeout(Duration::from_millis(100));
    code
}
