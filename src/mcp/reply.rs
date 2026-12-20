//! What the tools return: the CLI's JSON (`--format json`) as structured
//! content, lists wrapped in an object, results cut to a size budget, and
//! errors as `{"error": {...}}` (design §6.3).

use std::io;

use rmcp::model::CallToolResult;
use serde_json::{json, Value as Json};

use super::access::access;
use super::tools::Policy;
use crate::cli::{render, OutFormat};
use crate::config::connections::{display_order, ConnectionConfig};
use crate::db::types::{SchemaInfo, TableInfo};
use crate::headless::run::{Describe, QueryOutcome};
use crate::headless::CliError;
use crate::lang::Language;

/// The most bytes of compact JSON a `query` or `execute` result may take.
pub const MAX_RESULT_BYTES: usize = 64 * 1024;

/// A successful result.
pub fn ok(v: Json) -> CallToolResult {
    CallToolResult::structured(v)
}

/// A failed call, as the CLI prints it with `--format json`.
pub fn err(e: &CliError) -> CallToolResult {
    CallToolResult::structured_error(render::error_json(e))
}

/// What a render function printed with `--format json`, parsed back.
fn rendered(f: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> Json {
    let mut buf = Vec::new();
    match f(&mut buf).and_then(|()| serde_json::from_slice(&buf).map_err(io::Error::other)) {
        Ok(v) => v,
        // Writing to memory and reading our own JSON back do not fail.
        Err(e) => json!({ "error": { "code": "database", "message": e.to_string() } }),
    }
}

/// A `query` or `execute` result in `lang` (MongoDB documents as Extended
/// JSON, with the script's `log`), cut to [`MAX_RESULT_BYTES`].
pub fn query(o: QueryOutcome, lang: Language) -> Json {
    let implicit_commit = o.implicit_commit;
    let mut v =
        rendered(|out| render::query(out, &mut io::sink(), OutFormat::Json, &o, None, lang));
    if implicit_commit {
        v["implicit_commit"] = json!(true);
    }
    fit(&mut v);
    v
}

/// Drops rows from the end of `v` until its compact JSON fits the budget,
/// keeping at least one.
fn fit(v: &mut Json) {
    let total = serde_json::to_vec(&*v).map(|b| b.len()).unwrap_or(0);
    if total <= MAX_RESULT_BYTES {
        return;
    }
    let Some(rows) = v["rows"].as_array() else {
        return;
    };
    let sizes: Vec<usize> = rows
        .iter()
        .map(|r| serde_json::to_vec(r).map(|b| b.len() + 1).unwrap_or(0))
        .collect();
    let mut used = total - sizes.iter().sum::<usize>();
    let mut keep = 0;
    for s in &sizes {
        if keep > 0 && used + s > MAX_RESULT_BYTES {
            break;
        }
        used += s;
        keep += 1;
    }
    if keep == rows.len() {
        return;
    }
    if let Some(rows) = v["rows"].as_array_mut() {
        rows.truncate(keep);
    }
    v["row_count"] = json!(keep);
    v["truncated"] = json!(true);
}

/// The connections, each with what the server allows on it.
pub fn connections(cs: &[ConnectionConfig], p: &Policy) -> Json {
    let mut list = rendered(|out| render::connections(out, OutFormat::Json, cs));
    if let Some(items) = list.as_array_mut() {
        // The list is in display order (groups first), not file order.
        for (item, i) in items.iter_mut().zip(display_order(cs)) {
            let c = &cs[i];
            item["access"] = json!(access(c.production, p));
        }
    }
    json!({ "connections": list })
}

/// The schemas.
pub fn schemas(s: &[SchemaInfo]) -> Json {
    json!({ "schemas": rendered(|out| render::schemas(out, OutFormat::Json, s)) })
}

/// The tables and views.
pub fn tables(t: &[TableInfo]) -> Json {
    json!({ "tables": rendered(|out| render::tables(out, OutFormat::Json, t)) })
}

/// One table's description.
pub fn describe(d: &Describe) -> Json {
    rendered(|out| render::describe(out, OutFormat::Json, d))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{
        ConnectionConfig, ConnectionParams, PasswordMode, TlsMode, TxDefault,
    };
    use crate::db::types::{Column, DriverKind, ExecSummary, StatementKind, Value};
    use crate::headless::run::QueryOutcome;
    use crate::headless::{CliError, ErrorCode};
    use crate::sql::Dialect;
    use std::time::Duration;

    fn outcome(rows: Vec<Vec<Value>>) -> QueryOutcome {
        QueryOutcome {
            columns: vec![
                Column {
                    name: "a".into(),
                    type_name: "integer".into(),
                },
                Column {
                    name: "b".into(),
                    type_name: "text".into(),
                },
            ],
            rows,
            truncated: false,
            summary: ExecSummary {
                kind: StatementKind::Select,
                rows_affected: None,
                extra_results: 0,
            },
            elapsed: Duration::from_millis(7),
            implicit_commit: false,
            log: Vec::new(),
        }
    }

    fn rows(n: usize, width: usize) -> Vec<Vec<Value>> {
        (0..n)
            .map(|i| vec![Value::Int(i as i64), Value::Text("x".repeat(width))])
            .collect()
    }

    #[test]
    fn query_json_matches_cli() {
        let v = query(outcome(rows(2, 3)), Language::Sql(Dialect::Sqlite));
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        for k in [
            "columns",
            "rows",
            "row_count",
            "truncated",
            "rows_affected",
            "elapsed_ms",
        ] {
            assert!(keys.contains(&k), "{keys:?}");
        }
        assert_eq!(v["row_count"], 2);
        assert_eq!(v["rows"][1]["a"], 1);
        assert_eq!(v["truncated"], false);
    }

    #[test]
    fn big_result_is_cut_to_budget() {
        let v = query(outcome(rows(500, 1024)), Language::Sql(Dialect::Sqlite));
        assert!(serde_json::to_vec(&v).unwrap().len() <= MAX_RESULT_BYTES);
        assert_eq!(v["truncated"], true);
        let n = v["rows"].as_array().unwrap().len();
        assert!(n > 10 && n < 500, "{n}");
        assert_eq!(v["row_count"], n);
    }

    #[test]
    fn one_huge_row_is_kept() {
        let v = query(outcome(rows(1, 1 << 20)), Language::Sql(Dialect::Sqlite));
        assert_eq!(v["rows"].as_array().unwrap().len(), 1);
        assert_eq!(v["truncated"], false);
    }

    #[test]
    fn truncated_by_limit_stays_truncated() {
        let mut o = outcome(rows(3, 1));
        o.truncated = true;
        assert_eq!(query(o, Language::Sql(Dialect::Sqlite))["truncated"], true);
    }

    #[test]
    fn write_notes_implicit_commit() {
        let mut o = outcome(vec![]);
        o.columns.clear();
        o.summary.rows_affected = Some(4);
        o.implicit_commit = true;
        let v = query(o, Language::Sql(Dialect::Mysql));
        assert_eq!(v["rows_affected"], 4);
        assert_eq!(v["implicit_commit"], true);
    }

    #[test]
    fn error_shape() {
        let e = CliError::new(ErrorCode::ReadOnly, "no").with_hint("do this");
        let r = err(&e);
        assert_eq!(r.is_error, Some(true));
        assert_eq!(
            r.structured_content.unwrap(),
            serde_json::json!({"error": {"code": "read_only", "message": "no", "hint": "do this"}})
        );
        let r = err(&CliError::new(ErrorCode::Database, "boom").with_log(vec!["a".into()]));
        assert_eq!(
            r.structured_content.unwrap()["error"]["log"],
            serde_json::json!(["a"])
        );
    }

    #[test]
    fn connections_carry_access_and_no_password() {
        let c = ConnectionConfig {
            id: "p1".into(),
            name: "prod".into(),
            group: None,
            kind: DriverKind::Postgres,
            production: true,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            params: ConnectionParams::Network {
                host: "db".into(),
                port: 5432,
                user: "u".into(),
                database: Some("sales".into()),
                password: PasswordMode::Keyring,
                tls: TlsMode::default(),
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        };
        let p = Policy {
            write: true,
            allow_production: false,
            max_rows: 1000,
        };
        let v = connections(&[c], &p);
        let item = &v["connections"][0];
        assert_eq!(item["name"], "prod");
        assert_eq!(item["access"], "read");
        assert_eq!(item["password"], "keyring");
        assert!(!v.to_string().contains("secret"));
    }

    #[test]
    fn access_follows_each_connection_when_groups_reorder_the_list() {
        let sqlite = |id: &str, group: Option<&str>, production: bool| ConnectionConfig {
            id: id.into(),
            name: id.into(),
            group: group.map(Into::into),
            kind: DriverKind::Sqlite,
            production,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            params: ConnectionParams::Sqlite {
                path: format!("/tmp/{id}.db").into(),
            },
        };
        // In the file, the production connection comes first; on the list,
        // the group comes first.
        let cs = [
            sqlite("prod", None, true),
            sqlite("dev", Some("Acme"), false),
        ];
        let p = Policy {
            write: true,
            allow_production: false,
            max_rows: 1000,
        };
        let v = connections(&cs, &p);
        let list = v["connections"].as_array().unwrap();
        assert_eq!(list[0]["name"], "dev");
        assert_eq!(list[0]["access"], "write", "{v}");
        assert_eq!(list[1]["name"], "prod");
        assert_eq!(list[1]["access"], "read", "{v}");
    }
}
