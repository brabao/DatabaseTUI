//! Statement boundaries of a mongosh-style script, and the rewrite that
//! lets a declaration run twice.

use std::ops::Range;

use crate::db::types::StatementKind;
use crate::lang::token::{Token, TokenKind};

use super::shell::{self, ShellCommand};
use super::tokenize;

/// Splits `src` into statements.
///
/// A statement ends at a `;` or at a line break outside every bracket, unless
/// the line is obviously unfinished (it ends in an operator, `.` or `,`) or
/// the next one continues it (it starts with `.`, `?.`, an operator, `,`, a
/// closing bracket, `:`, `else`, `catch` or `finally`); a `;` followed by
/// `else`, `catch` or `finally` does not end it either
/// (`if (x) f(); else g()`). Ranges are byte ranges
/// without surrounding whitespace and without the `;`, and start at the
/// first token of code (or at a comment before it on the same line); segments holding only
/// comments are dropped.
///
/// Known limitation: `if (x)\n  f()` without braces is two statements.
pub fn split_statements(src: &str) -> Vec<Range<usize>> {
    let tokens = tokenize(src);
    let mut out = Vec::new();
    let mut span: Option<(usize, usize)> = None;
    let mut has_code = false;
    let mut depth = 0usize;
    // Start of a comment that precedes the code on its own line.
    let mut lead: Option<usize> = None;
    // Last significant token (not whitespace, not comment) of the segment.
    let mut last: Option<Token> = None;
    for (i, &t) in tokens.iter().enumerate() {
        let text = &src[t.start..t.end];
        let mut flush = false;
        // The next token of code.
        let next = || {
            tokens[i + 1..]
                .iter()
                .find(|n| !matches!(n.kind, TokenKind::Whitespace | TokenKind::Comment))
        };
        match t.kind {
            TokenKind::Whitespace => {
                if text.contains('\n') {
                    lead = None;
                }
                if depth == 0 && has_code && text.contains('\n') {
                    flush = !last.is_some_and(|l| continues(src, l))
                        && !next().is_some_and(|n| continued_by(src, *n));
                }
            }
            TokenKind::Semicolon if depth == 0 => {
                flush = !next().is_some_and(|n| is_clause(src, *n));
            }
            _ => {
                if t.kind == TokenKind::Punct {
                    match text {
                        "(" | "[" | "{" | "${" => depth += 1,
                        ")" | "]" | "}" => depth = depth.saturating_sub(1),
                        _ => {}
                    }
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
        }
    }
    if let (Some((s, e)), true) = (span, has_code) {
        out.push(s..e);
    }
    out
}

/// Whether a line ending in `t` is unfinished.
fn continues(src: &str, t: Token) -> bool {
    let text = &src[t.start..t.end];
    match t.kind {
        TokenKind::Operator => !matches!(text, "++" | "--"),
        TokenKind::Punct => matches!(text, "." | "," | ":"),
        _ => false,
    }
}

/// Whether a line starting with `t` continues the previous one.
fn continued_by(src: &str, t: Token) -> bool {
    let text = &src[t.start..t.end];
    match t.kind {
        TokenKind::Operator => true,
        TokenKind::Punct => matches!(text, "." | "," | ")" | "]" | "}" | ":"),
        _ => is_clause(src, t),
    }
}

/// Whether `t` is `else`, `catch` or `finally`: the clause that continues the
/// statement before it, past a line break or a `;`.
fn is_clause(src: &str, t: Token) -> bool {
    matches!(t.kind, TokenKind::Keyword | TokenKind::Identifier)
        && matches!(&src[t.start..t.end], "else" | "catch" | "finally")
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

/// A paging hint, not a safety check: `use` is `Other` and everything else
/// is `Select`.
pub fn classify(stmt: &str) -> StatementKind {
    match shell::parse(stmt) {
        Some(ShellCommand::Use(_)) => StatementKind::Other,
        _ => StatementKind::Select,
    }
}

/// Turns a top-level `const` or `let` declaration into a `var` of the same
/// length, so the statement can run again in the persistent context (which
/// refuses to redeclare a lexical binding) and error positions hold.
///
/// Only the first significant token counts, and `let` only when a binding
/// follows (an identifier, `[` or `{`): `let = 1` is plain JavaScript.
pub fn rewrite_declarations(stmt: &str) -> String {
    let mut sig = tokenize(stmt)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
    let Some(first) = sig.next() else {
        return stmt.to_string();
    };
    let replacement = match &stmt[first.start..first.end] {
        "const" => "var  ",
        "let" => {
            let binds = sig.next().is_some_and(|n| {
                n.kind == TokenKind::Identifier || matches!(&stmt[n.start..n.end], "[" | "{")
            });
            if !binds {
                return stmt.to_string();
            }
            "var"
        }
        _ => return stmt.to_string(),
    };
    format!(
        "{}{}{}",
        &stmt[..first.start],
        replacement,
        &stmt[first.end..]
    )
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
    fn separators_inside_strings_comments_templates_and_regex_do_not_split() {
        assert_eq!(
            texts("print('a;b')\n// c; d\nprint(`x\n;y`)"),
            ["print('a;b')", "print(`x\n;y`)"]
        );
        assert_eq!(texts("/a;b/.test(s)"), ["/a;b/.test(s)"]);
        assert_eq!(texts("/* x;\n y */ f()"), ["/* x;\n y */ f()"]);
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
            ("class A {}", "class A {}"),
        ] {
            assert_eq!(rewrite_declarations(src), want, "{src}");
            assert_eq!(rewrite_declarations(src).len(), src.len());
        }
    }
}
