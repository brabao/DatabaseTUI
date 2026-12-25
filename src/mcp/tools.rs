//! The MCP server's tools: their specs, the parsing of a call's arguments
//! and the server's instructions (design §6).

use std::sync::Arc;

use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use serde_json::{json, Map, Value as Json};

/// Rows a `query` or `execute` returns when the call names no `limit`.
pub const DEFAULT_LIMIT: usize = crate::cli::DEFAULT_LIMIT;

/// What the server was started to allow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// `--write`: the `execute` tool exists.
    pub write: bool,
    /// `--allow-production`: `execute` may write on production connections.
    pub allow_production: bool,
    /// `--max-rows`: the highest `limit` a call may ask for.
    pub max_rows: usize,
}

/// The connection a call works on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conn {
    /// A saved connection's name or id.
    pub connection: String,
    /// A database other than the connection's own.
    pub database: Option<String>,
    /// The group to look the connection up in.
    pub group: Option<String>,
}

/// A parsed tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    /// `list_connections`
    ListConnections {
        /// Only the connections of this group.
        group: Option<String>,
    },
    /// `list_schemas`
    ListSchemas {
        /// The connection.
        conn: Conn,
    },
    /// `list_tables`
    ListTables {
        /// The connection.
        conn: Conn,
        /// The schema (`None`: the session's default).
        schema: Option<String>,
    },
    /// `describe_table`
    Describe {
        /// The connection.
        conn: Conn,
        /// `table`, or `schema.table` when `schema` is `None`.
        table: String,
        /// The schema.
        schema: Option<String>,
    },
    /// `query`: read-only.
    Query {
        /// The connection.
        conn: Conn,
        /// One SQL statement, or a MongoDB script (`sql` or `script`).
        sql: String,
        /// Rows to return.
        limit: usize,
    },
    /// `execute`: may write.
    Execute {
        /// The connection.
        conn: Conn,
        /// One SQL statement, or a MongoDB script (`sql` or `script`).
        sql: String,
        /// Rows to return (`RETURNING`).
        limit: usize,
    },
}

const CONNECTION: &str =
    "Name (any case) or id of a saved connection, as list_connections shows it.";
const GROUP: &str = "Group (company or client folder) of the connection, as list_connections \
                     shows it; give it when the user names one, or when two connections share \
                     a name.";
const DATABASE: &str =
    "A database other than the connection's own (optional; MySQL/MariaDB call it a schema too).";
const TABLE: &str = "Table, or schema.table when schema is not given. On MongoDB, the whole \
                     collection name (dots included); the database goes in schema.";
const SQL: &str = "Exactly one SQL statement, in the connection's dialect. On MongoDB, a \
                   mongosh-style script (see script).";
const SCRIPT: &str = "A mongosh-style script for a MongoDB connection (several statements \
                      allowed; the last one's result is returned). A SELECT in it is \
                      translated to an aggregate; other SQL does not run. A synonym of sql: \
                      give one of the two.";

fn string(description: &str) -> Json {
    json!({ "type": "string", "description": description })
}

fn limit(max_rows: usize) -> Json {
    let default = DEFAULT_LIMIT.min(max_rows);
    json!({
        "type": "integer",
        "minimum": 1,
        "maximum": max_rows,
        "description": format!(
            "Most rows to return (default {default}, at most {max_rows}). A cut result says \
             \"truncated\": true."
        ),
    })
}

/// A closed object schema: `fields` are its properties, `required` the
/// names that must be given.
fn schema(fields: &[(&str, Json)], required: &[&str]) -> Arc<JsonObject> {
    let props: Map<String, Json> = fields
        .iter()
        .map(|(n, v)| ((*n).to_owned(), v.clone()))
        .collect();
    let mut o = Map::new();
    o.insert("type".into(), json!("object"));
    o.insert("properties".into(), Json::Object(props));
    o.insert("required".into(), json!(required));
    o.insert("additionalProperties".into(), json!(false));
    Arc::new(o)
}

fn read_only() -> ToolAnnotations {
    ToolAnnotations::new()
        .read_only(true)
        .destructive(false)
        .idempotent(true)
        .open_world(false)
}

/// The tools of a server started with `p`, in a fixed order.
pub fn tools(p: &Policy) -> Vec<Tool> {
    let conn = ("connection", string(CONNECTION));
    let group = ("group", string(GROUP));
    let db = ("database", string(DATABASE));
    let mut out = vec![
        Tool::new(
            "list_connections",
            "List the saved connections this server can use: name, group, engine, target, \
             database, whether it is a production connection, \"access\": \"read\" or \
             \"write\" (what this server allows on it), and \"language\": \"sql\" or \
             \"mongodb-shell\" (what query takes). Start here. Never shows a password.",
            schema(
                &[("group", string("Only the connections of this group."))],
                &[],
            ),
        )
        .annotate(read_only()),
        Tool::new(
            "list_schemas",
            "List the schemas of a connection (the databases, on MySQL and MariaDB).",
            schema(&[conn.clone(), group.clone(), db.clone()], &["connection"]),
        )
        .annotate(read_only()),
        Tool::new(
            "list_tables",
            "List the tables and views of a schema, with their type.",
            schema(
                &[
                    conn.clone(),
                    group.clone(),
                    (
                        "schema",
                        string("Schema name (optional; default: the connection's default schema, such as public or main)."),
                    ),
                    db.clone(),
                ],
                &["connection"],
            ),
        )
        .annotate(read_only()),
        Tool::new(
            "describe_table",
            "Describe one table or view: columns (type, nullable, default, primary key), foreign \
             keys in both directions and indexes. Use it instead of guessing column names.",
            schema(
                &[
                    conn.clone(),
                    group.clone(),
                    ("table", string(TABLE)),
                    ("schema", string("Schema name (optional).")),
                    db.clone(),
                ],
                &["connection", "table"],
            ),
        )
        .annotate(read_only()),
        Tool::new(
            "query",
            "Run exactly one read-only SQL statement (SELECT, WITH, SHOW, EXPLAIN, ...), or on a \
             MongoDB connection a mongosh-style JavaScript script, and return its columns and \
             rows as JSON. On SQL the database itself enforces read-only; a MongoDB script that \
             writes is refused before the write is sent. On MongoDB a SELECT is translated to an \
             aggregate. Select only the columns you need.",
            schema(
                &[
                    conn.clone(),
                    group.clone(),
                    ("sql", string(SQL)),
                    ("script", string(SCRIPT)),
                    db.clone(),
                    ("limit", limit(p.max_rows)),
                ],
                &["connection"],
            ),
        )
        .annotate(read_only()),
    ];
    if p.write {
        let production = if p.allow_production {
            "Production connections are writable too, but destructive statements (DROP, \
             TRUNCATE, DELETE or UPDATE without WHERE; on MongoDB drop, dropDatabase, \
             dropIndex, renameCollection, deleteMany({}), updateMany({}, ...) and a bulkWrite \
             with one of the last two) are refused there."
        } else {
            "Production connections are read-only here."
        };
        out.push(
            Tool::new(
                "execute",
                format!(
                    "Run a statement that may write. SQL: exactly one statement (INSERT, UPDATE, \
                     DELETE, DDL), in its own transaction: committed when it succeeds, rolled back \
                     on an error or a timeout; returns rows_affected, and the rows of a RETURNING \
                     clause. MongoDB: a mongosh-style script; returns rows_affected, the last \
                     statement's result and, in log, what print() wrote. On a replica set or \
                     sharded cluster the whole script is one transaction: committed at its end, \
                     rolled back on an error or a timeout, even if the script catches the error of \
                     an operation in it. Some reads (getIndexes, estimatedDocumentCount, stats, collection \
                     listings, a read runCommand, db.aggregate or a pipeline with a stage such as \
                     $indexStats or $unionWith, and distinct on a sharded cluster) run outside the \
                     transaction and may not see what the script has not committed yet. Some \
                     operations cannot be in a transaction: \
                     createCollection, createView, createIndex, drop, dropIndex, dropDatabase, \
                     renameCollection, $out, $merge and writes to capped or time-series \
                     collections; a standalone server has no transactions at all. What the script \
                     wrote before one of these is committed first, and stays even if the script \
                     fails later. An answer or error of a script that sent a write has \"atomic\": \
                     true when every write was in the transaction (in an error: nothing stayed) or \
                     false when not (in an error: part of what it wrote may have stayed, so check \
                     the data before running the script again). An error saying the server did not \
                     confirm the commit has no atomic: the writes may have been applied, so check \
                     too. Administrative commands (runCommand other than reads, writes to admin, \
                     config, local or system.*) never run. {production} Use query for reads."
                ),
                schema(
                    &[
                        conn,
                        group,
                        ("sql", string(SQL)),
                        ("script", string(SCRIPT)),
                        db,
                        ("limit", limit(p.max_rows)),
                    ],
                    &["connection"],
                ),
            )
            .annotate(
                ToolAnnotations::new()
                    .read_only(false)
                    .destructive(true)
                    .idempotent(false)
                    .open_world(false),
            ),
        );
    }
    out
}

/// The server's instructions to the agent.
/// `groups`: the display names of the groups the server is restricted to
/// (empty: every connection).
pub fn instructions(p: &Policy, groups: &[String]) -> String {
    let access = match (p.write, p.allow_production) {
        (false, _) => {
            "This server is read-only: query runs reads only, and there is no execute tool."
                .to_owned()
        }
        (true, false) => "The execute tool writes on non-production connections; production \
                          connections are read-only here."
            .to_owned(),
        (true, true) => "The execute tool writes on every connection; on production ones, \
                         destructive statements (DROP, TRUNCATE, DELETE or UPDATE without WHERE, \
                         and on MongoDB drop, deleteMany({}) and the like) are refused."
            .to_owned(),
    };
    let mongo_writes = if p.write {
        "MongoDB scripts write only through execute. A failed one can leave writes behind: when \
         its error says \"atomic\": false, or that the commit was not confirmed, check the data \
         before running it again."
    } else {
        "query never writes."
    };
    let scope = match groups {
        [] => String::new(),
        [one] => format!(" This server sees only the connections of group {one}."),
        many => format!(
            " This server sees only the connections of groups {}.",
            many.join(", ")
        ),
    };
    format!(
        "SQL and MongoDB databases, through the user's saved connections. Connections are \
         organized in groups (usually a company or client): when the user names a group, pass \
         it as group.{scope} Start with list_connections: each connection says its language, \
         \"sql\" or \"mongodb-shell\". Explore with list_schemas, list_tables and \
         describe_table before writing a statement. SQL: one statement per call, each in its \
         own transaction. MongoDB: pass a mongosh-style script (in script or sql); it may have \
         several statements, runs in a fresh context on every call, and returns the last \
         statement's result plus what print() wrote in log. {mongo_writes} {access} Select \
         only the columns you need and keep limit small (default {DEFAULT_LIMIT}). Errors come \
         back as {{\"error\": {{\"code\", \"message\", \"hint\"}}}}: follow the hint."
    )
}

/// Parses the arguments of a call to `name`. `Err` is the message of an
/// invalid-params error.
pub fn parse(name: &str, args: Option<&Map<String, Json>>, p: &Policy) -> Result<Call, String> {
    let empty = Map::new();
    let a = Args {
        map: args.unwrap_or(&empty),
    };
    let allowed: &[&str] = match name {
        "list_connections" => &["group"],
        "list_schemas" => &["connection", "group", "database"],
        "list_tables" => &["connection", "group", "schema", "database"],
        "describe_table" => &["connection", "group", "table", "schema", "database"],
        "query" => &["connection", "group", "sql", "script", "database", "limit"],
        "execute" if p.write => &["connection", "group", "sql", "script", "database", "limit"],
        _ => return Err(format!("unknown tool '{name}'")),
    };
    if let Some(extra) = a.map.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("'{name}' takes no argument '{extra}'"));
    }
    let conn = || -> Result<Conn, String> {
        Ok(Conn {
            connection: a.required("connection")?,
            database: a.optional("database")?,
            group: a.optional("group")?,
        })
    };
    Ok(match name {
        "list_connections" => Call::ListConnections {
            group: a.optional("group")?,
        },
        "list_schemas" => Call::ListSchemas { conn: conn()? },
        "list_tables" => Call::ListTables {
            conn: conn()?,
            schema: a.optional("schema")?,
        },
        "describe_table" => Call::Describe {
            conn: conn()?,
            table: a.required("table")?,
            schema: a.optional("schema")?,
        },
        "query" => Call::Query {
            conn: conn()?,
            sql: a.statement()?,
            limit: a.limit(p.max_rows)?,
        },
        _ => Call::Execute {
            conn: conn()?,
            sql: a.statement()?,
            limit: a.limit(p.max_rows)?,
        },
    })
}

struct Args<'a> {
    map: &'a Map<String, Json>,
}

impl Args<'_> {
    fn optional(&self, k: &str) -> Result<Option<String>, String> {
        match self.map.get(k) {
            None | Some(Json::Null) => Ok(None),
            Some(Json::String(s)) if !s.trim().is_empty() => Ok(Some(s.clone())),
            Some(_) => Err(format!("'{k}' must be a non-empty string")),
        }
    }

    fn required(&self, k: &str) -> Result<String, String> {
        self.optional(k)?
            .ok_or_else(|| format!("'{k}' is required (a non-empty string)"))
    }

    /// `sql` or its synonym `script`: exactly one of the two.
    fn statement(&self) -> Result<String, String> {
        match (self.optional("sql")?, self.optional("script")?) {
            (Some(_), Some(_)) => Err("give either 'sql' or 'script', not both".into()),
            (Some(s), None) | (None, Some(s)) => Ok(s),
            (None, None) => {
                Err("'sql' (or 'script') is required: the statement or script to run.".into())
            }
        }
    }

    fn limit(&self, max_rows: usize) -> Result<usize, String> {
        let bad = || format!("'limit' must be an integer from 1 to {max_rows}");
        match self.map.get("limit") {
            None | Some(Json::Null) => Ok(DEFAULT_LIMIT.min(max_rows)),
            Some(v) => match v.as_u64() {
                Some(n) if n >= 1 && n <= max_rows as u64 => Ok(n as usize),
                _ => Err(bad()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policy(write: bool, allow_production: bool) -> Policy {
        Policy {
            write,
            allow_production,
            max_rows: 1000,
        }
    }

    fn names(p: &Policy) -> Vec<String> {
        tools(p).into_iter().map(|t| t.name.into_owned()).collect()
    }

    fn args(v: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn read_only_server_has_no_execute() {
        assert_eq!(
            names(&policy(false, false)),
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
    fn write_server_has_execute() {
        assert_eq!(names(&policy(true, false)).last().unwrap(), "execute");
        let t = tools(&policy(true, false));
        let execute = t.iter().find(|t| t.name == "execute").unwrap();
        let a = execute.annotations.as_ref().unwrap();
        assert_eq!(a.read_only_hint, Some(false));
        assert_eq!(a.destructive_hint, Some(true));
        let query = t.iter().find(|t| t.name == "query").unwrap();
        assert_eq!(
            query.annotations.as_ref().unwrap().read_only_hint,
            Some(true)
        );
    }

    #[test]
    fn tools_snapshot() {
        insta::assert_snapshot!(serde_json::to_string_pretty(&tools(&policy(true, false))).unwrap());
    }

    #[test]
    fn parse_query_defaults_limit() {
        let p = policy(false, false);
        let call = parse(
            "query",
            Some(&args(json!({"connection": "sales", "sql": "select 1"}))),
            &p,
        )
        .unwrap();
        assert_eq!(
            call,
            Call::Query {
                conn: Conn {
                    connection: "sales".into(),
                    database: None,
                    group: None,
                },
                sql: "select 1".into(),
                limit: 200,
            }
        );
        let call = parse(
            "describe_table",
            Some(&args(
                json!({"connection": "s", "table": "t", "schema": "public", "database": "d"}),
            )),
            &p,
        )
        .unwrap();
        assert_eq!(
            call,
            Call::Describe {
                conn: Conn {
                    connection: "s".into(),
                    database: Some("d".into()),
                    group: None,
                },
                table: "t".into(),
                schema: Some("public".into()),
            }
        );
        assert_eq!(
            parse("list_connections", None, &p).unwrap(),
            Call::ListConnections { group: None }
        );
    }

    #[test]
    fn parse_group() {
        let p = policy(false, false);
        assert_eq!(
            parse(
                "list_connections",
                Some(&args(json!({"group": "Vebi"}))),
                &p
            )
            .unwrap(),
            Call::ListConnections {
                group: Some("Vebi".into())
            }
        );
        for (tool, extra) in [
            ("list_schemas", json!({})),
            ("list_tables", json!({})),
            ("describe_table", json!({"table": "t"})),
            ("query", json!({"sql": "select 1"})),
        ] {
            let mut a = args(json!({"connection": "Produção", "group": "Gestcom"}));
            a.extend(args(extra));
            let call = parse(tool, Some(&a), &p).unwrap();
            let conn = match call {
                Call::ListSchemas { conn }
                | Call::ListTables { conn, .. }
                | Call::Describe { conn, .. }
                | Call::Query { conn, .. }
                | Call::Execute { conn, .. } => conn,
                Call::ListConnections { .. } => unreachable!(),
            };
            assert_eq!(conn.group.as_deref(), Some("Gestcom"), "{tool}");
        }
        for t in tools(&policy(true, false)) {
            let props = t.input_schema.get("properties").unwrap();
            assert!(props.get("group").is_some(), "{}", t.name);
        }
    }

    #[test]
    fn parse_rejects() {
        let p = Policy {
            write: false,
            allow_production: false,
            max_rows: 50,
        };
        let e = |name: &str, v: serde_json::Value| parse(name, Some(&args(v)), &p).unwrap_err();
        assert!(e("query", json!({"sql": "select 1"})).contains("connection"));
        assert!(e("query", json!({"connection": "s", "sql": 1})).contains("sql"));
        assert!(e("query", json!({"connection": "s", "sql": "x", "limit": 0})).contains("limit"));
        assert!(e("query", json!({"connection": "s", "sql": "x", "limit": 51})).contains("50"));
        assert!(e(
            "query",
            json!({"connection": "s", "sql": "x", "limit": 1.5})
        )
        .contains("limit"));
        assert!(e("query", json!({"connection": "s", "sql": "x", "foo": 1})).contains("foo"));
        assert!(e("list_schemas", json!({"connection": ""})).contains("connection"));
        assert!(e("nope", json!({})).contains("nope"));
        // `execute` does not exist on a read-only server.
        assert!(e("execute", json!({"connection": "s", "sql": "x"})).contains("execute"));
        assert!(parse("query", None, &p).unwrap_err().contains("connection"));
    }

    #[test]
    fn script_is_a_synonym_of_sql() {
        let p = policy(false, false);
        let args = |v: Json| v.as_object().cloned();
        let a = parse(
            "query",
            args(json!({"connection": "m", "script": "db.c.find()"})).as_ref(),
            &p,
        )
        .unwrap();
        let b = parse(
            "query",
            args(json!({"connection": "m", "sql": "db.c.find()"})).as_ref(),
            &p,
        )
        .unwrap();
        assert_eq!(a, b);
        assert_eq!(
            parse(
                "query",
                args(json!({"connection": "m", "sql": "1", "script": "1"})).as_ref(),
                &p
            )
            .unwrap_err(),
            "give either 'sql' or 'script', not both"
        );
        assert_eq!(
            parse("query", args(json!({"connection": "m"})).as_ref(), &p).unwrap_err(),
            "'sql' (or 'script') is required: the statement or script to run."
        );
    }

    #[test]
    fn small_max_rows_lowers_the_default() {
        let p = Policy {
            write: false,
            allow_production: false,
            max_rows: 50,
        };
        let call = parse(
            "query",
            Some(&args(json!({"connection": "s", "sql": "select 1"}))),
            &p,
        )
        .unwrap();
        assert!(matches!(call, Call::Query { limit: 50, .. }));
        let t = tools(&p);
        let q = t.iter().find(|t| t.name == "query").unwrap();
        let d = q.input_schema["properties"]["limit"]["description"]
            .as_str()
            .unwrap();
        assert!(d.contains("default 50, at most 50"), "{d}");
    }

    #[test]
    fn instructions_speak_of_groups() {
        let all = instructions(&policy(false, false), &[]);
        assert!(all.contains("pass it as group"), "{all}");
        assert!(!all.contains("sees only"), "{all}");
        let one = instructions(&policy(false, false), &["Vebi".into()]);
        assert!(
            one.contains("This server sees only the connections of group Vebi."),
            "{one}"
        );
        let two = instructions(&policy(false, false), &["Gestcom".into(), "Vebi".into()]);
        assert!(two.contains("groups Gestcom, Vebi."), "{two}");
    }

    #[test]
    fn instructions_say_the_policy() {
        let ro = instructions(&policy(false, false), &[]);
        assert!(ro.contains("read-only"), "{ro}");
        assert!(ro.contains("list_connections"), "{ro}");
        let w = instructions(&policy(true, false), &[]);
        assert!(w.contains("production connections are read-only"), "{w}");
        let wp = instructions(&policy(true, true), &[]);
        assert!(wp.contains("destructive"), "{wp}");
        assert!(ro.contains("query never writes."), "{ro}");
        assert!(w.contains("write only through execute"), "{w}");
        for text in [&ro, &w, &wp] {
            assert!(!text.contains("only reads."), "{text}");
        }
    }

    /// What an agent must know before it writes to MongoDB.
    #[test]
    fn execute_says_what_a_failed_script_leaves() {
        let t = tools(&policy(true, false));
        let execute = t.iter().find(|t| t.name == "execute").unwrap();
        let d = execute.description.as_deref().unwrap();
        for part in [
            "one transaction",
            "standalone server has no transactions",
            "nothing stayed",
            "may have stayed",
            "did not confirm the commit",
            "Administrative commands",
        ] {
            assert!(d.contains(part), "{part}: {d}");
        }
        assert!(!d.contains("only reads"), "{d}");
    }
}
