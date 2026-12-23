//! Statement guard: decides which SQL the agent may run in each mode.

use crate::db::types::StatementKind;
use crate::lang::Language;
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
    /// Changes a setting the session relies on: how the server reads
    /// statements (`sql_mode`, `standard_conforming_strings`, the client's
    /// character set), `autocommit`, or the session's lock and idle
    /// transaction limits.
    SessionSetting,
}

impl Rejection {
    /// Text for the model (not the UI) saying why and what to do instead,
    /// on a connection that speaks `lang`.
    pub fn message(self, lang: Language) -> &'static str {
        if lang == Language::MongoShell {
            match self {
                Rejection::Empty => return "No statement was given. Send exactly one statement.",
                Rejection::Several => {
                    return "Send exactly one statement per call; run the others in separate \
                            calls. Steps that belong together can go in one block: { ... }."
                }
                // `check_script` refuses nothing else.
                _ => {}
            }
        }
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
            Rejection::SessionSetting => {
                "Changing sql_mode, standard_conforming_strings, the client character set \
                 (SET NAMES, client_encoding), autocommit, or the session's lock and idle \
                 transaction limits (lock_timeout, idle_in_transaction_session_timeout, \
                 innodb_lock_wait_timeout, lock_wait_timeout, idle_transaction_timeout) is \
                 not allowed: the session relies on them. Leave them as they are; to read \
                 one, use a query such as SELECT @@sql_mode or SHOW lock_timeout."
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
    if changes_session_setting(&words) {
        return Err(Rejection::SessionSetting);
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

/// Settings the agent may not change (upper case): how the server reads
/// statements, which the session pins at connect so that its statements
/// split as the lexer splits them (`sql_mode` for MySQL's `ANSI_QUOTES` and
/// `NO_BACKSLASH_ESCAPES`, PostgreSQL's `standard_conforming_strings`, and
/// the client character set, whose multi-byte characters may swallow a
/// `\`), `autocommit`, which would end or skip the transaction the
/// user reviews, and the limits that keep that transaction from holding
/// locks for long while the user is away (see the drivers' module docs).
const PINNED_SETTINGS: [&str; 13] = [
    "AUTOCOMMIT",
    "SQL_MODE",
    "STANDARD_CONFORMING_STRINGS",
    "CHARACTER_SET_CLIENT",
    "CHARACTER_SET_CONNECTION",
    "CLIENT_ENCODING",
    "NAMES",
    "CHARSET",
    "LOCK_TIMEOUT",
    "IDLE_IN_TRANSACTION_SESSION_TIMEOUT",
    "INNODB_LOCK_WAIT_TIMEOUT",
    "LOCK_WAIT_TIMEOUT",
    "IDLE_TRANSACTION_TIMEOUT",
];

/// The name a word spells, upper case: a keyword or identifier as it is, a
/// quoted identifier without its quotes. `None` for anything else.
fn name_of(w: &Word) -> Option<&str> {
    match w.0 {
        TokenKind::Keyword | TokenKind::Identifier => Some(w.1.as_str()),
        TokenKind::QuotedIdentifier => w.1.get(1..w.1.len().saturating_sub(1)),
        _ => None,
    }
}

/// Whether `w` names one of [`PINNED_SETTINGS`].
fn is_pinned(w: &Word) -> bool {
    name_of(w).is_some_and(|n| PINNED_SETTINGS.contains(&n))
}

/// Whether the statement changes one of [`PINNED_SETTINGS`], however
/// spelled: any `SET` naming one (`SET @@session.autocommit`, `SET @x = 1,
/// autocommit = 1`, MariaDB's `SET STATEMENT sql_mode = ... FOR`, `SET
/// CHARACTER SET`), a `RESET` of one or of all, `DISCARD ALL`, an `UPDATE`
/// of `pg_settings`, or a `set_config` call whose setting is one, or is not
/// a plain string. Errs on the side of refusing: a user variable named
/// `@autocommit` is refused too.
fn changes_session_setting(words: &[Word]) -> bool {
    let rest = || words.iter().skip(1);
    let set_config = (0..words.len()).any(|i| {
        name_of(&words[i]) == Some("SET_CONFIG")
            && is_word(words.get(i + 1), "(")
            && !(words.get(i + 2).is_some_and(is_plain_unpinned_string)
                && is_word(words.get(i + 3), ","))
    });
    set_config
        || match first_word(words) {
            Some("SET") => {
                rest().any(is_pinned)
                    || words
                        .windows(2)
                        .any(|p| is_word(p.first(), "CHARACTER") && is_word(p.get(1), "SET"))
            }
            Some("RESET") => rest().any(|w| is_pinned(w) || is_word(Some(w), "ALL")),
            Some("DISCARD") => is_word(words.get(1), "ALL"),
            Some("UPDATE") => rest().any(|w| name_of(w) == Some("PG_SETTINGS")),
            _ => false,
        }
}

/// Whether `w` is a plain `'...'` string (no escapes) naming none of
/// [`PINNED_SETTINGS`].
fn is_plain_unpinned_string(w: &Word) -> bool {
    let (kind, text) = w;
    let Some(inner) = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) else {
        return false;
    };
    *kind == TokenKind::String && !inner.contains(['\'', '\\']) && !PINNED_SETTINGS.contains(&inner)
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
                _ => false,
            }
        }
        _ => false,
    }
}

/// Checks a script the agent wants to run on a MongoDB connection: exactly
/// one statement. What it may do is not known from its text: the session
/// lets each operation through, asks about it or refuses it.
pub fn check_script(src: &str) -> Result<(), Rejection> {
    match crate::mongo::split_statements(src).len() {
        0 => Err(Rejection::Empty),
        1 => Ok(()),
        _ => Err(Rejection::Several),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AgentMode::*;

    const D: Dialect = Dialect::Generic;

    #[test]
    fn a_script_is_one_statement() {
        for one in [
            "db.c.find()",
            "db.c.find();",
            "// all of them\ndb.c\n  .find()\n  .limit(5)",
            "{ db.c.insertOne({a: 1}); db.c.find() }",
            "for (const d of db.c.find()) { print(d.a); print(';') }",
            "show collections",
        ] {
            assert_eq!(check_script(one), Ok(()), "{one}");
        }
        for none in ["", " \n", ";", "// nothing", "/* nothing */"] {
            assert_eq!(check_script(none), Err(Rejection::Empty), "{none:?}");
        }
        for several in ["db.a.find(); db.b.find()", "var x = 1\ndb.c.find({a: x})"] {
            assert_eq!(check_script(several), Err(Rejection::Several), "{several}");
        }
        for r in [Rejection::Empty, Rejection::Several] {
            let said = r.message(Language::MongoShell);
            assert!(!said.contains("SQL"), "{said}");
        }
    }

    /// As the prompt's: they change only on purpose.
    #[test]
    fn sql_refusals_are_unchanged() {
        let texts = [
            Rejection::Empty,
            Rejection::Several,
            Rejection::NotReadOnly,
            Rejection::IntoOutfile,
            Rejection::ExecutableComment,
            Rejection::TxControl,
            Rejection::OutsideTransaction,
            Rejection::SessionSetting,
        ]
        .map(|r| r.message(Language::GENERIC));
        insta::assert_snapshot!(texts.join("\n"));
    }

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

    /// The settings the agent sessions pin (how statements are lexed) and
    /// `autocommit` cannot be changed, in either mode, however spelled.
    #[test]
    fn session_settings_are_refused() {
        let mysql = [
            "SET autocommit = 1",
            "set autocommit=0",
            "SET @@autocommit=1",
            "SET @@session.autocommit = 1",
            "SET @@SESSION.autocommit = 1",
            "SET @@local.autocommit = 1",
            "SET SESSION autocommit = 1",
            "SET LOCAL autocommit = 1",
            "SET GLOBAL autocommit = 1",
            "SET @x = 1, autocommit = 1",
            "SET @x = 1, @@autocommit = 1",
            "SET `autocommit` = 1",
            "SET sql_mode = 'ANSI_QUOTES'",
            "SET @@sql_mode = 'NO_BACKSLASH_ESCAPES'",
            "SET @@session.sql_mode = ''",
            "SET SESSION sql_mode = 'ANSI'",
            "set global sql_mode = ''",
            "SET STATEMENT sql_mode = 'ANSI_QUOTES' FOR SELECT 1",
            "SET NAMES gbk",
            "SET CHARACTER SET sjis",
            "SET CHARSET big5",
            "SET character_set_client = gbk",
            "SET @@character_set_connection = gbk",
            "SET x = 1, character_set_client = gbk",
            "SET innodb_lock_wait_timeout = 1000",
            "SET @@session.innodb_lock_wait_timeout = 1000",
            "SET SESSION lock_wait_timeout = 31536000",
            "SET idle_transaction_timeout = 0",
            "SET STATEMENT lock_wait_timeout = 1000 FOR ALTER TABLE t ADD c INT",
        ];
        let pg = [
            "SET standard_conforming_strings = off",
            "SET standard_conforming_strings TO off",
            "SET SESSION standard_conforming_strings = off",
            "SET LOCAL standard_conforming_strings = off",
            "set \"standard_conforming_strings\" = off",
            "RESET standard_conforming_strings",
            "RESET ALL",
            "DISCARD ALL",
            "SET client_encoding = 'SJIS'",
            "SET NAMES 'BIG5'",
            "RESET client_encoding",
            "SELECT set_config('standard_conforming_strings', 'off', false)",
            "select pg_catalog.set_config('client_encoding', 'GBK', false)",
            "SELECT set_config('STANDARD_CONFORMING_STRINGS', 'off', true)",
            "SELECT set_config(name, 'off', false) FROM t",
            "SELECT set_config('a' || 'b', 'off', false)",
            "UPDATE pg_settings SET setting = 'off' WHERE name = 'standard_conforming_strings'",
            "SET lock_timeout = 0",
            "SET LOCAL lock_timeout TO '1h'",
            "SET idle_in_transaction_session_timeout = 0",
            "RESET idle_in_transaction_session_timeout",
            "SELECT set_config('lock_timeout', '0', false)",
            "SELECT set_config('idle_in_transaction_session_timeout', '0', true)",
        ];
        for (dialect, list) in [(Dialect::Mysql, &mysql[..]), (Dialect::Postgres, &pg[..])] {
            for sql in list {
                for mode in [ReadOnly, Free] {
                    assert_eq!(
                        check(sql, dialect, mode, false),
                        Err(Rejection::SessionSetting),
                        "{dialect:?} {mode:?} {sql}"
                    );
                }
            }
        }
        // Other settings, and the names in strings or as plain columns.
        for sql in [
            "SET x = 1",
            "SET @x = 'autocommit'",
            "SET search_path = app",
            "SELECT 'sql_mode', autocommit_flag FROM t",
        ] {
            assert_ne!(
                check(sql, Dialect::Mysql, Free, false),
                Err(Rejection::SessionSetting),
                "{sql}"
            );
        }
        assert_eq!(
            check(
                "SELECT set_config('app.user', 'x', false)",
                Dialect::Postgres,
                ReadOnly,
                false
            ),
            Ok(Verdict::Run)
        );
        assert_eq!(
            check(
                "SELECT current_setting('standard_conforming_strings')",
                Dialect::Postgres,
                ReadOnly,
                false
            ),
            Ok(Verdict::Run)
        );
        assert_eq!(
            check(
                "SELECT @@sql_mode, @@autocommit",
                Dialect::Mysql,
                ReadOnly,
                false
            ),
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
            "SET TRANSACTION READ WRITE",
            "START TRANSACTION",
            "SET SESSION TRANSACTION READ WRITE",
            "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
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
