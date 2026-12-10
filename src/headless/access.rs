//! Which statements the CLI runs, and how: read-only by default, writes
//! with `--write`, writes on production with `--allow-production` too, and
//! destructive statements never on production (design §7).

use super::{CliError, ErrorCode};
use crate::ai::guard::{self, AgentMode, Rejection, Verdict};
use crate::sql::safety::{destructive, DestructiveReason};
use crate::sql::Dialect;

/// The write flags of `query`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteFlags {
    /// `--write`.
    pub write: bool,
    /// `--allow-production`.
    pub allow_production: bool,
}

/// How an accepted statement runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// On a read-only session, where the database itself refuses writes.
    ReadOnly,
    /// In a transaction committed on success. `implicit_commit`: a
    /// MySQL/MariaDB statement that commits by itself (DDL), so it cannot be
    /// rolled back.
    Write {
        /// The statement commits implicitly.
        implicit_commit: bool,
    },
}

/// Decides whether and how `sql` runs on a connection (`production`)
/// given the flags.
pub fn decide(
    sql: &str,
    dialect: Dialect,
    production: bool,
    flags: WriteFlags,
) -> Result<Plan, CliError> {
    match guard::check(sql, dialect, AgentMode::ReadOnly, production) {
        Ok(_) => return Ok(Plan::ReadOnly),
        Err(Rejection::NotReadOnly) => {}
        Err(r) => return Err(rejected(r)),
    }
    if !flags.write {
        return Err(CliError::new(
            ErrorCode::ReadOnly,
            "This statement writes, and the CLI is read-only by default.",
        )
        .with_hint("Run it again with --write to allow writes."));
    }
    if production && !flags.allow_production {
        return Err(CliError::new(
            ErrorCode::Production,
            "This statement writes on a production connection.",
        )
        .with_hint("Add --allow-production (with --write) to allow writes on production."));
    }
    let destructive_here = |reason: DestructiveReason| -> CliError {
        CliError::new(
            ErrorCode::Destructive,
            format!(
                "Destructive statement ({}) refused on a production connection.",
                describe(reason)
            ),
        )
        .with_hint(
            "The CLI never runs DROP, TRUNCATE or DELETE/UPDATE without WHERE on production; \
             use the TUI, which asks for confirmation.",
        )
    };
    match guard::check(sql, dialect, AgentMode::Free, production) {
        Err(r) => Err(rejected(r)),
        Ok(Verdict::Run) => Ok(Plan::Write {
            implicit_commit: false,
        }),
        Ok(Verdict::ConfirmDestructive(reason)) => Err(destructive_here(reason)),
        Ok(Verdict::ConfirmImplicitCommit) => {
            // The guard answers this before it looks for a destructive
            // statement, so look here (a MySQL `DROP TABLE`).
            match destructive(sql, dialect) {
                Some(reason) if production => Err(destructive_here(reason)),
                _ => Ok(Plan::Write {
                    implicit_commit: true,
                }),
            }
        }
    }
}

/// A guard rejection as a CLI error.
fn rejected(r: Rejection) -> CliError {
    CliError::new(ErrorCode::Rejected, r.message())
}

/// Short English name of a destructive statement.
fn describe(reason: DestructiveReason) -> &'static str {
    match reason {
        DestructiveReason::DeleteWithoutWhere => "DELETE without WHERE",
        DestructiveReason::UpdateWithoutWhere => "UPDATE without WHERE",
        DestructiveReason::Drop => "DROP",
        DestructiveReason::Truncate => "TRUNCATE",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: WriteFlags = WriteFlags {
        write: false,
        allow_production: false,
    };
    const WRITE: WriteFlags = WriteFlags {
        write: true,
        allow_production: false,
    };
    const BOTH: WriteFlags = WriteFlags {
        write: true,
        allow_production: true,
    };

    fn code(sql: &str, d: Dialect, prod: bool, f: WriteFlags) -> ErrorCode {
        decide(sql, d, prod, f).unwrap_err().code
    }

    #[test]
    fn reads_always_run_read_only() {
        for prod in [false, true] {
            for f in [NONE, WRITE, BOTH] {
                assert_eq!(
                    decide("select 1", Dialect::Postgres, prod, f),
                    Ok(Plan::ReadOnly)
                );
            }
        }
    }

    #[test]
    fn writes_need_write() {
        let e = decide("insert into t values (1)", Dialect::Sqlite, false, NONE).unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert!(e.hint.as_deref().unwrap_or("").contains("--write"), "{e:?}");
        assert_eq!(
            decide("insert into t values (1)", Dialect::Sqlite, false, WRITE),
            Ok(Plan::Write {
                implicit_commit: false
            })
        );
    }

    #[test]
    fn production_needs_allow_production() {
        let e = decide("insert into t values (1)", Dialect::Postgres, true, WRITE).unwrap_err();
        assert_eq!(e.code, ErrorCode::Production);
        assert!(
            e.hint
                .as_deref()
                .unwrap_or("")
                .contains("--allow-production"),
            "{e:?}"
        );
        assert_eq!(
            decide("insert into t values (1)", Dialect::Postgres, true, BOTH),
            Ok(Plan::Write {
                implicit_commit: false
            })
        );
    }

    #[test]
    fn destructive_refused_only_on_production() {
        assert_eq!(
            code("delete from t", Dialect::Postgres, true, BOTH),
            ErrorCode::Destructive
        );
        assert_eq!(
            decide("delete from t", Dialect::Postgres, false, WRITE),
            Ok(Plan::Write {
                implicit_commit: false
            })
        );
    }

    #[test]
    fn mysql_drop_on_production_is_destructive() {
        // The guard answers ConfirmImplicitCommit before it looks for a
        // destructive statement (review focus 1).
        assert_eq!(
            code("drop table t", Dialect::Mysql, true, BOTH),
            ErrorCode::Destructive
        );
        assert_eq!(
            decide("drop table t", Dialect::Mysql, false, WRITE),
            Ok(Plan::Write {
                implicit_commit: true
            })
        );
    }

    #[test]
    fn guard_rejections() {
        let e = decide("select 1; select 2", Dialect::Postgres, false, NONE).unwrap_err();
        assert_eq!(e.code, ErrorCode::Rejected);
        assert!(e.message.contains("exactly one"), "{e:?}");
        assert_eq!(
            code(
                "create index concurrently i on t(a)",
                Dialect::Postgres,
                false,
                WRITE
            ),
            ErrorCode::Rejected
        );
        assert_eq!(
            code("begin", Dialect::Postgres, false, WRITE),
            ErrorCode::Rejected
        );
    }
}
