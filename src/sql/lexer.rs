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
    "CUBE",
    "CURRENT",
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
    "DUPLICATE",
    "EACH",
    "ELSE",
    "END",
    "ESCAPE",
    "EXCEPT",
    "EXCLUSIVE",
    "EXISTS",
    "EXPLAIN",
    "FAIL",
    "FETCH",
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
    "GROUPING",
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
    "LOCKED",
    "MATCH",
    "MATERIALIZED",
    "NATURAL",
    "NEXT",
    "NO",
    "NOT",
    "NOTHING",
    "NOTNULL",
    "NOWAIT",
    "NULL",
    "NULLS",
    "OF",
    "OFFSET",
    "ON",
    "ONLY",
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
    "ROLLUP",
    "ROW",
    "ROWS",
    "SAVEPOINT",
    "SELECT",
    "SEPARATOR",
    "SET",
    "SETS",
    "SHARE",
    "SHOW",
    "SKIP",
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
    "WITHIN",
    "WITHOUT",
    "ZONE",
];

pub(crate) fn is_keyword(word: &str) -> bool {
    // Compared without case and without allocating: this runs for every
    // word the lexer reads.
    let upper = || word.bytes().map(|b| b.to_ascii_uppercase());
    KEYWORDS
        .binary_search_by(|k| k.bytes().cmp(upper()))
        .is_ok()
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// Where the lexer stands at the end of a piece of source: between tokens,
/// or inside a token that the next piece continues.
///
/// [`tokenize_from`] returns the state at the end of its input and takes it
/// back to lex the text that follows, so a text can be lexed in pieces (the
/// editor lexes it line by line). Equal states continue identically, and a
/// state holds nothing that does not change how the rest is lexed (no
/// offsets, no text already read), so states compare equal as soon as the
/// lexer is back in step.
///
/// Outside the tokens these variants describe, every decision of the lexer
/// fits within a line, so between tokens at the start of a line
/// [`LexState::Normal`] is all it needs:
/// - the `E'` and `$tag$` openers (and `$1` against `$tag$`) are read whole
///   and cannot hold a `\n`: a tag is a word;
/// - MySQL's `--` reads one byte after the dashes, which is on the same line
///   or is the `\n` itself, and `#` reads nothing after it;
/// - operator runs such as `::`, numbers (whose exponent sign looks one byte
///   back, inside the number) and words end at the first byte that is not
///   theirs, so a `\n` always ends them;
/// - a line comment ends before the `\n`;
/// - a whitespace run that spans lines is cut in two pieces of the same kind.
///
/// The `pending` and `matched` fields are for cuts in the middle of a line,
/// inside the body of a token, between two bytes that the lexer reads as one
/// unit (`*/`, `\'`, `''`, `$tag$`). At the start of a line they are always
/// empty, because the byte before the cut is the `\n`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum LexState {
    /// Between tokens.
    #[default]
    Normal,
    /// Inside a `--` or `#` comment, which ends before the next `\n` (so
    /// this state only ends a piece cut in the middle of a line).
    LineComment,
    /// Inside a `/* */` comment.
    BlockComment {
        /// Nesting depth, at least 1. Only PostgreSQL nests comments, so in
        /// the other dialects it is always 1.
        depth: usize,
        /// The last byte read, when it may begin a delimiter with the next
        /// one: `*` (of `*/`) or, in PostgreSQL, `/` (of a nested `/*`).
        pending: Option<u8>,
    },
    /// Inside a quoted string (`'`) or quoted identifier (`"`, `` ` ``).
    Quoted {
        /// The quote byte: `'`, `"` or `` ` ``.
        quote: u8,
        /// Whether `\` escapes the next byte: MySQL `'` and `"` runs and
        /// PostgreSQL `E'...'` strings.
        backslash: bool,
        /// The last byte read, when it combines with the next one: a `\`
        /// (with `backslash`) escapes it, and the quote closes the run unless
        /// the next byte doubles it.
        ///
        /// A run that closes at the end of the input leaves
        /// [`LexState::Normal`] when a quote right after it would open an
        /// equal run (doubling it changes nothing then), so the quote is only
        /// kept for PostgreSQL `E'...'` strings.
        pending: Option<u8>,
    },
    /// Inside a PostgreSQL dollar-quoted string.
    Dollar {
        /// The tag between the dollars, empty for `$$`.
        tag: Box<str>,
        /// How many leading bytes of the closing `$tag$` the input ended
        /// with.
        matched: usize,
    },
}

impl LexState {
    /// The kind of the token this state is inside of, if any.
    fn token_kind(&self) -> Option<TokenKind> {
        match self {
            LexState::Normal => None,
            LexState::LineComment | LexState::BlockComment { .. } => Some(TokenKind::Comment),
            LexState::Quoted { quote: b'\'', .. } | LexState::Dollar { .. } => {
                Some(TokenKind::String)
            }
            LexState::Quoted { .. } => Some(TokenKind::QuotedIdentifier),
        }
    }
}

/// Whether `\` escapes inside a run opened by `quote` in `dialect`, or `None`
/// when `quote` opens no run there.
///
/// MySQL is lexed as its default `sql_mode` reads it: `"` opens a string
/// (kept as [`TokenKind::QuotedIdentifier`] for highlighting and completion)
/// in which `\` escapes, as in `'` strings. With `ANSI_QUOTES` the server
/// reads `"` as an identifier quote, and with `NO_BACKSLASH_ESCAPES` `\` as
/// an ordinary byte; the AI agent's sessions take both modes out at connect
/// and refuse to set them, so the agent's statements split as the server
/// splits them.
///
/// ClickHouse quotes identifiers with `` ` `` or `"` (both also read with
/// `\` escapes, like its `'` strings), and its `'` strings take them too.
fn quote_backslash(quote: u8, dialect: Dialect) -> Option<bool> {
    match quote {
        b'\'' | b'"' => Some(matches!(dialect, Dialect::Mysql | Dialect::Clickhouse)),
        b'`' if matches!(
            dialect,
            Dialect::Mysql | Dialect::Sqlite | Dialect::Clickhouse
        ) =>
        {
            Some(dialect == Dialect::Clickhouse)
        }
        _ => None,
    }
}

/// The end of a `${...}` or `#{...}` parameter whose `{` is at `open`: past
/// the `}` that closes it on the same line (braces nest, and quoted runs of
/// the host language, `'`, `"` and `` ` `` with `\\` escapes, are skipped).
/// `None` when the line ends first or the braces hold only blanks, so the
/// lexer stays line by line and `${}` stays as it was.
pub(crate) fn braced_parameter_end(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            return None;
        }
        match quote {
            Some(_) if c == b'\\' => i += 1,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                b'\'' | b'"' | b'`' => quote = Some(c),
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        let body = &b[open + 1..i];
                        return (!body.iter().all(u8::is_ascii_whitespace)).then_some(i + 1);
                    }
                }
                _ => {}
            },
        }
        i += 1;
    }
    None
}

/// The end of a `:name` or `:...name` parameter whose `:` is at `at`, or
/// `None` when the `:` is not one: right after a word, a digit, `)`, `]`, a
/// quote or another `:` (`x::int`, `'a'::text`, `arr[1:2]`), or not followed
/// by a name (`:=`).
fn named_parameter_end(b: &[u8], at: usize) -> Option<usize> {
    let after_operand = at
        .checked_sub(1)
        .map(|p| b[p])
        .is_some_and(|p| is_ident_char(p) || matches!(p, b':' | b')' | b']' | b'\'' | b'"' | b'`'));
    if after_operand {
        return None;
    }
    let mut j = at + 1;
    if b[j.min(b.len())..].starts_with(b"...") {
        j += 3;
    }
    if !b.get(j).is_some_and(|c| is_ident_start(*c)) {
        return None;
    }
    while j < b.len() && is_ident_char(b[j]) && b[j] != b'$' {
        j += 1;
    }
    Some(j)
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

/// Lexes the body of the token `state` is inside of, from `i` on.
///
/// Returns the end of the token and the state after it: [`LexState::Normal`]
/// when the token closes, or the state at the end of the input when it does
/// not. Unterminated tokens extend to the end of the input.
fn scan_body(b: &[u8], i: usize, state: LexState, dialect: Dialect) -> (usize, LexState) {
    match state {
        LexState::Normal => (i, LexState::Normal),
        LexState::LineComment => match b[i..].iter().position(|&x| x == b'\n') {
            Some(p) => (i + p, LexState::Normal),
            None => (b.len(), LexState::LineComment),
        },
        LexState::BlockComment { depth, pending } => scan_block_comment(
            b,
            i,
            depth,
            pending,
            matches!(dialect, Dialect::Postgres | Dialect::Clickhouse),
        ),
        LexState::Quoted {
            quote,
            backslash,
            pending,
        } => scan_quoted(b, i, quote, backslash, pending, dialect),
        LexState::Dollar { tag, matched } => scan_dollar(b, i, tag, matched),
    }
}

/// Lexes a `/* */` comment body. With `nested` (PostgreSQL), `/*` opens a
/// nested comment that needs its own `*/`; otherwise the first `*/` closes.
fn scan_block_comment(
    b: &[u8],
    mut i: usize,
    mut depth: usize,
    mut pending: Option<u8>,
    nested: bool,
) -> (usize, LexState) {
    while i < b.len() {
        let x = b[i];
        i += 1;
        match (pending, x) {
            (Some(b'*'), b'/') => {
                if depth <= 1 {
                    return (i, LexState::Normal);
                }
                depth -= 1;
                pending = None;
            }
            (Some(b'/'), b'*') if nested => {
                depth += 1;
                pending = None;
            }
            _ => pending = (x == b'*' || (nested && x == b'/')).then_some(x),
        }
    }
    (b.len(), LexState::BlockComment { depth, pending })
}

/// Lexes a quoted run body. A doubled quote escapes it; with `backslash`,
/// `\x` too.
fn scan_quoted(
    b: &[u8],
    mut i: usize,
    quote: u8,
    backslash: bool,
    mut pending: Option<u8>,
    dialect: Dialect,
) -> (usize, LexState) {
    while i < b.len() {
        let x = b[i];
        match pending {
            Some(p) if p == quote => {
                if x != quote {
                    // The previous quote closed the run.
                    return (i, LexState::Normal);
                }
                pending = None;
            }
            // `x` is escaped by the previous backslash.
            Some(_) => pending = None,
            None => pending = (x == quote || (backslash && x == b'\\')).then_some(x),
        }
        i += 1;
    }
    let reopens_equal = quote_backslash(quote, dialect) == Some(backslash);
    let state = if pending == Some(quote) && reopens_equal {
        LexState::Normal
    } else {
        LexState::Quoted {
            quote,
            backslash,
            pending,
        }
    };
    (b.len(), state)
}

/// Lexes a dollar-quoted string body up to the closing `$tag$`, having
/// already matched its first `matched` bytes.
fn scan_dollar(b: &[u8], mut i: usize, tag: Box<str>, mut matched: usize) -> (usize, LexState) {
    let t = tag.as_bytes();
    let close_len = t.len() + 2;
    while i < b.len() {
        let x = b[i];
        i += 1;
        let want = match matched {
            0 => b'$',
            m => t.get(m - 1).copied().unwrap_or(b'$'),
        };
        if x == want {
            matched += 1;
            if matched >= close_len {
                return (i, LexState::Normal);
            }
        } else {
            // A tag holds no `$`, so the only partial match that survives a
            // mismatch is a `$` that starts a new closing tag.
            matched = usize::from(x == b'$');
        }
    }
    (b.len(), LexState::Dollar { tag, matched })
}

/// Splits `src` into contiguous tokens covering it entirely.
///
/// Never fails: unterminated strings and comments extend to the end of input
/// and unrecognised characters become [`TokenKind::Unknown`] tokens. Same as
/// [`tokenize_from`] from [`LexState::Normal`].
pub fn tokenize(src: &str, dialect: Dialect) -> Vec<Token> {
    tokenize_from(src, dialect, LexState::Normal).0
}

/// Splits `src` into contiguous tokens covering it entirely, starting in
/// `state`, and returns them with the state at the end of `src`.
///
/// Lexing a text in pieces, each from the state the previous one ended in,
/// gives the tokens of [`tokenize`] on the whole text, except that a token
/// spanning a cut comes in two pieces of the same kind. This holds for cuts
/// at the start of a line, at token boundaries (but for a MySQL `--` right
/// before the cut, which is a comment only if the byte after it is blank,
/// and a `:` right after it, which is a `:name` parameter only if the byte
/// before it does not end an operand),
/// and inside whitespace and the bodies of strings, quoted identifiers and
/// comments. It does not hold inside other tokens: their kind may depend on
/// bytes after the cut (`sel` is an identifier, `select` a keyword). A
/// line-start cut is right after the `\n`: the newline belongs to the
/// earlier piece.
pub fn tokenize_from(src: &str, dialect: Dialect, state: LexState) -> (Vec<Token>, LexState) {
    let b = src.as_bytes();
    let mysql = dialect == Dialect::Mysql;
    let clickhouse = dialect == Dialect::Clickhouse;
    let mut out = Vec::new();
    let mut state = state;
    let mut i = 0;
    if let Some(kind) = state.token_kind() {
        let (end, after) = scan_body(b, 0, std::mem::take(&mut state), dialect);
        // An open token may end before its first byte: a line comment at a
        // `\n`, or a closing quote that the next byte does not double.
        if end > 0 {
            out.push(Token {
                kind,
                start: 0,
                end,
            });
        }
        state = after;
        i = end;
    }
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied();
        // A token that may span lines: its kind, where its body starts and
        // the state inside it.
        let opened = if (c == b'-'
            && next == Some(b'-')
            && (!mysql
                || b.get(i + 2)
                    .is_none_or(|d| d.is_ascii_whitespace() || *d < 0x20)))
            || (mysql && c == b'#')
            // ClickHouse's `#` before `!` or a space (not before the end
            // of the text or a line break: `#` alone is no comment), and
            // its `//`.
            || (clickhouse
                && ((c == b'#'
                    && b.get(i + 1)
                        .is_some_and(|d| matches!(d, b'!' | b' ' | b'\t' | 0x0b | 0x0c)))
                    || (c == b'/' && next == Some(b'/'))))
        {
            Some((TokenKind::Comment, i, LexState::LineComment))
        } else if c == b'/' && next == Some(b'*') {
            let body = LexState::BlockComment {
                depth: 1,
                pending: None,
            };
            Some((TokenKind::Comment, i + 2, body))
        } else if dialect == Dialect::Postgres && matches!(c, b'e' | b'E') && next == Some(b'\'') {
            // Escape string `E'...'`: backslash escapes the next byte.
            let body = LexState::Quoted {
                quote: b'\'',
                backslash: true,
                pending: None,
            };
            Some((TokenKind::String, i + 2, body))
        } else if let Some(backslash) = quote_backslash(c, dialect) {
            let kind = if c == b'\'' {
                TokenKind::String
            } else {
                TokenKind::QuotedIdentifier
            };
            let body = LexState::Quoted {
                quote: c,
                backslash,
                pending: None,
            };
            Some((kind, i + 1, body))
        } else if let Some(open) = (c == b'$' && dialect == Dialect::Postgres)
            .then(|| dollar_tag_len(b, i))
            .flatten()
        {
            // The tag is ASCII between two `$`, so these are char boundaries.
            let body = LexState::Dollar {
                tag: src[i + 1..i + open - 1].into(),
                matched: 0,
            };
            Some((TokenKind::String, i + open, body))
        } else {
            None
        };
        let (kind, end) = if let Some((kind, body_start, body)) = opened {
            let (end, after) = scan_body(b, body_start, body, dialect);
            state = after;
            (kind, end)
        } else if c.is_ascii_whitespace() || c == 0x0b {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_whitespace() || b[j] == 0x0b) {
                j += 1;
            }
            (TokenKind::Whitespace, j)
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
            (TokenKind::Parameter, j)
        } else if let Some(end) = (matches!(c, b'$' | b'#') && next == Some(b'{'))
            .then(|| braced_parameter_end(b, i + 1))
            .flatten()
        {
            // `${expr}` and, outside MySQL (where `#` opened a comment
            // above), `#{name}`.
            (TokenKind::Parameter, end)
        } else if let Some(end) = (c == b':').then(|| named_parameter_end(b, i)).flatten() {
            (TokenKind::Parameter, end)
        } else if c == b'?' && !matches!(dialect, Dialect::Postgres | Dialect::Clickhouse) {
            // `?`, or SQLite's numbered `?1`. Not PostgreSQL's JSON
            // operator, nor ClickHouse's conditional one (`a ? b : c`).
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            (TokenKind::Parameter, j)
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
    (out, state)
}

#[cfg(test)]
pub(crate) mod tests {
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

    /// ClickHouse's comments: `--` with or without a space, `//`, `#`
    /// before `!` or a space, and block comments that nest.
    #[test]
    fn clickhouse_comments() {
        let d = Dialect::Clickhouse;
        assert_eq!(
            kinds("select 1--2", d).last(),
            Some(&(TokenKind::Comment, "--2"))
        );
        assert_eq!(
            kinds("select 1 // x", d).last(),
            Some(&(TokenKind::Comment, "// x"))
        );
        assert_eq!(
            kinds("select 1 # 2", d).last(),
            Some(&(TokenKind::Comment, "# 2"))
        );
        assert_eq!(
            kinds("select 1 #!2", d).last(),
            Some(&(TokenKind::Comment, "#!2"))
        );
        // A `#` glued to a word opens nothing.
        assert!(kinds("select 1 #x", d)
            .iter()
            .all(|(k, _)| *k != TokenKind::Comment));
        let nested = "/* a /* b */ c */ 1";
        assert_eq!(kinds(nested, d), kinds(nested, Dialect::Postgres));
        assert_eq!(
            kinds(nested, d)[0],
            (TokenKind::Comment, "/* a /* b */ c */")
        );
    }

    /// ClickHouse's quotes: `` ` `` and `"` name identifiers, both with `\`
    /// escapes; `'` is a string with them too (and doubled quotes).
    #[test]
    fn clickhouse_quotes() {
        let d = Dialect::Clickhouse;
        assert_eq!(
            kinds("select `a\\`b`, \"c\\\"d\", 'it''s', 'x\\'y'", d),
            vec![
                (TokenKind::Keyword, "select"),
                (TokenKind::QuotedIdentifier, "`a\\`b`"),
                (TokenKind::Punct, ","),
                (TokenKind::QuotedIdentifier, "\"c\\\"d\""),
                (TokenKind::Punct, ","),
                (TokenKind::String, "'it''s'"),
                (TokenKind::Punct, ","),
                (TokenKind::String, "'x\\'y'"),
            ]
        );
    }

    /// In MySQL's default mode (no `ANSI_QUOTES`, no
    /// `NO_BACKSLASH_ESCAPES`, which the AI agent's sessions pin) `"` opens
    /// a string where `\` escapes, as `'` does.
    #[test]
    fn mysql_double_quote_is_a_backslash_string() {
        let src = "SELECT \"\\\"'\"; COMMIT; DELETE FROM t; -- '";
        let my = kinds(src, Dialect::Mysql);
        assert_eq!(my[1], (TokenKind::QuotedIdentifier, "\"\\\"'\""));
        assert_eq!(my[2].0, TokenKind::Semicolon);
        assert_eq!(
            crate::sql::split_statements(src, Dialect::Mysql).len(),
            3,
            "the server runs SELECT, COMMIT and DELETE"
        );
        // A doubled quote still escapes, and `\\` ends in the closing quote.
        let doubled = kinds("select \"a\"\"b\", \"c\\\\\" x", Dialect::Mysql);
        assert_eq!(doubled[1], (TokenKind::QuotedIdentifier, "\"a\"\"b\""));
        assert_eq!(doubled[3], (TokenKind::QuotedIdentifier, "\"c\\\\\""));
        assert_eq!(doubled[4], (TokenKind::Identifier, "x"));
        // Elsewhere `"` quotes an identifier, and `\` is an ordinary byte.
        for d in [Dialect::Generic, Dialect::Postgres, Dialect::Sqlite] {
            let toks = kinds("select \"a\\\" ; x", d);
            assert_eq!(toks[1], (TokenKind::QuotedIdentifier, "\"a\\\""), "{d:?}");
            assert_eq!(toks[2].0, TokenKind::Semicolon, "{d:?}");
        }
    }

    /// The cases that agreed with the servers before the `"` change still
    /// do.
    #[test]
    fn other_quoting_is_unchanged() {
        // MySQL: `'` with backslash escapes, backticks with none, `#` and
        // `-- ` comments, `--x` an expression.
        let my = kinds("select 'a\\'b;', `c\\`; d", Dialect::Mysql);
        assert_eq!(my[1], (TokenKind::String, "'a\\'b;'"));
        assert_eq!(my[3], (TokenKind::QuotedIdentifier, "`c\\`"));
        assert_eq!(my[4].0, TokenKind::Semicolon);
        assert_eq!(
            crate::sql::split_statements("select 1 --x\n; # ;\n", Dialect::Mysql).len(),
            1
        );
        // PostgreSQL: nested comments, dollar quotes, E'' and U&'' strings.
        let pg = "select /* a /* ; */ ; */ $q$ ; $q$, E'\\' ;', U&'\\0041;' ; x";
        let ranges = crate::sql::split_statements(pg, Dialect::Postgres);
        assert_eq!(ranges.len(), 2, "{ranges:?}");
        assert_eq!(&pg[ranges[1].clone()], "x");
        // Standard strings: `\` is an ordinary byte.
        let pg = kinds("select '\\' ; x", Dialect::Postgres);
        assert_eq!(pg[1], (TokenKind::String, "'\\'"));
        assert_eq!(pg[2].0, TokenKind::Semicolon);
    }

    /// The parameter tokens of `src` under `d`.
    fn params(src: &str, d: Dialect) -> Vec<&str> {
        kinds(src, d)
            .into_iter()
            .filter(|(k, _)| *k == TokenKind::Parameter)
            .map(|(_, t)| t)
            .collect()
    }

    #[test]
    fn parameters_of_every_form() {
        let src = "select ${user.id}, #{name}, :status, :...ids, $1, ? from t";
        assert_eq!(
            params(src, Dialect::Sqlite),
            ["${user.id}", "#{name}", ":status", ":...ids", "$1", "?"]
        );
        // `?` is a JSON operator in PostgreSQL, `#` a comment in MySQL.
        assert_eq!(
            params(src, Dialect::Postgres),
            ["${user.id}", "#{name}", ":status", ":...ids", "$1"]
        );
        assert_eq!(
            params("select ${a}, :b, $1, ? # #{c}", Dialect::Mysql),
            ["${a}", ":b", "$1", "?"]
        );
        assert_eq!(params("values (?1, ?)", Dialect::Sqlite), ["?1", "?"]);
        // `?` is a conditional operator in ClickHouse; `{n: UInt8}`, its
        // own placeholder, is no `:name`.
        assert_eq!(
            params(
                "select ${a}, #{b}, :c, $1, ? from t where n = {n: UInt8}",
                Dialect::Clickhouse
            ),
            ["${a}", "#{b}", ":c", "$1"]
        );
    }

    #[test]
    fn braced_parameters_hold_code() {
        // Nested braces, quotes and `;` belong to the interpolation, which
        // keeps the statement whole.
        let src = "select ${f({ a: '}' })}, ${x ? \"a;b\" : `c`} ; y";
        assert_eq!(
            params(src, Dialect::Postgres),
            ["${f({ a: '}' })}", "${x ? \"a;b\" : `c`}"]
        );
        assert_eq!(
            crate::sql::split_statements(src, Dialect::Postgres).len(),
            2
        );
        // Not closed on its line, or empty: not a parameter.
        assert!(params("select ${a\n} from t", Dialect::Postgres).is_empty());
        assert!(params("select ${ } from t", Dialect::Postgres).is_empty());
    }

    #[test]
    fn valid_sql_is_not_a_parameter() {
        for (src, d) in [
            (
                "select x::int, 'a'::text, \"b\"::text, (1)::int, a[1:2], a[i:j]",
                Dialect::Postgres,
            ),
            (
                "select data ? 'k', data ?| array['a'], data #> '{a}'",
                Dialect::Postgres,
            ),
            ("select @v := 1, :=", Dialect::Mysql),
            ("select '${a} :b ? $1', \"c:d\" -- :e ?", Dialect::Postgres),
            ("select $a$ :x ${y} ? $a$, $$ $1 $$", Dialect::Postgres),
        ] {
            assert!(params(src, d).is_empty(), "{src}: {:?}", params(src, d));
        }
    }

    const ALL: [Dialect; 5] = [
        Dialect::Generic,
        Dialect::Postgres,
        Dialect::Mysql,
        Dialect::Sqlite,
        Dialect::Clickhouse,
    ];

    /// Texts lexed by the resume property: the sources of the tests above,
    /// the M6 completion corpus, the plan fixtures and multi-line tokens.
    pub(crate) fn corpus() -> Vec<String> {
        let mut texts: Vec<String> = [
            // Sources of the lexer tests above.
            "select E'it\\'s' ; x",
            "select e'a\\'b'",
            "/* a /* b */ c */ select 1",
            "$a $a $a $a ",
            "select 1--2",
            "select 1 -- x",
            "select 1 --",
            "select 1 // 2 # 3 #! 4",
            "select `a\\`b`, \"c\\\"d\", 'it''s'",
            // The M6 completion corpus.
            "",
            "SELECT",
            "SELECT 'unterminated FROM t WHERE",
            "SELECT $$ never closed FROM t",
            "SELECT $tag$ a $tag FROM t",
            "SELECT (((( FROM t",
            "SELECT ))))) FROM t ((",
            "SELECT 'a;b' ; SELECT \"c;d\" FROM t; ",
            "SELECT * FROM a WHERE x IN (SELECT y FROM b WHERE y IN (SELECT z FROM c \
             WHERE z IN (SELECT w FROM d WHERE w IN (SELECT v FROM e WHERE v IN \
             (SELECT u FROM f)))))",
            "SELECT ação, \"Pedido\", `ordem` FROM tabela_çã t WHERE t.ñ = 'é' -- ☃",
            "WITH x(a, b AS (SELECT FROM , ) SELECT x. FROM x,, JOIN ON ON",
            "INSERT INTO app.t (a, b VALUES ((1, 2), (",
            "UPDATE t SET a = (SELECT max(b) FROM u WHERE u.id = t.id), b = DEFAULT RETURNING *",
            "DELETE FROM a USING b WHERE a.id = b.id AND",
            "SELECT * FROM a NATURAL FULL OUTER JOIN b USING (id) ORDER BY 1 DESC NULLS LAST",
            "/* open comment SELECT * FROM t",
            "SELECT e'\\' FROM t # x\n FROM `a``b` . \"c\"\"d\" .",
            "SELECT DISTINCT ON (a) a, b FROM t UNION SELECT * FROM (VALUES (1)) v(x) LATERAL",
            "WITH RECURSIVE r AS (SELECT 1 UNION ALL SELECT n + 1 FROM r) SELECT * FROM r AS",
            "SELECT a.b.c.d.* FROM \"x\".\"y\" AS z (q, r) CROSS JOIN LATERAL f(z.q) g",
            "INSERT INTO t SELECT * FROM u ON CONFLICT (a) DO UPDATE SET b = excluded.b",
            "\u{0}\u{7}\t\u{b} SELECT ?, @x, :y, $1 FROM [t] {u}",
            "SELECT * FROM a WHERE x IS NOT DISTINCT FROM b AND y IS DISTINCT FROM",
            "SELECT * FROM t t1, LATERAL (SELECT t1. FROM u WHERE EXISTS (SELECT",
            "SELECT * FROM (VALUES (1, 2), (3 v(a, b) JOIN LATERAL jsonb_each(v.a) AS",
            "SELECT * FROM a JOIN b USING (id, , c LEFT JOIN d USING (",
            "SELECT * FROM key k, index, view AS v STRAIGHT_JOIN match ON k. = LEFT(",
            "INSERT INTO t (a) SELECT a FROM u ON DUPLICATE KEY UPDATE a = RETURNING",
            "EXPLAIN ANALYZE WITH q AS (SELECT 1) DELETE FROM a USING b WHERE a. ORDER BY x NULLS",
            // Multi-line strings, identifiers and comments.
            "select 'one\ntwo\n''three''\n' as \"a\nb\"\"c\", `d\ne``f` from t;\n",
            "select 'a\\\nb\\'\nc' from t; -- tail\nselect 2 # hash\n",
            "/* one\n   two */ select /* x */ 1;\n/* unterminated\n\n",
            "/* /* */ */ select 1; /* a /* b\n /* c */ d */ e */ f\n/*/ x */ y */\n",
            "select '' , '''' , 'it''s' , 'a''\n''b'\n",
            "select 1 /** star **/ , 2 /*/ slash /*/ , 3 */ 4\n",
            // Dollar quotes, positional parameters and `::`.
            "create function f() returns int as $a$\nbegin\n  return $b$ x $b$;\nend\n$a$ language sql;\n",
            "select $fn$ body $f $fn $fn$fn$, $$ \n$ $$, $1::int, $2 $x$y$x$\n$$\n",
            "select $a$$a$, $_1$ $_1 $_1$, $a $ a$ $\n",
            // PostgreSQL escape strings.
            "select E'\\'', E'a\\\\', e'x''y\\'\nz', E'\\\n', E'''\\'''\n",
            "select E'it\\'s\nnext''\n' from t;\n",
            // MySQL `#` and `--` rules.
            "select 1 # c\nselect 1--x\nselect 1 --\tx\nselect 1 --\nselect 1 -- y\n",
            "select 1---- x\n--\n--x\n# tail",
            "select 'a\\'b', \"c\\\"d\", 'e\\\\' -- x\n",
            // Numbers and operators across lines.
            "select 1e+5, 0x1e+5, .5, 1.2.3, a<=>b, x::int, a||b\n<>\n!=\n",
            "\r\n\t\u{b}select\r\n1\r\n",
            // Parameters.
            "select ${a.b}, ${f({ x: '}' })}, #{c}, :d, :...e, ?, $1 from t\nwhere x = :f;\n",
            "select ${open\n} ${} #{ } x::int, a[i:j], :=, '${s}'\n",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        for fixture in [
            include_str!("../../tests/fixtures/plan/schema.sql"),
            include_str!("../../tests/fixtures/plan/data.pg.sql"),
            include_str!("../../tests/fixtures/plan/data.mysql.sql"),
            include_str!("../../tests/fixtures/plan/data.sqlite.sql"),
            include_str!("../../tests/fixtures/plan/queries/cte.sql"),
            include_str!("../../tests/fixtures/plan/queries/update.sql"),
        ] {
            texts.push(fixture.to_string());
        }
        texts
    }

    /// Length of the opening delimiter of a string, quoted identifier or
    /// comment token: the bytes the lexer reads before deciding its kind.
    fn opener_len(text: &str, d: Dialect) -> usize {
        let escape_string =
            d == Dialect::Postgres && (text.starts_with("E'") || text.starts_with("e'"));
        // ClickHouse's `#` too: the byte after it decides whether it opens
        // a comment.
        let clickhouse_comment =
            d == Dialect::Clickhouse && (text.starts_with("//") || text.starts_with('#'));
        if text.starts_with("--") || text.starts_with("/*") || escape_string || clickhouse_comment {
            2
        } else if let Some(rest) = text.strip_prefix('$') {
            rest.find('$').map_or(text.len(), |p| p + 2)
        } else {
            1
        }
    }

    /// Whether a cut at `cut` must resume exactly.
    ///
    /// Resuming is exact at the start of a line (what the editor's token
    /// cache uses), at token boundaries, and inside whitespace and the bodies
    /// of strings, quoted identifiers and comments. It cannot be exact inside
    /// a word, number, operator or opening delimiter: the tokens before the
    /// cut are final, and `sel` is an identifier while `select` is a keyword.
    /// The one boundary that cannot resume is MySQL's `--` at the end of the
    /// first part: it is a comment at the end of the input, but `--x` is not.
    fn resumable(src: &str, whole: &[Token], cut: usize, d: Dialect) -> bool {
        if cut == 0 || cut == src.len() || src.as_bytes()[cut - 1] == b'\n' {
            return true;
        }
        let Some(t) = whole.iter().find(|t| t.start <= cut && cut < t.end) else {
            return true;
        };
        if t.start == cut {
            // A `:` looks at the byte before it, which a piece does not have.
            return !(d == Dialect::Mysql && src[..cut].ends_with("--"))
                && !src[cut..].starts_with(':');
        }
        match t.kind {
            TokenKind::Whitespace => true,
            TokenKind::String | TokenKind::QuotedIdentifier | TokenKind::Comment => {
                cut >= t.start + opener_len(&src[t.start..t.end], d)
            }
            _ => false,
        }
    }

    /// `whole` with the token spanning `cut` (if any) split in two pieces of
    /// the same kind.
    fn split_at(whole: &[Token], cut: usize) -> Vec<Token> {
        let mut out = Vec::new();
        for t in whole {
            if t.start < cut && cut < t.end {
                out.push(Token { end: cut, ..*t });
                out.push(Token { start: cut, ..*t });
            } else {
                out.push(*t);
            }
        }
        out
    }

    /// Whether the state still holds a byte that combines with the next one.
    fn has_pending(state: &LexState) -> bool {
        match state {
            LexState::Normal | LexState::LineComment => false,
            LexState::BlockComment { pending, .. } | LexState::Quoted { pending, .. } => {
                pending.is_some()
            }
            LexState::Dollar { matched, .. } => *matched != 0,
        }
    }

    #[test]
    fn resume_equals_whole() {
        let mut tested = 0usize;
        for d in ALL {
            for src in corpus() {
                let (whole, end_state) = tokenize_from(&src, d, LexState::Normal);
                assert_eq!(whole, tokenize(&src, d));
                for cut in (0..=src.len()).filter(|c| src.is_char_boundary(*c)) {
                    if !resumable(&src, &whole, cut, d) {
                        continue;
                    }
                    tested += 1;
                    let (mut got, state) = tokenize_from(&src[..cut], d, LexState::Normal);
                    if cut > 0 && src.as_bytes()[cut - 1] == b'\n' {
                        assert!(!has_pending(&state), "{d:?} {src:?} cut {cut}: {state:?}");
                    }
                    let (rest, rest_state) = tokenize_from(&src[cut..], d, state.clone());
                    got.extend(rest.into_iter().map(|t| Token {
                        start: t.start + cut,
                        end: t.end + cut,
                        ..t
                    }));
                    assert_eq!(
                        got,
                        split_at(&whole, cut),
                        "{d:?} {src:?} cut {cut} state {state:?}"
                    );
                    assert_eq!(rest_state, end_state, "{d:?} {src:?} cut {cut}");
                }
            }
        }
        assert!(tested > 10_000, "only {tested} cuts tested");
    }

    #[test]
    fn state_after_line() {
        let quoted = |quote, backslash| LexState::Quoted {
            quote,
            backslash,
            pending: None,
        };
        for d in ALL {
            // MySQL and ClickHouse take `\` escapes in `'` and `"`.
            let mysql = matches!(d, Dialect::Mysql | Dialect::Clickhouse);
            assert_eq!(
                tokenize_from("select 'abc", d, LexState::Normal).1,
                quoted(b'\'', mysql)
            );
            assert_eq!(
                tokenize_from("/* x", d, LexState::Normal).1,
                LexState::BlockComment {
                    depth: 1,
                    pending: None
                }
            );
            assert_eq!(
                tokenize_from("select \"a\nb", d, LexState::Normal).1,
                quoted(b'"', mysql)
            );
            // Closed tokens leave the normal state.
            for src in ["select 'abc'", "/* x */", "-- x\n", "select 1\n", ""] {
                assert_eq!(tokenize_from(src, d, LexState::Normal).1, LexState::Normal);
            }
            assert_eq!(
                tokenize_from("-- x", d, LexState::Normal).1,
                LexState::LineComment
            );
        }
        assert_eq!(
            tokenize_from("$fn$ body", Dialect::Postgres, LexState::Normal).1,
            LexState::Dollar {
                tag: "fn".into(),
                matched: 0
            }
        );
        assert_eq!(
            tokenize_from("/* a /* b */ c", Dialect::Postgres, LexState::Normal).1,
            LexState::BlockComment {
                depth: 1,
                pending: None
            }
        );
        assert_eq!(
            tokenize_from("/* a /* b\n", Dialect::Postgres, LexState::Normal).1,
            LexState::BlockComment {
                depth: 2,
                pending: None
            }
        );
        assert_eq!(
            tokenize_from("select E'a\\'\n", Dialect::Postgres, LexState::Normal).1,
            quoted(b'\'', true)
        );
        assert_eq!(
            tokenize_from("`a\n", Dialect::Mysql, LexState::Normal).1,
            quoted(b'`', false)
        );
        // Without backtick identifiers the backtick is an unknown byte.
        assert_eq!(
            tokenize_from("`a\n", Dialect::Postgres, LexState::Normal).1,
            LexState::Normal
        );
        assert_eq!(LexState::default(), LexState::Normal);
    }

    #[test]
    fn resumed_tokens_continue_the_open_token() {
        let d = Dialect::Postgres;
        let (toks, state) = tokenize_from(
            " still */ x */ select 1",
            d,
            LexState::BlockComment {
                depth: 2,
                pending: None,
            },
        );
        assert_eq!(state, LexState::Normal);
        assert_eq!(
            toks[0],
            Token {
                kind: TokenKind::Comment,
                start: 0,
                end: 14
            }
        );
        // An unterminated dollar string stays open across lines.
        let open = LexState::Dollar {
            tag: "fn".into(),
            matched: 0,
        };
        let (toks, state) = tokenize_from("  return 1;\n", d, open.clone());
        assert_eq!(state, open);
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].kind, TokenKind::String);
        // A line comment ends at the newline, which is not part of it.
        let (toks, state) = tokenize_from("\nselect", d, LexState::LineComment);
        assert_eq!(state, LexState::Normal);
        assert_eq!(toks[0].kind, TokenKind::Whitespace);
    }
}
