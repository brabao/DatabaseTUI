//! Statement safety rules: destructive statements, statements that cannot run
//! inside a transaction (PostgreSQL) and statements that commit implicitly
//! (MySQL/MariaDB).

use super::{tokenize, Dialect, TokenKind};
use crate::i18n::Msg;

/// Why a statement needs confirmation on a production connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestructiveReason {
    /// `DELETE` with no `WHERE`.
    DeleteWithoutWhere,
    /// `UPDATE` with no `WHERE`.
    UpdateWithoutWhere,
    /// `DROP ...`.
    Drop,
    /// `TRUNCATE ...`.
    Truncate,
}

impl DestructiveReason {
    /// The interface message describing this reason.
    pub fn msg(self) -> Msg {
        match self {
            DestructiveReason::DeleteWithoutWhere => Msg::DestructiveDeleteNoWhere,
            DestructiveReason::UpdateWithoutWhere => Msg::DestructiveUpdateNoWhere,
            DestructiveReason::Drop => Msg::DestructiveDrop,
            DestructiveReason::Truncate => Msg::DestructiveTruncate,
        }
    }
}

/// A significant token: its kind and upper-cased text.
type Word = (TokenKind, String);

/// Significant tokens (no whitespace or comments) of `sql`.
fn words(sql: &str, dialect: Dialect) -> Vec<Word> {
    tokenize(sql, dialect)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .map(|t| (t.kind, sql[t.start..t.end].to_ascii_uppercase()))
        .collect()
}

/// Statements of `sql` as lists of significant tokens, split on `;`;
/// never an empty one.
fn statements(sql: &str, dialect: Dialect) -> Vec<Vec<Word>> {
    let mut out = vec![Vec::new()];
    for w in words(sql, dialect) {
        if w.0 == TokenKind::Semicolon {
            out.push(Vec::new());
        } else if let Some(cur) = out.last_mut() {
            cur.push(w);
        }
    }
    out.retain(|s| !s.is_empty());
    out
}

fn is(w: Option<&Word>, text: &str) -> bool {
    w.is_some_and(|(k, t)| {
        t == text && !matches!(k, TokenKind::String | TokenKind::QuotedIdentifier)
    })
}

/// Returns the first destructive operation in `sql`, if any.
///
/// `DELETE`/`UPDATE` count when no `WHERE` appears at their own parenthesis
/// depth (inside a CTE, the depth of the CTE). `DROP` and `TRUNCATE` count at
/// the start of a statement. Text inside strings and comments is ignored.
///
/// `EXPLAIN ANALYZE` runs the statement it explains, so that statement is
/// what counts: PostgreSQL's `EXPLAIN ANALYZE …` and `EXPLAIN (ANALYZE[,
/// …]) …` (not `ANALYZE false`/`off`/`0`), MySQL's `EXPLAIN ANALYZE …`
/// (`DESCRIBE`/`DESC` too) and MariaDB's `ANALYZE …`. A plain `EXPLAIN` runs
/// nothing and never counts.
///
/// Known limitations (not detected): `ALTER … DROP COLUMN`; a `WHERE` that
/// is always true; statements that run code they hold as text or define
/// for later — `PREPARE … AS DELETE …` / `PREPARE … FROM '…'` and the
/// `EXECUTE` that runs them, the bodies of `CREATE TRIGGER`, `CREATE
/// FUNCTION`/`PROCEDURE` (and the `CALL` that runs them) and `DO $$ … $$`
/// blocks.
pub fn destructive(sql: &str, dialect: Dialect) -> Option<DestructiveReason> {
    statements(sql, dialect).iter().find_map(|s| {
        let start = executed_start(s)?;
        statement_destructive(s, start)
    })
}

/// The first destructive operation of the statement `s`, looking from its
/// token `start` (where the statement that runs begins).
fn statement_destructive(s: &[Word], start: usize) -> Option<DestructiveReason> {
    for (i, (kind, text)) in s.iter().enumerate().skip(start) {
        let word @ ("DELETE" | "UPDATE" | "DROP" | "TRUNCATE") = text.as_str() else {
            continue;
        };
        if *kind != TokenKind::Keyword {
            continue;
        }
        // At the start of the statement, of a CTE body (`(`) or of the
        // main statement after the CTE list (`)`).
        let starts =
            i == start || matches!(&s[i - 1], (TokenKind::Punct, p) if p == "(" || p == ")");
        if !starts {
            continue;
        }
        match word {
            "DROP" => return Some(DestructiveReason::Drop),
            "TRUNCATE" => return Some(DestructiveReason::Truncate),
            _ if has_where(&s[i + 1..]) => {}
            "DELETE" => return Some(DestructiveReason::DeleteWithoutWhere),
            _ => return Some(DestructiveReason::UpdateWithoutWhere),
        }
    }
    None
}

/// Where the statement that actually runs begins in the statement `s`:
/// past an `EXPLAIN ANALYZE` (or MariaDB `ANALYZE`) prefix, which runs the
/// statement it explains. `None` for a plain `EXPLAIN`, which runs nothing.
fn executed_start(s: &[Word]) -> Option<usize> {
    let w = |i: usize| s.get(i);
    let first = w(0);
    if is(first, "ANALYZE") || is(first, "ANALYSE") {
        // MariaDB: `ANALYZE [FORMAT=JSON] statement`. `ANALYZE TABLE t`
        // (and PostgreSQL's `ANALYZE t`) hold nothing destructive.
        return Some(skip_format(s, 1));
    }
    if !(is(first, "EXPLAIN") || is(first, "DESCRIBE") || is(first, "DESC")) {
        return Some(0);
    }
    let mut analyze = false;
    let mut i = 1;
    if is(w(1), "(") {
        // PostgreSQL: `EXPLAIN (option [value], …) statement`; the option
        // list holds no parentheses.
        let close = s
            .iter()
            .position(|(k, t)| *k == TokenKind::Punct && t == ")")?;
        for opt in s[2..close].split(|(k, t)| *k == TokenKind::Punct && t == ",") {
            if is(opt.first(), "ANALYZE") || is(opt.first(), "ANALYSE") {
                let value = opt.get(1);
                analyze = !(is(value, "FALSE") || is(value, "OFF") || is(value, "0"));
            }
        }
        i = close + 1;
    } else {
        // `EXPLAIN [ANALYZE] [VERBOSE] …` (PostgreSQL), `EXPLAIN [FORMAT =
        // x] [ANALYZE] [FORMAT = x] [FOR {SCHEMA | DATABASE} name] …`
        // (MySQL), in any order.
        loop {
            match w(i).map(|(_, t)| t.as_str()) {
                Some("ANALYZE" | "ANALYSE") => {
                    analyze = true;
                    i += 1;
                }
                Some("VERBOSE" | "EXTENDED" | "PARTITIONS") => i += 1,
                Some("FORMAT") => i = skip_format(s, i),
                Some("FOR") if is(w(i + 1), "SCHEMA") || is(w(i + 1), "DATABASE") => i += 3,
                _ => break,
            }
        }
    }
    analyze.then_some(i)
}

/// Skips a `FORMAT [=] name` option at token `i` of `s`; returns the index
/// after it (`i` when there is none).
fn skip_format(s: &[Word], i: usize) -> usize {
    if !is(s.get(i), "FORMAT") {
        return i;
    }
    let value = if is(s.get(i + 1), "=") { i + 2 } else { i + 1 };
    value + 1
}

/// Whether a `WHERE` appears in `rest` at relative depth 0, before the
/// enclosing parenthesis closes or the statement ends.
fn has_where(rest: &[Word]) -> bool {
    let mut d = 0usize;
    for (kind, text) in rest {
        match (*kind, text.as_str()) {
            (TokenKind::Punct, "(") => d += 1,
            (TokenKind::Punct, ")") => {
                if d == 0 {
                    return false;
                }
                d -= 1;
            }
            (TokenKind::Semicolon, _) if d == 0 => return false,
            (TokenKind::Keyword, "WHERE") if d == 0 => return true,
            _ => {}
        }
    }
    false
}

/// Whether `sql` holds a PostgreSQL statement that cannot run inside a
/// transaction block (`VACUUM`, `CREATE INDEX CONCURRENTLY`, `CREATE DATABASE`,
/// ...).
pub fn runs_outside_transaction(sql: &str) -> bool {
    statements(sql, Dialect::Postgres).iter().any(|s| {
        let w = |i: usize| s.get(i);
        let has = |t: &str| s.iter().any(|(_, x)| x == t);
        // `statements` drops empty statements: `s[0]` exists.
        match s[0].1.as_str() {
            "VACUUM" => true,
            "CREATE" | "DROP" => {
                (has("INDEX") && has("CONCURRENTLY"))
                    || is(w(1), "DATABASE")
                    || is(w(1), "TABLESPACE")
            }
            "REINDEX" => has("CONCURRENTLY"),
            "ALTER" => {
                is(w(1), "SYSTEM")
                    || (is(w(1), "DATABASE")
                        && s.windows(2)
                            .any(|p| p[0].1 == "SET" && p[1].1 == "TABLESPACE"))
            }
            "CLUSTER" => s.len() == 1,
            _ => false,
        }
    })
}

/// Whether `sql` holds a MySQL/MariaDB statement that commits the open
/// transaction implicitly (DDL, `LOCK TABLES`, `GRANT`, ...).
pub fn implicit_commit(sql: &str) -> bool {
    statements(sql, Dialect::Mysql).iter().any(|s| {
        let w = |i: usize| s.get(i);
        // `statements` drops empty statements: `s[0]` exists.
        match s[0].1.as_str() {
            "CREATE" | "DROP" => !is(w(1), "TEMPORARY"),
            "ALTER" | "RENAME" | "TRUNCATE" | "GRANT" | "REVOKE" | "FLUSH" | "RESET" | "BEGIN" => {
                true
            }
            "LOCK" | "UNLOCK" => is(w(1), "TABLES") || is(w(1), "TABLE"),
            "ANALYZE" | "OPTIMIZE" | "REPAIR" | "CHECK" => {
                s.iter().take(4).any(|(_, x)| x == "TABLE" || x == "TABLES")
            }
            "LOAD" => is(w(1), "INDEX"),
            "START" => is(w(1), "TRANSACTION"),
            "SET" => {
                if is(w(1), "PASSWORD") {
                    return true;
                }
                let Some(pos) = s.iter().position(|(_, x)| x == "AUTOCOMMIT") else {
                    return false;
                };
                let global = s[..pos].iter().any(|(_, x)| x == "GLOBAL");
                let value = match s.get(pos + 1) {
                    Some((_, op)) if op == "=" || op == ":=" => s.get(pos + 2),
                    _ => None,
                };
                !global && (is(value, "1") || is(value, "ON") || is(value, "TRUE"))
            }
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use DestructiveReason::*;

    #[test]
    fn destructive_cases() {
        let cases: &[(&str, Dialect, Option<DestructiveReason>)] = &[
            ("delete from t", Dialect::Postgres, Some(DeleteWithoutWhere)),
            ("delete from t where id = 1", Dialect::Postgres, None),
            (
                "update t set a = (select b from u where u.id = 1)",
                Dialect::Postgres,
                Some(UpdateWithoutWhere),
            ),
            (
                "with d as (delete from t returning *) select * from d",
                Dialect::Postgres,
                Some(DeleteWithoutWhere),
            ),
            (
                "with d as (delete from t where a = 1 returning *) select * from d where x",
                Dialect::Postgres,
                None,
            ),
            (
                "delete t1 from t1 join t2 on t1.id = t2.id",
                Dialect::Mysql,
                Some(DeleteWithoutWhere),
            ),
            ("drop table t", Dialect::Postgres, Some(Drop)),
            ("truncate t", Dialect::Postgres, Some(Truncate)),
            ("select 'delete from t'", Dialect::Postgres, None),
            ("-- delete from t\nselect 1", Dialect::Postgres, None),
            ("alter table t drop column a", Dialect::Postgres, None),
            (
                "insert into t values (1) on conflict (id) do update set a = 1",
                Dialect::Postgres,
                None,
            ),
            ("select 1; drop table t", Dialect::Postgres, Some(Drop)),
            ("select 1;\ndelete from t", Dialect::Mysql, Some(DeleteWithoutWhere)),
            // EXPLAIN ANALYZE runs the statement it explains.
            (
                "explain analyze delete from t",
                Dialect::Postgres,
                Some(DeleteWithoutWhere),
            ),
            (
                "EXPLAIN ANALYSE VERBOSE UPDATE t SET a = 1",
                Dialect::Postgres,
                Some(UpdateWithoutWhere),
            ),
            (
                "explain (analyze) delete from t",
                Dialect::Postgres,
                Some(DeleteWithoutWhere),
            ),
            (
                "explain (format json, analyze true, buffers) update t set a = 1",
                Dialect::Postgres,
                Some(UpdateWithoutWhere),
            ),
            (
                "explain (analyze, costs off) with d as (delete from t returning *) select * from d",
                Dialect::Postgres,
                Some(DeleteWithoutWhere),
            ),
            ("explain analyze delete from t where id = 1", Dialect::Postgres, None),
            ("explain (analyze off) delete from t", Dialect::Postgres, None),
            ("explain (analyze false) delete from t", Dialect::Postgres, None),
            ("explain (costs off) delete from t", Dialect::Postgres, None),
            ("explain delete from t", Dialect::Postgres, None),
            ("explain update t set a = 1", Dialect::Mysql, None),
            (
                "EXPLAIN ANALYZE DELETE t1 FROM t1 JOIN t2 ON t1.id = t2.id",
                Dialect::Mysql,
                Some(DeleteWithoutWhere),
            ),
            (
                "explain analyze format = tree update t set a = 1",
                Dialect::Mysql,
                Some(UpdateWithoutWhere),
            ),
            (
                "describe analyze delete from t",
                Dialect::Mysql,
                Some(DeleteWithoutWhere),
            ),
            // MariaDB's ANALYZE statement.
            ("analyze delete from t", Dialect::Mysql, Some(DeleteWithoutWhere)),
            (
                "ANALYZE FORMAT=JSON UPDATE t SET a = 1",
                Dialect::Mysql,
                Some(UpdateWithoutWhere),
            ),
            (
                "EXPLAIN ANALYZE FOR SCHEMA db DELETE FROM t",
                Dialect::Mysql,
                Some(DeleteWithoutWhere),
            ),
            (
                "explain format=tree analyze for database `db` update t set a = 1",
                Dialect::Mysql,
                Some(UpdateWithoutWhere),
            ),
            ("explain for schema db delete from t", Dialect::Mysql, None),
            ("analyze table t", Dialect::Mysql, None),
            ("analyze update t set a = 1 where id = 1", Dialect::Mysql, None),
            ("analyze t", Dialect::Postgres, None),
        ];
        for &(sql, d, want) in cases {
            assert_eq!(destructive(sql, d), want, "{sql}");
        }
    }

    #[test]
    fn reasons_have_messages() {
        for r in [DeleteWithoutWhere, UpdateWithoutWhere, Drop, Truncate] {
            assert!(!crate::i18n::tr(r.msg()).is_empty());
        }
    }

    #[test]
    fn outside_transaction_cases() {
        for sql in [
            "vacuum",
            "VACUUM ANALYZE t",
            "create index concurrently i on t(a)",
            "create database x",
            "alter system set work_mem = 1",
            "cluster",
            "reindex index concurrently i",
        ] {
            assert!(runs_outside_transaction(sql), "{sql}");
        }
        for sql in [
            "create index i on t(a)",
            "select 1",
            "cluster t",
            "select 'vacuum'",
        ] {
            assert!(!runs_outside_transaction(sql), "{sql}");
        }
    }

    #[test]
    fn implicit_commit_cases() {
        for sql in [
            "create table t(a int)",
            "lock tables t write",
            "set autocommit = 1",
            "SET AUTOCOMMIT=1",
            "grant select on t to u",
            "start transaction",
        ] {
            assert!(implicit_commit(sql), "{sql}");
        }
        for sql in [
            "create temporary table t(a int)",
            "insert into t values (1)",
            "set autocommit = 0",
            "select 'create table'",
        ] {
            assert!(!implicit_commit(sql), "{sql}");
        }
    }
}
