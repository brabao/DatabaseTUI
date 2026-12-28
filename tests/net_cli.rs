//! The CLI mode (`databasetui query`, `describe`, ...) against the servers
//! of `compose.yaml`: passwords from the environment, `--url`, structure,
//! a write over the row limit, the production rules, an SSH tunnel, and
//! MongoDB scripts, read-only and with `--write`. Skipped unless `DBTUI_IT=1`
//! (run `scripts/it.sh pg18 mysql84 mongo60 mongo80 mongo80-rs ssh-bastion`,
//! or any subset).

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use bson::oid::ObjectId;
use bson::{doc, DateTime, Decimal128};
use databasetui::db::types::DriverKind;
use databasetui::i18n::{tr, trf, Msg};
use serde_json::{json, Value};

use common::mongo::{
    assert_no_transaction_left, busy_filter, client, docs, ids, mongo_toml, mongo_url, seed,
    targets as mongo_targets, LostAnswer, Scratch, DB,
};
use common::net::{enabled, running, service_running, Target, MONGO_RS, MY, PASSWORD, PG};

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

    /// Runs the binary with `env` added; panics if it has not ended after a minute.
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
        // To files: nobody has to read a pipe while this waits.
        let written = |name: &str| std::fs::File::create(self.path().join(name)).unwrap();
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(written("stdout"))
            .stderr(written("stderr"))
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("still running after a minute: {args:?}");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let read = |name: &str| std::fs::read(self.path().join(name)).unwrap();
        Output {
            status,
            stdout: read("stdout"),
            stderr: read("stderr"),
        }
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

/// SQL and JavaScript in one script, and what a `SELECT` that finds nothing says.
#[test]
fn mongo_cli_select() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "cli_select");
        let c = scratch.name();
        let docs = vec![doc! {"_id": 1, "b": 1}, doc! {"_id": 2, "a": "x", "b": 2}];
        block_on(seed(&t, DB, c, docs));
        let home = Home::new(&saved("m", &t, false));
        let query = |format: &str, script: &str| {
            home.run(
                &["query", "-c", "m", "-d", DB, "--format", format, script],
                &[("DATABASETUI_PASSWORD_M", PASSWORD)],
            )
        };
        let script = format!("const n = 1;\nprint('ação', n)\nSELECT a, b FROM {c} ORDER BY b;");
        let v = ok(&query("json", &script));
        assert_eq!(v["log"], serde_json::json!(["ação 1"]), "{}: {v}", t.name);
        let rows = r#"[{"a":null,"b":1},{"a":"x","b":2}]"#;
        assert_eq!(v["rows"].to_string(), rows, "{}", t.name);
        let o = query(
            "csv",
            &format!("SELECT b, a FROM {c} WHERE a = '2026-01-01'"),
        );
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        assert_eq!(o.status.code(), Some(0), "{}", t.name);
        assert_eq!(text(&o.stdout).trim_end(), "b,a", "{}", t.name);
        assert!(text(&o.stderr).contains("DATE '"), "{}", text(&o.stderr));
        let o = query(
            "json",
            &format!("print('é')\r\nINSERT INTO {c} (a) VALUES (1)"),
        );
        assert_eq!(o.status.code(), Some(1), "{}", t.name);
        let said = json(&o)["error"]["message"].as_str().unwrap().to_owned();
        assert!(said.contains("`insertOne`"), "{said}");
        assert!(said.ends_with("(line 2, column 1)"), "{said}");
    }
}

/// `SELECT`s for the command line, the same on MongoDB and on SQLite. `t` and `u` are the
/// collections. With no `ORDER BY`, the order of the rows does not count.
const THE_SAME: &[&str] = &[
    "SELECT _id, n, s, day FROM t",
    "SELECT n AS s, s AS n, _id AS day FROM t ORDER BY _id DESC",
    "SELECT _id FROM t WHERE n = 5",
    "SELECT _id FROM t WHERE n <> 5",
    "SELECT _id FROM t WHERE NOT (n < 5)",
    "SELECT _id FROM t WHERE n IN (1, 5, NULL) OR s NOT IN ('x', 'it''s')",
    "SELECT _id FROM t WHERE NOT (n BETWEEN 2 AND 5)",
    "SELECT _id FROM t WHERE n IS NULL AND s IS NOT NULL",
    "SELECT _id FROM t WHERE s LIKE 'x%' OR s NOT LIKE '%s'",
    "SELECT _id FROM t WHERE NOT (n > m OR s = 'x')",
    "SELECT _id FROM t WHERE n <> m",
    "SELECT _id FROM t WHERE day >= '2026-02-01' AND day < '2026-06-01'",
    "SELECT _id, CASE WHEN n > 2 THEN 'big' WHEN n <= 2 THEN 'small' ELSE '?' END AS k FROM t",
    "SELECT _id, n + m * 2 AS a, n - m - 1 AS b, -n AS c, ABS(n - 9) AS d, n % 3 AS e FROM t",
    "SELECT _id, COALESCE(n, m, 0) AS a, IFNULL(s, '-') AS b, NULLIF(n, 5) AS c FROM t",
    "SELECT _id, LOWER(s) AS a, UPPER(s) AS b, LENGTH(s) AS c, TRIM(s) AS d FROM t",
    "SELECT _id, SUBSTRING(s, 2, 1) AS a, s || '$n' AS b, '$n' AS c, NULL AS d FROM t",
    "SELECT _id, n FROM t ORDER BY n DESC, _id LIMIT 4 OFFSET 3",
    "SELECT _id FROM t ORDER BY COALESCE(n, 3), s DESC, _id LIMIT 2, 6",
    "SELECT _id FROM t ORDER BY _id LIMIT 0",
    "SELECT COUNT(*) AS a, COUNT(n) AS b, COUNT(DISTINCT s) AS c FROM t",
    "SELECT COUNT(*) AS a, MIN(n) AS b, MAX(s) AS c FROM t WHERE n > 1000",
    "SELECT s, COUNT(*) AS n, SUM(m) AS m, MIN(day) AS day FROM t GROUP BY s",
    "SELECT n AS k, COUNT(s) AS n FROM t GROUP BY n HAVING COUNT(*) > 1 ORDER BY 2 DESC, k",
    "SELECT LOWER(s) AS s, MAX(n) AS n FROM t GROUP BY LOWER(s) ORDER BY s DESC",
    "SELECT AVG(n) AS a FROM t HAVING COUNT(*) > 2",
    "SELECT DISTINCT n, s FROM t ORDER BY n, s DESC",
    "SELECT DISTINCT m FROM t",
    "SELECT a._id AS a, b._id AS b FROM t a JOIN u b ON a.n = b.n",
    "SELECT a._id AS a, b._id AS b FROM t a LEFT JOIN u b ON b.n = a.n AND b._id > 2",
    "SELECT a._id AS a FROM t a LEFT JOIN u b ON a.n = b.n WHERE b._id IS NULL ORDER BY a",
    "SELECT b.s AS s, COUNT(*) AS n FROM t a JOIN u b ON a.s = b.s GROUP BY b.s ORDER BY n, s",
    "SELECT a.s AS s, COUNT(c._id) AS n FROM t a LEFT JOIN u b ON a.n = b.n LEFT JOIN t c \
     ON c.m = b.m AND c.n > a.m WHERE a._id > 1 GROUP BY a.s HAVING COUNT(*) > 1 \
     ORDER BY n DESC, s LIMIT 3",
];

/// The command line gives the same JSON for a `SELECT` of a MongoDB collection and of a SQLite
/// table.
#[test]
fn mongo_cli_select_answers_as_sqlite() {
    let targets = mongo_targets();
    if targets.is_empty() {
        return;
    }
    // Half of what has no value is `null` on MongoDB, and the other half is missing.
    let texts = [Some("x"), None, Some("it's"), Some(" Xy "), Some("x"), None];
    let of = |i: i32, count: i32, seed: i32| {
        let n = [Some(1), Some(5), None, Some(2), Some(-3), None, Some(5)];
        let mut fields: Vec<(&str, Option<Value>)> = vec![("_id", Some(json!(i)))];
        fields.push(("n", n[((i * seed) % 7) as usize].map(|n| json!(n))));
        fields.push(("m", n[((i + seed) % 7) as usize].map(|n| json!(n))));
        fields.push(("s", texts[((i * seed + 1) % 6) as usize].map(|s| json!(s))));
        let day = (i % 4 > 0).then(|| json!(format!("2026-0{}-15", 1 + i * 8 / count)));
        fields.push(("day", day));
        fields
    };
    let tables = [("t", 17, 1), ("u", 11, 3)];
    let rows = |(_, count, seed): (&str, i32, i32)| -> Vec<_> {
        (1..=count).map(|i| of(i, count, seed)).collect()
    };
    let home = Home::new("");
    let file = home.path().join("same.db");
    let lite = format!("sqlite:{}", file.display());
    std::fs::File::create(&file).unwrap();
    for table in tables {
        let name = table.0;
        let write = |sql: &str| {
            home.run(
                &["query", "--write", "--not-production", "--url", &lite, sql],
                &[],
            )
        };
        ok(&write(&format!("CREATE TABLE {name} (_id, n, m, s, day)")));
        let row = |fields: Vec<(&str, Option<Value>)>| {
            let value = |value: Option<Value>| match value {
                None => "NULL".to_string(),
                Some(Value::String(s)) => format!("'{}'", s.replace('\'', "''")),
                Some(other) => other.to_string(),
            };
            let values: Vec<_> = fields.into_iter().map(|(_, v)| value(v)).collect();
            format!("({})", values.join(", "))
        };
        let values: Vec<_> = rows(table).into_iter().map(row).collect();
        ok(&write(&format!(
            "INSERT INTO {name} VALUES {}",
            values.join(", ")
        )));
    }
    // `LIKE` does not tell the cases apart there: no text of these shows it.
    let on_lite = THE_SAME.iter().map(|sql| {
        let query = ["query", "--url", &lite, "--limit", "0", "--format", "json"];
        ok(&home.run(&[&query[..], &[sql]].concat(), &[]))
    });
    let on_lite: Vec<_> = on_lite.collect();
    for t in targets {
        let mut scratch = Scratch::new(&t, "cli_same");
        let first = scratch.name().to_string();
        let names = [
            first.clone(),
            scratch.also(format!("{first}_u")).to_string(),
        ];
        for (name, table) in names.iter().zip(tables) {
            let docs = rows(table).into_iter().enumerate().map(|(i, fields)| {
                let is_there = |v: &Option<Value>| v.is_some() || i % 2 == 0;
                let fields = fields.into_iter().filter(|(_, v)| is_there(v));
                let bson =
                    |v: Option<Value>| bson::serialize_to_bson(&v.unwrap_or(Value::Null)).unwrap();
                fields.map(|(k, v)| (k.to_string(), bson(v))).collect()
            });
            block_on(seed(&t, DB, name, docs.collect()));
        }
        let home = Home::new(&saved("m", &t, false));
        for (sql, lite) in THE_SAME.iter().zip(&on_lite) {
            let mut of_mongo = sql.to_string();
            for (table, name) in ["t", "u"].iter().zip(&names) {
                for word in ["FROM", "JOIN"] {
                    let whole = format!("{of_mongo} ");
                    let whole =
                        whole.replace(&format!("{word} {table} "), &format!("{word} {name} "));
                    of_mongo = whole.trim_end().to_string();
                }
            }
            let v = ok(&home.run(
                &[
                    "query", "-c", "m", "--limit", "0", "--format", "json", &of_mongo,
                ],
                &[("DATABASETUI_PASSWORD_M", PASSWORD)],
            ));
            let shown = |v: &Value| {
                let row = |row: &Value| {
                    let fields = row.as_object().unwrap().iter();
                    let field = |(name, value): (&String, &Value)| match value.as_f64() {
                        Some(n) => format!("{name}: {n}"),
                        None => format!("{name}: {value}"),
                    };
                    fields.map(field).collect::<Vec<_>>().join(", ")
                };
                let mut rows: Vec<_> = v["rows"].as_array().unwrap().iter().map(row).collect();
                if !sql.contains("ORDER BY") {
                    rows.sort();
                }
                rows
            };
            let names = |v: &Value| -> Vec<Value> {
                let columns = v["columns"].as_array().unwrap().iter();
                columns.map(|column| column["name"].clone()).collect()
            };
            assert_eq!(names(&v), names(lite), "{}: {sql}", t.name);
            assert_eq!(shown(&v), shown(lite), "{}: {sql}", t.name);
            assert_eq!(v["row_count"], lite["row_count"], "{}: {sql}", t.name);
        }
    }
}

#[test]
fn mongo_cli_write_without_the_flag_is_refused() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "cli_write_is_refused");
        let home = Home::new(&saved("prod-m", &t, true));
        let o = home.run(
            &[
                "query",
                "-c",
                "prod-m",
                &format!("db.{}.insertOne({{x: 1}})", scratch.name()),
            ],
            &[("DATABASETUI_PASSWORD_PROD_M", PASSWORD)],
        );
        let v = json(&o);
        assert_eq!(o.status.code(), Some(3), "{}: {v}", t.name);
        assert_eq!(v["error"]["code"], "read_only", "{}: {v}", t.name);
        let hint = v["error"]["hint"].as_str().unwrap_or_default();
        assert!(hint.contains("--write"), "{}: {v}", t.name);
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

/// Runs `script` on `t` with `--write`, outside production, with `options` in the URL and
/// `args` added; the exit code and the JSON.
fn mongo_write(t: &Target, options: &str, script: &str, args: &[&str]) -> (Option<i32>, Value) {
    mongo_write_through(t, t.port, options, script, args)
}

/// [`mongo_write`], through `port` of this machine.
fn mongo_write_through(
    t: &Target,
    port: u16,
    options: &str,
    script: &str,
    args: &[&str],
) -> (Option<i32>, Value) {
    let home = Home::new("");
    let url = mongo_url(t, port, options);
    let mut all = vec!["query", "--url", &url, "--not-production", "--write"];
    all.extend(args);
    all.push(script);
    let o = home.run(&all, &[("DATABASETUI_PASSWORD", PASSWORD)]);
    (o.status.code(), json(&o))
}

#[test]
fn mongo_cli_writes_say_whether_they_were_atomic() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "cli_atomic");
        let in_tx = t.name == MONGO_RS;
        for (script, atomic, affected) in [
            (
                "$c.insertMany([{_id: 1}, {_id: 2}]); $c.updateMany({}, {$set: {a: 1}})",
                json!(in_tx),
                json!(4),
            ),
            ("$c.insertOne({_id: 3}); $c.find()", json!(in_tx), json!(1)),
            // Outside a transaction on every server.
            ("$c.createIndex({a: 1})", json!(false), Value::Null),
            (
                "$c.insertOne({_id: 4}); $c.dropIndexes(); $c.deleteOne({_id: 4})",
                json!(false),
                json!(2),
            ),
            // Nothing written, nothing to say.
            ("$c.find()", Value::Null, Value::Null),
        ] {
            let script = script.replace("$c", &format!("db.{}", scratch.name()));
            let (code, v) = mongo_write(&t, "", &script, &[]);
            assert_eq!(code, Some(0), "{}: {v}", t.name);
            assert_eq!(v["atomic"], atomic, "{}: {script}: {v}", t.name);
            assert_eq!(v["rows_affected"], affected, "{}: {script}: {v}", t.name);
        }
        let left = block_on(ids(&t, scratch.name()));
        assert_eq!(left, [1.into(), 2.into(), 3.into()], "{}", t.name);
    }
}

#[test]
fn mongo_cli_a_failed_script_says_what_stayed() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "cli_failed");
        let name = scratch.name();
        let in_tx = t.name == MONGO_RS;
        // What each server keeps, and in how many operations.
        for (script, atomic, left) in [
            (
                "$c.insertOne({_id: 1}); print('on'); $c.insertOne({_id: 1})",
                in_tx,
                usize::from(!in_tx),
            ),
            // What came before the index is committed with it.
            (
                "$c.insertOne({_id: 1}); $c.createIndex({a: 1}); $c.insertOne({_id: 1})",
                false,
                1,
            ),
        ] {
            let collection = format!("db.{name}");
            let script = script.replace("$c", &collection);
            let (code, v) = mongo_write(&t, "", &script, &[]);
            let what = format!("{}: {script}: {v}", t.name);
            assert_eq!(code, Some(1), "{what}");
            assert_eq!(v["error"]["code"], "database", "{what}");
            let message = v["error"]["message"].as_str().unwrap();
            assert!(message.contains("E11000"), "{what}");
            assert_eq!(v["error"]["atomic"], atomic, "{what}");
            assert_eq!(block_on(ids(&t, name)).len(), left, "{what}");
            let last = v["error"]["log"].as_array().unwrap().last().unwrap();
            let done = 1 + script.matches("createIndex").count();
            let kept = trf(Msg::MongoWritesKept, &[("n", &done)]);
            assert_eq!(last == kept.as_str(), left > 0, "{what}");
            let (code, v) = mongo_write(&t, "", &format!("{collection}.drop()"), &[]);
            assert_eq!(code, Some(0), "{v}");
        }
    }
}

/// A failure in an `async` callback nobody waits for ends the script: nothing of it is
/// committed where there are transactions, and what stayed is said where there are not.
#[test]
fn mongo_cli_a_failure_nobody_waits_for() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "cli_unhandled");
        let name = scratch.name();
        let in_tx = t.name == MONGO_RS;
        let script = format!(
            "[1, 2, 3].forEach(async i => {{ db.{name}.insertOne({{_id: i}}); \
             if (i == 2) throw new Error('bad row ' + i) }})"
        );
        let (code, v) = mongo_write(&t, "", &script, &[]);
        let what = format!("{}: {v}", t.name);
        assert_eq!(code, Some(1), "{what}");
        let message = v["error"]["message"].as_str().unwrap();
        assert!(message.contains("bad row 2"), "{what}");
        assert_eq!(v["error"]["atomic"], in_tx, "{what}");
        let left = block_on(ids(&t, name)).len();
        assert_eq!(left, if in_tx { 0 } else { 3 }, "{what}");
    }
}

/// An `updateMany` that stops at a duplicate key leaves what it had changed, if there is no
/// transaction, and the log says that it may have.
#[test]
fn mongo_cli_an_update_many_that_fails_halfway() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "cli_half_update");
        let name = scratch.name();
        let in_tx = t.name == MONGO_RS;
        let five = (1..=5).map(|n| doc! {"_id": n, "k": n}).collect();
        block_on(seed(&t, DB, name, five));
        let index = format!("db.{name}.createIndex({{k: 1}}, {{unique: true}})");
        let (code, v) = mongo_write(&t, "", &index, &[]);
        assert_eq!(code, Some(0), "{v}");
        let update = format!(
            "db.{name}.updateMany({{}}, [{{$set: {{k: {{$min: [{{$add: ['$_id', 10]}}, 14]}}}}}}])"
        );
        let (code, v) = mongo_write(&t, "", &update, &[]);
        assert_eq!(code, Some(1), "{}: {v}", t.name);
        assert_eq!(v["error"]["atomic"], in_tx, "{}: {v}", t.name);
        let log = v["error"].get("log").and_then(|l| l.as_array()).cloned();
        let want = (!in_tx).then(|| vec![tr(Msg::MongoMayBePartial).into()]);
        assert_eq!(log.filter(|l| !l.is_empty()), want, "{}: {v}", t.name);
        let (_, v) = mongo_write(
            &t,
            "",
            &format!("db.{name}.countDocuments({{k: {{$gt: 10}}}})"),
            &[],
        );
        let changed = if in_tx { 0 } else { 4 };
        assert!(
            v["rows"].to_string().contains(&format!("{changed}")),
            "{}: {v}",
            t.name
        );
    }
}

#[test]
fn mongo_cli_production_rules() {
    for t in mongo_targets() {
        let scratch = Scratch::new(&t, "cli_production");
        let name = scratch.name();
        block_on(seed(&t, DB, name, vec![doc! {"_id": 1}]));
        let home = Home::new(&saved("prod-m", &t, true));
        let run = |script: &str, flags: &[&str]| {
            let script = script.replace("$c", &format!("db.{name}"));
            let mut args = vec!["query", "-c", "prod-m"];
            args.extend(flags);
            args.push(&script);
            home.run(&args, &[("DATABASETUI_PASSWORD_PROD_M", PASSWORD)])
        };
        let write: &[&str] = &["--write"];
        let allowed: &[&str] = &["--write", "--allow-production"];
        for (script, flags, code) in [
            ("$c.insertOne({_id: 2})", write, "production"),
            ("$c.deleteMany({})", allowed, "destructive"),
            ("$c.updateMany({}, {$set: {a: 1}})", allowed, "destructive"),
            ("$c.drop()", allowed, "destructive"),
            ("$c.renameCollection('other')", allowed, "destructive"),
            ("db.dropDatabase()", allowed, "destructive"),
            ("db.runCommand({drop: 'x'})", allowed, "rejected"),
            (
                "db.getSiblingDB('admin').x.insertOne({})",
                allowed,
                "rejected",
            ),
        ] {
            // The refusal cannot be caught.
            let script = format!("try {{ {script} }} catch (e) {{}}");
            let o = run(&script, flags);
            let v = json(&o);
            assert_eq!(o.status.code(), Some(3), "{}: {script}: {v}", t.name);
            assert_eq!(v["error"]["code"], code, "{}: {script}: {v}", t.name);
        }
        assert_eq!(block_on(docs(&t, name)), [doc! {"_id": 1}], "{}", t.name);
        // What came before a refusal goes as the server can.
        let o = run("$c.insertOne({_id: 2}); $c.deleteMany({})", allowed);
        let v = json(&o);
        let in_tx = t.name == MONGO_RS;
        assert_eq!(v["error"]["code"], "destructive", "{}: {v}", t.name);
        assert_eq!(v["error"]["atomic"], in_tx, "{}: {v}", t.name);
        let left = 1 + usize::from(!in_tx);
        assert_eq!(block_on(ids(&t, name)).len(), left, "{}", t.name);
        let v = ok(&run("$c.deleteMany({_id: {$gt: 0}})", allowed));
        assert_eq!(v["rows_affected"], left, "{}: {v}", t.name);
    }
}

/// A script that runs out of time in the middle of an operation, with the pool's only
/// connection busy or not, ends soon and leaves no transaction behind.
#[test]
fn mongo_cli_a_timeout_undoes_the_script() {
    std::thread::scope(|scope| {
        for t in mongo_targets() {
            for writes in [false, true] {
                for pool_of_one in [false, true] {
                    scope.spawn(move || timed_out(&t, writes, pool_of_one));
                }
            }
        }
    });
}

/// Runs a script on `t` whose second statement, a write or not, does not end in time, with
/// one connection in the pool or as many as it takes.
fn timed_out(t: &Target, writes: bool, pool_of_one: bool) {
    let what = format!("{} writes={writes} pool_of_one={pool_of_one}", t.name);
    let scratch = Scratch::new(t, &format!("cli_timeout_{writes}_{pool_of_one}"));
    let name = scratch.name();
    let slow = doc! {"_id": 2, "slow": true};
    block_on(seed(t, DB, name, vec![doc! {"_id": 1}, slow.clone()]));
    let busy = busy_filter();
    let last = if writes {
        format!("updateMany({busy}, {{$set: {{k: 1}}}})")
    } else {
        format!("find({busy})")
    };
    let script = format!("db.{name}.insertOne({{_id: 3}}); db.{name}.{last}");
    let options = if pool_of_one { "maxPoolSize=1" } else { "" };
    let started = Instant::now();
    let (code, v) = mongo_write(t, options, &script, &["--timeout", "5"]);
    let took = started.elapsed();
    // The time limit, and one grace for the cancel and another for the rollback.
    assert!(took < Duration::from_secs(25), "{what}: {took:?}");
    assert_eq!(code, Some(4), "{what}: {v}");
    assert_eq!(v["error"]["code"], "timeout", "{what}: {v}");
    let message = v["error"]["message"].as_str().unwrap();
    let left = block_on(docs(t, name));
    if t.name == MONGO_RS {
        assert_eq!(v["error"]["atomic"], true, "{what}: {v}");
        assert_eq!(message, "Timed out.", "{what}");
        assert_eq!(left, [doc! {"_id": 1}, slow], "{what}");
        block_on(assert_no_transaction_left(t, name));
        return;
    }
    assert_eq!(v["error"]["atomic"], false, "{what}: {v}");
    let stayed = if writes {
        Msg::MongoCancelledInFlight
    } else {
        Msg::MongoCancelledAfterWrites
    };
    assert!(
        message.ends_with(&trf(stayed, &[("n", &1)])),
        "{what}: {message}"
    );
    assert_eq!(left.len(), 3, "{what}: {left:?}");
    assert_eq!(left[0].contains_key("k"), writes, "{what}: {left:?}");
}

/// The time runs out while the commit waits for an answer that never comes. Nobody knows
/// whether it was applied: the error says so and does not say `atomic`, and a transaction the
/// commit did not reach is not left open.
#[test]
fn mongo_cli_a_commit_without_an_answer_is_unknown() {
    let Some(t) = mongo_targets().into_iter().find(|t| t.name == MONGO_RS) else {
        return;
    };
    for delivered in [true, false] {
        let scratch = Scratch::new(&t, "cli_commit_unknown");
        let name = scratch.name();
        let network = LostAnswer::start(&t, "commitTransaction", delivered);
        let (code, v) = mongo_write_through(
            &t,
            network.port,
            "directConnection=true",
            &format!("db.{name}.insertOne({{_id: 1}})"),
            &["--timeout", "5"],
        );
        assert_eq!(code, Some(4), "{v}");
        let message = v["error"]["message"].as_str().unwrap();
        assert!(message.ends_with(tr(Msg::MongoCommitUnknown)), "{v}");
        assert_eq!(v["error"].get("atomic"), None, "{v}");
        let left = block_on(ids(&t, name)).len();
        assert_eq!(left, usize::from(delivered), "{v}");
        block_on(assert_no_transaction_left(&t, name));
    }
}
