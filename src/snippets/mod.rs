//! Snippets: TextMate/VS Code-style bodies with placeholders and mirrors, the
//! built-in snippets and the user's `snippets.toml`.
//!
//! This module is pure: it parses and expands bodies and loads the file, and
//! knows nothing about editors or sessions.

mod builtin;
mod parse;
mod store;

use std::fmt;
use std::ops::Range;

use crate::sql::Dialect;

pub use builtin::builtins;
pub use parse::parse_body;
pub use store::SnippetStore;

/// One tab stop of an expanded snippet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placeholder {
    /// The number after `$`; `0` is the final cursor position. Several
    /// placeholders may share an index (mirrors).
    pub index: u32,
    /// The placeholder's span in **chars** of the expanded text; empty when it
    /// has no default. A mirror's span covers the copy of the primary's text.
    pub range: Range<usize>,
}

/// A snippet body with its placeholders resolved to positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetBody {
    /// The expanded text (defaults inserted, markers removed).
    pub text: String,
    /// The placeholders ordered by position (an enclosing one before the ones
    /// nested in it). Always contains at least one `$0`.
    pub placeholders: Vec<Placeholder>,
}

/// A problem found while parsing a snippet body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetError {
    /// 1-based line of the body where the problem starts.
    pub line: usize,
    /// What is wrong, in the current language.
    pub message: String,
}

impl fmt::Display for SnippetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for SnippetError {}

impl SnippetBody {
    /// Prepares the body for insertion at a line indented by `indent`: every
    /// line after the first is prefixed with `indent` and each `\t` becomes
    /// `unit`. Blank lines get no indent. The placeholder ranges are
    /// recomputed.
    pub fn instantiate(&self, indent: &str, unit: &str) -> SnippetBody {
        let chars: Vec<char> = self.text.chars().collect();
        let mut text = String::new();
        let mut len = 0usize;
        // `map[i]` is where old char `i` lands (after any inserted indent).
        let mut map = Vec::with_capacity(chars.len() + 1);
        let mut line_start = false;
        for &c in &chars {
            if line_start && c != '\n' {
                text.push_str(indent);
                len += indent.chars().count();
            }
            map.push(len);
            line_start = c == '\n';
            if c == '\t' {
                text.push_str(unit);
                len += unit.chars().count();
            } else {
                text.push(c);
                len += 1;
            }
        }
        // A trailing newline gets no indent: nothing follows it.
        map.push(len);
        let placeholders = self
            .placeholders
            .iter()
            .map(|p| Placeholder {
                index: p.index,
                range: map[p.range.start]..map[p.range.end],
            })
            .collect();
        SnippetBody { text, placeholders }
    }
}

/// A named, expandable snippet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    /// The text that triggers it.
    pub prefix: String,
    /// One-line description shown next to it (may be empty).
    pub description: String,
    /// The parsed body.
    pub body: SnippetBody,
    /// Dialects it applies to; empty means all.
    pub dialects: Vec<Dialect>,
    /// `true` for the built-ins, `false` for the user's.
    pub builtin: bool,
}

impl Snippet {
    /// Whether the snippet is offered for dialect `d`: an empty list or
    /// [`Dialect::Generic`] mean all of them.
    pub fn applies_to(&self, d: Dialect) -> bool {
        self.dialects.is_empty() || d == Dialect::Generic || self.dialects.contains(&d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ph(index: u32, range: Range<usize>) -> Placeholder {
        Placeholder { index, range }
    }

    #[test]
    fn instantiate_indents_and_tabs() {
        let cte = builtins().into_iter().find(|s| s.prefix == "cte").unwrap();
        let out = cte.body.instantiate("  ", "    ");
        assert_eq!(
            out.text,
            "WITH name AS (\n      SELECT 1\n  )\n  SELECT *\n  FROM name;"
        );
        let word = |p: &Placeholder| -> String {
            out.text
                .chars()
                .skip(p.range.start)
                .take(p.range.len())
                .collect()
        };
        let all = |i: u32| -> Vec<&Placeholder> {
            out.placeholders.iter().filter(|p| p.index == i).collect()
        };
        assert_eq!(word(all(1)[0]), "name");
        assert_eq!(word(all(2)[0]), "SELECT 1");
        assert_eq!(word(all(3)[0]), "*");
        // The mirror of `$1` copies `name`, right after `FROM `; `$0` is last.
        let end = out.text.chars().count();
        assert_eq!(word(all(1)[1]), "name");
        assert_eq!(all(1)[1].range, end - 5..end - 1);
        assert_eq!(all(0)[0].range, end - 1..end - 1);
    }

    #[test]
    fn instantiate_does_not_indent_blank_lines() {
        let body = parse_body("a\n\nb\n").unwrap();
        let out = body.instantiate("  ", "    ");
        assert_eq!(out.text, "a\n\n  b\n");
    }

    #[test]
    fn instantiate_without_indent_keeps_ranges() {
        let body = parse_body("a ${1:b}\nc $0").unwrap();
        let out = body.instantiate("", "  ");
        assert_eq!(out, body);
        assert_eq!(out.placeholders[0], ph(1, 2..3));
    }

    #[test]
    fn applies_to_rules() {
        let mut s = builtins().remove(0);
        assert!(s.applies_to(Dialect::Mysql));
        s.dialects = vec![Dialect::Postgres];
        assert!(s.applies_to(Dialect::Postgres));
        assert!(s.applies_to(Dialect::Generic));
        assert!(!s.applies_to(Dialect::Sqlite));
    }
}
