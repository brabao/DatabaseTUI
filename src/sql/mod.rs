//! Tolerant SQL lexing and statement boundaries for highlighting and
//! "run statement under cursor".

pub mod complete;
pub(crate) mod keywords;
mod lexer;
pub mod params;
mod parts;
pub mod safety;
mod statement;

pub(crate) use lexer::is_keyword;
/// The lexer's test corpus, which the formatter's properties reuse.
#[cfg(test)]
pub(crate) use lexer::tests::corpus as lexer_corpus;
pub use lexer::{tokenize, tokenize_from, LexState, Token, TokenKind};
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
    /// ClickHouse: backtick and double-quoted identifiers with backslash
    /// escapes, `--` comments without a space, `//` comments and nested
    /// block comments.
    Clickhouse,
}

impl Dialect {
    /// Returns the dialect matching a driver kind.
    pub fn for_kind(k: DriverKind) -> Dialect {
        match k {
            DriverKind::Sqlite => Dialect::Sqlite,
            DriverKind::Postgres => Dialect::Postgres,
            DriverKind::Mysql | DriverKind::Mariadb => Dialect::Mysql,
            DriverKind::Clickhouse => Dialect::Clickhouse,
        }
    }
}
