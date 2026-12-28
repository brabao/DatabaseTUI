//! The MCP server end to end: the real binary, a temporary
//! `DATABASETUI_HOME`, SQLite databases and JSON-RPC lines over its
//! standard input and output, as an MCP client speaks them.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};

/// A home with two saved SQLite connections: `demo` and `prod`
/// (`production = true`), each with a table `t (a integer primary key, b
/// text)` holding 5 rows.
struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Home {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join("config")).unwrap();
        let demo = dir.path().join("demo.db");
        let prod = dir.path().join("prod.db");
        make_db(&demo);
        make_db(&prod);
        let toml = format!(
            "[[connection]]\nid = \"d1\"\nname = \"demo\"\nkind = \"sqlite\"\nproduction = false\npath = {:?}\n\n\
             [[connection]]\nid = \"p1\"\nname = \"prod\"\nkind = \"sqlite\"\nproduction = true\npath = {:?}\n",
            demo.display().to_string(),
            prod.display().to_string()
        );
        std::fs::write(home.join("config").join("connections.toml"), toml).unwrap();
        Home { dir }
    }

    /// A home with `Produção` in group Gestcom (`gestcom.db`) and in
    /// group Vebi (`vebi.db`, which alone has a table `vebi_only`), and
    /// `demo` without a group.
    fn grouped() -> Home {
        let h = Home::new();
        let g = h.db("gestcom");
        let v = h.db("vebi");
        make_db(&g);
        make_db(&v);
        block(async {
            let mut c = SqliteConnectOptions::new()
                .filename(&v)
                .connect()
                .await
                .unwrap();
            sqlx::query("create table vebi_only (x integer)")
                .execute(&mut c)
                .await
                .unwrap();
            c.close().await.unwrap();
        });
        h.write_groups("Gestcom", "Vebi");
        h
    }

    /// Rewrites the connections of [`Home::grouped`] with these groups for
    /// `gestcom.db` and `vebi.db`.
    fn write_groups(&self, g: &str, v: &str) {
        let toml = format!(
            "[[connection]]\nid = \"g1\"\nname = \"Produção\"\ngroup = \"{g}\"\nkind = \"sqlite\"\npath = {:?}\n\n\
             [[connection]]\nid = \"v1\"\nname = \"Produção\"\ngroup = \"{v}\"\nkind = \"sqlite\"\npath = {:?}\n\n\
             [[connection]]\nid = \"d1\"\nname = \"demo\"\nkind = \"sqlite\"\npath = {:?}\n",
            self.db("gestcom").display().to_string(),
            self.db("vebi").display().to_string(),
            self.db("demo").display().to_string(),
        );
        std::fs::write(self.home().join("config").join("connections.toml"), toml).unwrap();
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn db(&self, name: &str) -> PathBuf {
        self.dir.path().join(format!("{name}.db"))
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_databasetui"));
        c.arg("mcp")
            .args(args)
            .env("DATABASETUI_HOME", self.home())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }
}

const MODERN: &str = "2026-07-28";

/// A running server and the lines it wrote.
struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: Vec<Value>,
    next_id: u64,
    /// `Some`: every request carries the 2026-07-28 `_meta`.
    modern: bool,
}

impl Mcp {
    /// Starts the server, without a handshake.
    fn spawn(h: &Home, args: &[&str]) -> Mcp {
        let mut child = h.command(args).spawn().unwrap();
        let stdin = child.stdin.take();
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
        Mcp {
            child,
            stdin,
            lines: rx,
            seen: Vec::new(),
            next_id: 1,
            modern: false,
        }
    }

    /// A server spoken to as a client of the `initialize` era.
    fn legacy(h: &Home, args: &[&str]) -> Mcp {
        let mut m = Mcp::spawn(h, args);
        let r = m.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"}
            }),
        );
        assert_eq!(r["result"]["serverInfo"]["name"], "databasetui", "{r}");
        m.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        m
    }

    /// A server spoken to as a 2026-07-28 client.
    fn modern(h: &Home, args: &[&str]) -> Mcp {
        let mut m = Mcp::spawn(h, args);
        m.modern = true;
        m
    }

    fn send(&mut self, v: Value) {
        let pipe = self.stdin.as_mut().unwrap();
        writeln!(pipe, "{v}").unwrap();
        pipe.flush().unwrap();
    }

    fn meta(&self, mut params: Value) -> Value {
        if self.modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": MODERN,
                "io.modelcontextprotocol/clientCapabilities": {}
            });
        }
        params
    }

    /// Sends a request and returns its id.
    fn start(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let params = self.meta(params);
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    /// The response to request `id`.
    fn wait(&mut self, id: u64, within: Duration) -> Option<Value> {
        let end = Instant::now() + within;
        loop {
            if let Some(pos) = self.seen.iter().position(|v| v["id"] == id) {
                return Some(self.seen.remove(pos));
            }
            let left = end.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    let v: Value = serde_json::from_str(&line)
                        .unwrap_or_else(|e| panic!("not JSON on stdout ({e}): {line}"));
                    assert_eq!(v["jsonrpc"], "2.0", "{line}");
                    self.seen.push(v);
                }
                Err(_) => return None,
            }
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.start(method, params);
        self.wait(id, Duration::from_secs(30))
            .unwrap_or_else(|| panic!("no response to {method}"))
    }

    /// Calls a tool and returns the `result` (panics on a protocol error).
    fn call(&mut self, name: &str, args: Value) -> Value {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        r.get("result")
            .cloned()
            .unwrap_or_else(|| panic!("protocol error calling {name}: {r}"))
    }

    fn tool_names(&mut self) -> Vec<String> {
        let r = self.request("tools/list", json!({}));
        r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Closes standard input and waits for the exit code.
    fn finish(mut self) -> Option<i32> {
        drop(self.stdin.take());
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            if Instant::now() > end {
                let _ = self.child.kill();
                panic!("the server did not exit when its input closed");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn block<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

fn make_db(p: &Path) {
    block(async {
        let mut c = SqliteConnectOptions::new()
            .filename(p)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        for sql in [
            "create table t (a integer primary key, b text)",
            "insert into t values (1,'x'),(2,'y'),(3,'z'),(4,'w'),(5,'v')",
        ] {
            sqlx::query(sql).execute(&mut c).await.unwrap();
        }
        c.close().await.unwrap();
    })
}

fn scalar(p: &Path, sql: &'static str) -> i64 {
    block(async {
        let mut c = SqliteConnectOptions::new()
            .filename(p)
            .connect()
            .await
            .unwrap();
        let n: i64 = sqlx::query_scalar(sql).fetch_one(&mut c).await.unwrap();
        c.close().await.unwrap();
        n
    })
}

/// The structured content of a successful tool result.
fn ok(r: &Value) -> &Value {
    assert_ne!(r["isError"], true, "tool error: {r}");
    &r["structuredContent"]
}

/// The `error` of a failed tool result.
fn tool_err(r: &Value) -> &Value {
    assert_eq!(r["isError"], true, "expected a tool error: {r}");
    &r["structuredContent"]["error"]
}

#[test]
fn legacy_client_handshake_and_tools() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &[]);
    assert_eq!(
        m.tool_names(),
        [
            "list_connections",
            "list_schemas",
            "list_tables",
            "describe_table",
            "query"
        ]
    );
}

#[test]
fn modern_client_discover() {
    let h = Home::new();
    let mut m = Mcp::modern(&h, &[]);
    let r = m.request("server/discover", json!({}));
    let versions: Vec<&str> = r["result"]["supportedVersions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(versions.contains(&MODERN), "{r}");
    assert!(versions.contains(&"2025-11-25"), "{r}");
    assert!(r["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("list_connections"));
    let r = m.call(
        "query",
        json!({"connection": "demo", "sql": "select count(*) as n from t"}),
    );
    assert_eq!(ok(&r)["rows"][0]["n"], 5, "{r}");
}

#[test]
fn list_connections_shows_access() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &["--write"]);
    let r = m.call("list_connections", json!({}));
    let list = ok(&r)["connections"].as_array().unwrap().clone();
    let access = |name: &str| {
        list.iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing: {list:?}"))["access"]
            .clone()
    };
    assert_eq!(access("demo"), "write");
    assert_eq!(access("prod"), "read");
}

#[test]
fn list_tables_and_describe() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &[]);
    let r = m.call("list_tables", json!({"connection": "demo"}));
    let tables = ok(&r)["tables"].as_array().unwrap();
    assert!(tables.iter().any(|t| t["name"] == "t"), "{r}");
    let r = m.call(
        "describe_table",
        json!({"connection": "DEMO", "table": "t"}),
    );
    let cols: Vec<&str> = ok(&r)["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(cols, ["a", "b"], "{r}");
    let r = m.call("list_schemas", json!({"connection": "demo"}));
    assert!(
        ok(&r)["schemas"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "main"),
        "{r}"
    );
}

#[test]
fn query_returns_rows() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &[]);
    let r = m.call(
        "query",
        json!({"connection": "demo", "sql": "select a, b from t order by a"}),
    );
    let v = ok(&r);
    assert_eq!(v["row_count"], 5, "{r}");
    assert_eq!(v["rows"][0]["b"], "x");
    // The same JSON as text, for clients that read only the content.
    let text: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(&text, v);
    let r = m.call(
        "query",
        json!({"connection": "demo", "sql": "select a from t order by a", "limit": 2}),
    );
    assert_eq!(ok(&r)["row_count"], 2);
    assert_eq!(ok(&r)["truncated"], true);
}

#[test]
fn query_refuses_write() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &["--write"]);
    let r = m.call(
        "query",
        json!({"connection": "demo", "sql": "delete from t"}),
    );
    let e = tool_err(&r);
    assert_eq!(e["code"], "read_only", "{r}");
    assert!(e["hint"].as_str().unwrap().contains("execute"), "{r}");
    assert_eq!(scalar(&h.db("demo"), "select count(*) from t"), 5);
}

#[test]
fn execute_absent_without_write() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &[]);
    let r = m.request(
        "tools/call",
        json!({"name": "execute", "arguments": {"connection": "demo", "sql": "delete from t"}}),
    );
    assert_eq!(r["error"]["code"], -32602, "{r}");
    assert_eq!(scalar(&h.db("demo"), "select count(*) from t"), 5);
}

#[test]
fn execute_writes_with_write() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &["--write"]);
    assert!(m.tool_names().contains(&"execute".to_owned()));
    let r = m.call(
        "execute",
        json!({"connection": "demo", "sql": "delete from t where a = 1"}),
    );
    assert_eq!(ok(&r)["rows_affected"], 1, "{r}");
    assert_eq!(scalar(&h.db("demo"), "select count(*) from t"), 4);
    // The cached read session sees the write.
    let r = m.call(
        "query",
        json!({"connection": "demo", "sql": "select count(*) as n from t"}),
    );
    assert_eq!(ok(&r)["rows"][0]["n"], 4, "{r}");
}

#[test]
fn execute_refused_on_production() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &["--write"]);
    let r = m.call(
        "execute",
        json!({"connection": "prod", "sql": "delete from t where a = 1"}),
    );
    assert_eq!(tool_err(&r)["code"], "production", "{r}");
    assert_eq!(scalar(&h.db("prod"), "select count(*) from t"), 5);
    let mut m = Mcp::legacy(&h, &["--write", "--allow-production"]);
    let r = m.call(
        "execute",
        json!({"connection": "prod", "sql": "delete from t"}),
    );
    assert_eq!(tool_err(&r)["code"], "destructive", "{r}");
    let r = m.call(
        "execute",
        json!({"connection": "prod", "sql": "delete from t where a = 1"}),
    );
    assert_eq!(ok(&r)["rows_affected"], 1, "{r}");
}

#[test]
fn connections_filter_hides_others() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &["--connections", "demo"]);
    let r = m.call("list_connections", json!({}));
    let names: Vec<&str> = ok(&r)["connections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["demo"]);
    let r = m.call("query", json!({"connection": "prod", "sql": "select 1"}));
    assert_eq!(tool_err(&r)["code"], "connection", "{r}");
}

#[test]
fn history_records_mcp() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &[]);
    ok(&m.call("query", json!({"connection": "demo", "sql": "select 1"})));
    ok(&m.call("list_tables", json!({"connection": "demo"})));
    tool_err(&m.call(
        "query",
        json!({"connection": "demo", "sql": "delete from t"}),
    ));
    assert_eq!(m.finish(), Some(0));
    let hist = h.home().join("data").join("history.sqlite");
    assert_eq!(
        scalar(&hist, "select count(*) from history where source = 'mcp'"),
        1
    );
}

#[test]
fn cancel_then_next_call_works() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &[]);
    let long =
        "with recursive c(x) as (select 1 union all select x + 1 from c where x < 1000000000) \
                select count(*) from c";
    let id = m.start(
        "tools/call",
        json!({"name": "query", "arguments": {"connection": "demo", "sql": long}}),
    );
    std::thread::sleep(Duration::from_millis(300));
    m.send(json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": id, "reason": "test"}
    }));
    let started = Instant::now();
    let r = m.call(
        "query",
        json!({"connection": "demo", "sql": "select 7 as n"}),
    );
    assert_eq!(ok(&r)["rows"][0]["n"], 7, "{r}");
    assert!(started.elapsed() < Duration::from_secs(10));
    // No response to the cancelled request.
    assert!(m.wait(id, Duration::from_millis(500)).is_none());
}

#[test]
fn bad_arguments_are_protocol_errors() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &[]);
    let r = m.request(
        "tools/call",
        json!({"name": "query", "arguments": {"connection": "demo"}}),
    );
    assert_eq!(r["error"]["code"], -32602, "{r}");
    assert!(
        r["error"]["message"].as_str().unwrap().contains("sql"),
        "{r}"
    );
}

#[test]
fn unknown_connection_at_startup_exits_2() {
    let h = Home::new();
    let o = h.command(&["--connections", "nope"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(o.stdout.is_empty());
    assert!(String::from_utf8_lossy(&o.stderr).contains("nope"));
}

#[test]
fn exits_on_stdin_close() {
    let h = Home::new();
    let m = Mcp::legacy(&h, &[]);
    assert_eq!(m.finish(), Some(0));
}

#[test]
fn closing_stdin_undoes_a_running_write() {
    let h = Home::new();
    let mut m = Mcp::legacy(&h, &["--write"]);
    let long = "insert into t (b) \
                with recursive c(x) as (select 1 union all select x + 1 from c where x < 100000000) \
                select 'x' from c where x % 1000 = 0";
    m.start(
        "tools/call",
        json!({"name": "execute", "arguments": {"connection": "demo", "sql": long}}),
    );
    std::thread::sleep(Duration::from_millis(500));
    let started = Instant::now();
    assert_eq!(m.finish(), Some(0));
    assert!(started.elapsed() < Duration::from_secs(4));
    assert_eq!(scalar(&h.db("demo"), "select count(*) from t"), 5);
    let hist = h.home().join("data").join("history.sqlite");
    assert_eq!(
        scalar(&hist, "select count(*) from history where source = 'mcp'"),
        1
    );
}

#[test]
fn missing_password_names_the_variable() {
    let h = Home::new();
    let toml = h.home().join("config").join("connections.toml");
    let mut text = std::fs::read_to_string(&toml).unwrap();
    text.push_str(
        "\n[[connection]]\nid = \"v1\"\nname = \"Vendas Prod\"\nkind = \"postgres\"\nproduction = true\n\
         host = \"127.0.0.1\"\nport = 9\nuser = \"u\"\ndatabase = \"d\"\npassword = \"ask\"\n",
    );
    std::fs::write(&toml, text).unwrap();
    let mut m = Mcp::legacy(&h, &[]);
    let r = m.call(
        "query",
        json!({"connection": "vendas prod", "sql": "select 1"}),
    );
    let e = tool_err(&r);
    assert_eq!(e["code"], "password_required", "{r}");
    let hint = e["hint"].as_str().unwrap();
    assert!(hint.contains("DATABASETUI_PASSWORD_VENDAS_PROD"), "{hint}");
    assert!(!hint.contains("--password-stdin"), "{hint}");
}

fn names_and_groups(r: &Value) -> Vec<(String, Value)> {
    ok(r)["connections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["name"].as_str().unwrap().to_owned(), c["group"].clone()))
        .collect()
}

fn has_vebi_only(r: &Value) -> bool {
    ok(r)["tables"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "vebi_only")
}

#[test]
fn group_restricts_the_server() {
    let h = Home::grouped();
    let mut m = Mcp::legacy(&h, &["--group", "vebi"]);
    let r = m.call("list_connections", json!({}));
    assert_eq!(
        names_and_groups(&r),
        [("Produção".to_owned(), json!("Vebi"))]
    );
    // The name Gestcom also has resolves inside the restriction.
    let r = m.call("list_tables", json!({"connection": "Produção"}));
    assert!(has_vebi_only(&r), "{r}");
    // Outside the group is the same as not existing, and names nothing.
    let r = m.call("query", json!({"connection": "demo", "sql": "select 1"}));
    let e = tool_err(&r);
    assert_eq!(e["code"], "connection", "{r}");
    assert_eq!(e["message"], "No saved connection named 'demo'.", "{r}");
    let r = m.call("list_connections", json!({"group": "Gestcom"}));
    let e = tool_err(&r);
    assert_eq!(e["message"], "No connection group named 'Gestcom'.", "{r}");
    let r = m.call(
        "list_tables",
        json!({"connection": "Produção", "group": "Gestcom"}),
    );
    assert_eq!(
        tool_err(&r)["message"],
        "No connection group named 'Gestcom'.",
        "{r}"
    );
    assert!(!r.to_string().contains("g1"), "{r}");
}

#[test]
fn group_restriction_follows_the_file() {
    let h = Home::grouped();
    let mut m = Mcp::legacy(&h, &["--group", "Vebi"]);
    let r = m.call("list_connections", json!({}));
    assert_eq!(names_and_groups(&r).len(), 1);
    h.write_groups("Gestcom", "Gestcom");
    let r = m.call("list_connections", json!({}));
    assert!(names_and_groups(&r).is_empty(), "{r}");
}

#[test]
fn group_parameter_disambiguates() {
    let h = Home::grouped();
    let mut m = Mcp::legacy(&h, &[]);
    let r = m.call(
        "list_tables",
        json!({"connection": "Produção", "group": "vebi"}),
    );
    assert!(has_vebi_only(&r), "{r}");
    let r = m.call(
        "list_tables",
        json!({"connection": "produção", "group": "GESTCOM"}),
    );
    assert!(!has_vebi_only(&r), "{r}");
    let r = m.call("list_tables", json!({"connection": "Produção"}));
    let e = tool_err(&r);
    assert_eq!(e["code"], "usage", "{r}");
    assert!(e["hint"].as_str().unwrap().contains("group"), "{r}");
    assert!(!e["hint"].as_str().unwrap().contains("--group"), "{r}");
    let r = m.call("list_connections", json!({"group": "gestcom"}));
    assert_eq!(
        names_and_groups(&r),
        [("Produção".to_owned(), json!("Gestcom"))]
    );
    let r = m.call("list_connections", json!({}));
    let all = names_and_groups(&r);
    assert_eq!(all.len(), 3);
    assert_eq!(all[2], ("demo".to_owned(), Value::Null));
    let r = m.call("list_connections", json!({"group": "Nada"}));
    assert_eq!(
        tool_err(&r)["message"],
        "No connection group named 'Nada'.",
        "{r}"
    );
}

#[test]
fn unknown_group_at_startup_exits_2() {
    let h = Home::grouped();
    let o = h.command(&["--group", "Vebbi"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("--group: no connection group named 'Vebbi'"),
        "{err}"
    );
}

#[test]
fn connections_are_looked_up_inside_the_groups() {
    let h = Home::grouped();
    let mut m = Mcp::legacy(&h, &["--group", "Vebi", "--connections", "Produção"]);
    let r = m.call("list_connections", json!({}));
    assert_eq!(
        names_and_groups(&r),
        [("Produção".to_owned(), json!("Vebi"))]
    );
    let r = m.call("list_tables", json!({"connection": "Produção"}));
    assert!(has_vebi_only(&r), "{r}");
}

#[test]
fn instructions_name_the_groups() {
    let h = Home::grouped();
    let mut m = Mcp::modern(&h, &["--group", "vebi"]);
    let r = m.request("server/discover", json!({}));
    let i = r["result"]["instructions"].as_str().unwrap();
    assert!(
        i.contains("This server sees only the connections of group Vebi."),
        "{i}"
    );
    assert!(!i.contains("Gestcom"), "{i}");
}

const MONGO_TOML: &str = "\n[[connection]]\nid = \"m1\"\nname = \"mongo\"\nkind = \"mongodb\"\n\
    host = \"fake://cli-mongo\"\nport = 27017\nuser = \"\"\npassword = \"none\"\n";

#[test]
fn mcp_lists_mongodb_with_its_language_and_rejects_an_empty_script() {
    let h = Home::new();
    let path = h.home().join("config").join("connections.toml");
    let mut toml = std::fs::read_to_string(&path).unwrap();
    toml.push_str(MONGO_TOML);
    std::fs::write(&path, toml).unwrap();
    let mut m = Mcp::legacy(&h, &["--write"]);
    let r = m.call("list_connections", json!({}));
    let list = ok(&r)["connections"].as_array().unwrap().clone();
    let mongo = list.iter().find(|c| c["name"] == "mongo").unwrap();
    assert_eq!(mongo["language"], "mongodb-shell");
    assert_eq!(mongo["access"], "write");
    let r = m.call("query", json!({"connection": "mongo", "script": "// nada"}));
    assert_eq!(
        tool_err(&r)["message"],
        "Nothing to run: the script has no statement."
    );
}
