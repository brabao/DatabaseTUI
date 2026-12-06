//! Statement guard: decides which SQL the agent may run in each mode.

use crate::db::types::StatementKind;
use crate::sql::safety::{
    destructive, implicit_commit, runs_outside_transaction, DestructiveReason,
};
use crate::sql::{classify, split_statements, tokenize, Dialect, TokenKind};

/// What the agent is allowed to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentMode {
    /// Only queries (`SELECT`, `SHOW`, `EXPLAIN`, ...).
    ReadOnly,
    /// Any statement except transaction control.
    Free,
}

/// What to do with an accepted statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Run it.
    Run,
    /// Ask the user first: the statement commits the open transaction.
    ConfirmImplicitCommit,
    /// Ask the user first: the statement is destructive on a production
    /// connection.
    ConfirmDestructive(DestructiveReason),
}

/// Why a statement is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// No statement.
    Empty,
    /// More than one statement.
    Several,
    /// Not a query, in read-only mode.
    NotReadOnly,
    /// `INTO OUTFILE` / `INTO DUMPFILE` (writes a server file).
    IntoOutfile,
    /// A MySQL/MariaDB executable comment (`/*! ... */`, `/*M! ... */`).
    ExecutableComment,
    /// Transaction control, which only the user may do.
    TxControl,
    /// Cannot run inside the session's transaction (PostgreSQL).
    OutsideTransaction,
}

impl Rejection {
    /// Text for the model (not the UI) saying why and what to do instead.
    pub fn message(self) -> &'static str {
        match self {
            Rejection::Empty => "No SQL statement was given. Send exactly one statement.",
            Rejection::Several => {
                "Send exactly one SQL statement per call; run the others in separate calls."
            }
            Rejection::NotReadOnly => {
                "This session is read-only: only queries are allowed (SELECT, WITH, VALUES, \
                 TABLE, SHOW, DESCRIBE, EXPLAIN). Rewrite the statement as a query, or tell \
                 the user it needs the free mode."
            }
            Rejection::ExecutableComment => {
                "MySQL executable comments (/*! ... */ and /*M! ... */) are not allowed, \
                 because the server runs their content. Write the SQL plainly, without them."
            }
            Rejection::IntoOutfile => {
                "INTO OUTFILE and INTO DUMPFILE write files on the database server and are \
                 never allowed. Return the rows with a plain SELECT instead."
            }
            Rejection::TxControl => {
                "Transaction control (BEGIN, COMMIT, ROLLBACK, SAVEPOINT, SET autocommit, ...) \
                 is not allowed: only the user can commit or roll back. Your statements run \
                 inside a transaction the user will review."
            }
            Rejection::OutsideTransaction => {
                "This statement cannot run inside a transaction (for example VACUUM or \
                 CREATE INDEX CONCURRENTLY) and is not allowed. Tell the user to run it \
                 themselves."
            }
        }
    }
}

/// Decides whether the agent may run `sql` in `mode`.
///
/// Precedence: rejection, then implicit commit (MySQL/MariaDB), then
/// destructive (only when `production`).
pub fn check(
    sql: &str,
    dialect: Dialect,
    mode: AgentMode,
    production: bool,
) -> Result<Verdict, Rejection> {
    if dialect == Dialect::Mysql && has_executable_comment(sql) {
        return Err(Rejection::ExecutableComment);
    }
    let ranges = split_statements(sql, dialect);
    let stmt = match ranges.as_slice() {
        [] => return Err(Rejection::Empty),
        [r] => &sql[r.clone()],
        _ => return Err(Rejection::Several),
    };
    let words = words(stmt, dialect);
    if has_into_file(&words) {
        return Err(Rejection::IntoOutfile);
    }
    match mode {
        AgentMode::ReadOnly => {
            if is_query(stmt, dialect, &words) {
                Ok(Verdict::Run)
            } else {
                Err(Rejection::NotReadOnly)
            }
        }
        AgentMode::Free => {
            if is_tx_control(stmt, dialect, &words) {
                return Err(Rejection::TxControl);
            }
            if dialect == Dialect::Postgres && runs_outside_transaction(stmt) {
                return Err(Rejection::OutsideTransaction);
            }
            if dialect == Dialect::Mysql && implicit_commit(stmt) {
                return Ok(Verdict::ConfirmImplicitCommit);
            }
            if production {
                if let Some(reason) = destructive(stmt, dialect) {
                    return Ok(Verdict::ConfirmDestructive(reason));
                }
            }
            Ok(Verdict::Run)
        }
    }
}

/// A significant token: its kind and upper-cased text.
type Word = (TokenKind, String);

fn words(sql: &str, dialect: Dialect) -> Vec<Word> {
    tokenize(sql, dialect)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .map(|t| (t.kind, sql[t.start..t.end].to_ascii_uppercase()))
        .collect()
}

/// Whether `w` is the bare (unquoted) word `text`.
fn is_word(w: Option<&Word>, text: &str) -> bool {
    w.is_some_and(|(k, t)| {
        t == text
            && !matches!(
                k,
                TokenKind::String | TokenKind::QuotedIdentifier | TokenKind::Number
            )
    })
}

/// Whether `sql` holds a MySQL/MariaDB executable comment, whose body the
/// server runs.
fn has_executable_comment(sql: &str) -> bool {
    tokenize(sql, Dialect::Mysql).iter().any(|t| {
        t.kind == TokenKind::Comment
            && (sql[t.start..t.end].starts_with("/*!") || sql[t.start..t.end].starts_with("/*M!"))
    })
}

/// `INTO OUTFILE` / `INTO DUMPFILE` outside strings and comments.
fn has_into_file(words: &[Word]) -> bool {
    words.windows(2).any(|p| {
        is_word(p.first(), "INTO")
            && (is_word(p.get(1), "OUTFILE") || is_word(p.get(1), "DUMPFILE"))
    })
}

/// The first word of the statement, past any leading parentheses.
fn first_word(words: &[Word]) -> Option<&str> {
    words
        .iter()
        .find(|(k, t)| !(*k == TokenKind::Punct && t == "("))
        .map(|(_, t)| t.as_str())
}

/// Whether the statement is on the read-only allow-list.
fn is_query(stmt: &str, dialect: Dialect, words: &[Word]) -> bool {
    match first_word(words) {
        Some("SELECT" | "VALUES" | "TABLE" | "SHOW" | "DESCRIBE" | "DESC" | "EXPLAIN") => true,
        // A CTE may hold a data-modifying statement; `classify` finds it.
        Some("WITH") => classify(stmt, dialect) == StatementKind::Select,
        _ => false,
    }
}

/// Transaction control: only the user may do it.
fn is_tx_control(stmt: &str, dialect: Dialect, words: &[Word]) -> bool {
    if classify(stmt, dialect) == StatementKind::Transaction {
        return true;
    }
    match first_word(words) {
        Some("ABORT" | "XA") => true,
        Some("PREPARE") => is_word(words.get(1), "TRANSACTION"),
        Some("SET") => {
            let mut rest = words.iter().skip(1).map(|(_, t)| t.as_str());
            match rest.next() {
                Some("AUTOCOMMIT") | Some("TRANSACTION") => true,
                Some("SESSION" | "LOCAL" | "GLOBAL") => {
                    matches!(
                        rest.next(),
                        Some("AUTOCOMMIT" | "TRANSACTION" | "CHARACTERISTICS")
                    )
                }
                Some("@@AUTOCOMMIT") => true,
                _ => false,
            }
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AgentMode::*;

    const D: Dialect = Dialect::Generic;

    #[test]
    fn read_only_accepts_queries() {
        for sql in [
            "SELECT 1",
            "with x as (select 1) select * from x",
            "VALUES (1)",
            "TABLE t",
            "SHOW tables",
            "DESCRIBE t",
            "desc t",
            "EXPLAIN SELECT 1",
            "  -- c\n select 1;",
            "(select 1) union (select 2)",
        ] {
            assert_eq!(
                check(sql, Dialect::Postgres, ReadOnly, false),
                Ok(Verdict::Run),
                "{sql}"
            );
        }
    }

    #[test]
    fn read_only_rejects() {
        assert_eq!(check("", D, ReadOnly, false), Err(Rejection::Empty));
        assert_eq!(check(" -- x", D, ReadOnly, false), Err(Rejection::Empty));
        assert_eq!(
            check("select 1; select 2", D, ReadOnly, false),
            Err(Rejection::Several)
        );
        for sql in [
            "INSERT INTO t VALUES (1)",
            "UPDATE t SET a=1 WHERE id=1",
            "CREATE TABLE x(a int)",
            "PRAGMA query_only = 0",
            "ATTACH 'x.db' AS x",
            "COPY t TO '/tmp/x'",
            "SET x = 1",
            "BEGIN",
            "CALL p()",
            "with d as (delete from t returning *) select * from d",
        ] {
            assert_eq!(
                check(sql, D, ReadOnly, false),
                Err(Rejection::NotReadOnly),
                "{sql}"
            );
        }
    }

    #[test]
    fn into_outfile_everywhere() {
        let sql = "SELECT * FROM t INTO OUTFILE '/tmp/x'";
        for mode in [ReadOnly, Free] {
            assert_eq!(
                check(sql, Dialect::Mysql, mode, false),
                Err(Rejection::IntoOutfile)
            );
            assert_eq!(
                check(
                    "select * from t into dumpfile '/x'",
                    Dialect::Postgres,
                    mode,
                    false
                ),
                Err(Rejection::IntoOutfile)
            );
        }
        assert_eq!(
            check(
                "SELECT 'into outfile' -- into outfile",
                Dialect::Mysql,
                ReadOnly,
                false
            ),
            Ok(Verdict::Run)
        );
    }

    #[test]
    fn executable_comments_are_rejected_in_mysql() {
        for sql in [
            "SELECT 1 /*! INTO OUTFILE '/tmp/x' */",
            "/*! COMMIT */",
            "/*!50000 ROLLBACK */",
            "/*! DELETE FROM t */",
            "SELECT 1 /*M! INTO DUMPFILE '/tmp/x' */",
        ] {
            for mode in [ReadOnly, Free] {
                assert_eq!(
                    check(sql, Dialect::Mysql, mode, true),
                    Err(Rejection::ExecutableComment),
                    "{sql}"
                );
            }
        }
        // Elsewhere it is an ordinary comment.
        assert_eq!(
            check("SELECT 1 /*! x */", Dialect::Postgres, ReadOnly, false),
            Ok(Verdict::Run)
        );
        assert_eq!(
            check("SELECT 1 /* x */", Dialect::Mysql, ReadOnly, false),
            Ok(Verdict::Run)
        );
    }

    #[test]
    fn prepare_transaction_and_xa_are_tx_control() {
        for sql in [
            "PREPARE TRANSACTION 'x'",
            "XA START 'a'",
            "XA BEGIN 'a'",
            "XA END 'a'",
            "XA PREPARE 'a'",
            "XA COMMIT 'a'",
            "XA ROLLBACK 'a'",
            "XA RECOVER",
        ] {
            assert_eq!(
                check(sql, D, Free, false),
                Err(Rejection::TxControl),
                "{sql}"
            );
        }
        assert_eq!(
            check("PREPARE s AS SELECT 1", D, Free, false),
            Ok(Verdict::Run)
        );
    }

    #[test]
    fn free_mode() {
        assert_eq!(
            check("UPDATE t SET a=1 WHERE id=1", D, Free, false),
            Ok(Verdict::Run)
        );
        for sql in [
            "COMMIT",
            "ROLLBACK",
            "BEGIN",
            "SAVEPOINT s",
            "RELEASE s",
            "SET autocommit = 1",
            "SET TRANSACTION READ WRITE",
            "START TRANSACTION",
            "SET SESSION TRANSACTION READ WRITE",
            "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
            "set session autocommit = 0",
        ] {
            assert_eq!(
                check(sql, D, Free, false),
                Err(Rejection::TxControl),
                "{sql}"
            );
        }
        assert_eq!(check("SET x = 1", D, Free, false), Ok(Verdict::Run));
        assert_eq!(
            check("VACUUM", Dialect::Postgres, Free, false),
            Err(Rejection::OutsideTransaction)
        );
        assert_eq!(
            check("VACUUM", Dialect::Sqlite, Free, false),
            Ok(Verdict::Run)
        );
        assert_eq!(
            check("ALTER TABLE t ADD c int", Dialect::Mysql, Free, false),
            Ok(Verdict::ConfirmImplicitCommit)
        );
        assert_eq!(
            check("ALTER TABLE t ADD c int", Dialect::Postgres, Free, false),
            Ok(Verdict::Run)
        );
        assert_eq!(
            check("DELETE FROM t", D, Free, true),
            Ok(Verdict::ConfirmDestructive(
                DestructiveReason::DeleteWithoutWhere
            ))
        );
        assert_eq!(check("DELETE FROM t", D, Free, false), Ok(Verdict::Run));
        // Implicit commit wins over destructive.
        assert_eq!(
            check("DROP TABLE t", Dialect::Mysql, Free, true),
            Ok(Verdict::ConfirmImplicitCommit)
        );
    }
}
