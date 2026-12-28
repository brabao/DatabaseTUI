//! The language of a connection and the text entry points that depend on it.
//!
//! Lexing, statement splitting, the statement under the cursor and
//! classification go through this module, which dispatches on [`Language`].
//! Features that only exist for SQL (the formatter, `EXPLAIN`, parameters,
//! the subquery under the cursor, production rules) stay in [`crate::sql`],
//! and the agent guard in [`crate::ai::guard`]; they take the dialect from
//! [`Language::sql_dialect`] (or destructure [`Language::Sql`]).

pub mod token;

use std::ops::Range;

use crate::config::connections::ConnectionConfig;
use crate::db::types::{DriverKind, StatementKind};
use crate::sql::Dialect;

pub use token::{Token, TokenKind};

/// The query language a connection speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    /// SQL in a given dialect.
    Sql(Dialect),
    /// The JavaScript of the MongoDB shell (mongosh style).
    MongoShell,
}

impl Language {
    /// SQL with no dialect-specific rules.
    pub const GENERIC: Language = Language::Sql(Dialect::Generic);

    /// Returns the language spoken by a driver kind.
    pub fn for_kind(k: DriverKind) -> Language {
        match k {
            DriverKind::Sqlite | DriverKind::Postgres | DriverKind::Mysql | DriverKind::Mariadb => {
                Language::Sql(Dialect::for_kind(k))
            }
            DriverKind::Mongodb => Language::MongoShell,
        }
    }

    /// Returns the SQL dialect, or `None` when the language is not SQL.
    pub fn sql_dialect(self) -> Option<Dialect> {
        match self {
            Language::Sql(d) => Some(d),
            Language::MongoShell => None,
        }
    }
}

/// Returns the language of a connection: that of its driver kind, or
/// [`Language::GENERIC`] when there is none. It is the single rule every
/// consumer of a tab's text goes through, so they never disagree about the
/// language (a disagreement would lex the whole buffer again on every key).
pub fn language_for(cfg: Option<&ConnectionConfig>) -> Language {
    cfg.map_or(Language::GENERIC, |c| Language::for_kind(c.kind))
}

/// Where a lexer stands at the start of a piece of text cut mid-token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LexState {
    /// The state of the SQL lexer.
    Sql(crate::sql::LexState),
    /// The state of the MongoDB shell's JavaScript lexer.
    Mongo(crate::mongo::LexState),
}

impl Default for LexState {
    fn default() -> Self {
        LexState::Sql(crate::sql::LexState::Normal)
    }
}

impl LexState {
    /// Returns whether the lexer is between tokens.
    pub fn is_normal(&self) -> bool {
        match self {
            LexState::Sql(s) => *s == crate::sql::LexState::Normal,
            LexState::Mongo(s) => s.is_normal(),
        }
    }

    /// Returns the state at the start of a text in `lang`.
    pub fn initial(lang: Language) -> LexState {
        match lang {
            Language::Sql(_) => LexState::default(),
            Language::MongoShell => LexState::Mongo(crate::mongo::LexState::default()),
        }
    }
}

/// Splits `src` into tokens without ever failing.
pub fn tokenize(src: &str, lang: Language) -> Vec<Token> {
    match lang {
        Language::Sql(d) => crate::sql::tokenize(src, d),
        Language::MongoShell => crate::mongo::tokenize(src),
    }
}

/// Splits `src` into tokens starting from `state`, and returns the state the
/// lexer is in at the end of it. A `state` of another language's lexer is a
/// caller's bug (it fails a debug assertion) and counts as the start of a
/// text.
pub fn tokenize_from(src: &str, lang: Language, state: LexState) -> (Vec<Token>, LexState) {
    match (lang, state) {
        (Language::Sql(d), LexState::Sql(s)) => {
            let (toks, end) = crate::sql::tokenize_from(src, d, s);
            (toks, LexState::Sql(end))
        }
        (Language::MongoShell, LexState::Mongo(s)) => {
            let (toks, end) = crate::mongo::tokenize_from(src, s);
            (toks, LexState::Mongo(end))
        }
        (Language::Sql(_), LexState::Mongo(_)) | (Language::MongoShell, LexState::Sql(_)) => {
            debug_assert!(false, "a lexer state of another language than {lang:?}");
            tokenize_from(src, lang, LexState::initial(lang))
        }
    }
}

/// Returns the byte ranges of the statements in `src`.
pub fn split_statements(src: &str, lang: Language) -> Vec<Range<usize>> {
    match lang {
        Language::Sql(d) => crate::sql::split_statements(src, d),
        Language::MongoShell => crate::mongo::split_statements(src),
    }
}

/// Returns the range of the statement under byte `offset`, if any.
pub fn statement_at(src: &str, offset: usize, lang: Language) -> Option<Range<usize>> {
    match lang {
        Language::Sql(d) => crate::sql::statement_at(src, offset, d),
        Language::MongoShell => crate::mongo::statement_at(src, offset),
    }
}

/// Classifies a statement by what it does.
pub fn classify(sql: &str, lang: Language) -> StatementKind {
    match lang {
        Language::Sql(d) => crate::sql::classify(sql, d),
        Language::MongoShell => crate::mongo::classify(sql),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_of_is_the_single_source() {
        use crate::config::connections::{ConnectionParams, TxDefault};
        let conn = |kind| ConnectionConfig {
            id: "c".into(),
            name: "C".into(),
            group: None,
            kind,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Sqlite {
                path: "/tmp/x.db".into(),
            },
        };
        assert_eq!(language_for(None), Language::GENERIC);
        let sqlite = conn(DriverKind::Sqlite);
        let pg = conn(DriverKind::Postgres);
        assert_eq!(language_for(Some(&sqlite)), Language::Sql(Dialect::Sqlite));
        assert_eq!(language_for(Some(&pg)), Language::Sql(Dialect::Postgres));
    }

    #[test]
    fn for_kind_matches_the_sql_dialect() {
        use crate::db::types::DriverKind::*;
        for k in [Sqlite, Postgres, Mysql, Mariadb] {
            assert_eq!(Language::for_kind(k), Language::Sql(Dialect::for_kind(k)));
            assert_eq!(
                Language::for_kind(k).sql_dialect(),
                Some(Dialect::for_kind(k))
            );
        }
        assert_eq!(Language::GENERIC.sql_dialect(), Some(Dialect::Generic));
    }

    #[test]
    fn mongodb_speaks_the_shell() {
        let l = Language::for_kind(DriverKind::Mongodb);
        assert_eq!(l, Language::MongoShell);
        assert_eq!(l.sql_dialect(), None);
        let src = "db.a\n  .find()\ndb.b.find()";
        assert_eq!(
            split_statements(src, l),
            crate::mongo::split_statements(src)
        );
        assert_eq!(statement_at(src, 3, l), crate::mongo::statement_at(src, 3));
        assert_eq!(tokenize(src, l), crate::mongo::tokenize(src));
        assert_eq!(classify("use x", l), StatementKind::Other);
        assert!(LexState::initial(l).is_normal());
        let (_, s) = tokenize_from("/* a", l, LexState::initial(l));
        assert!(!s.is_normal());
    }

    #[test]
    fn entry_points_delegate_to_sql() {
        let src = "select 1; -- x\nupdate t set a = 1 where b";
        for d in [
            Dialect::Generic,
            Dialect::Postgres,
            Dialect::Mysql,
            Dialect::Sqlite,
        ] {
            let l = Language::Sql(d);
            assert_eq!(tokenize(src, l), crate::sql::tokenize(src, d));
            assert_eq!(
                split_statements(src, l),
                crate::sql::split_statements(src, d)
            );
            assert_eq!(
                statement_at(src, 12, l),
                crate::sql::statement_at(src, 12, d)
            );
            assert_eq!(
                classify("update t set a = 1", l),
                crate::sql::classify("update t set a = 1", d)
            );
            let (t1, s1) = tokenize_from("/* a", l, LexState::initial(l));
            let (t2, s2) = crate::sql::tokenize_from("/* a", d, crate::sql::LexState::Normal);
            assert_eq!(t1, t2);
            assert_eq!(s1, LexState::Sql(s2));
            assert!(!s1.is_normal());
        }
    }
}
