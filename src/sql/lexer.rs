//! Byte-oriented SQL lexer that never fails.

use super::Dialect;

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

/// Reserved words, uppercase and sorted (binary-searched).
pub(crate) const KEYWORDS: &[&str] = &[
    "ABORT",
    "ADD",
    "AFTER",
    "ALL",
    "ALTER",
    "ANALYZE",
    "AND",
    "AS",
    "ASC",
    "ATTACH",
    "AUTOINCREMENT",
    "BEFORE",
    "BEGIN",
    "BETWEEN",
    "BY",
    "CASCADE",
    "CASE",
    "CAST",
    "CHECK",
    "COLLATE",
    "COLUMN",
    "COMMIT",
    "CONFLICT",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "DATABASE",
    "DEFAULT",
    "DEFERRABLE",
    "DEFERRED",
    "DELETE",
    "DESC",
    "DETACH",
    "DISTINCT",
    "DO",
    "DROP",
    "EACH",
    "ELSE",
    "END",
    "ESCAPE",
    "EXCEPT",
    "EXCLUSIVE",
    "EXISTS",
    "EXPLAIN",
    "FAIL",
    "FILTER",
    "FIRST",
    "FOLLOWING",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "GLOB",
    "GRANT",
    "GROUP",
    "HAVING",
    "IF",
    "IGNORE",
    "IMMEDIATE",
    "IN",
    "INDEX",
    "INDEXED",
    "INITIALLY",
    "INNER",
    "INSERT",
    "INSTEAD",
    "INTERSECT",
    "INTO",
    "IS",
    "ISNULL",
    "JOIN",
    "KEY",
    "LAST",
    "LEFT",
    "LIKE",
    "LIMIT",
    "MATCH",
    "MATERIALIZED",
    "NATURAL",
    "NO",
    "NOT",
    "NOTHING",
    "NOTNULL",
    "NULL",
    "NULLS",
    "OF",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PARTITION",
    "PRAGMA",
    "PRECEDING",
    "PRIMARY",
    "QUERY",
    "RAISE",
    "RANGE",
    "RECURSIVE",
    "REFERENCES",
    "REGEXP",
    "REINDEX",
    "RELEASE",
    "RENAME",
    "REPLACE",
    "RESTRICT",
    "RETURNING",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROW",
    "ROWS",
    "SAVEPOINT",
    "SELECT",
    "SET",
    "SHOW",
    "START",
    "TABLE",
    "TEMP",
    "TEMPORARY",
    "THEN",
    "TO",
    "TRANSACTION",
    "TRIGGER",
    "TRUNCATE",
    "UNBOUNDED",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VACUUM",
    "VALUES",
    "VIEW",
    "VIRTUAL",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
    "WITHOUT",
];

pub(crate) fn is_keyword(word: &str) -> bool {
    // Longer than any keyword: skip the allocation.
    if word.len() > 20 {
        return false;
    }
    let upper = word.to_ascii_uppercase();
    KEYWORDS.binary_search(&upper.as_str()).is_ok()
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// Returns the end of a quoted run starting at `start` (which holds the
/// opening quote). A doubled quote escapes it; with `backslash`, `\x` too.
/// Unterminated runs end at the end of input.
fn scan_quoted(b: &[u8], start: usize, backslash: bool) -> usize {
    let q = b[start];
    let mut i = start + 1;
    while i < b.len() {
        if backslash && b[i] == b'\\' {
            i += 2;
        } else if b[i] == q {
            if b.get(i + 1) == Some(&q) {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    b.len()
}

/// If a dollar-quote opener `$tag$` starts at `start`, returns its length.
fn dollar_tag_len(b: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    if b.get(i).is_some_and(|c| is_ident_start(*c) && *c < 0x80) {
        while b
            .get(i)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            i += 1;
        }
    }
    (b.get(i) == Some(&b'$')).then_some(i + 1 - start)
}

/// Returns the end of a `/* ... */` comment starting at `start`, where
/// comments nest (PostgreSQL). Unterminated comments end at the end of input.
fn scan_nested_comment(b: &[u8], start: usize) -> usize {
    let mut depth = 0usize;
    let mut i = start;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    b.len()
}

fn find_sub(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    hay.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// Splits `src` into contiguous tokens covering it entirely.
///
/// Never fails: unterminated strings and comments extend to the end of input
/// and unrecognised characters become [`TokenKind::Unknown`] tokens.
pub fn tokenize(src: &str, dialect: Dialect) -> Vec<Token> {
    let b = src.as_bytes();
    let mysql = dialect == Dialect::Mysql;
    let backtick = matches!(dialect, Dialect::Mysql | Dialect::Sqlite);
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied();
        let (kind, end) = if c.is_ascii_whitespace() || c == 0x0b {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_whitespace() || b[j] == 0x0b) {
                j += 1;
            }
            (TokenKind::Whitespace, j)
        } else if (c == b'-'
            && next == Some(b'-')
            && (!mysql
                || b.get(i + 2)
                    .is_none_or(|d| d.is_ascii_whitespace() || *d < 0x20)))
            || (mysql && c == b'#')
        {
            let end = b[i..]
                .iter()
                .position(|&x| x == b'\n')
                .map_or(b.len(), |p| i + p);
            (TokenKind::Comment, end)
        } else if c == b'/' && next == Some(b'*') {
            let end = if dialect == Dialect::Postgres {
                scan_nested_comment(b, i)
            } else {
                find_sub(b, i + 2, b"*/").map_or(b.len(), |p| p + 2)
            };
            (TokenKind::Comment, end)
        } else if dialect == Dialect::Postgres && matches!(c, b'e' | b'E') && next == Some(b'\'') {
            // Escape string `E'...'`: backslash escapes the next byte.
            (TokenKind::String, scan_quoted(b, i + 1, true))
        } else if c == b'\'' {
            (TokenKind::String, scan_quoted(b, i, mysql))
        } else if c == b'"' || (c == b'`' && backtick) {
            (TokenKind::QuotedIdentifier, scan_quoted(b, i, false))
        } else if let Some(open) = (c == b'$' && dialect == Dialect::Postgres)
            .then(|| dollar_tag_len(b, i))
            .flatten()
        {
            let tag = &b[i..i + open];
            let end = find_sub(b, i + open, tag).map_or(b.len(), |p| p + open);
            (TokenKind::String, end)
        } else if c.is_ascii_digit() || (c == b'.' && next.is_some_and(|n| n.is_ascii_digit())) {
            let mut j = i + 1;
            while j < b.len() {
                let d = b[j];
                let exponent_sign = (d == b'+' || d == b'-')
                    && matches!(b[j - 1], b'e' | b'E')
                    && !src[i..j].starts_with("0x")
                    && !src[i..j].starts_with("0X");
                if d.is_ascii_alphanumeric() || d == b'_' || d == b'.' || exponent_sign {
                    j += 1;
                } else {
                    break;
                }
            }
            (TokenKind::Number, j)
        } else if c == b'$' && next.is_some_and(|n| n.is_ascii_digit()) {
            // Positional parameter such as `$1`.
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            (TokenKind::Identifier, j)
        } else if is_ident_start(c) {
            let mut j = i + 1;
            while j < b.len() && is_ident_char(b[j]) {
                j += 1;
            }
            let kind = if is_keyword(&src[i..j]) {
                TokenKind::Keyword
            } else {
                TokenKind::Identifier
            };
            (kind, j)
        } else if c == b';' {
            (TokenKind::Semicolon, i + 1)
        } else if matches!(c, b'(' | b')' | b',' | b'.' | b'[' | b']' | b'{' | b'}') {
            (TokenKind::Punct, i + 1)
        } else if matches!(
            c,
            b'+' | b'-'
                | b'*'
                | b'/'
                | b'%'
                | b'='
                | b'<'
                | b'>'
                | b'!'
                | b'|'
                | b'&'
                | b'^'
                | b'~'
                | b':'
                | b'@'
                | b'?'
                | b'#'
        ) {
            let mut j = i + 1;
            while j < b.len()
                && matches!(b[j], b'=' | b'<' | b'>' | b'|' | b'&' | b':')
                && c != b'?'
                && c != b'@'
            {
                j += 1;
            }
            (TokenKind::Operator, j)
        } else {
            // `c` is an ASCII control/other byte; non-ASCII bytes are
            // identifier starts, so this never splits a UTF-8 character.
            (TokenKind::Unknown, i + 1)
        };
        out.push(Token {
            kind,
            start: i,
            end,
        });
        i = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str, d: Dialect) -> Vec<(TokenKind, &str)> {
        tokenize(src, d)
            .into_iter()
            .filter(|t| t.kind != TokenKind::Whitespace)
            .map(|t| (t.kind, &src[t.start..t.end]))
            .collect()
    }

    #[test]
    fn postgres_escape_string() {
        let src = "select E'it\\'s' ; x";
        let toks = kinds(src, Dialect::Postgres);
        assert_eq!(toks[1], (TokenKind::String, "E'it\\'s'"));
        assert_eq!(toks[2].0, TokenKind::Semicolon);
        let lower = kinds("select e'a\\'b'", Dialect::Postgres);
        assert_eq!(lower[1], (TokenKind::String, "e'a\\'b'"));
        // Without the dialect, the backslash does not escape.
        let generic = kinds(src, Dialect::Generic);
        assert_ne!(generic[1], (TokenKind::String, "E'it\\'s'"));
        assert_eq!(generic[2], (TokenKind::String, "'it\\'"));
    }

    #[test]
    fn nested_comments_postgres() {
        let src = "/* a /* b */ c */ select 1";
        let pg = kinds(src, Dialect::Postgres);
        assert_eq!(pg[0], (TokenKind::Comment, "/* a /* b */ c */"));
        let my = kinds(src, Dialect::Mysql);
        assert_eq!(my[0], (TokenKind::Comment, "/* a /* b */"));
    }

    #[test]
    fn dollar_quote_is_linear() {
        let src = "$a ".repeat(100_000);
        let start = std::time::Instant::now();
        let toks = tokenize(&src, Dialect::Postgres);
        // Generous for a debug build in a busy parallel suite; quadratic
        // scanning of 100,000 `$` tags would take far longer.
        assert!(start.elapsed() < std::time::Duration::from_millis(500));
        assert!(!toks.is_empty());
    }

    #[test]
    fn mysql_double_dash_needs_space() {
        let no = kinds("select 1--2", Dialect::Mysql);
        assert!(no.iter().all(|(k, _)| *k != TokenKind::Comment));
        let yes = kinds("select 1 -- x", Dialect::Mysql);
        assert_eq!(yes.last(), Some(&(TokenKind::Comment, "-- x")));
        let end = kinds("select 1 --", Dialect::Mysql);
        assert_eq!(end.last(), Some(&(TokenKind::Comment, "--")));
        let pg = kinds("select 1--2", Dialect::Postgres);
        assert_eq!(pg.last(), Some(&(TokenKind::Comment, "--2")));
    }
}
