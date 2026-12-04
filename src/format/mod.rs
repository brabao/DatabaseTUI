//! SQL formatter: pure functions over text, no I/O (design §6.6).
//!
//! [`format()`] lexes the text, cuts it into statements, lays out each one it
//! supports (see [`structure::Shape`]) and leaves every other one exactly as
//! it was. Layout only changes whitespace and keyword case. A guard re-lexes
//! the result and compares its tokens and statements with the original;
//! a statement whose tokens changed goes back to its original text (design
//! §6.6.4).
//! [`map_offset`] carries a cursor from the original text to the formatted
//! one.
//!
//! Layout here is flat: each top-level clause (design §6.6.1) starts a line
//! and everything else stays on it, broken only where a comment or a string
//! continuation forces a line. [`structure`] holds the tree that a
//! width-aware layout builds on.

mod guard;
pub mod structure;

use std::ops::Range;

pub use crate::sql::complete::KeywordCase;
use crate::sql::{tokenize, Dialect, Token, TokenKind};
use structure::Statement;

/// One level of indentation (`indent_style`, `indent_size` and `tab_width`
/// of `.editorconfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Indent {
    /// Indent with one tab per level instead of spaces.
    pub tabs: bool,
    /// Spaces per level when [`Self::tabs`] is off.
    pub size: usize,
    /// Columns a tab counts for when measuring line width.
    pub tab_width: usize,
}

impl Default for Indent {
    fn default() -> Self {
        Indent {
            tabs: false,
            size: 4,
            tab_width: 4,
        }
    }
}

impl Indent {
    /// The text of one level.
    fn unit(&self) -> String {
        if self.tabs {
            "\t".to_string()
        } else {
            " ".repeat(self.size)
        }
    }
}

/// How [`format()`] lays SQL out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatOptions {
    /// One level of indentation.
    pub indent: Indent,
    /// The width lines should fit in; `None` for no limit. Used by the
    /// width-aware layout; the flat layout never breaks for width.
    pub max_line_length: Option<usize>,
    /// The case of keywords in keyword position. [`KeywordCase::Preserve`]
    /// leaves them as written.
    pub keyword_case: KeywordCase,
    /// Blank lines between two statements, from 0 to 2 (larger values count
    /// as 2). A statement without `;` is always followed by at least one,
    /// since the blank line is what ends it.
    pub lines_between_statements: usize,
    /// The start of every line the formatter writes (the indentation of the
    /// first line of a formatted selection). Never inserted inside a string
    /// or comment, nor in a statement left as it was.
    pub base_indent: String,
}

impl Default for FormatOptions {
    fn default() -> Self {
        FormatOptions {
            indent: Indent::default(),
            max_line_length: Some(120),
            keyword_case: KeywordCase::Upper,
            lines_between_statements: 1,
            base_indent: String::new(),
        }
    }
}

/// What [`format()`] produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatOutcome {
    /// The formatted text.
    pub text: String,
    /// Statements laid out.
    pub formatted: usize,
    /// Statements left exactly as they were: not supported, or refused by
    /// the guard.
    pub skipped: usize,
}

/// Formats `src`, lexed with the rules of `dialect`.
///
/// Leading whitespace is dropped and the result ends with a line break only
/// if `src` did. Text with no statements and no comments comes back as is.
/// Never changes a token: if the whole result fails the final check, `src`
/// comes back unchanged with every statement counted as skipped.
pub fn format(src: &str, dialect: Dialect, opts: &FormatOptions) -> FormatOutcome {
    format_with(src, dialect, opts, render_flat)
}

/// [`format()`] with the renderer of one supported statement as a parameter
/// (tests pass a broken one to exercise the guard).
fn format_with(
    src: &str,
    dialect: Dialect,
    opts: &FormatOptions,
    render: impl Fn(&Statement, &str, &FormatOptions) -> String,
) -> FormatOutcome {
    let tokens = tokenize(src, dialect);
    let pieces = pieces(src, &tokens);
    if pieces.is_empty() {
        return FormatOutcome {
            text: src.to_string(),
            formatted: 0,
            skipped: 0,
        };
    }
    // Lay out every supported statement; `None` keeps a statement's text.
    let mut laid_out: Vec<Option<String>> = pieces
        .iter()
        .map(|p| {
            (p.code && !p.compound)
                .then(|| Statement::parse(src, &tokens[p.tokens.clone()], dialect))
                .flatten()
                .map(|s| render(&s, src, opts))
        })
        .collect();
    let statements = pieces.iter().filter(|p| p.code).count();
    // The guard. The text is lexed once and checked whole: with the same
    // tokens and the same statements throughout, every statement has its
    // own tokens. If it fails, each laid-out statement is checked against
    // its span of the tokens; those refused go back to their text and the
    // result is checked again. If none is to blame (joining them broke a
    // token), the text comes back as it was.
    loop {
        let (text, spans) = assemble(src, &pieces, &laid_out, opts);
        let out_tokens = tokenize(&text, dialect);
        if guard::verify_tokens(src, &tokens, &text, &out_tokens) {
            let formatted = laid_out.iter().filter(|l| l.is_some()).count();
            return FormatOutcome {
                text,
                formatted,
                skipped: statements - formatted,
            };
        }
        let mut refused = false;
        for (k, piece) in pieces.iter().enumerate() {
            let own = &tokens[piece.tokens.clone()];
            if laid_out[k].is_some() && !span_ok(src, own, &text, &out_tokens, &spans[k]) {
                laid_out[k] = None;
                refused = true;
            }
        }
        if !refused {
            return FormatOutcome {
                text: src.to_string(),
                formatted: 0,
                skipped: statements,
            };
        }
    }
}

/// Joins the pieces, each laid out or as it was, with their separators.
/// Returns the text and where each piece is in it.
fn assemble(
    src: &str,
    pieces: &[Piece],
    laid_out: &[Option<String>],
    opts: &FormatOptions,
) -> (String, Vec<Range<usize>>) {
    let lines = opts.lines_between_statements.min(2);
    let mut text = String::with_capacity(src.len() + src.len() / 8);
    let mut spans = Vec::with_capacity(pieces.len());
    for (k, piece) in pieces.iter().enumerate() {
        match k
            .checked_sub(1)
            .map(|p| separator(&pieces[p], piece, lines))
        {
            None => text.push_str(&opts.base_indent),
            // A stray `;` on the line of the piece before is glued to it.
            Some(0) if src[piece.bytes.clone()].starts_with(';') => {}
            Some(0) => text.push(' '),
            Some(n) => {
                text.extend(std::iter::repeat_n('\n', n));
                text.push_str(&opts.base_indent);
            }
        }
        let start = text.len();
        text.push_str(laid_out[k].as_deref().unwrap_or(&src[piece.bytes.clone()]));
        spans.push(start..text.len());
    }
    if src.ends_with('\n') && !text.ends_with('\n') {
        text.push('\n');
    }
    (text, spans)
}

/// Whether the tokens of `out` (all of `text`'s) inside `span` are exactly
/// a formatting of `own` (a statement's tokens in `src`): none of them
/// crosses the span's edges, and the guard accepts them.
fn span_ok(src: &str, own: &[Token], text: &str, out: &[Token], span: &Range<usize>) -> bool {
    let first = out.partition_point(|t| t.start < span.start);
    let last = out.partition_point(|t| t.start < span.end);
    let inside = &out[first..last];
    let crosses_in = first > 0 && out[first - 1].end > span.start;
    let crosses_out = inside.last().is_some_and(|t| t.end != span.end);
    !crosses_in && !crosses_out && guard::verify_tokens(src, own, text, inside)
}

/// A statement, or a run of comments and stray `;` between statements.
#[derive(Debug, Clone)]
struct Piece {
    /// Its tokens: indices into the text's tokens, from its first
    /// significant token to its last.
    tokens: Range<usize>,
    /// Its bytes, from its first significant token to its last.
    bytes: Range<usize>,
    /// Holds code (it is a statement), not only comments and `;`.
    code: bool,
    /// A compound statement (`CREATE … BEGIN … END`) that the splitter cut
    /// at its inner `;` and blank lines, joined back: unsupported, it keeps
    /// its text, inner separators included.
    compound: bool,
    /// Ends with `;` (then maybe comments on the same line).
    semicolon: bool,
    /// Line breaks between the previous piece and this one in the source.
    newlines_before: usize,
}

/// Cuts `src` into pieces where [`split_statements`] cuts it: at `;` and
/// at blank lines. Comments on the line of a `;`, after it, stay with that
/// statement. The pieces of a compound statement are then joined back
/// ([`join_compound`]).
///
/// [`split_statements`]: crate::sql::split_statements
fn pieces(src: &str, tokens: &[Token]) -> Vec<Piece> {
    join_compound(src, tokens, cut(src, tokens))
}

/// The pieces of `src` where [`split_statements`] cuts it.
///
/// [`split_statements`]: crate::sql::split_statements
fn cut(src: &str, tokens: &[Token]) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut cur: Option<Piece> = None;
    let mut after_semicolon = false;
    let mut newlines = 0;
    for (k, t) in tokens.iter().enumerate() {
        if t.kind == TokenKind::Whitespace {
            let nl = src[t.start..t.end].bytes().filter(|&b| b == b'\n').count();
            newlines += nl;
            if nl >= 2 || (nl >= 1 && after_semicolon) {
                out.extend(cur.take());
                after_semicolon = false;
            }
            continue;
        }
        if after_semicolon && t.kind != TokenKind::Comment {
            out.extend(cur.take());
            after_semicolon = false;
        }
        let piece = cur.get_or_insert(Piece {
            tokens: k..k,
            bytes: t.start..t.start,
            code: false,
            compound: false,
            semicolon: false,
            newlines_before: newlines,
        });
        piece.tokens.end = k + 1;
        piece.bytes.end = t.end;
        newlines = 0;
        match t.kind {
            TokenKind::Semicolon => {
                piece.semicolon = true;
                after_semicolon = true;
            }
            TokenKind::Comment => {}
            _ => piece.code = true,
        }
    }
    out.extend(cur);
    out
}

/// Joins back the pieces of each compound statement: a `CREATE` whose
/// piece holds a `BEGIN` outside parentheses (a trigger, procedure or
/// function body, a PostgreSQL `BEGIN ATOMIC`), up to the piece where its
/// `BEGIN … END` blocks close (design §6.6.2: `BEGIN … END` stays as it
/// was). Blocks are counted over code words: `BEGIN` and `CASE` open one,
/// `END` closes one, except `END IF | LOOP | WHILE | REPEAT` (MySQL control
/// flow, whose openers are not counted) and `END CASE`, which closes the
/// `CASE` without its `CASE` opening another. A body that never closes
/// joins nothing.
fn join_compound(src: &str, tokens: &[Token], pieces: Vec<Piece>) -> Vec<Piece> {
    let word = |i: usize, w: &str| {
        let t = &tokens[i];
        matches!(t.kind, TokenKind::Keyword | TokenKind::Identifier)
            && src[t.start..t.end].eq_ignore_ascii_case(w)
    };
    let code = |i: usize| !matches!(tokens[i].kind, TokenKind::Whitespace | TokenKind::Comment);
    // Whether piece `p` opens a compound statement.
    let opens = |p: &Piece| {
        let mut code_words = p.tokens.clone().filter(|&i| code(i));
        if !code_words.next().is_some_and(|i| word(i, "CREATE")) {
            return false;
        }
        let mut parens = 0usize;
        p.tokens.clone().filter(|&i| code(i)).any(|i| {
            match (tokens[i].kind, &src[tokens[i].start..tokens[i].end]) {
                (TokenKind::Punct, "(") => parens += 1,
                (TokenKind::Punct, ")") => parens = parens.saturating_sub(1),
                _ => {}
            }
            parens == 0 && word(i, "BEGIN") && tokens[i].kind == TokenKind::Keyword
        })
    };
    if !pieces.iter().any(|p| p.code && opens(p)) {
        return pieces;
    }
    // How each piece changes the block depth.
    let depth_change = |p: &Piece| -> i64 {
        let mut change = 0;
        let mut ends_case = false;
        let mut words = p.tokens.clone().filter(|&i| code(i)).peekable();
        while let Some(i) = words.next() {
            if tokens[i].kind != TokenKind::Keyword {
                continue;
            }
            let next = words.peek().copied();
            if word(i, "BEGIN") || (word(i, "CASE") && !std::mem::take(&mut ends_case)) {
                change += 1;
            } else if word(i, "END") {
                let flow = ["IF", "LOOP", "WHILE", "REPEAT"];
                if !next.is_some_and(|n| flow.iter().any(|w| word(n, w))) {
                    change -= 1;
                    ends_case = next.is_some_and(|n| word(n, "CASE"));
                }
            }
        }
        change
    };
    let changes: Vec<i64> = pieces.iter().map(depth_change).collect();
    let mut out = Vec::with_capacity(pieces.len());
    let mut k = 0;
    while k < pieces.len() {
        let close = (pieces[k].code && opens(&pieces[k]) && changes[k] > 0)
            .then(|| {
                let mut depth = changes[k];
                (k + 1..pieces.len()).find(|&j| {
                    depth += changes[j];
                    depth <= 0
                })
            })
            .flatten();
        match close {
            Some(last) => {
                let (first, end) = (&pieces[k], &pieces[last]);
                out.push(Piece {
                    tokens: first.tokens.start..end.tokens.end,
                    bytes: first.bytes.start..end.bytes.end,
                    code: true,
                    compound: true,
                    semicolon: end.semicolon,
                    newlines_before: first.newlines_before,
                });
                k = last + 1;
            }
            None => {
                out.push(pieces[k].clone());
                k += 1;
            }
        }
    }
    out
}

/// Line breaks between two pieces; 0 means a space (none before a stray
/// `;`).
///
/// Between statements: one, plus `lines` blank lines (at least one after a
/// statement without `;`). Around comments and stray `;`, the source's
/// breaks (at most one blank line), and a statement always starts a line.
fn separator(prev: &Piece, next: &Piece, lines: usize) -> usize {
    if prev.code && next.code {
        let blank = if prev.semicolon { lines } else { lines.max(1) };
        return 1 + blank;
    }
    let source = next.newlines_before.min(2);
    if next.code {
        source.max(1)
    } else {
        source
    }
}

/// Lays a statement out flat: each top-level clause on its own line (with
/// the own-line comments right before it), at the base indentation; lines
/// a comment or string forces inside a clause, one level in.
fn render_flat(stmt: &Statement, src: &str, opts: &FormatOptions) -> String {
    let n = stmt.tokens.len();
    let mut starts = vec![false; n];
    let mut outer = vec![false; n];
    for c in &stmt.clauses {
        starts[c.start] = true;
        outer[c.start..c.head.end.max(c.start)].fill(true);
    }
    outer[stmt.tail.clone()].fill(true);
    let unit = opts.indent.unit();
    let len = match (stmt.tokens.first(), stmt.tokens.last()) {
        (Some(a), Some(b)) => b.end - a.start,
        _ => 0,
    };
    let mut out = String::with_capacity(len + len / 4);
    for (i, t) in stmt.tokens.iter().enumerate() {
        if i > 0 {
            if starts[i] || t.break_before {
                out.push('\n');
                out.push_str(&opts.base_indent);
                if !outer[i] {
                    out.push_str(&unit);
                }
            } else if t.space {
                out.push(' ');
            }
        }
        let text = &src[t.start..t.end];
        match (t.recase, opts.keyword_case) {
            (true, KeywordCase::Upper) => out.extend(text.chars().map(|c| c.to_ascii_uppercase())),
            (true, KeywordCase::Lower) => out.extend(text.chars().map(|c| c.to_ascii_lowercase())),
            _ => out.push_str(text),
        }
    }
    out
}

/// Carries a cursor at byte `offset` of `src` to `out`, a formatting of
/// `src` (both lexed with the rules of `dialect`).
///
/// A cursor inside a token stays at the same place in that token; one
/// between tokens stays between the same two tokens, as far from the first
/// as the new gap allows. If `out` does not hold the same tokens (it is not
/// a formatting of `src`), the offset is only clamped to `out`. The result
/// is always a char boundary of `out`.
pub fn map_offset(src: &str, out: &str, dialect: Dialect, offset: usize) -> usize {
    let significant = |text: &str| -> Vec<Token> {
        tokenize(text, dialect)
            .into_iter()
            .filter(|t| t.kind != TokenKind::Whitespace)
            .collect()
    };
    let offset = offset.min(src.len());
    let (a, b) = (significant(src), significant(out));
    let pos = if a.len() == b.len() {
        let k = a.partition_point(|t| t.start <= offset);
        match k.checked_sub(1).map(|j| (a[j], b[j])) {
            Some((ta, tb)) if offset < ta.end => (tb.start + (offset - ta.start)).min(tb.end),
            prev => {
                let (end_a, end_b) = prev.map_or((0, 0), |(ta, tb)| (ta.end, tb.end));
                let next_b = b.get(k).map_or(out.len(), |t| t.start);
                (end_b + (offset - end_a)).min(next_b)
            }
        }
    } else {
        offset
    };
    let mut pos = pos.min(out.len());
    while !out.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> FormatOptions {
        FormatOptions {
            indent: Indent {
                tabs: false,
                size: 4,
                tab_width: 4,
            },
            max_line_length: Some(120),
            keyword_case: KeywordCase::Upper,
            lines_between_statements: 1,
            base_indent: String::new(),
        }
    }

    fn fmt_with(src: &str, d: Dialect, o: &FormatOptions) -> String {
        let out = format(src, d, o);
        assert!(
            guard::verify(src, &out.text, d),
            "guard refused the output of {src:?}: {:?}",
            out.text
        );
        out.text
    }

    fn fmt(src: &str) -> String {
        fmt_with(src, Dialect::Postgres, &opts())
    }

    fn fmt_case(src: &str, case: KeywordCase) -> String {
        let o = FormatOptions {
            keyword_case: case,
            ..opts()
        };
        fmt_with(src, Dialect::Postgres, &o)
    }

    #[test]
    fn spacing() {
        // The brief's input: the lexer reads `1and` as one numeric token (a
        // number swallows the letters after it, as `1.2.3` and `0x1F` do),
        // and the formatter never splits a token.
        assert_eq!(
            fmt("select a,b from t where x=1and(y>2)"),
            "SELECT a, b\nFROM t\nWHERE x = 1and (y > 2)"
        );
        assert_eq!(
            fmt("select a,b from t where x=1 and(y>2)"),
            "SELECT a, b\nFROM t\nWHERE x = 1 AND (y > 2)"
        );
        assert_eq!(fmt("select f ( a ) from t"), "SELECT f(a)\nFROM t");
        assert_eq!(fmt("select a . b, a :: int"), "SELECT a.b, a::int");
        assert_eq!(fmt("select a.b, a::int"), "SELECT a.b, a::int");
        assert_eq!(fmt("select - 1, a - -1, ( - b)"), "SELECT -1, a - -1, (-b)");
        assert_eq!(
            fmt("select a+b*c/d-e%f||g, a<b, a<=b, a<>b, a!=b, a>=b, a=b"),
            "SELECT a + b * c / d - e % f || g, a < b, a <= b, a <> b, a != b, a >= b, a = b"
        );
        assert_eq!(
            fmt("select a=-1, b*-2, c<+3"),
            "SELECT a = -1, b * -2, c < +3"
        );
        assert_eq!(
            fmt("select count( * ) , t . * from t"),
            "SELECT count(*), t.*\nFROM t"
        );
        assert_eq!(
            fmt("select x from t where a in(1,2) and exists(select 1)"),
            "SELECT x\nFROM t\nWHERE a IN (1, 2) AND EXISTS (SELECT 1)"
        );
        assert_eq!(
            fmt("insert into t(a,b) values(1,2)"),
            "INSERT INTO t (a, b)\nVALUES (1, 2)"
        );
        assert_eq!(
            fmt("select cast(a as int), varchar(10), a [1], array [1,2]"),
            "SELECT CAST(a AS int), varchar(10), a[1], array[1, 2]"
        );
        assert_eq!(
            fmt("select sum(x) over (partition by a order by b) from t"),
            "SELECT sum(x) OVER (PARTITION BY a ORDER BY b)\nFROM t"
        );
        assert_eq!(
            fmt("select case when a then -1 else b end - 1"),
            "SELECT CASE WHEN a THEN -1 ELSE b END - 1"
        );
    }

    #[test]
    fn clauses_on_their_own_lines() {
        assert_eq!(
            fmt(
                "select o.id, c.name from orders o left join customers c on c.id = o.cid \
                 where o.paid group by o.id, c.name having count(*) > 1 order by 1 desc \
                 limit 10 offset 5"
            ),
            "SELECT o.id, c.name\nFROM orders o\nLEFT JOIN customers c ON c.id = o.cid\n\
             WHERE o.paid\nGROUP BY o.id, c.name\nHAVING count(*) > 1\nORDER BY 1 DESC\n\
             LIMIT 10\nOFFSET 5"
        );
        assert_eq!(
            fmt("with x as (select 1 from t) select * from x union all select 2"),
            "WITH x AS (SELECT 1 FROM t)\nSELECT *\nFROM x\nUNION ALL\nSELECT 2"
        );
        assert_eq!(
            fmt("insert into t (a) with recursive x(i) as (select 1) select i from x"),
            "INSERT INTO t (a)\nWITH RECURSIVE x(i) AS (SELECT 1)\nSELECT i\nFROM x"
        );
        assert_eq!(
            fmt("insert into t (a) with x as (select 1) select * from x"),
            "INSERT INTO t (a)\nWITH x AS (SELECT 1)\nSELECT *\nFROM x"
        );
        assert_eq!(
            fmt("update t set a = 1, b = 2 from u where t.id = u.id returning *"),
            "UPDATE t\nSET a = 1, b = 2\nFROM u\nWHERE t.id = u.id\nRETURNING *"
        );
        assert_eq!(
            fmt("delete from t using u where t.id = u.id"),
            "DELETE FROM t\nUSING u\nWHERE t.id = u.id"
        );
        assert_eq!(
            fmt("select a from t join u using (id) where a is distinct from b for update"),
            "SELECT a\nFROM t\nJOIN u USING (id)\nWHERE a IS DISTINCT FROM b\nFOR UPDATE"
        );
        assert_eq!(
            fmt("create view v as select a from t"),
            "CREATE VIEW v AS\nSELECT a\nFROM t"
        );
        assert_eq!(
            fmt("create table if not exists t (id int primary key, n varchar(9) default 'x')"),
            "CREATE TABLE IF NOT EXISTS t (id int PRIMARY KEY, n varchar(9) DEFAULT 'x')"
        );
        assert_eq!(
            fmt_with(
                "insert into t (a) values (1) on duplicate key update a = values(a)",
                Dialect::Mysql,
                &opts()
            ),
            "INSERT INTO t (a)\nVALUES (1)\nON DUPLICATE KEY UPDATE a = values(a)"
        );
    }

    #[test]
    fn keyword_case_name_positions() {
        assert_eq!(
            fmt(
                "select t.select, left(x, 1), count(*) as \"from\" from user u join view v on true"
            ),
            "SELECT t.select, left(x, 1), count(*) AS \"from\"\nFROM user u\nJOIN view v ON true"
        );
    }

    #[test]
    fn keyword_case_before_and_after_dot() {
        assert_eq!(
            fmt("select key.a, t.key from t"),
            "SELECT key.a, t.key\nFROM t"
        );
    }

    #[test]
    fn keyword_case_after_as() {
        assert_eq!(fmt("select a as key from t"), "SELECT a AS key\nFROM t");
        // A query after `AS` is not a name.
        assert_eq!(
            fmt("create table x as select 1"),
            "CREATE TABLE x AS\nSELECT 1"
        );
    }

    #[test]
    fn keyword_case_table_positions() {
        assert_eq!(fmt("select a from key"), "SELECT a\nFROM key");
        assert_eq!(
            fmt("select a from t join key k on true"),
            "SELECT a\nFROM t\nJOIN key k ON true"
        );
        assert_eq!(
            fmt("insert into key values (1)"),
            "INSERT INTO key\nVALUES (1)"
        );
        assert_eq!(fmt("update key set a = 1"), "UPDATE key\nSET a = 1");
        assert_eq!(fmt("create table key (a int)"), "CREATE TABLE key (a int)");
        assert_eq!(
            fmt("create index i on key (a)"),
            "CREATE INDEX i ON key (a)"
        );
        // `IF NOT EXISTS` and `ON` after `INDEX` are not names.
        assert_eq!(
            fmt("create unique index if not exists on key (a)"),
            "CREATE UNIQUE INDEX IF NOT EXISTS ON key (a)"
        );
        // Not table positions: `IS DISTINCT FROM`, `DO UPDATE`.
        assert_eq!(
            fmt("select a is distinct from null"),
            "SELECT a IS DISTINCT FROM NULL"
        );
        assert_eq!(
            fmt("insert into t values (1) on conflict (a) do update set a = 1"),
            "INSERT INTO t\nVALUES (1)\nON CONFLICT (a) DO UPDATE\nSET a = 1"
        );
    }

    #[test]
    fn keyword_case_function_calls() {
        assert_eq!(
            fmt("select replace(a, 'x', 'y'), left(a, 2), right (a, 1) from t"),
            "SELECT replace(a, 'x', 'y'), left(a, 2), right(a, 1)\nFROM t"
        );
        assert_eq!(
            fmt_case("SELECT REPLACE(a, 'x', 'y') FROM T", KeywordCase::Lower),
            "select REPLACE(a, 'x', 'y')\nfrom T"
        );
        // Keywords that take parentheses stay keywords.
        assert_eq!(
            fmt("select a from t where a in (1) and not exists (select 1) or a = any (b)"),
            "SELECT a\nFROM t\nWHERE a IN (1) AND NOT EXISTS (SELECT 1) OR a = any(b)"
        );
    }

    #[test]
    fn keyword_case_preserve_and_lower() {
        assert_eq!(
            fmt_case("select a FROM t Where b", KeywordCase::Preserve),
            "select a\nFROM t\nWhere b"
        );
        assert_eq!(
            fmt_case("SELECT A FROM T WHERE B IS NULL", KeywordCase::Lower),
            "select A\nfrom T\nwhere B is null"
        );
    }

    #[test]
    fn statements_and_separators() {
        let with = |n: usize| FormatOptions {
            lines_between_statements: n,
            ..opts()
        };
        let d = Dialect::Postgres;
        assert_eq!(
            fmt_with("select 1;select 2", d, &with(1)),
            "SELECT 1;\n\nSELECT 2"
        );
        assert_eq!(
            fmt_with("select 1;select 2", d, &with(0)),
            "SELECT 1;\nSELECT 2"
        );
        assert_eq!(
            fmt_with("select 1;select 2", d, &with(2)),
            "SELECT 1;\n\n\nSELECT 2"
        );
        // Without `;` the blank line is what separates them.
        assert_eq!(
            fmt_with("select 1\n\n\n\nselect 2", d, &with(0)),
            "SELECT 1\n\nSELECT 2"
        );
        assert_eq!(
            fmt_with("select 1\n\nselect 2;", d, &with(2)),
            "SELECT 1\n\n\nSELECT 2;"
        );
        // A comment after `;` stays on its line.
        assert_eq!(
            fmt_with("select 1; -- one\nselect 2", d, &with(1)),
            "SELECT 1; -- one\n\nSELECT 2"
        );
        // Comment-only segments and a stray `;` are kept.
        assert_eq!(
            fmt_with("-- header\n\nselect 1;;\n-- tail", d, &with(1)),
            "-- header\n\nSELECT 1;;\n-- tail"
        );
        let out = format("select 1; select 2", d, &opts());
        assert_eq!((out.formatted, out.skipped), (2, 0));
        // A stray `;` on the line of the statement before stays glued to it.
        assert_eq!(fmt_with("select 1;;", d, &with(1)), "SELECT 1;;");
        assert_eq!(fmt_with("select 1; ;", d, &with(1)), "SELECT 1;;");
        assert_eq!(
            fmt_with("select 1; /* c */ ;", d, &with(1)),
            "SELECT 1; /* c */;"
        );
        assert_eq!(fmt_with("select 1;\n;", d, &with(1)), "SELECT 1;\n;");
    }

    #[test]
    fn keyword_case_clause_words() {
        let my = |s| fmt_with(s, Dialect::Mysql, &opts());
        assert_eq!(
            my("insert into t values (1) on duplicate key update a = 1"),
            "INSERT INTO t\nVALUES (1)\nON DUPLICATE KEY UPDATE a = 1"
        );
        assert_eq!(
            my("select a from t lock in share mode"),
            "SELECT a\nFROM t lock IN SHARE mode"
        );
        assert_eq!(
            fmt("select a from t offset 1 rows fetch next 3 rows only"),
            "SELECT a\nFROM t\nOFFSET 1 ROWS\nFETCH NEXT 3 ROWS ONLY"
        );
        assert_eq!(
            fmt("select a from t fetch first 3 rows only for update skip locked"),
            "SELECT a\nFROM t\nFETCH FIRST 3 ROWS ONLY\nFOR UPDATE SKIP LOCKED"
        );
        assert_eq!(
            fmt("select a from t for share nowait"),
            "SELECT a\nFROM t\nFOR SHARE NOWAIT"
        );
        assert_eq!(
            fmt("select a::timestamp with time zone"),
            "SELECT a::timestamp WITH time ZONE"
        );
        // The same words as names keep their case.
        assert_eq!(
            fmt("select t.first, t.next, x as \"only\", y as next, z as skip from t"),
            "SELECT t.first, t.next, x AS \"only\", y AS next, z AS skip\nFROM t"
        );
        assert_eq!(
            fmt("select a from share s join next n on true"),
            "SELECT a\nFROM share s\nJOIN next n ON true"
        );
    }

    #[test]
    fn keywords_before_parentheses() {
        assert_eq!(
            fmt("with x as materialized(select 1) select * from x"),
            "WITH x AS MATERIALIZED (SELECT 1)\nSELECT *\nFROM x"
        );
        assert_eq!(
            fmt("with x as not materialized(select 1) select * from x"),
            "WITH x AS NOT MATERIALIZED (SELECT 1)\nSELECT *\nFROM x"
        );
        assert_eq!(
            fmt("select * from t, lateral(select 1) s"),
            "SELECT *\nFROM t, lateral (SELECT 1) s"
        );
        assert_eq!(
            fmt("select * from t join lateral(select 1) s on true"),
            "SELECT *\nFROM t\nJOIN lateral (SELECT 1) s ON true"
        );
        assert_eq!(
            fmt("select * from lateral(select 1) s"),
            "SELECT *\nFROM lateral (SELECT 1) s"
        );
        assert_eq!(
            fmt("select percentile_cont(0.5) within group(order by a) from t"),
            "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY a)\nFROM t"
        );
    }

    #[test]
    fn parenthesized_queries_and_select_modifiers() {
        let out = format("(select 1) union (select 2)", Dialect::Postgres, &opts());
        assert_eq!(out.text, "(SELECT 1)\nUNION (SELECT 2)");
        assert_eq!((out.formatted, out.skipped), (1, 0));
        assert_eq!(
            fmt("((select a from t)) order by a"),
            "((SELECT a FROM t))\nORDER BY a"
        );
        assert_eq!(
            fmt_with(
                "select straight_join a from t straight_join u",
                Dialect::Mysql,
                &opts()
            ),
            "SELECT straight_join a\nFROM t\nstraight_join u"
        );
        assert_eq!(
            fmt_with(
                "select distinct sql_no_cache a from t",
                Dialect::Mysql,
                &opts()
            ),
            "SELECT DISTINCT sql_no_cache a\nFROM t"
        );
        // A parenthesized expression is not a query.
        let out = format("(1)", Dialect::Postgres, &opts());
        assert_eq!(
            (out.text.as_str(), out.formatted, out.skipped),
            ("(1)", 0, 1)
        );
    }

    #[test]
    fn unsupported_statements_untouched() {
        let src = "alter table t add column x int;\nselect 1;\n\
                   create function f() returns int as $$ select  1 ; $$ language sql;";
        let out = format(src, Dialect::Postgres, &opts());
        assert_eq!(
            out.text,
            "alter table t add column x int;\n\nSELECT 1;\n\n\
             create function f() returns int as $$ select  1 ; $$ language sql;"
        );
        assert_eq!((out.formatted, out.skipped), (1, 2));
        // Multi-line unsupported statements keep their lines.
        let src = "grant  select\n  on t to u";
        let out = format(src, Dialect::Postgres, &opts());
        assert_eq!(out.text, src);
        assert_eq!((out.formatted, out.skipped), (0, 1));
    }

    /// A body the lexical splitter cuts at its inner `;` and blank lines
    /// (`CREATE TRIGGER … BEGIN … END`, `BEGIN ATOMIC … END`, a MySQL
    /// procedure) is one unsupported statement, kept byte for byte.
    #[test]
    fn compound_bodies_stay_verbatim() {
        use Dialect::{Mysql, Postgres, Sqlite};
        let mysql_trigger = "create trigger trg before insert on t for each row\n\
            begin\n  set new.a = 1;\n  update u set n = n + 1 where id = new.id;\n\n\
            \x20 if new.b > 0 then\n    insert into log values (new.id);\n  end if;\n\
            \x20 case new.c when 1 then set new.d = 2; else set new.d = 3; end case;\n\
            \x20 lbl: begin\n    select case when 1 then 2 end into @x;\n  end lbl;\n\
            end;";
        let mysql_procedure = "create procedure p()\nbegin\n  declare x int default 0;\n\
            \x20 while x < 3 do\n    set x = x + 1;\n  end while;\n\
            \x20 repeat set x = x - 1; until x = 0 end repeat;\n\
            \x20 l: loop leave l; end loop l;\n  select x;\nend;";
        let sqlite_trigger = "create trigger trg after update on t\nbegin\n\
            \x20 update u set n = case when new.a then 1 else 0 end where id = new.id;\n\n\
            \x20 insert into log values (new.id);\nend;";
        let pg_atomic = "create function f(a int) returns int language sql\n\
            begin atomic\n  select a + 1;\nend;";
        let pg_procedure = "create procedure p() language sql\n\
            begin atomic insert into t values (1); delete from t; end;";
        for (d, body) in [
            (Mysql, mysql_trigger),
            (Mysql, mysql_procedure),
            (Sqlite, sqlite_trigger),
            (Postgres, pg_atomic),
            (Postgres, pg_procedure),
        ] {
            for lines in [0, 1] {
                let o = FormatOptions {
                    lines_between_statements: lines,
                    ..opts()
                };
                let src = format!("select  1;\n{body}\nselect  2;");
                let out = format(&src, d, &o);
                let sep = "\n".repeat(1 + lines);
                assert_eq!(
                    out.text,
                    format!("SELECT 1;{sep}{body}{sep}SELECT 2;"),
                    "{d:?} {lines}"
                );
                assert_eq!((out.formatted, out.skipped), (2, 1), "{d:?} {body}");
                // Alone, too.
                let out = format(body, d, &o);
                assert_eq!(out.text, body, "{d:?}");
                assert_eq!((out.formatted, out.skipped), (0, 1), "{d:?} {body}");
            }
        }
        // A `BEGIN` that opens no body: a column name in parentheses.
        let out = format(
            "create table t (begin int, x int);\nselect 1;\nend;",
            Postgres,
            &opts(),
        );
        assert_eq!(
            out.text,
            "CREATE TABLE t (BEGIN int, x int);\n\nSELECT 1;\n\nend;"
        );
        assert_eq!((out.formatted, out.skipped), (2, 1));
        // A body that never ends is not merged: what follows is still laid
        // out.
        let out = format(
            "create trigger x begin select 1;\nselect  2;",
            Sqlite,
            &opts(),
        );
        assert_eq!(out.text, "create trigger x begin select 1;\n\nSELECT 2;");
        assert_eq!((out.formatted, out.skipped), (1, 1));
    }

    #[test]
    fn refused_statement_stays_as_it_was() {
        // A renderer that breaks tokens (here: uppercasing a name) is caught
        // by the guard, and that statement goes back to its text.
        let src = "select a from t;\nselect b from u";
        let out = format_with(src, Dialect::Postgres, &opts(), |s, text, o| {
            let mut t = render_flat(s, text, o);
            if t.contains('b') {
                t = t.replace('b', "B");
            }
            t
        });
        assert_eq!(out.text, "SELECT a\nFROM t;\n\nselect b from u");
        assert_eq!((out.formatted, out.skipped), (1, 1));
    }

    #[test]
    fn comments_kept() {
        assert_eq!(
            fmt("select a, -- first\n b /* mid */ + 1\n-- the table\nfrom t -- end"),
            "SELECT a, -- first\n    b /* mid */ + 1\n-- the table\nFROM t -- end"
        );
        assert_eq!(
            fmt_with("select 1 # one\nfrom t", Dialect::Mysql, &opts()),
            "SELECT 1 # one\nFROM t"
        );
        // A comment alone on its line stays alone; a line comment before a
        // comma keeps the comma after it.
        assert_eq!(
            fmt("select a\n  /* own */\n  , b -- x\n, c from t"),
            "SELECT a\n    /* own */\n    , b -- x\n    , c\nFROM t"
        );
        assert_eq!(fmt("-- lead\nselect 1"), "-- lead\nSELECT 1");
        assert_eq!(fmt("select 1 -- c\n;"), "SELECT 1 -- c\n;");
    }

    #[test]
    fn final_newline_as_original() {
        assert_eq!(fmt("select 1\n"), "SELECT 1\n");
        assert_eq!(fmt("select 1"), "SELECT 1");
        assert_eq!(fmt("select 1;\n\n\n"), "SELECT 1;\n");
        assert_eq!(fmt("\n\n  select 1"), "SELECT 1");
        // An unterminated string keeps its newline, and gets no second one.
        assert_eq!(fmt("select 'abc\n"), "SELECT 'abc\n");
        assert_eq!(fmt(""), "");
        assert_eq!(fmt("  \n"), "  \n");
    }

    #[test]
    fn map_offset_follows_tokens() {
        let d = Dialect::Postgres;
        let src = "select   customer_id   from t";
        let out = fmt(src);
        assert_eq!(out, "SELECT customer_id\nFROM t");
        let at = src.find("er_id").expect("in src");
        let want = out.find("er_id").expect("in out");
        assert_eq!(map_offset(src, &out, d, at), want);
        // Inside a keyword whose case changed.
        let at = src.find("rom").expect("in src");
        assert_eq!(
            map_offset(src, &out, d, at),
            out.find("ROM").expect("in out")
        );
        // Right after a token, and deep in whitespace: between the same tokens.
        let end_id = src.find("_id").expect("in src") + 3;
        let out_end_id = out.find("_id").expect("in out") + 3;
        assert_eq!(map_offset(src, &out, d, end_id), out_end_id);
        assert_eq!(map_offset(src, &out, d, end_id + 2), out_end_id + 1);
        // Start and end of the text.
        assert_eq!(map_offset(src, &out, d, 0), 0);
        assert_eq!(map_offset(src, &out, d, src.len()), out.len());
        // A token at a different offset.
        let src = "select a,    b";
        let out = fmt(src);
        let at = src.find('b').expect("in src");
        assert_eq!(map_offset(src, &out, d, at), out.find('b').expect("in out"));
    }

    #[test]
    fn tricky_inputs_pass_guard_or_stay() {
        use Dialect::{Generic, Mysql, Postgres, Sqlite};
        // Each input with the (formatted, skipped) counts it must give: a
        // guard that starts refusing one of them is caught here, not only a
        // panic.
        let cases: &[(Dialect, &str, (usize, usize))] = &[
            (Mysql, "select a - -1, x-->0, a--1 from t", (1, 0)),
            (Postgres, "select a - -1, - -1, a - - 1 from t", (1, 0)),
            (Postgres, "select $$a;b$$, $tag$ ; $tag$ from t", (1, 0)),
            (Postgres, "select $1 from t where a = $2", (1, 0)),
            (Mysql, "select 1 # c\nfrom t", (1, 0)),
            (Postgres, "select a # b, a #> '{x}' from t", (1, 0)),
            (Postgres, "select E'\\'' from t", (1, 0)),
            (Postgres, "select a, -- c\n b from t", (1, 0)),
            (Postgres, "select /* a /* b */ c */ 1", (1, 0)),
            (Postgres, "select \"my col\" from \"my table\"", (1, 0)),
            (Generic, "select 名前, 'データ' from 表", (1, 0)),
            (
                Postgres,
                "select a <-> b, c @> d, e ?| f, g->>'x', h || '/', i |/ j from t",
                (1, 0),
            ),
            (
                Sqlite,
                "select :name, ?1, ?, @x, $y from t where a=?",
                (1, 0),
            ),
            (Mysql, "select @a:=1, @@session.x, a=@b, c=?", (1, 0)),
            (Mysql, "select x'0A', N'abc', _utf8'x', b'1'", (1, 0)),
            (Postgres, "select 'a'\n'b'", (1, 0)),
            (Postgres, "select 'abc", (1, 0)),
            (Postgres, "select /* open", (1, 0)),
            (Postgres, "select 1.5e-3, .5, 1. from t", (1, 0)),
            (Postgres, "select a/ *b, a* /b, a- -b, a/-b", (1, 0)),
            (Postgres, "select a\n\n;select b", (2, 0)),
            (Postgres, "select (((a)), [b]) from t where (c", (1, 0)),
            (Postgres, "select a) from t", (1, 0)),
            (Postgres, "select case when a then b", (1, 0)),
            (Mysql, "select `a b`, `c` from `t`", (1, 0)),
            (Generic, "select \\ from t; select {x}", (2, 0)),
            // PostgreSQL reads a run of operator characters holding one of
            // `~ ! @ # % ^ & | ` ?` as one operator.
            (Postgres, "select ~ -1, - ~1, a = ~ -1, ~-1", (1, 0)),
            (Postgres, "select 5%-2, a||-b, a!=-1, 5*-2", (1, 0)),
            (Mysql, "select 5%-2, a||-b, a!=-1", (1, 0)),
            // Unsupported: kept as they were.
            (Postgres, "do $$ begin perform  1; end $$", (0, 1)),
            (
                Mysql,
                "create trigger g before insert on t for each row begin set new.a = -1; end",
                (0, 1),
            ),
        ];
        for &(d, src, counts) in cases {
            let out = format(src, d, &opts());
            assert!(
                guard::verify(src, &out.text, d),
                "{d:?} {src:?} → {:?}",
                out.text
            );
            assert_eq!((out.formatted, out.skipped), counts, "{d:?} {src:?}");
            if counts.0 == 0 {
                assert_eq!(out.text, src, "{d:?}");
            } else {
                assert_ne!(out.text, src, "{d:?}");
            }
        }
        // Adjacent operators and prefixes keep their meaning.
        let f = |d, s| format(s, d, &opts()).text;
        assert_eq!(f(Mysql, "select x-->0"), "SELECT x-->0");
        assert_eq!(f(Mysql, "select a--1"), "SELECT a - -1");
        assert_eq!(f(Postgres, "select - -1"), "SELECT - -1");
        assert_eq!(
            f(Postgres, "select a<->b, a <-> b"),
            "SELECT a<->b, a <-> b"
        );
        assert_eq!(f(Postgres, "select a->>'x'"), "SELECT a->>'x'");
        assert_eq!(
            f(Sqlite, "select :name, ?1, @x from t where a=?"),
            "SELECT :name, ?1, @x\nFROM t\nWHERE a = ?"
        );
        assert_eq!(f(Mysql, "select @a:=1, a=@b"), "SELECT @a:=1, a = @b");
        assert_eq!(
            f(Mysql, "select x'0A', N'abc', _utf8'x'"),
            "SELECT x'0A', N'abc', _utf8'x'"
        );
        assert_eq!(f(Postgres, "select 'a'\n'b'"), "SELECT 'a'\n    'b'");
        assert_eq!(f(Postgres, "select a/ *b"), "SELECT a / * b");
        // An operator after a unary one keeps the source's adjacency.
        assert_eq!(
            f(Postgres, "select ~ -1, - ~1, a = ~ -1, ~-1"),
            "SELECT ~ -1, - ~1, a = ~ -1, ~-1"
        );
        // PostgreSQL splits a sign only off `= < > <= >= <> + - * /`.
        assert_eq!(
            f(Postgres, "select 5%-2, a||-b, a!=-1, 5*-2, a<>-1, a<=+1"),
            "SELECT 5%-2, a||-b, a!=-1, 5 * -2, a <> -1, a <= +1"
        );
        assert_eq!(
            f(Mysql, "select 5%-2, a||-b, a!=-1"),
            "SELECT 5 % -2, a || -b, a != -1"
        );
    }

    /// Supported statements in every dialect: each one is laid out (the
    /// guard refuses none), and formatting twice changes nothing.
    #[test]
    fn corpus_formatted_and_idempotent() {
        let corpus = [
            "select o.id, c.name, sum(i.total) as total from orders o \
             join customers c on c.id = o.customer_id left join items i on i.order_id = o.id \
             where o.status = 'paid' and o.created_at > now() - 7 \
             group by o.id, c.name having sum(i.total) > 10 order by total desc limit 5",
            "with recursive n(i) as (select 1 union all select i + 1 from n where i < 9) \
             select i, case when i % 2 = 0 then 'even' else 'odd' end as kind from n",
            "insert into t (a, b) values (1, 'x'), (2, 'y')",
            "insert into t (a) select a from u where a not in (select a from t)",
            "update t set a = a + 1, b = default where id between 1 and 10 -- all\n and c is not null",
            "delete from t where exists (select 1 from u where u.id = t.id) or t.id = -1",
            "create table t (id integer primary key, name varchar(40) not null, \
             total decimal(10, 2) default 0 check (total >= 0), unique (name))",
            "create index t_name on t (name)",
            "create view v as select a, b from t where a > 0 union select a, b from u",
            "select count(*) filter (where a) over (partition by b order by c rows between \
             unbounded preceding and current row) from t",
            "select a from t where b like 'x%' escape '!' and c is distinct from d",
            "select /* hint */ a, -- first\n b from t -- end",
            "values (1, 2), (3, 4)",
            "select a from t order by a nulls last limit 10 offset 20",
            "select t.*, u.\"Name\" from t natural join u",
            "select cast(a as int), -a, +b, ~c, not d, a || b from t",
            "(select a from t) union all (select b from u) order by 1",
            "select a from t order by a fetch next 3 rows only for update skip locked",
            "select a from t where a = ~ -1",
        ];
        for d in [
            Dialect::Generic,
            Dialect::Postgres,
            Dialect::Mysql,
            Dialect::Sqlite,
        ] {
            for src in corpus {
                let once = format(src, d, &opts());
                assert_eq!((once.formatted, once.skipped), (1, 0), "{d:?} {src}");
                assert!(guard::verify(src, &once.text, d), "{d:?} {src}");
                let twice = format(&once.text, d, &opts());
                assert_eq!(twice.text, once.text, "{d:?} not idempotent: {src}");
            }
            let all = corpus.join(";\n");
            let once = format(&all, d, &opts());
            assert_eq!(once.skipped, 0, "{d:?}");
            assert_eq!(format(&once.text, d, &opts()).text, once.text, "{d:?}");
        }
    }

    #[test]
    fn base_indent() {
        let o = FormatOptions {
            base_indent: "    ".into(),
            ..opts()
        };
        let d = Dialect::Postgres;
        assert_eq!(
            fmt_with(
                "select a, 'x\ny' from t; select /* multi\nline */ 1, -- c\n2\n",
                d,
                &o
            ),
            "    SELECT a, 'x\ny'\n    FROM t;\n\n    SELECT /* multi\nline */ 1, -- c\n        2\n"
        );
        // Unsupported statements keep their inner lines.
        assert_eq!(
            fmt_with("select 1;\ngrant a\n  to b", d, &o),
            "    SELECT 1;\n\n    grant a\n  to b"
        );
    }

    #[test]
    fn tabs_indent_continuation_lines() {
        let o = FormatOptions {
            indent: Indent {
                tabs: true,
                size: 4,
                tab_width: 8,
            },
            ..opts()
        };
        assert_eq!(
            fmt_with("select a, -- c\nb", Dialect::Postgres, &o),
            "SELECT a, -- c\n\tb"
        );
    }
}
