//! The CLI mode (`databasetui query`, `describe`, ...) against the servers
//! of `compose.yaml`: passwords from the environment, `--url`, structure,
//! a write over the row limit, the production rules, an SSH tunnel, and
//! read-only MongoDB scripts. Skipped unless `DBTUI_IT=1` (run
//! `scripts/it.sh pg18 mysql84 mongo60 mongo80 ssh-bastion`, or any subset).

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use bson::oid::ObjectId;
use bson::{doc, DateTime, Decimal128};
use databasetui::db::types::DriverKind;
use databasetui::headless::error::MONGO_WRITES_LATER;

use common::mongo::{client, mongo_toml, seed, Scratch, DB};
use common::net::{enabled, running, service_running, Target, MONGO, MY, PASSWORD, PG};

/// The test-only key of user `dbtui` on the SSH servers.
const USER_KEY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ssh/id_ed25519");

/// A `DATABASETUI_HOME` and a `HOME` (for SSH) of their own, under `/tmp`
/// so socket paths stay short.
struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new(connections: &str) -> Home {
        let dir = tempfile::Builder::new()
            .prefix("dbtui-cli")
            .tempdir_in("/tmp")
            .unwrap();
        std::fs::create_dir_all(dir.path().join("dbtui/config")).unwrap();
        std::fs::write(
            dir.path().join("dbtui/config/connections.toml"),
            connections,
        )
        .unwrap();
        // An SSH home: the test key, `Host bastion`, and known hosts that
        // take new keys without asking.
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(dir.path().join(".ssh"))
            .unwrap();
        let key = dir.path().join(".ssh/id_test");
        std::fs::copy(USER_KEY, &key).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        let config = format!(
            "Host bastion\n  HostName 127.0.0.1\n  Port 2222\n  User dbtui\n\
             Host *\n  IdentityFile {}\n  UserKnownHostsFile {}\n  StrictHostKeyChecking accept-new\n",
            key.display(),
            dir.path().join("known_hosts").display()
        );
        std::fs::write(dir.path().join(".ssh/config"), config).unwrap();
        Home { dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Runs the binary with `env` added.
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_databasetui"));
        cmd.args(args)
            .env("DATABASETUI_HOME", self.path().join("dbtui"))
            .env("HOME", self.path())
            .env_remove("SSH_AUTH_SOCK")
            .env_remove("DATABASETUI_PASSWORD");
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }
}

fn json(o: &Output) -> serde_json::Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    })
}

fn ok(o: &Output) -> serde_json::Value {
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    json(o)
}

fn kind(t: &Target) -> &'static str {
    match t.kind {
        DriverKind::Postgres => "postgres",
        DriverKind::Mysql => "mysql",
        DriverKind::Mariadb => "mariadb",
        DriverKind::Mongodb => "mongodb",
        DriverKind::Sqlite => unreachable!(),
    }
}

/// A saved connection `name` to `t` (user and database `dbtui`, password
/// from the keyring, which the CLI finds in the environment first; on
/// MongoDB, [`mongo_toml`]).
fn saved(name: &str, t: &Target, production: bool) -> String {
    if t.kind == DriverKind::Mongodb {
        return mongo_toml(&format!("{name}-id"), name, t, production);
    }
    format!(
        "[[connection]]\nid = \"{name}-id\"\nname = \"{name}\"\nkind = \"{}\"\nproduction = {production}\n\
         host = \"127.0.0.1\"\nport = {}\nuser = \"dbtui\"\ndatabase = \"dbtui\"\npassword = \"keyring\"\n\n",
        kind(t),
        t.port
    )
}

/// A table name of this process and target.
fn table(prefix: &str, t: &Target) -> String {
    format!("{prefix}_{}_{}", t.name, std::process::id())
}

fn pg_targets() -> Vec<Target> {
    if enabled() {
        running(&PG)
    } else {
        Vec::new()
    }
}

fn my_targets() -> Vec<Target> {
    if enabled() {
        running(&MY)
    } else {
        Vec::new()
    }
}

fn mongo_targets() -> Vec<Target> {
    if enabled() {
        running(&MONGO)
    } else {
        Vec::new()
    }
}

/// Runs `f` to the end on a runtime of its own (the tests here are
/// synchronous: they run the binary).
fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Runtime::new().unwrap().block_on(f)
}

#[test]
fn pg_url_with_password_variable() {
    for t in pg_targets() {
        let home = Home::new("");
        let url = format!("postgres://dbtui@127.0.0.1:{}/dbtui", t.port);
        let o = home.run(
            &["query", "--url", &url, "select 1 as one"],
            &[("DATABASETUI_PASSWORD", PASSWORD)],
        );
        assert_eq!(ok(&o)["rows"][0]["one"], 1, "{}", t.name);
        // Without the variable the server refuses, and the error says
        // which variable to set.
        let o = home.run(&["query", "--url", &url, "select 1"], &[]);
        assert_eq!(o.status.code(), Some(1), "{}", t.name);
        let v = json(&o);
        assert!(
            v["error"]["hint"]
                .as_str()
                .unwrap_or("")
                .contains("DATABASETUI_PASSWORD"),
            "{v}"
        );
    }
}

#[test]
fn pg_describe_and_write_over_limit() {
    for t in pg_targets() {
        let home = Home::new(&saved("Vendas Produção", &t, false));
        let env = [("DATABASETUI_PASSWORD_VENDAS_PRODU_O", PASSWORD)];
        let parent = table("cli_parent", &t);
        let child = table("cli_child", &t);
        let q = |sql: &str| home.run(&["query", "-c", "vendas produção", "--write", sql], &env);
        ok(&q(&format!("create table {parent} (id int primary key)")));
        ok(&q(&format!(
            "create table {child} (id int primary key, p int references {parent}(id))"
        )));
        let v = ok(&home.run(&["describe", "-c", "Vendas Produção", &parent], &env));
        assert_eq!(v["columns"][0]["name"], "id");
        assert_eq!(v["referenced_by"][0]["from_table"], child.as_str());
        // A write returning more rows than --limit is not cancelled.
        let v = ok(&home.run(
            &[
                "query",
                "-c",
                "Vendas Produção",
                "--write",
                "--limit",
                "3",
                &format!("insert into {parent} select generate_series(1, 10) returning id"),
            ],
            &env,
        ));
        assert_eq!(v["truncated"], true);
        assert_eq!(v["row_count"], 3);
        let v = ok(&home.run(
            &[
                "query",
                "-c",
                "Vendas Produção",
                &format!("select count(*) as n from {parent}"),
            ],
            &env,
        ));
        assert_eq!(v["rows"][0]["n"], 10, "{}", t.name);
        ok(&q(&format!("drop table {child}")));
        ok(&q(&format!("drop table {parent}")));
    }
}

#[test]
fn mysql_saved_connection_and_production_drop() {
    for t in my_targets() {
        let conns = saved("dev", &t, false) + &saved("prod", &t, true);
        let home = Home::new(&conns);
        let env = [
            ("DATABASETUI_PASSWORD_DEV", PASSWORD),
            ("DATABASETUI_PASSWORD_PROD", PASSWORD),
        ];
        let name = table("cli_t", &t);
        let v = ok(&home.run(&["query", "-c", "dev", "select 1 as one"], &env));
        assert_eq!(v["rows"][0]["one"], 1, "{}", t.name);
        ok(&home.run(
            &[
                "query",
                "-c",
                "dev",
                "--write",
                &format!("create table {name} (id int primary key, b text)"),
            ],
            &env,
        ));
        let v = ok(&home.run(&["describe", "-c", "dev", &name], &env));
        assert_eq!(v["columns"][1]["name"], "b", "{}", t.name);
        // DROP commits implicitly on MySQL; on production it is refused
        // as destructive even with both flags.
        let o = home.run(
            &[
                "query",
                "-c",
                "prod",
                "--write",
                "--allow-production",
                &format!("drop table {name}"),
            ],
            &env,
        );
        assert_eq!(o.status.code(), Some(3), "{}", t.name);
        assert_eq!(json(&o)["error"]["code"], "destructive");
        ok(&home.run(&["describe", "-c", "dev", &name], &env));
        ok(&home.run(
            &[
                "query",
                "-c",
                "dev",
                "--write",
                &format!("drop table {name}"),
            ],
            &env,
        ));
    }
}

#[test]
fn query_through_ssh_tunnel() {
    if !enabled() || !service_running("ssh-bastion") {
        return;
    }
    let Some(t) = running(&PG).into_iter().find(|t| t.name == "pg18") else {
        return;
    };
    let conns = "[[connection]]\nid = \"tun\"\nname = \"tun\"\nkind = \"postgres\"\nproduction = false\n\
                 host = \"pg18\"\nport = 5432\nuser = \"dbtui\"\ndatabase = \"dbtui\"\npassword = \"keyring\"\n\n\
                 [connection.ssh]\nhost = \"bastion\"\n";
    let home = Home::new(conns);
    let v = ok(&home.run(
        &["query", "-c", "tun", "select 1 as one"],
        &[("DATABASETUI_PASSWORD_TUN", PASSWORD)],
    ));
    assert_eq!(v["rows"][0]["one"], 1, "{}", t.name);
    let _: PathBuf = home.path().join("known_hosts");
}

#[test]
fn mongo_cli_script_json_and_log() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "cli_script_json_and_log");
        let id = ObjectId::new();
        block_on(seed(
            &t,
            DB,
            scratch.name(),
            vec![doc! {
                "_id": id,
                "at": DateTime::parse_rfc3339_str("2026-12-12T10:00:00Z").unwrap(),
                "n": 9_007_199_254_740_993_i64,
                "d": "1.10".parse::<Decimal128>().unwrap(),
            }],
        ));
        let home = Home::new(&saved("m", &t, false));
        let script = format!("print('hi'); db.{}.find()", scratch.name());
        let v = ok(&home.run(
            &["query", "-c", "m", "-d", DB, "--format", "json", &script],
            &[("DATABASETUI_PASSWORD_M", PASSWORD)],
        ));
        assert_eq!(v["log"], serde_json::json!(["hi"]), "{}: {v}", t.name);
        let row = &v["rows"][0];
        assert_eq!(row["_id"]["$oid"], id.to_hex(), "{}: {v}", t.name);
        assert_eq!(
            row["at"],
            serde_json::json!({"$date": "2026-12-12T10:00:00.000Z"}),
            "{}: {v}",
            t.name
        );
        assert_eq!(row["n"], 9_007_199_254_740_993_u64, "{}: {v}", t.name);
        assert_eq!(
            row["d"],
            serde_json::json!({"$numberDecimal": "1.10"}),
            "{}: {v}",
            t.name
        );
        let keys: Vec<&str> = row
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["_id", "at", "n", "d"], "{}: {v}", t.name);
        drop(scratch);
    }
}

#[test]
fn mongo_cli_write_is_refused() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "cli_write_is_refused");
        let home = Home::new(&saved("prod-m", &t, true));
        let o = home.run(
            &[
                "query",
                "--write",
                "--allow-production",
                "-c",
                "prod-m",
                &format!("db.{}.insertOne({{x: 1}})", scratch.name()),
            ],
            &[("DATABASETUI_PASSWORD_PROD_M", PASSWORD)],
        );
        let v = json(&o);
        assert_eq!(o.status.code(), Some(3), "{}: {v}", t.name);
        assert_eq!(v["error"]["code"], "read_only", "{}: {v}", t.name);
        assert_eq!(v["error"]["hint"], MONGO_WRITES_LATER, "{}: {v}", t.name);
        let count = block_on(async {
            client(&t)
                .database(DB)
                .collection::<bson::Document>(scratch.name())
                .count_documents(doc! {})
                .await
                .unwrap()
        });
        assert_eq!(count, 0, "{}", t.name);
        drop(scratch);
    }
}

#[test]
fn mongo_cli_url_tables_and_dotted_describe() {
    let Some(t) = mongo_targets().into_iter().find(|t| t.name == "mongo60") else {
        return;
    };
    // A database of its own: `tables` lists all of it.
    let scratch = Scratch::database(&t, "cli_dotted");
    let db = scratch.db().to_owned();
    block_on(seed(&t, &db, "a.b", vec![doc! {"_id": 1, "cidade": "Rio"}]));
    let home = Home::new("");
    let url = format!("mongodb://localhost:{}/{db}", t.port);
    let v = ok(&home.run(&["tables", "--url", &url], &[]));
    let names: Vec<&str> = v
        .as_array()
        .unwrap_or_else(|| panic!("{v}"))
        .iter()
        .filter_map(|x| x["name"].as_str())
        .collect();
    assert_eq!(names, ["a.b"], "{v}");
    let v = ok(&home.run(&["describe", "--url", &url, "a.b"], &[]));
    let columns: Vec<&str> = v["columns"]
        .as_array()
        .unwrap_or_else(|| panic!("{v}"))
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    assert_eq!(columns, ["_id", "cidade"], "{v}");
    drop(scratch);
}
