//! Tolerant SQL lexing and statement boundaries for highlighting and
//! "run statement under cursor".

pub mod complete;
pub(crate) mod keywords;
mod lexer;
pub mod params;
mod parts;
pub mod safety;
mod statement;

pub use crate::lang::token::{Token, TokenKind};
/// The lexer's test corpus, which the formatter's properties reuse.
#[cfg(test)]
pub(crate) use lexer::tests::corpus as lexer_corpus;
pub(crate) use lexer::{is_keyword, tokenize_statement, OpenStatement};
pub use lexer::{tokenize, tokenize_from, LexState};
pub use parts::{parts_at, Part};
pub(crate) use statement::split_tokens;
pub use statement::{classify, is_explain, split_statements, statement_at};

use crate::db::types::DriverKind;

/// SQL dialect, selecting dialect-specific lexical rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dialect {
    /// No dialect-specific rules.
    Generic,
    /// PostgreSQL: dollar-quoted strings.
    Postgres,
    /// MySQL/MariaDB: backtick identifiers, `#` comments, backslash escapes.
    Mysql,
    /// SQLite: backtick identifiers.
    Sqlite,
    /// The `SELECT` statements of a MongoDB script (see [`crate::mongo::sql`]):
    /// backtick identifiers, besides the `"` ones. No connection speaks it by
    /// itself: the language of a MongoDB tab is
    /// [`Language::MongoShell`](crate::lang::Language::MongoShell).
    Mongodb,
}

impl Dialect {
    /// Returns the dialect matching a driver kind. A MongoDB connection
    /// speaks the shell
    /// ([`Language::for_kind`](crate::lang::Language::for_kind)), whose
    /// scripts are not SQL, and gets [`Dialect::Generic`] here:
    /// [`Dialect::Mongodb`] is only for the `SELECT` statements in them.
    pub fn for_kind(k: DriverKind) -> Dialect {
        match k {
            DriverKind::Sqlite => Dialect::Sqlite,
            DriverKind::Postgres => Dialect::Postgres,
            DriverKind::Mysql | DriverKind::Mariadb => Dialect::Mysql,
            DriverKind::Mongodb => Dialect::Generic,
        }
    }
}
