//! The CLI mode end to end: the real binary, a temporary
//! `DATABASETUI_HOME` and SQLite databases.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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
        let h = Home { dir };
        std::fs::write(h.config_dir().join("connections.toml"), toml).unwrap();
        h
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn config_dir(&self) -> PathBuf {
        self.home().join("config")
    }

    fn data_dir(&self) -> PathBuf {
        self.home().join("data")
    }

    fn db(&self, name: &str) -> PathBuf {
        self.dir.path().join(format!("{name}.db"))
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_stdin(args, None)
    }

    fn run_stdin(&self, args: &[&str], stdin: Option<&str>) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_databasetui"))
            .args(args)
            .env("DATABASETUI_HOME", self.home())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut pipe = child.stdin.take().unwrap();
        if let Some(text) = stdin {
            pipe.write_all(text.as_bytes()).unwrap();
        }
        drop(pipe);
        child.wait_with_output().unwrap()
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

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn json(o: &Output) -> serde_json::Value {
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}\n{}", stdout(o), stderr(o)))
}

#[test]
fn connections_json() {
    let h = Home::new();
    let o = h.run(&["connections"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let v = json(&o);
    assert_eq!(v[0]["name"], "demo");
    assert_eq!(v[1]["production"], true);
}

#[test]
fn query_select_json() {
    let h = Home::new();
    let o = h.run(&["query", "-c", "demo", "select a, b from t order by a"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let v = json(&o);
    assert_eq!(v["row_count"], 5);
    assert_eq!(v["rows"][0], serde_json::json!({"a": 1, "b": "x"}));
}

#[test]
fn query_table_format() {
    let h = Home::new();
    let o = h.run(&[
        "query",
        "-c",
        "demo",
        "-f",
        "table",
        "select a from t where a < 3 order by a",
    ]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert_eq!(stdout(&o), " a\n---\n 1\n 2\n2 rows\n");
}

#[test]
fn query_limit_truncates() {
    let h = Home::new();
    let o = h.run(&["query", "-c", "demo", "--limit", "2", "select * from t"]);
    let v = json(&o);
    assert_eq!(v["truncated"], true);
    assert_eq!(v["row_count"], 2);
}

#[test]
fn write_needs_flag() {
    let h = Home::new();
    let sql = "insert into t values (9, 'q')";
    let o = h.run(&["query", "-c", "demo", sql]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(json(&o)["error"]["code"], "read_only");
    assert_eq!(scalar(&h.db("demo"), "select count(*) from t"), 5);
    let o = h.run(&["query", "-c", "demo", "--write", sql]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert_eq!(json(&o)["rows_affected"], 1);
    assert_eq!(
        scalar(&h.db("demo"), "select count(*) from t where a = 9"),
        1
    );
}

#[test]
fn production_rules() {
    let h = Home::new();
    let sql = "insert into t values (9, 'q')";
    let o = h.run(&["query", "-c", "prod", "--write", sql]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(json(&o)["error"]["code"], "production");
    let o = h.run(&["query", "-c", "prod", "--write", "--allow-production", sql]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let o = h.run(&[
        "query",
        "-c",
        "prod",
        "--write",
        "--allow-production",
        "delete from t",
    ]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(json(&o)["error"]["code"], "destructive");
    assert_eq!(scalar(&h.db("prod"), "select count(*) from t"), 6);
}

#[test]
fn unknown_connection_is_json_error() {
    let h = Home::new();
    let o = h.run(&["query", "-c", "nope", "select 1"]);
    assert_eq!(o.status.code(), Some(1));
    let v = json(&o);
    assert_eq!(v["error"]["code"], "connection");
    assert!(stderr(&o).is_empty(), "{}", stderr(&o));
}

#[test]
fn errors_in_table_format_go_to_stderr() {
    let h = Home::new();
    let o = h.run(&[
        "query",
        "-c",
        "demo",
        "-f",
        "table",
        "select * from missing",
    ]);
    assert_eq!(o.status.code(), Some(1));
    assert!(o.stdout.is_empty());
    assert!(stderr(&o).contains("missing"), "{}", stderr(&o));
}

#[test]
fn usage_error_is_text() {
    let h = Home::new();
    let o = h.run(&["query", "select 1"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(o.stdout.is_empty());
    assert!(
        stderr(&o).contains("--connection or --url"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn sql_from_stdin_and_file() {
    let h = Home::new();
    let o = h.run_stdin(
        &["query", "-c", "demo", "-"],
        Some("select count(*) as n from t"),
    );
    assert_eq!(json(&o)["rows"][0]["n"], 5);
    let f = h.dir.path().join("q.sql");
    std::fs::write(&f, "select max(a) as m from t;\n").unwrap();
    let o = h.run(&["query", "-c", "demo", "--file", f.to_str().unwrap()]);
    assert_eq!(json(&o)["rows"][0]["m"], 5);
}

#[test]
fn url_sqlite() {
    let h = Home::new();
    let url = format!("sqlite:{}", h.db("demo").display());
    let o = h.run(&["query", "--url", &url, "select count(*) as n from t"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert_eq!(json(&o)["rows"][0]["n"], 5);
    let sql = "insert into t values (9, 'q')";
    let o = h.run(&["query", "--url", &url, "--write", sql]);
    assert_eq!(o.status.code(), Some(3));
    assert_eq!(json(&o)["error"]["code"], "production");
    let o = h.run(&["query", "--url", &url, "--not-production", "--write", sql]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
}

#[test]
fn structure_commands() {
    let h = Home::new();
    let o = h.run(&["schemas", "-c", "demo"]);
    assert!(json(&o)
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["name"] == "main"));
    let o = h.run(&["tables", "-c", "demo"]);
    assert_eq!(json(&o)[0]["name"], "t");
    let o = h.run(&["describe", "-c", "demo", "main.t"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert_eq!(json(&o)["columns"][0]["name"], "a");
    let o = h.run(&["describe", "-c", "demo", "t"]);
    assert_eq!(json(&o)["table"]["name"], "t");
}

#[test]
fn history_records_cli_runs() {
    let h = Home::new();
    let o = h.run(&["query", "-c", "demo", "select 1"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let o = h.run(&["tables", "-c", "demo"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let hist = h.data_dir().join("history.sqlite");
    assert_eq!(
        scalar(&hist, "select count(*) from history where source = 'cli'"),
        1
    );
}

const MONGO_TOML: &str = "\n[[connection]]\nid = \"m1\"\nname = \"mongo\"\nkind = \"mongodb\"\n\
    host = \"fake://cli-mongo\"\nport = 27017\nuser = \"\"\npassword = \"none\"\n";

#[test]
fn cli_takes_mongodb_scripts_up_to_the_connection() {
    let h = Home::new();
    let path = h.config_dir().join("connections.toml");
    let mut toml = std::fs::read_to_string(&path).unwrap();
    toml.push_str(MONGO_TOML);
    std::fs::write(&path, toml).unwrap();
    let o = h.run(&[
        "query",
        "-c",
        "mongo",
        "// only a comment",
        "--format",
        "json",
    ]);
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    assert_eq!(
        json(&o)["error"]["message"],
        "Nothing to run: the script has no statement."
    );
    let o = h.run(&[
        "query",
        "--url",
        "mongodb://ana:Zq9xK7pw@h/db",
        "db.c.find()",
        "--format",
        "json",
    ]);
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    let message = json(&o)["error"]["message"].as_str().unwrap().to_owned();
    assert!(message.contains("a password in the URL"), "{message}");
    let all = format!("{}{}", stdout(&o), stderr(&o));
    assert!(!all.contains("Zq9xK7pw"), "{all}");
    // A bad [mongodb] is a warning only for MongoDB connections.
    std::fs::write(
        h.config_dir().join("config.toml"),
        "[mongodb]\nsample_size = 0\n",
    )
    .unwrap();
    let o = h.run(&["query", "-c", "demo", "select 1 as one"]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(!stderr(&o).contains("warning"), "{}", stderr(&o));
    // `--timeout` takes whole seconds (args.rs).
    let o = h.run(&["query", "-c", "mongo", "db.c.find()", "--timeout", "1"]);
    assert!(
        stderr(&o).contains("databasetui: warning: ") && stderr(&o).contains("sample_size"),
        "{}",
        stderr(&o)
    );
    assert!(!stderr(&o).contains("not supported"), "{}", stderr(&o));
}
