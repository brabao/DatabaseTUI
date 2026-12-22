//! The CLI's access rules ([`crate::headless::access`]) as the MCP server
//! applies them: `query` never writes, `execute` writes as the server's
//! flags allow, with hints that speak of the server instead of the CLI's
//! flags. MongoDB only reads, through either tool.

use super::tools::Policy;
use crate::db::types::DriverKind;
use crate::headless::access::{decide_in, WriteFlags};
use crate::headless::{CliError, ErrorCode};
use crate::lang::Language;

pub use crate::headless::access::Plan;

/// Decides whether and how `sql`, in language `lang`, runs on a connection
/// (`production`), called by `query` (`execute = false`) or `execute`. A
/// MongoDB script always runs read-only, from either tool.
pub fn plan(
    sql: &str,
    lang: Language,
    production: bool,
    execute: bool,
    p: &Policy,
) -> Result<Plan, CliError> {
    let flags = WriteFlags {
        write: execute && lang != Language::MongoShell,
        allow_production: execute && p.allow_production,
    };
    decide_in(lang, sql, production, flags).map_err(|e| match e.code {
        ErrorCode::ReadOnly => {
            let hint = if p.write {
                "Use the execute tool for statements that write."
            } else {
                "This MCP server is read-only: it was started without --write."
            };
            CliError::new(
                ErrorCode::ReadOnly,
                "This statement writes, and query only reads.",
            )
            .with_hint(hint)
        }
        ErrorCode::Production => CliError::new(
            ErrorCode::Production,
            "This statement writes on a production connection.",
        )
        .with_hint(
            "This MCP server does not write to production connections (start it with \
             --allow-production).",
        ),
        ErrorCode::Destructive => CliError {
            hint: Some(
                "DROP, TRUNCATE and DELETE/UPDATE without WHERE never run on production \
                 through MCP; use the TUI, which asks for confirmation."
                    .into(),
            ),
            ..e
        },
        _ => e,
    })
}

/// What the server allows on a connection of `kind`: `"write"` or
/// `"read"` (always `"read"` for MongoDB).
pub fn access(kind: DriverKind, production: bool, p: &Policy) -> &'static str {
    let writable = Language::for_kind(kind) != Language::MongoShell;
    if writable && p.write && (!production || p.allow_production) {
        "write"
    } else {
        "read"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headless::ErrorCode;
    use crate::sql::Dialect;

    fn p(write: bool, allow_production: bool) -> Policy {
        Policy {
            write,
            allow_production,
            max_rows: 1000,
        }
    }

    #[test]
    fn query_refuses_writes_with_mcp_hint() {
        let e = plan(
            "delete from t",
            Language::Sql(Dialect::Sqlite),
            false,
            false,
            &p(false, false),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert!(!e.message.contains("CLI"), "{}", e.message);
        assert!(e.hint.as_deref().unwrap().contains("read-only"), "{e:?}");
        let e = plan(
            "delete from t",
            Language::Sql(Dialect::Sqlite),
            false,
            false,
            &p(true, false),
        )
        .unwrap_err();
        assert!(e.hint.as_deref().unwrap().contains("execute"), "{e:?}");
    }

    #[test]
    fn query_refuses_cte_delete() {
        let e = plan(
            "with x as (delete from t returning *) select * from x",
            Language::Sql(Dialect::Postgres),
            false,
            false,
            &p(true, true),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
    }

    #[test]
    fn execute_on_production_without_flag() {
        let e = plan(
            "delete from t where a = 1",
            Language::Sql(Dialect::Postgres),
            true,
            true,
            &p(true, false),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Production);
        assert!(
            e.hint.as_deref().unwrap().contains("--allow-production"),
            "{e:?}"
        );
        assert!(!e.message.contains("CLI"), "{}", e.message);
    }

    #[test]
    fn execute_drop_on_mysql_production() {
        let e = plan(
            "drop table t",
            Language::Sql(Dialect::Mysql),
            true,
            true,
            &p(true, true),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Destructive);
        assert!(!e.hint.as_deref().unwrap().contains("CLI"), "{e:?}");
    }

    #[test]
    fn execute_writes_and_runs_reads_read_only() {
        assert_eq!(
            plan(
                "delete from t where a = 1",
                Language::Sql(Dialect::Sqlite),
                false,
                true,
                &p(true, false)
            ),
            Ok(Plan::Write {
                implicit_commit: false
            })
        );
        assert_eq!(
            plan(
                "select 1",
                Language::Sql(Dialect::Sqlite),
                true,
                true,
                &p(true, false)
            ),
            Ok(Plan::ReadOnly)
        );
    }

    #[test]
    fn access_per_connection() {
        let pg = DriverKind::Postgres;
        assert_eq!(access(pg, false, &p(false, false)), "read");
        assert_eq!(access(pg, false, &p(true, false)), "write");
        assert_eq!(access(pg, true, &p(true, false)), "read");
        assert_eq!(access(pg, true, &p(true, true)), "write");
        assert_eq!(access(DriverKind::Mongodb, false, &p(true, true)), "read");
    }

    #[test]
    fn mongo_runs_read_only_from_either_tool() {
        let script = "db.c.insertOne({a: 1})";
        for execute in [false, true] {
            assert_eq!(
                plan(script, Language::MongoShell, true, execute, &p(true, true)),
                Ok(Plan::ReadOnly)
            );
        }
    }
}
