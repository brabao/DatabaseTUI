//! `databasetui mcp`: the saved connections served to MCP clients over
//! standard input and output, on the same core as the CLI
//! ([`crate::headless`]). Design: `docs/superpowers/specs/2026-12-10-mcp-local-design.md`.

pub mod access;
pub mod reply;
pub mod server;
pub mod sessions;
pub mod tools;

use std::io::IsTerminal;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use rmcp::ServiceExt;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_util::sync::CancellationToken;

use crate::cli::exec::load_store;
use crate::cli::McpArgs;
use crate::config::connections::{group_key, ConnectionConfig};
use crate::db::ConnectContext;
use crate::headless;
use crate::headless::run::STOP_GRACE;
use crate::headless::target::{check_group, find_saved};
use crate::i18n::{self, Locale};
use crate::paths::AppPaths;
use crate::secrets::{KeyringStore, Secrets};
use crate::ssh::env::SshEnv;
use crate::ssh::Tunnels;

/// How long a cached session may stay unused before it is closed.
pub const IDLE: Duration = Duration::from_secs(600);

/// What `--group` and `--connections` leave the server (each empty: no
/// restriction).
struct Restriction {
    /// The group keys.
    groups: Vec<String>,
    /// Their display names.
    group_names: Vec<String>,
    /// The connection ids.
    only: Vec<String>,
}

/// The [`Restriction`] of `args` over `conns`. The names of
/// `--connections` are looked up inside the groups. `Err` is the message
/// of a usage error.
fn restriction(conns: &[ConnectionConfig], args: &McpArgs) -> Result<Restriction, String> {
    let mut keys = Vec::new();
    let mut names = Vec::new();
    for g in &args.groups {
        check_group(conns, g).map_err(|_| format!("--group: no connection group named '{g}'"))?;
        let key = group_key(g);
        if !keys.contains(&key) {
            let shown = conns
                .iter()
                .find(|c| c.in_group(&key))
                .and_then(|c| c.group.clone())
                .unwrap_or_else(|| g.clone());
            keys.push(key);
            names.push(shown);
        }
    }
    let scope: Vec<ConnectionConfig> = conns
        .iter()
        .filter(|c| keys.is_empty() || keys.iter().any(|k| c.in_group(k)))
        .cloned()
        .collect();
    let mut only = Vec::new();
    for name in &args.connections {
        match find_saved(&scope, name, None) {
            Ok(c) => only.push(c.id.clone()),
            Err(e) => return Err(format!("--connections: {}", e.message)),
        }
    }
    Ok(Restriction {
        groups: keys,
        group_names: names,
        only,
    })
}

/// How long the calls still running when the server has ended may take: a little longer than
/// the cancel of a statement and the rollback after it, each within [`STOP_GRACE`].
const LAST_CALLS: Duration = STOP_GRACE
    .saturating_mul(2)
    .saturating_add(Duration::from_secs(1));

/// The server's input, which cancels `ended` when it ends or fails.
struct Input<R> {
    from: R,
    ended: CancellationToken,
}

impl<R: AsyncRead + Unpin> AsyncRead for Input<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let read = Pin::new(&mut self.from).poll_read(cx, buf);
        let ended = match &read {
            Poll::Pending => false,
            Poll::Ready(Ok(())) => buf.filled().len() == before && buf.remaining() > 0,
            Poll::Ready(Err(_)) => true,
        };
        if ended {
            self.ended.cancel();
        }
        read
    }
}

/// Serves `server` over `input` and `output` until `input` ends. The calls running then are
/// cancelled, and waited for: ending the process first would leave what they run, and their
/// transactions, to the database server.
async fn serve<R, W>(server: server::Server, input: R, output: W) -> Result<(), String>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let running = server.running.clone();
    // The token of each call comes from this one.
    let ended = CancellationToken::new();
    let input = Input {
        from: input,
        ended: ended.clone(),
    };
    let service = server
        .serve_with_ct((input, output), ended)
        .await
        .map_err(|e| e.to_string())?;
    // It waits for the calls too, but only for a few seconds.
    let quit = service.waiting().await;
    let _ = tokio::time::timeout(LAST_CALLS, running.write()).await;
    quit.map(drop).map_err(|e| e.to_string())
}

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
    let Restriction {
        groups,
        group_names,
        only,
    } = match restriction(&store.connections, &args) {
        Ok(r) => r,
        Err(msg) => return fail(2, msg),
    };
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
        let mut ctx = ConnectContext::headless(
            Secrets::new(Arc::new(KeyringStore::new())),
            Tunnels::new(SshEnv::from_process()),
        );
        ctx.mongo = headless::mongo_settings(&paths.config_dir, &mut std::io::stderr());
        let server = server::Server {
            policy: tools::Policy {
                write: args.write,
                allow_production: args.allow_production,
                max_rows: args.max_rows,
            },
            paths,
            only,
            groups,
            group_names,
            timeout: args.timeout,
            sessions: Arc::new(sessions::Sessions::new(ctx, IDLE)),
            running: Arc::default(),
        };
        let (input, output) = rmcp::transport::stdio();
        match serve(server, input, output).await {
            Ok(()) => 0,
            Err(e) => fail(1, format!("MCP: {e}")),
        }
    });
    // A pending read of standard input would hold the runtime's shutdown.
    rt.shutdown_timeout(Duration::from_millis(100));
    code
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::{json, Value};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
    use tokio::task::JoinHandle;

    use super::*;
    use crate::db::testing::{register_fake_docs, FakeDocs, FakeDocsServer};

    /// A server on a transport of its own, past the handshake.
    struct Client {
        input: DuplexStream,
        output: tokio::io::Lines<BufReader<DuplexStream>>,
        served: JoinHandle<Result<(), String>>,
        running: Arc<tokio::sync::RwLock<()>>,
        _dir: tempfile::TempDir,
    }

    impl Client {
        async fn start(host: &str) -> Client {
            let (dir, server) = server::tests::server(host, true);
            let (input, theirs) = tokio::io::duplex(1 << 16);
            let (out, output) = tokio::io::duplex(1 << 16);
            let mut c = Client {
                input,
                output: BufReader::new(output).lines(),
                running: server.running.clone(),
                served: tokio::spawn(serve(server, theirs, out)),
                _dir: dir,
            };
            let hello = json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "t", "version": "1"},
            });
            c.request(0, "initialize", hello).await;
            c.output.next_line().await.unwrap().unwrap();
            c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .await;
            c
        }

        async fn send(&mut self, v: Value) {
            let line = format!("{v}\n");
            self.input.write_all(line.as_bytes()).await.unwrap();
        }

        async fn request(&mut self, id: u64, method: &str, params: Value) {
            self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
                .await;
        }

        /// Closes the input and waits for the server to end: how long it took.
        async fn finish(self) -> Duration {
            let started = Instant::now();
            drop(self.input);
            self.served.await.unwrap().unwrap();
            started.elapsed()
        }
    }

    /// Starts the script `js` with `execute` and waits for `last` to reach `fake`.
    async fn execute(c: &mut Client, fake: &FakeDocsServer, js: &str, last: &str) {
        let args = json!({"connection": "mongo", "script": js});
        c.request(
            1,
            "tools/call",
            json!({"name": "execute", "arguments": args}),
        )
        .await;
        let sent = async {
            while fake.ops().last().is_none_or(|op| op != last) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), sent)
            .await
            .expect("the script did not get there");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_end_of_the_input_undoes_what_runs() {
        let host = "fake://mcp-closed";
        let fake = FakeDocs::new(host).replica_set().hold_write("loja", "c", 2);
        let fake = register_fake_docs(fake);
        let mut c = Client::start(host).await;
        let js = "db.d.insertOne({_id: 1}); db.c.insertOne({_id: 1}); db.c.insertOne({_id: 2})";
        let held = async {
            execute(&mut c, &fake, js, "insertOne loja.c").await;
            while fake
                .ops()
                .iter()
                .filter(|op| *op == "insertOne loja.c")
                .count()
                < 2
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        held.await;
        let took = c.finish().await;
        assert_eq!(fake.ops().last().unwrap(), "abort");
        assert_eq!(fake.killed().len(), 1);
        assert!(fake.docs("loja", "d").is_empty());
        assert!(took < Duration::from_secs(3), "{took:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_rollback_is_waited_for() {
        let host = "fake://mcp-slow-rollback";
        let fake = FakeDocs::new(host).replica_set().hold_write("loja", "c", 1);
        let fake = register_fake_docs(fake.hold_abort());
        let mut c = Client::start(host).await;
        execute(
            &mut c,
            &fake,
            "db.c.insertOne({_id: 1})",
            "insertOne loja.c",
        )
        .await;
        let running = c.running.clone();
        let took = c.finish().await;
        assert!(running.try_write().is_ok(), "the call goes on");
        assert!(took >= STOP_GRACE && took < LAST_CALLS, "{took:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_a_call_the_end_of_the_input_is_the_end() {
        let host = "fake://mcp-idle-end";
        let fake = register_fake_docs(FakeDocs::new(host).replica_set());
        let mut c = Client::start(host).await;
        execute(&mut c, &fake, "db.c.insertOne({_id: 1})", "commit").await;
        c.output.next_line().await.unwrap().unwrap();
        let took = c.finish().await;
        assert!(took < Duration::from_millis(500), "{took:?}");
        assert_eq!(fake.docs("loja", "c").len(), 1);
    }
}
