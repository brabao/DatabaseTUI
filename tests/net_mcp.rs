//! The MCP server (`databasetui mcp`) against the servers of
//! `compose.yaml`: a query, the session kept open between calls, and a
//! write through `execute`. Skipped unless `DBTUI_IT=1` (run
//! `scripts/it.sh pg18 mysql84`, or any subset).

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use databasetui::db::types::DriverKind;
use serde_json::{json, Value};

use common::net::{enabled, running, Target, MY, PASSWORD, PG};

fn kind(t: &Target) -> &'static str {
    match t.kind {
        DriverKind::Postgres => "postgres",
        DriverKind::Mysql => "mysql",
        DriverKind::Mariadb => "mariadb",
        DriverKind::Sqlite | DriverKind::Clickhouse => unreachable!(),
    }
}

/// A running `databasetui mcp` with one saved connection `db` to `t`
/// (password from `DATABASETUI_PASSWORD_DB`), past the handshake.
struct Mcp {
    _dir: tempfile::TempDir,
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next_id: u64,
}

impl Mcp {
    fn start(t: &Target, args: &[&str]) -> Mcp {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("config")).unwrap();
        std::fs::write(
            dir.path().join("config/connections.toml"),
            format!(
                "[[connection]]\nid = \"db-id\"\nname = \"db\"\nkind = \"{}\"\nproduction = false\n\
                 host = \"127.0.0.1\"\nport = {}\nuser = \"dbtui\"\ndatabase = \"dbtui\"\npassword = \"keyring\"\n",
                kind(t),
                t.port
            ),
        )
        .unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_databasetui"))
            .arg("mcp")
            .args(args)
            .env("DATABASETUI_HOME", dir.path())
            .env("DATABASETUI_PASSWORD_DB", PASSWORD)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut m = Mcp {
            _dir: dir,
            child,
            stdin,
            lines: rx,
            next_id: 1,
        };
        m.request(
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "net-test", "version": "1"}
            }),
        );
        m.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        m
    }

    fn send(&mut self, v: Value) {
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("no response to {method}"));
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    }

    /// Calls a tool and returns its structured content (panics on any
    /// error).
    fn call(&mut self, name: &str, args: Value) -> Value {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        let result = &r["result"];
        assert_ne!(result["isError"], true, "{name}: {r}");
        assert!(result.is_object(), "{name}: {r}");
        result["structuredContent"].clone()
    }

    fn scalar(&mut self, sql: &str) -> Value {
        let v = self.call("query", json!({"connection": "db", "sql": sql}));
        v["rows"][0]["v"].clone()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn targets(list: &[Target]) -> Vec<Target> {
    if enabled() {
        running(list)
    } else {
        Vec::new()
    }
}

/// Two reads run on one session: the server's connection id is the same.
fn session_reused(t: &Target, id_sql: &str) {
    let mut m = Mcp::start(t, &[]);
    let first = m.scalar(id_sql);
    assert!(!first.is_null(), "{}", t.name);
    let tables = m.call("list_tables", json!({"connection": "db"}));
    assert!(tables["tables"].is_array(), "{}: {tables}", t.name);
    assert_eq!(m.scalar(id_sql), first, "{}", t.name);
}

/// `execute` creates, fills and drops a table; `query` reads it between.
fn execute_commits(t: &Target) {
    let name = format!("mcp_t_{}_{}", t.name, std::process::id());
    let mut m = Mcp::start(t, &["--write"]);
    let run = |m: &mut Mcp, sql: String| m.call("execute", json!({"connection": "db", "sql": sql}));
    run(&mut m, format!("create table {name} (id int primary key)"));
    let v = run(&mut m, format!("insert into {name} values (1), (2), (3)"));
    assert_eq!(v["rows_affected"], 3, "{}: {v}", t.name);
    assert_eq!(
        m.scalar(&format!("select count(*) as v from {name}")),
        3,
        "{}",
        t.name
    );
    let d = m.call("describe_table", json!({"connection": "db", "table": name}));
    assert_eq!(d["columns"][0]["name"], "id", "{}: {d}", t.name);
    run(&mut m, format!("drop table {name}"));
}

#[test]
fn pg_query_and_session_reuse() {
    for t in targets(&PG) {
        session_reused(&t, "select pg_backend_pid() as v");
    }
}

#[test]
fn pg_execute_commits() {
    for t in targets(&PG) {
        execute_commits(&t);
    }
}

#[test]
fn mysql_query_and_session_reuse() {
    for t in targets(&MY) {
        session_reused(&t, "select connection_id() as v");
    }
}

#[test]
fn mysql_execute_commits() {
    for t in targets(&MY) {
        execute_commits(&t);
    }
}
