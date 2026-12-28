//! The MCP server (`databasetui mcp`) against the servers of
//! `compose.yaml`: a query, the session kept open between calls, a write
//! through `execute`, and MongoDB scripts (a fresh context per call, written
//! through `execute` alone, all or nothing where the server has transactions). Skipped
//! unless `DBTUI_IT=1` (run `scripts/it.sh pg18 mysql84 mongo60 mongo80 mongo80-rs`, or any
//! subset).

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use bson::doc;
use databasetui::db::types::DriverKind;
use serde_json::{json, Value};

use common::mongo::{
    assert_no_transaction_left, busy_filter, client, ids, mongo_toml, seed,
    targets as mongo_targets, Scratch, DB,
};
use common::net::{enabled, running, Target, MONGO_RS, MY, PASSWORD, PG};

fn kind(t: &Target) -> &'static str {
    match t.kind {
        DriverKind::Postgres => "postgres",
        DriverKind::Mysql => "mysql",
        DriverKind::Mariadb => "mariadb",
        DriverKind::Mongodb => "mongodb",
        DriverKind::Sqlite => unreachable!(),
    }
}

/// A running `databasetui mcp` with one saved connection `db` to `t`
/// (password from `DATABASETUI_PASSWORD_DB`; on MongoDB, [`mongo_toml`]),
/// past the handshake.
struct Mcp {
    _dir: tempfile::TempDir,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
}

impl Mcp {
    fn start(t: &Target, args: &[&str]) -> Mcp {
        Mcp::start_on(t, false, args)
    }

    /// [`Mcp::start`], on a production connection or not.
    fn start_on(t: &Target, production: bool, args: &[&str]) -> Mcp {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("config")).unwrap();
        let connections = if t.kind == DriverKind::Mongodb {
            mongo_toml("db-id", "db", t, production)
        } else {
            format!(
                "[[connection]]\nid = \"db-id\"\nname = \"db\"\nkind = \"{}\"\nproduction = {production}\n\
                 host = \"127.0.0.1\"\nport = {}\nuser = \"dbtui\"\ndatabase = \"dbtui\"\npassword = \"keyring\"\n",
                kind(t),
                t.port
            )
        };
        std::fs::write(dir.path().join("config/connections.toml"), connections).unwrap();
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
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
    }

    /// Sends a request without waiting for the answer; its id.
    fn start_request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    /// Closes the server's input, as a client that goes away, and waits for it to end.
    fn close(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the server did not end");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.start_request(method, params);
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

    /// Calls a tool that must fail and returns its structured error.
    fn call_err(&mut self, name: &str, args: Value) -> Value {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        assert_eq!(r["result"]["isError"], true, "{name}: {r}");
        r["result"]["structuredContent"]["error"].clone()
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

/// A client that goes away while a write runs: the server undoes it before it ends, and the
/// statement stops.
#[test]
fn pg_closing_the_client_undoes_the_write() {
    for t in targets(&PG) {
        let name = format!("mcp_closed_{}_{}", t.name, std::process::id());
        let mut check = Mcp::start(&t, &["--write"]);
        let args = |sql: String| json!({"connection": "db", "sql": sql});
        check.call("execute", args(format!("create table {name} (id int)")));
        let running = format!(
            "select count(*) as v from pg_stat_activity where state = 'active' \
             and query like 'insert into {name}%'"
        );
        let mut m = Mcp::start(&t, &["--write"]);
        let slow = format!("insert into {name} select 1 from pg_sleep(30)");
        m.start_request(
            "tools/call",
            json!({"name": "execute", "arguments": args(slow)}),
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        while check.scalar(&running) != 1 {
            assert!(Instant::now() < deadline, "{}: it did not start", t.name);
            std::thread::sleep(Duration::from_millis(50));
        }
        m.close();
        assert_eq!(check.scalar(&running), 0, "{}", t.name);
        let count = check.scalar(&format!("select count(*) as v from {name}"));
        assert_eq!(count, 0, "{}", t.name);
        check.call("execute", args(format!("drop table {name}")));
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

#[test]
fn mongo_mcp_fresh_context_and_execute_writes() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "mcp_fresh_context_and_read_only");
        let docs = (0..3).map(|i| doc! {"_id": i}).collect();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(seed(&t, DB, scratch.name(), docs));
        let mut m = Mcp::start(&t, &["--write"]);
        m.call("query", json!({"connection": "db", "script": "var x = 1"}));
        // The next call runs in a fresh JavaScript context: `x` is gone.
        let v = m.call("query", json!({"connection": "db", "script": "typeof x"}));
        let rows = v["rows"].as_array().unwrap_or_else(|| panic!("{v}"));
        assert_eq!(rows.len(), 1, "{}: {v}", t.name);
        let cells: Vec<&Value> = rows[0].as_object().unwrap().values().collect();
        assert_eq!(cells, [&json!("undefined")], "{}: {v}", t.name);
        // `query` never writes, on a server started with `--write` too.
        let script = format!("db.{}.deleteMany({{}})", scratch.name());
        let e = m.call_err("query", json!({"connection": "db", "script": script}));
        assert_eq!(e["code"], "read_only", "{}: {e}", t.name);
        let count = || {
            rt.block_on(async {
                client(&t)
                    .database(DB)
                    .collection::<bson::Document>(scratch.name())
                    .count_documents(doc! {})
                    .await
                    .unwrap()
            })
        };
        assert_eq!(count(), 3, "{}", t.name);
        // `execute` does, outside production; `atomic` as the server has transactions.
        let v = m.call("execute", json!({"connection": "db", "script": script}));
        assert_eq!(v["rows_affected"], 3, "{}: {v}", t.name);
        assert_eq!(v["atomic"], t.name == MONGO_RS, "{}: {v}", t.name);
        assert_eq!(count(), 0, "{}", t.name);
        drop(scratch);
    }
}

/// The scripts of one server share a session: one that fails, or runs out of time, leaves
/// nothing open in it, and what it says is of itself alone.
#[test]
fn mongo_mcp_a_failed_script_does_not_reach_the_next() {
    for t in mongo_targets() {
        let in_tx = t.name == MONGO_RS;
        let scratch = Scratch::new(&t, "mcp_failed");
        let name = scratch.name();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let slow = doc! {"_id": 1, "slow": true};
        rt.block_on(seed(&t, DB, name, vec![slow]));
        let mut m = Mcp::start(&t, &["--write", "--timeout", "5"]);
        let args = |script: String| json!({"connection": "db", "script": script});
        let duplicate = format!("db.{name}.insertOne({{_id: 2}}); db.{name}.insertOne({{_id: 1}})");
        let busy = busy_filter();
        let endless = format!(
            "db.{name}.insertOne({{_id: 3}}); db.{name}.updateMany({busy}, {{$set: {{k: 1}}}})"
        );
        for (script, code) in [(duplicate, "database"), (endless, "timeout")] {
            let e = m.call_err("execute", args(script));
            assert_eq!(e["code"], code, "{}: {e}", t.name);
            assert_eq!(e["atomic"], in_tx, "{}: {e}", t.name);
        }
        let left = rt.block_on(ids(&t, name)).len();
        assert_eq!(left, if in_tx { 1 } else { 3 }, "{}", t.name);
        if in_tx {
            rt.block_on(assert_no_transaction_left(&t, name));
        }
        let v = m.call("execute", args(format!("db.{name}.insertOne({{_id: 4}})")));
        assert_eq!(v["rows_affected"], 1, "{}: {v}", t.name);
        assert_eq!(v["atomic"], in_tx, "{}: {v}", t.name);
        assert_eq!(rt.block_on(ids(&t, name)).len(), left + 1, "{}", t.name);
    }
}

/// How many operations on collection `name` run on `t` now.
async fn operations(t: &Target, name: &str) -> usize {
    let pipeline = [
        doc! {"$currentOp": {"allUsers": true}},
        doc! {"$match": {"ns": format!("{DB}.{name}")}},
    ];
    let admin = client(t).database("admin");
    let mut found = admin.aggregate(pipeline).await.unwrap();
    let mut n = 0;
    while found.advance().await.unwrap() {
        n += 1;
    }
    n
}

/// A client that goes away in the middle of a script: before it ends the server stops the
/// operation, and undoes the script where there are transactions.
#[test]
fn mongo_mcp_closing_the_client_undoes_the_script() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "mcp_closed");
        let name = scratch.name();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(seed(&t, DB, name, vec![doc! {"_id": 1, "slow": true}]));
        let mut m = Mcp::start(&t, &["--write"]);
        let busy = busy_filter();
        let script = format!(
            "db.{name}.insertOne({{_id: 2}}); db.{name}.updateMany({busy}, {{$set: {{k: 1}}}})"
        );
        let args = json!({"connection": "db", "script": script});
        m.start_request("tools/call", json!({"name": "execute", "arguments": args}));
        let deadline = Instant::now() + Duration::from_secs(20);
        while rt.block_on(operations(&t, name)) == 0 {
            assert!(Instant::now() < deadline, "{}: it did not start", t.name);
            std::thread::sleep(Duration::from_millis(50));
        }
        // Past the insert, which may be the one seen above.
        std::thread::sleep(Duration::from_millis(500));
        m.close();
        assert_eq!(rt.block_on(operations(&t, name)), 0, "{}", t.name);
        let in_tx = t.name == MONGO_RS;
        let left = rt.block_on(ids(&t, name)).len();
        assert_eq!(left, if in_tx { 1 } else { 2 }, "{}", t.name);
        if in_tx {
            rt.block_on(assert_no_transaction_left(&t, name));
        }
    }
}

#[test]
fn mongo_mcp_production_rules() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "mcp_production");
        let name = scratch.name();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let insert = format!("db.{name}.insertOne({{_id: 1}})");
        let args = |script: &str| json!({"connection": "db", "script": script});
        let mut m = Mcp::start_on(&t, true, &["--write"]);
        let e = m.call_err("execute", args(&insert));
        assert_eq!(e["code"], "production", "{}: {e}", t.name);
        assert_eq!(rt.block_on(ids(&t, name)).len(), 0, "{}", t.name);
        let mut m = Mcp::start_on(&t, true, &["--write", "--allow-production"]);
        let v = m.call("execute", args(&insert));
        assert_eq!(v["atomic"], t.name == MONGO_RS, "{}: {v}", t.name);
        for (script, code) in [
            (format!("db.{name}.deleteMany({{}})"), "destructive"),
            (format!("db.{name}.drop()"), "destructive"),
            (format!("db.runCommand({{drop: '{name}'}})"), "rejected"),
        ] {
            let e = m.call_err("execute", args(&script));
            assert_eq!(e["code"], code, "{}: {script}: {e}", t.name);
        }
        assert_eq!(rt.block_on(ids(&t, name)).len(), 1, "{}", t.name);
    }
}
