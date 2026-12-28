//! Which statements the CLI runs, and how: read-only by default, writes
//! with `--write`, writes on production with `--allow-production` too, and
//! destructive statements never on production (design §7).

use super::error::{USE_ALLOW_PRODUCTION, USE_WRITE};
use super::{CliError, ErrorCode};
use crate::ai::guard::{self, AgentMode, Rejection, Verdict};
use crate::lang::Language;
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
        .with_hint(USE_WRITE));
    }
    if production && !flags.allow_production {
        return Err(CliError::new(
            ErrorCode::Production,
            "This statement writes on a production connection.",
        )
        .with_hint(USE_ALLOW_PRODUCTION));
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

/// Decides whether and how `sql`, in language `lang`, runs on a connection (`production`)
/// given the flags. SQL goes through [`decide`]; for a MongoDB script the flags alone say
/// whether its session may write, and the session's barrier refuses the rest before any I/O:
/// one rule, the barrier's, decides what a write is. The front end passes the errors of the
/// run through [`refused`].
pub fn decide_in(
    lang: Language,
    sql: &str,
    production: bool,
    flags: WriteFlags,
) -> Result<Plan, CliError> {
    match lang {
        Language::Sql(dialect) => decide(sql, dialect, production, flags),
        Language::MongoShell if crate::mongo::split_statements(sql).is_empty() => {
            Err(no_statement())
        }
        Language::MongoShell if flags.write && (!production || flags.allow_production) => {
            Ok(Plan::Write {
                implicit_commit: false,
            })
        }
        Language::MongoShell => Ok(Plan::ReadOnly),
    }
}

/// The error `e` of a run on a connection (`production`) with `flags`: a write that a
/// MongoDB session refused for being read-only, when it is so only because the connection is
/// production, has the code and the hint [`decide`] gives such a statement.
pub fn refused(e: CliError, production: bool, flags: WriteFlags) -> CliError {
    if e.code == ErrorCode::ReadOnly && flags.write && production && !flags.allow_production {
        return CliError {
            code: ErrorCode::Production,
            hint: Some(USE_ALLOW_PRODUCTION.into()),
            ..e
        };
    }
    e
}

/// The error for a MongoDB script without a statement.
pub(crate) fn no_statement() -> CliError {
    CliError::new(
        ErrorCode::Rejected,
        "Nothing to run: the script has no statement.",
    )
}

/// A guard rejection as a CLI error.
fn rejected(r: Rejection) -> CliError {
    CliError::new(ErrorCode::Rejected, r.message(Language::GENERIC))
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

    /// The flags alone decide how a script runs; what it does, the session's barrier.
    #[test]
    fn mongo_writes_with_the_flags_and_needs_a_statement() {
        let write = Plan::Write {
            implicit_commit: false,
        };
        for script in ["db.c.insertOne({})", "db.c.find()", "db.c.drop()"] {
            for (production, flags, plan) in [
                (false, NONE, Plan::ReadOnly),
                (true, NONE, Plan::ReadOnly),
                (false, WRITE, write),
                (true, WRITE, Plan::ReadOnly),
                (false, BOTH, write),
                (true, BOTH, write),
                (
                    true,
                    WriteFlags {
                        write: false,
                        allow_production: true,
                    },
                    Plan::ReadOnly,
                ),
            ] {
                assert_eq!(
                    decide_in(Language::MongoShell, script, production, flags),
                    Ok(plan),
                    "{script} production={production} {flags:?}"
                );
            }
        }
        let e = decide_in(Language::MongoShell, "  // nada\n", false, BOTH).unwrap_err();
        assert_eq!(e.code, ErrorCode::Rejected);
        assert_eq!(e.message, "Nothing to run: the script has no statement.");
        assert_eq!(
            decide_in(
                Language::Sql(Dialect::Postgres),
                "select 1",
                false,
                WriteFlags::default()
            ),
            decide("select 1", Dialect::Postgres, false, WriteFlags::default())
        );
    }

    #[test]
    fn only_a_missing_allow_production_changes_a_refusal() {
        let of = |code| {
            CliError::new(code, "db.c.insertOne")
                .with_hint("hint")
                .with_log(vec!["a".into()])
        };
        let e = refused(of(ErrorCode::ReadOnly), true, WRITE);
        let want = of(ErrorCode::Production).with_hint(USE_ALLOW_PRODUCTION);
        assert_eq!(e, want);
        for (code, production, flags) in [
            (ErrorCode::ReadOnly, true, NONE),
            (ErrorCode::ReadOnly, false, WRITE),
            (ErrorCode::ReadOnly, true, BOTH),
            (ErrorCode::Database, true, WRITE),
            (ErrorCode::Destructive, true, BOTH),
        ] {
            assert_eq!(refused(of(code), production, flags), of(code));
        }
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
