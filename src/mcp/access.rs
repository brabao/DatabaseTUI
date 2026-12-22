//! The CLI's access rules ([`crate::headless::access`]) as the MCP server
//! applies them: `query` never writes, `execute` writes as the server's
//! flags allow, with hints that speak of the server instead of the CLI's
//! flags.

use super::tools::Policy;
use crate::headless::access::{decide_in, WriteFlags};
use crate::headless::error::MONGO_USE_THE_APP;
use crate::headless::{CliError, ErrorCode};
use crate::lang::Language;

pub use crate::headless::access::Plan;

/// The write flags of a call to `query` (`execute = false`) or `execute`.
fn flags(execute: bool, p: &Policy) -> WriteFlags {
    WriteFlags {
        write: execute && p.write,
        allow_production: execute && p.allow_production,
    }
}

/// Decides whether and how `sql`, in language `lang`, runs on a connection
/// (`production`), called by `query` (`execute = false`) or `execute`. A
/// MongoDB script gets [`Plan::Write`] only from `execute` with the flags that
/// allow it; what it then does, the session's barrier decides ([`refused`]).
pub fn plan(
    sql: &str,
    lang: Language,
    production: bool,
    execute: bool,
    p: &Policy,
) -> Result<Plan, CliError> {
    decide_in(lang, sql, production, flags(execute, p)).map_err(|e| {
        let message = match e.code {
            ErrorCode::ReadOnly => Some("This statement writes, and query only reads."),
            ErrorCode::Production => Some("This statement writes on a production connection."),
            _ => None,
        };
        let e = match message {
            Some(m) => CliError::new(e.code, m),
            None => e,
        };
        with_mcp_hint(e, lang, p)
    })
}

/// The error `e` of a run that [`plan`] accepted: a refusal of a MongoDB
/// session's barrier gets the code [`plan`] gives such a statement and a hint
/// for an agent of this server.
pub fn refused(
    e: CliError,
    lang: Language,
    production: bool,
    execute: bool,
    p: &Policy,
) -> CliError {
    let e = crate::headless::access::refused(e, production, flags(execute, p));
    with_mcp_hint(e, lang, p)
}

/// Replaces the hint of a refusal, which speaks of the CLI, by what an agent
/// can do: use `execute`, or know how the server was started. Other errors
/// pass as they are.
fn with_mcp_hint(e: CliError, lang: Language, p: &Policy) -> CliError {
    let mongo = lang == Language::MongoShell;
    let hint = match e.code {
        ErrorCode::ReadOnly if p.write => "Use the execute tool for statements that write.",
        ErrorCode::ReadOnly => "This MCP server is read-only: it was started without --write.",
        ErrorCode::Production => {
            "This MCP server does not write to production connections (start it with \
             --allow-production)."
        }
        ErrorCode::Destructive if mongo => {
            "drop, dropDatabase, dropIndex, renameCollection, deleteMany({}), \
             updateMany({}, ...) and a bulkWrite with one of the last two never run on \
             production through MCP; use the TUI, which asks for confirmation."
        }
        ErrorCode::Destructive => {
            "DROP, TRUNCATE and DELETE/UPDATE without WHERE never run on production \
             through MCP; use the TUI, which asks for confirmation."
        }
        // Of the `rejected` errors, only the barrier's refusal comes with a hint.
        ErrorCode::Rejected if e.hint.as_deref() == Some(MONGO_USE_THE_APP) => {
            "Administrative operations (runCommand other than reads, writes to admin, config, \
             local or system.*) never run through MCP; use the TUI."
        }
        _ => return e,
    };
    e.with_hint(hint)
}

/// What the server allows on a connection (`production`): `"write"` or
/// `"read"`.
pub fn access(production: bool, p: &Policy) -> &'static str {
    if p.write && (!production || p.allow_production) {
        "write"
    } else {
        "read"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    /// The same for every engine.
    #[test]
    fn access_per_connection() {
        assert_eq!(access(false, &p(false, false)), "read");
        assert_eq!(access(false, &p(true, false)), "write");
        assert_eq!(access(true, &p(true, false)), "read");
        assert_eq!(access(true, &p(true, true)), "write");
        assert_eq!(access(false, &p(false, true)), "read");
    }

    /// `query` never writes; `execute` as the server's flags allow.
    #[test]
    fn mongo_writes_only_through_execute() {
        let script = "db.c.insertOne({a: 1})";
        let write = Plan::Write {
            implicit_commit: false,
        };
        for (production, execute, policy, want) in [
            (false, false, p(true, true), Plan::ReadOnly),
            (true, false, p(true, true), Plan::ReadOnly),
            (false, true, p(false, false), Plan::ReadOnly),
            (false, true, p(false, true), Plan::ReadOnly),
            (false, true, p(true, false), write),
            (true, true, p(true, false), Plan::ReadOnly),
            (true, true, p(true, true), write),
        ] {
            assert_eq!(
                plan(script, Language::MongoShell, production, execute, &policy),
                Ok(want),
                "production={production} execute={execute} {policy:?}"
            );
        }
    }
}
