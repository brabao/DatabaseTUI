//! Statement boundaries of a mongosh-style script, and the rewrite that
//! lets a declaration run twice.

use std::borrow::Cow;
use std::ops::Range;

use crate::db::types::StatementKind;
use crate::lang::token::{Token, TokenKind};

use super::lexer::{is_dash_comment, is_unfinished, read_all, track_substitutions};
use super::shell::{self, ShellCommand};
use super::tokenize;

/// Splits `src` into statements.
///
/// A statement ends at a `;` or at a line break outside every bracket, unless
/// the line is obviously unfinished (it ends in an operator, `.` or `,`) or
/// the next one continues it (it starts with `.`, `?.`, an operator, `,`, a
/// closing bracket, `:`, `else`, `catch` or `finally`); a `;` followed by
/// `else`, `catch` or `finally` does not end it either
/// (`if (x) f(); else g()`). Neither does one followed by the `while` of a
/// `do`: a `while` after a `;` or a line break continues the statement when
/// the statement holds a `do` outside every bracket that no `while` has closed
/// yet (`do f(); while (x)`); without one, `a(); while (x) {}` is two
/// statements. Nor does a statement end inside the `${ }` of a template, as the lexer reads
/// it: only `{` and `}` count there, so a stray `)` or `]` that closes past the `${` (code
/// that cannot run) does not end the substitution, and the text runs as one statement up
/// to past the `}` that does, where the error is reported. Ranges are byte ranges
/// without surrounding whitespace and without the `;`, and start at the
/// first token of code (or at a comment before it on the same line); segments holding only
/// comments are dropped.
///
/// A `SELECT` of SQL (see [`super::sql`]) follows other rules: it goes to the next `;`
/// or blank line outside its strings, quoted names and comments, as in a tab of SQL, whatever
/// its brackets and line ends are and whatever comes after.
///
/// A `--` with a blank or another `-` after it, outside every bracket and where a statement may start (after
/// a `;`, or as the first code of a line when the one before is complete), is a comment to the
/// end of the line. It belongs to no statement and ends the one before it, whatever the next
/// line starts with: `a()\n-- note\n.b()` is `a()` and `.b()`.
///
/// Known limitation: `if (x)\n  f()` without braces is two statements.
pub fn split_statements(src: &str) -> Vec<Range<usize>> {
    let read = read_all(src);
    let tokens = read.tokens;
    // The `SELECT`s not left behind yet.
    let mut selects = read.selects.into_iter().peekable();
    let mut out = Vec::new();
    let mut span: Option<(usize, usize)> = None;
    let mut has_code = false;
    let mut depth = 0usize;
    // Start of a comment that precedes the code on its own line.
    let mut lead: Option<usize> = None;
    // Last significant token (not whitespace, not comment) of the segment.
    let mut last: Option<Token> = None;
    // The `do` keywords outside every bracket of the segment still without their `while`.
    let mut open_do = 0usize;
    // The `${` open, as the lexer counts them: a statement never ends inside one, even
    // where a stray `)` or `]` has brought `depth` back to 0.
    let mut substitutions = Vec::new();
    for (i, &t) in tokens.iter().enumerate() {
        let text = &src[t.start..t.end];
        let mut flush = false;
        // The next token of code, or a `--` comment, which continues nothing.
        let next = || {
            tokens[i + 1..].iter().find(|n| match n.kind {
                TokenKind::Whitespace => false,
                TokenKind::Comment => is_dash_comment(src, **n),
                _ => true,
            })
        };
        match t.kind {
            _ if selects.peek().is_some_and(|s| s.contains(&i)) => {
                let first = selects.peek().is_some_and(|s| s.start == i);
                debug_assert!(!(first && has_code), "a SELECT starts a statement");
                if t.kind != TokenKind::Whitespace {
                    let start = span.map_or_else(|| lead.unwrap_or(t.start), |(s, _)| s);
                    span = Some((start, t.end));
                    has_code = true;
                }
            }
            // The `;` or the blank line after it.
            _ if selects.next_if(|s| s.end == i).is_some() => flush = true,
            TokenKind::Comment if is_dash_comment(src, t) => {
                debug_assert!(!has_code, "the statement before it has ended");
                lead = None;
            }
            TokenKind::Whitespace => {
                if text.contains('\n') {
                    lead = None;
                }
                if depth == 0 && substitutions.is_empty() && has_code && text.contains('\n') {
                    flush = !last.is_some_and(|l| is_unfinished(l.kind, &src[l.start..l.end]))
                        && !next().is_some_and(|n| continued_by(src, *n, open_do));
                }
            }
            TokenKind::Semicolon if depth == 0 && substitutions.is_empty() => {
                flush = !next().is_some_and(|n| is_clause(src, *n, open_do));
            }
            _ => {
                if t.kind == TokenKind::Punct {
                    track_substitutions(&mut substitutions, text);
                }
                match (t.kind, text) {
                    (TokenKind::Punct, "(" | "[" | "{" | "${") => depth += 1,
                    (TokenKind::Punct, ")" | "]" | "}") => depth = depth.saturating_sub(1),
                    (TokenKind::Keyword, "do") if depth == 0 => open_do += 1,
                    (TokenKind::Keyword, "while") if depth == 0 => {
                        open_do = open_do.saturating_sub(1);
                    }
                    _ => {}
                }
                has_code |= t.kind != TokenKind::Comment;
                if t.kind != TokenKind::Comment {
                    last = Some(t);
                }
                if t.kind == TokenKind::Comment && span.is_none() {
                    lead.get_or_insert(t.start);
                } else {
                    let start = span.map_or_else(|| lead.unwrap_or(t.start), |(s, _)| s);
                    span = Some((start, t.end));
                }
            }
        }
        if flush {
            if let (Some((s, e)), true) = (span, has_code) {
                out.push(s..e);
            }
            span = None;
            has_code = false;
            last = None;
            lead = None;
            open_do = 0;
        }
    }
    if let (Some((s, e)), true) = (span, has_code) {
        out.push(s..e);
    }
    out
}

/// Whether a line starting with `t` continues the previous one, with
/// `open_do` the `do` keywords of the statement still without their `while`.
fn continued_by(src: &str, t: Token, open_do: usize) -> bool {
    let text = &src[t.start..t.end];
    match t.kind {
        TokenKind::Operator => true,
        TokenKind::Punct => matches!(text, "." | "," | ")" | "]" | "}" | ":"),
        _ => is_clause(src, t, open_do),
    }
}

/// Whether `t` is `else`, `catch` or `finally`, or `while` when `open_do` (the
/// `do` keywords of the statement still without their `while`) is not zero:
/// the clause that continues the statement before it, past a line break or a
/// `;`.
fn is_clause(src: &str, t: Token, open_do: usize) -> bool {
    matches!(t.kind, TokenKind::Keyword | TokenKind::Identifier)
        && match &src[t.start..t.end] {
            "else" | "catch" | "finally" => true,
            "while" => open_do > 0,
            _ => false,
        }
}

/// Returns the statement the cursor at byte `offset` belongs to.
///
/// A cursor between statements picks the previous statement, or the next one
/// when there is no previous.
pub fn statement_at(src: &str, offset: usize) -> Option<Range<usize>> {
    let ranges = split_statements(src);
    let idx = ranges.partition_point(|r| r.start <= offset);
    ranges.into_iter().nth(idx.saturating_sub(1))
}

/// A paging hint, not a safety check: `use` is `Other` and everything else,
/// a `SELECT` of SQL included, is `Select`.
pub fn classify(stmt: &str) -> StatementKind {
    match shell::parse(stmt) {
        Some(ShellCommand::Use(_)) => StatementKind::Other,
        _ => StatementKind::Select,
    }
}

/// A statement ready for the persistent context (see [`rewrite_declarations`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewritten {
    /// The text to evaluate.
    pub src: String,
    /// Where text was inserted, in order: (byte of the original, bytes inserted). At most
    /// two entries (`var X = ` and the `;` after the class body).
    inserted: Vec<(usize, usize)>,
}

impl Rewritten {
    /// `stmt` as it is: every byte maps to itself.
    pub fn unchanged(stmt: &str) -> Self {
        Rewritten {
            src: stmt.to_string(),
            inserted: Vec::new(),
        }
    }

    /// The byte of the original statement that byte `at` of [`Rewritten::src`] comes from
    /// (a byte inside inserted text maps to where it was inserted).
    pub fn original(&self, at: usize) -> usize {
        let mut shift = 0;
        for &(pos, len) in &self.inserted {
            let start = pos + shift;
            if at < start {
                break;
            }
            if at < start + len {
                return pos;
            }
            shift += len;
        }
        at - shift
    }
}

/// Rewrites a top-level declaration so the statement can run again in the persistent
/// context, which refuses to redeclare a lexical binding.
///
/// Only the first significant token counts. A `const` or `let` becomes a `var` of the same
/// length (`let` only when a binding follows: an identifier, `[` or `{`; `let = 1` is plain
/// JavaScript; `of`, `async`, `await`, `static` and `yield` count as identifiers). A
/// `class X` becomes `var X = class X` (`of`, `async` and `await` name a class too; `static`
/// and `yield` do not), and, when anything significant other than a `;` follows the `}`
/// that closes the class body, a `;` goes right after that `}`
/// (`class A {} A.x = 1` is one valid line, `var A = class A {} A.x = 1` is not). The body
/// is the first `{` outside every `()`, `[]` and `{}` after the name that no `class` or
/// `function` of an `extends` expression claims: each of those, outside every bracket,
/// owns the next such `{…}` (`class A extends class {} {}`). Anonymous classes are left
/// alone. Error positions go back to the original through [`Rewritten::original`].
///
/// JavaScript does not know the `--` comments: each becomes blanks, as many as its bytes (not
/// a `//` comment, which JavaScript ends at a U+2028 too: what is shown as a comment never runs).
/// No statement of [`split_statements`] holds one between statements, but a text run whole may
/// (the agent's), and so may a `select` alone (`select -- a`).
pub fn rewrite_declarations(stmt: &str) -> Rewritten {
    let tokens = tokenize(stmt);
    let mut in_javascript = Cow::Borrowed(stmt);
    for t in tokens.iter().filter(|t| is_dash_comment(stmt, **t)) {
        in_javascript
            .to_mut()
            .replace_range(t.start..t.end, &" ".repeat(t.end - t.start));
    }
    let stmt = &*in_javascript;
    let mut sig = tokens
        .iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
    let Some(first) = sig.next() else {
        return Rewritten::unchanged(stmt);
    };
    let replacement = match &stmt[first.start..first.end] {
        "const" => "var  ",
        "let" => {
            let binds = sig.next().is_some_and(|n| {
                is_binding_name(stmt, n, true) || matches!(&stmt[n.start..n.end], "[" | "{")
            });
            if !binds {
                return Rewritten::unchanged(stmt);
            }
            "var"
        }
        "class" => return rewrite_class(stmt, first.start, sig),
        _ => return Rewritten::unchanged(stmt),
    };
    // Same length: every byte maps to itself.
    Rewritten {
        src: format!(
            "{}{}{}",
            &stmt[..first.start],
            replacement,
            &stmt[first.end..]
        ),
        inserted: Vec::new(),
    }
}

/// Whether `t` can name a binding: an identifier, or one of the words the lexer reads as
/// keywords that JavaScript still lets name one (`of`, `async`, `await`), plus, when
/// `for_let` (the name after a `let`, outside strict mode), `static` and `yield`, which
/// cannot name a class (`class static {}` is a syntax error).
fn is_binding_name(stmt: &str, t: &Token, for_let: bool) -> bool {
    t.kind == TokenKind::Identifier
        || (t.kind == TokenKind::Keyword
            && match &stmt[t.start..t.end] {
                "of" | "async" | "await" => true,
                "static" | "yield" => for_let,
                _ => false,
            })
}

/// `class X …` starting at byte `at` of `stmt`, with `sig` the significant tokens after
/// `class`, as `var X = class X …` (see [`rewrite_declarations`]).
fn rewrite_class<'t>(stmt: &str, at: usize, mut sig: impl Iterator<Item = &'t Token>) -> Rewritten {
    let Some(name) = sig.next().filter(|n| is_binding_name(stmt, n, false)) else {
        return Rewritten::unchanged(stmt);
    };
    let prefix = format!("var {} = ", &stmt[name.start..name.end]);
    let mut inserted = vec![(at, prefix.len())];
    // The `}` that closes the body, and whether anything significant follows it.
    let mut depth = 0usize;
    let mut in_body = false;
    // The `class` and `function` of the `extends` expression, outside every bracket, whose
    // `{…}` has not come yet: each claims the next `{` outside every bracket.
    let mut pending = 0usize;
    let mut close = None;
    for t in sig.by_ref() {
        let text = &stmt[t.start..t.end];
        if t.kind == TokenKind::Keyword && depth == 0 && matches!(text, "class" | "function") {
            pending += 1;
        }
        if t.kind != TokenKind::Punct {
            continue;
        }
        match text {
            "{" if depth == 0 && !in_body && pending > 0 => {
                pending -= 1;
                depth = 1;
            }
            "{" if depth == 0 && !in_body => {
                in_body = true;
                depth = 1;
            }
            "(" | "[" | "{" | "${" => depth += 1,
            ")" | "]" | "}" => {
                depth = depth.saturating_sub(1);
                if in_body && depth == 0 {
                    close = Some(t.end);
                    break;
                }
            }
            _ => {}
        }
    }
    let mut src = format!("{}{prefix}{}", &stmt[..at], &stmt[at..]);
    if let (Some(end), Some(_)) = (close, sig.next().filter(|n| n.kind != TokenKind::Semicolon)) {
        src.insert(end + prefix.len(), ';');
        inserted.push((end, 1));
    }
    Rewritten { src, inserted }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(src: &str) -> Vec<&str> {
        split_statements(src).into_iter().map(|r| &src[r]).collect()
    }

    #[test]
    fn a_newline_ends_a_balanced_statement() {
        assert_eq!(
            texts("db.a.find()\ndb.b.find()"),
            ["db.a.find()", "db.b.find()"]
        );
        assert_eq!(texts("x = 1; y = 2\n\nz"), ["x = 1", "y = 2", "z"]);
    }

    #[test]
    fn chains_operators_and_open_brackets_continue() {
        let chain = "db.pedidos\n  .find({ status: \"pago\" })\n  .sort({ criado_em: -1 })";
        assert_eq!(texts(chain), [chain]);
        let obj = "db.c.find({\n  a: 1,\n  b: [\n 2 ]\n})";
        assert_eq!(texts(obj), [obj]);
        assert_eq!(
            texts("const x =\n  db.c.countDocuments()\nx"),
            ["const x =\n  db.c.countDocuments()", "x"]
        );
        assert_eq!(texts("a\n  + b"), ["a\n  + b"]);
        assert_eq!(texts("a?.\nb"), ["a?.\nb"]);
        assert_eq!(texts("x = c\n  ? 1\n  : 2"), ["x = c\n  ? 1\n  : 2"]);
        let ifelse = "if (a) {\n  b()\n}\nelse {\n  c()\n}";
        assert_eq!(texts(ifelse), [ifelse]);
        let tc = "try {\n f()\n}\ncatch (e) {\n}\nfinally {\n}";
        assert_eq!(texts(tc), [tc]);
    }

    #[test]
    fn a_semicolon_before_else_catch_or_finally_does_not_split() {
        for src in [
            "if (x) print(1); else print(2)",
            "if (x) print(1);\nelse print(2)",
            "if (x) print(1);\n// two\nelse print(2)",
            "try { f() }; catch (e) { g() }",
            "try { f() };\ncatch (e) { g() }",
            "try { f() }; finally { g() }",
            "try { f() };\nfinally { g() }",
        ] {
            assert_eq!(texts(src), [src], "{src:?}");
        }
        assert_eq!(texts("a(); b()"), ["a()", "b()"]);
        assert_eq!(texts("a();\nb()"), ["a()", "b()"]);
        assert_eq!(texts("a(); elsewhere()"), ["a()", "elsewhere()"]);
    }

    #[test]
    fn do_while_is_one_statement() {
        let parts = |src: &str| -> Vec<String> {
            split_statements(src)
                .into_iter()
                .map(|r| src[r].to_string())
                .collect()
        };
        assert_eq!(parts("do f(); while (x)"), ["do f(); while (x)"]);
        assert_eq!(
            parts("do f()\nwhile (x)\ng()"),
            ["do f()\nwhile (x)", "g()"]
        );
        assert_eq!(
            parts("do { a(); while (z) {} } while (x)"),
            ["do { a(); while (z) {} } while (x)"]
        );
        // A `while` that closes no `do` still starts a statement.
        assert_eq!(
            parts("do { f() } while (x); while (y) {}"),
            ["do { f() } while (x)", "while (y) {}"]
        );
        assert_eq!(parts("a(); while (x) {}"), ["a()", "while (x) {}"]);
        assert_eq!(parts("a()\nwhile (x) {}"), ["a()", "while (x) {}"]);
        // A property named `do` opens no loop.
        assert_eq!(parts("a.do(); while (x) {}"), ["a.do()", "while (x) {}"]);
        // A `do` left open ends with its statement.
        assert_eq!(
            parts("do f()\ng(); while (x) {}"),
            ["do f()", "g()", "while (x) {}"]
        );
    }

    #[test]
    fn separators_inside_strings_comments_templates_and_regex_do_not_split() {
        assert_eq!(
            texts("print('a;b')\n// c; d\nprint(`x\n;y`)"),
            ["print('a;b')", "print(`x\n;y`)"]
        );
        assert_eq!(texts("/a;b/.test(s)"), ["/a;b/.test(s)"]);
        assert_eq!(texts("/* x;\n y */ f()"), ["/* x;\n y */ f()"]);
    }

    #[test]
    fn a_bracket_closing_past_a_substitution_does_not_end_it() {
        assert_eq!(texts("x = `a ${b)\nc}`\nd"), ["x = `a ${b)\nc}`", "d"]);
        assert_eq!(texts("`${f(]\n;g}` ; h"), ["`${f(]\n;g}`", "h"]);
    }

    #[test]
    fn a_select_goes_to_a_semicolon_or_a_blank_line() {
        assert_eq!(
            texts("db.a.find()\nSELECT *\nFROM b\nWHERE c = ';'; db.d.find()"),
            [
                "db.a.find()",
                "SELECT *\nFROM b\nWHERE c = ';'",
                "db.d.find()"
            ]
        );
        assert_eq!(
            texts("SELECT *\nFROM a\n\ndb.b.find()"),
            ["SELECT *\nFROM a", "db.b.find()"]
        );
        assert_eq!(
            texts("SELECT *\nFROM a\r\n \t\r\n  .b()\nc()"),
            ["SELECT *\nFROM a", ".b()", "c()"]
        );
        // Not at a line break alone, a bracket or a blank line in a token.
        for one in [
            "SELECT *\nFROM a\ndb.b.find()",
            "SELECT 'a\n\nb' FROM c",
            "SELECT \"a\n\nb\" FROM c",
            "SELECT a /* b\n\nc; */ FROM d",
            "SELECT (a\nFROM b",
            "/* c */ SELECT 1 -- d",
        ] {
            assert_eq!(texts(one), [one], "{one:?}");
        }
        assert_eq!(texts("SELECT (a; b)"), ["SELECT (a", "b)"]);
        assert_eq!(texts("// c\nSELECT 1; else"), ["SELECT 1", "else"]);
    }

    #[test]
    fn a_select_opens_only_where_a_statement_starts() {
        for one in [
            "f(\nselect 1\n)",
            "a +\nselect b",
            "a.\nselect b",
            "`${\nselect 1; 2}`",
            "const s = [\n  select\n]",
        ] {
            assert_eq!(texts(one), [one], "{one:?}");
        }
        assert_eq!(
            texts("const s = select\nFROM"),
            ["const s = select", "FROM"]
        );
        assert_eq!(
            texts("i++\nselect a\nfrom b; do f()\nselect 1; while (x) {}"),
            [
                "i++",
                "select a\nfrom b",
                "do f()",
                "select 1",
                "while (x) {}"
            ]
        );
    }

    #[test]
    fn a_select_has_the_quotes_and_comments_of_sql() {
        assert_eq!(
            texts("SELECT 'it''s; \"' -- ; '\nFROM a; x()"),
            ["SELECT 'it''s; \"' -- ; '\nFROM a", "x()"]
        );
        assert_eq!(
            texts("SELECT `a;b` FROM c; `t${1}`"),
            ["SELECT `a;b` FROM c", "`t${1}`"]
        );
        assert_eq!(texts("SELECT '\\'; x()"), ["SELECT '\\'", "x()"]);
    }

    #[test]
    fn a_dash_comment_between_statements_belongs_to_none() {
        for (src, want) in [
            ("a()\n-- note\n.b()", &["a()", ".b()"][..]),
            ("-- note\na()", &["a()"]),
            ("a(); -- note; b()\nc()", &["a()", "c()"]),
            ("a();-- note\nelse b()", &["a()", "else b()"]),
            ("if (x) {}\n--\nelse {}", &["if (x) {}", "else {}"]),
            ("a() // b\n// c\n-- d\n.e()", &["a() // b", ".e()"]),
            ("/* a */ -- b\nc()", &["c()"]),
            ("a()\n-- `b ${ ( '\nc()", &["a()", "c()"]),
            ("a()\n-- b\r\nSELECT 1", &["a()", "SELECT 1"]),
            ("SELECT 1; -- a\n-- b\nSELECT 2", &["SELECT 1", "SELECT 2"]),
            ("SELECT 1\n\n-- a\nb()", &["SELECT 1", "b()"]),
            ("-- a\n-- b", &[]),
            // Three dashes or more need no blank.
            ("-----\n---- a\n---b; 'c\nd()", &["d()"]),
            ("a()\n--- b\n.c(); ---d()\ne()", &["a()", ".c()", "e()"]),
            ("SELECT 1; ---- a\nSELECT 2", &["SELECT 1", "SELECT 2"]),
            ("--", &[]),
            // Two dashes that are still an operator.
            ("--i\n--(i)", &["--i\n--(i)"]),
            ("i--\nj", &["i--", "j"]),
            ("a() -- b", &["a() -- b"]),
            ("a() --- b", &["a() --- b"]),
            ("f(\n---i\n)", &["f(\n---i\n)"]),
            ("f(\n-- i\n)", &["f(\n-- i\n)"]),
            ("`${\n-- i}`", &["`${\n-- i}`"]),
            ("a =\n-- i", &["a =\n-- i"]),
            ("a = // b\n\n-- i", &["a = // b\n\n-- i"]),
        ] {
            assert_eq!(texts(src), want, "{src:?}");
        }
    }

    #[test]
    fn a_dash_comment_never_reaches_the_engine() {
        // A text run whole (the agent's) may hold some: they are blanks there,
        // and every byte stays where it was.
        for (src, want) in [
            ("-- a\nf()\n-- b", "    \nf()\n    "),
            ("-- a\nconst x = 1", "    \nvar   x = 1"),
            ("--\nclass A {}", "  \nvar A = class A {}"),
            ("---é\nlet x", "     \nvar x"),
            // JavaScript would end a `//` there, and run `f()`.
            ("-- a\u{2028}f()\ng()", "          \ng()"),
            ("--i\nf(\n-- i)", "--i\nf(\n-- i)"),
            ("select -- a", "select     "),
        ] {
            assert_eq!(rewrite_declarations(src).src, want, "{src:?}");
        }
        assert_eq!(rewrite_declarations("-- a\nclass A {}").original(9), 5);
        assert_eq!(classify("-- a\nuse loja"), StatementKind::Other);
    }

    #[test]
    fn the_statement_at_the_cursor_may_be_a_select() {
        let src = "a()\nSELECT b\nFROM c;\nd()";
        let at = |marker: &str| statement_at(src, src.find(marker).unwrap()).map(|r| &src[r]);
        assert_eq!(at("FROM"), Some("SELECT b\nFROM c"));
        assert_eq!(at("d()"), Some("d()"));
    }

    #[test]
    fn statement_at_prefers_the_previous_one() {
        let src = "a()\n\nb()";
        let at = |o| statement_at(src, o).map(|r| &src[r]);
        assert_eq!(at(0), Some("a()"));
        assert_eq!(at(4), Some("a()"));
        assert_eq!(at(src.len()), Some("b()"));
        assert_eq!(statement_at("  // only\n", 3), None);
    }

    #[test]
    fn classify_is_a_paging_hint() {
        assert_eq!(classify("db.c.deleteMany({})"), StatementKind::Select);
        assert_eq!(classify("use loja"), StatementKind::Other);
        assert_eq!(classify("SELECT * FROM a"), StatementKind::Select);
    }

    #[test]
    fn top_level_declarations_become_var_of_the_same_length() {
        for (src, want) in [
            ("const x = 1", "var   x = 1"),
            ("let {a, b} = o", "var {a, b} = o"),
            ("// c\nconst y = 2", "// c\nvar   y = 2"),
            ("for (const x of y) {}", "for (const x of y) {}"),
            ("constant = 1", "constant = 1"),
            ("x.let = 1", "x.let = 1"),
            ("let = 5", "let = 5"),
            ("let [a] = o", "var [a] = o"),
        ] {
            let r = rewrite_declarations(src);
            assert_eq!(r.src, want, "{src}");
            assert_eq!(r.src.len(), src.len());
            assert!(r.inserted.is_empty(), "{src}");
            assert_eq!(r.original(4), 4, "{src}");
        }
    }

    #[test]
    fn a_top_level_class_becomes_a_var() {
        let r = rewrite_declarations("class A extends B { m() {} }");
        assert_eq!(r.src, "var A = class A extends B { m() {} }");
        assert_eq!(r.original(8), 0, "`class` maps to itself");
        assert_eq!(
            r.original(r.src.find("B {").unwrap()),
            "class A extends ".len()
        );
        assert_eq!(
            r.original(2),
            0,
            "inside the insertion: where it was inserted"
        );
        for same in ["class {}", "x = class A {}", "// c\nclass", "classy = 1"] {
            assert_eq!(rewrite_declarations(same).src, same, "{same}");
        }
        let c = rewrite_declarations("// c\nclass K {}");
        assert_eq!(c.src, "// c\nvar K = class K {}");
        // Something after the body: a `;` keeps it a separate statement.
        let t = rewrite_declarations("class A extends mix({a: 1}) { m() {} } A.x = 1");
        assert_eq!(
            t.src,
            "var A = class A extends mix({a: 1}) { m() {} }; A.x = 1"
        );
        let x = t.src.find("A.x").unwrap();
        assert_eq!(
            t.original(x),
            "class A extends mix({a: 1}) { m() {} } ".len()
        );
        assert_eq!(
            rewrite_declarations("class A { m() {} } // done").src,
            "var A = class A { m() {} } // done"
        );
        assert_eq!(
            rewrite_declarations("class A { m() {").src,
            "var A = class A { m() {",
            "no pair: no `;`"
        );
        let s = rewrite_declarations("class A {}; A.x = 1");
        assert_eq!(s.src, "var A = class A {}; A.x = 1", "a `;` already there");
        assert_eq!(s.inserted, [(0, "var A = ".len())]);
    }

    #[test]
    fn names_lexed_as_keywords_are_declared_too() {
        for name in ["of", "async", "await"] {
            let class = rewrite_declarations(&format!("class {name} {{}}"));
            assert_eq!(class.src, format!("var {name} = class {name} {{}}"));
            let r = rewrite_declarations(&format!("let {name} = 1"));
            assert_eq!(r.src, format!("var {name} = 1"));
        }
    }

    #[test]
    fn a_class_extending_a_class_or_function_expression_gets_its_own_body() {
        for (src, want) in [
            (
                "class A extends class {} {}",
                "var A = class A extends class {} {}",
            ),
            (
                "class A extends function () {} {}",
                "var A = class A extends function () {} {}",
            ),
            (
                "class A extends class extends class {} {} {} A.x = 1",
                "var A = class A extends class extends class {} {} {}; A.x = 1",
            ),
            (
                "class A extends class {} { m() {} } A.x = 1",
                "var A = class A extends class {} { m() {} }; A.x = 1",
            ),
        ] {
            assert_eq!(rewrite_declarations(src).src, want, "{src}");
        }
    }

    #[test]
    fn let_accepts_static_and_yield_but_class_does_not() {
        for name in ["static", "yield"] {
            assert_eq!(
                rewrite_declarations(&format!("let {name} = 1")).src,
                format!("var {name} = 1")
            );
            let class = format!("class {name} {{}}");
            assert_eq!(rewrite_declarations(&class).src, class);
        }
    }

    #[test]
    fn an_anonymous_or_extends_only_class_is_left_alone() {
        for same in ["class extends B {}", "class {} x = 1"] {
            let r = rewrite_declarations(same);
            assert_eq!(r.src, same, "{same}");
            assert!(r.inserted.is_empty(), "{same}");
        }
    }

    #[test]
    fn unchanged_maps_every_byte_to_itself() {
        let r = Rewritten::unchanged("db.c.find()");
        assert_eq!(r.src, "db.c.find()");
        assert_eq!(r.original(5), 5);
        assert_eq!(r, rewrite_declarations("db.c.find()"));
    }
}
