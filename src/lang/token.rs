//! Lexical tokens shared by every query language.

/// Lexical category of a [`Token`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// Reserved word (case-insensitive).
    Keyword,
    /// Unquoted identifier.
    Identifier,
    /// Quoted identifier (`"x"` or `` `x` ``).
    QuotedIdentifier,
    /// String literal, including dollar-quoted strings.
    String,
    /// Numeric literal.
    Number,
    /// Line or block comment.
    Comment,
    /// Operator.
    Operator,
    /// Statement terminator `;`.
    Semicolon,
    /// Punctuation such as parentheses and commas.
    Punct,
    /// Whitespace run.
    Whitespace,
    /// A placeholder for a value the user fills in when the statement runs:
    /// `${expr}`, `#{name}` (not in MySQL, where `#` starts a comment),
    /// `:name` and `:...name` (not right after a word, a closing bracket, a
    /// quote or `:`, so casts and slices stay operators), `$1`, and `?` and
    /// `?1` (not in PostgreSQL, where `?` is a JSON operator). See
    /// [`crate::sql::params`].
    Parameter,
    /// Anything else.
    Unknown,
}

/// A token spanning `start..end` (byte offsets) of the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    /// Lexical category.
    pub kind: TokenKind,
    /// Start byte offset (inclusive).
    pub start: usize,
    /// End byte offset (exclusive).
    pub end: usize,
}
