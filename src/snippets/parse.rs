//! Parser of snippet bodies.
//!
//! Syntax: `$N`, `${N}`, `${N:default}` (the default may hold nested
//! placeholders) and `$0`; `\$`, `\}` and `\\` are escapes. A `$` followed by
//! anything else is literal.

use std::collections::HashMap;
use std::ops::Range;

use super::{Placeholder, SnippetBody, SnippetError};
use crate::i18n::{tr, Msg};

/// Parses a snippet body into its expanded text and placeholders.
///
/// A mirror (a bare `$N` or `${N}` of an index that has a default somewhere)
/// expands to the plain text of the first occurrence with a default, which
/// may come later in the body; it holds no tab stops of its own. A mirror
/// inside its own default, and an index with no default at all, stay empty.
/// When the body has no `$0`, one is appended at the end of the text.
pub fn parse_body(src: &str) -> Result<SnippetBody, SnippetError> {
    // Pass 1 (mirrors empty) finds each index's primary text; pass 2 uses it.
    let first = run(src, HashMap::new())?;
    let mut primaries: HashMap<u32, Range<usize>> = HashMap::new();
    for (index, range) in &first.defaulted {
        let best = primaries.entry(*index).or_insert_with(|| range.clone());
        if (range.start, std::cmp::Reverse(range.end)) < (best.start, std::cmp::Reverse(best.end)) {
            *best = range.clone();
        }
    }
    let primaries = primaries
        .into_iter()
        .map(|(index, r)| {
            (
                index,
                first.text.chars().skip(r.start).take(r.len()).collect(),
            )
        })
        .collect();
    let p = run(src, primaries)?;
    let mut placeholders = p.placeholders;
    // Stable: equal starts keep the enclosing placeholder (the longer) first.
    placeholders.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then(b.range.end.cmp(&a.range.end))
    });
    if !placeholders.iter().any(|ph| ph.index == 0) {
        placeholders.push(Placeholder {
            index: 0,
            range: p.len..p.len,
        });
    }
    Ok(SnippetBody {
        text: p.text,
        placeholders,
    })
}

fn run(src: &str, primaries: HashMap<u32, String>) -> Result<Parser, SnippetError> {
    let mut p = Parser {
        chars: src.chars().collect(),
        pos: 0,
        line: 1,
        len: 0,
        text: String::new(),
        placeholders: Vec::new(),
        defaulted: Vec::new(),
        primaries,
    };
    p.sequence(None)?;
    Ok(p)
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    /// Chars written to `text` so far.
    len: usize,
    text: String,
    placeholders: Vec<Placeholder>,
    /// Every placeholder written with a `:default`, in the order they close.
    defaulted: Vec<(u32, Range<usize>)>,
    /// Plain text of each index's primary occurrence, for mirrors.
    primaries: HashMap<u32, String>,
}

impl Parser {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.pos + ahead).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        if c == '\n' || (c == '\r' && self.peek(0) != Some('\n')) {
            self.line += 1;
        }
        Some(c)
    }

    fn emit(&mut self, c: char) {
        self.text.push(c);
        self.len += 1;
    }

    /// A bare `$N` / `${N}`: a placeholder holding the primary's text, if any.
    fn mirror(&mut self, index: u32) {
        let at = self.len;
        if let Some(text) = self.primaries.get(&index).cloned() {
            text.chars().for_each(|c| self.emit(c));
        }
        self.placeholders.push(Placeholder {
            index,
            range: at..self.len,
        });
    }

    fn error(&self, line: usize, msg: Msg) -> SnippetError {
        SnippetError {
            line,
            message: tr(msg).to_string(),
        }
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.pos;
        while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
        }
        let digits: String = self.chars[start..self.pos].iter().collect();
        digits.parse().ok()
    }

    /// Parses until the end of the input, or, inside a default (`open` is the
    /// line of its `${`), until its closing `}`.
    fn sequence(&mut self, open: Option<usize>) -> Result<(), SnippetError> {
        while let Some(c) = self.peek(0) {
            match c {
                '}' if open.is_some() => {
                    self.bump();
                    return Ok(());
                }
                '\\' if matches!(self.peek(1), Some('$' | '}' | '\\')) => {
                    self.bump();
                    if let Some(escaped) = self.bump() {
                        self.emit(escaped);
                    }
                }
                '$' if self.peek(1).is_some_and(|d| d.is_ascii_digit()) => {
                    self.bump();
                    let index = self
                        .number()
                        .ok_or_else(|| self.error(self.line, Msg::SnippetBadPlaceholder))?;
                    self.mirror(index);
                }
                '$' if self.peek(1) == Some('{') => self.braced()?,
                '\r' => {
                    // `\r\n` and a lone `\r` are one `\n`, so that ranges
                    // match the text the editor will hold.
                    self.bump();
                    if self.peek(0) == Some('\n') {
                        self.bump();
                    }
                    self.emit('\n');
                }
                _ => {
                    self.bump();
                    self.emit(c);
                }
            }
        }
        match open {
            Some(line) => Err(self.error(line, Msg::SnippetUnclosed)),
            None => Ok(()),
        }
    }

    /// `${N}` or `${N:default}`, positioned at the `$`.
    fn braced(&mut self) -> Result<(), SnippetError> {
        let line = self.line;
        self.bump();
        self.bump();
        if !self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
            // `${` at the very end is an unclosed brace; anything else is not
            // a placeholder at all.
            let msg = if self.peek(0).is_none() {
                Msg::SnippetUnclosed
            } else {
                Msg::SnippetBadPlaceholder
            };
            return Err(self.error(line, msg));
        }
        let index = self
            .number()
            .ok_or_else(|| self.error(line, Msg::SnippetBadPlaceholder))?;
        match self.bump() {
            Some('}') => {
                self.mirror(index);
                Ok(())
            }
            Some(':') => {
                let start = self.len;
                self.sequence(Some(line))?;
                self.defaulted.push((index, start..self.len));
                self.placeholders.push(Placeholder {
                    index,
                    range: start..self.len,
                });
                Ok(())
            }
            Some(_) => Err(self.error(line, Msg::SnippetBadPlaceholder)),
            None => Err(self.error(line, Msg::SnippetUnclosed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snippets::Placeholder;

    fn ph(index: u32, range: std::ops::Range<usize>) -> Placeholder {
        Placeholder { index, range }
    }

    #[test]
    fn placeholders_and_defaults() {
        let b = parse_body("SELECT ${2:*} FROM ${1:t}$0").unwrap();
        assert_eq!(b.text, "SELECT * FROM t");
        assert_eq!(
            b.placeholders,
            vec![ph(2, 7..8), ph(1, 14..15), ph(0, 15..15)]
        );
    }

    #[test]
    fn bare_and_braced_numbers() {
        let b = parse_body("$1 ${2} $0").unwrap();
        assert_eq!(b.text, "  ");
        assert_eq!(b.placeholders, vec![ph(1, 0..0), ph(2, 1..1), ph(0, 2..2)]);
    }

    #[test]
    fn nested_and_mirrors() {
        let b = parse_body("${1:a ${2:b}} $1").unwrap();
        // The mirror copies the primary's plain text and holds no tab stops.
        assert_eq!(b.text, "a b a b");
        assert_eq!(
            b.placeholders,
            vec![ph(1, 0..3), ph(2, 2..3), ph(1, 4..7), ph(0, 7..7)]
        );
    }

    #[test]
    fn mirror_before_primary() {
        let b = parse_body("$1 ${1:x}").unwrap();
        assert_eq!(b.text, "x x");
        assert_eq!(b.placeholders, vec![ph(1, 0..1), ph(1, 2..3), ph(0, 3..3)]);
    }

    #[test]
    fn mirror_copies_by_chars() {
        let b = parse_body("${1:wörld} $1").unwrap();
        assert_eq!(b.text, "wörld wörld");
        assert_eq!(b.placeholders[1], ph(1, 6..11));
    }

    #[test]
    fn escapes_and_literal_dollar() {
        let b = parse_body("\\$1 costs $5 \\} $x \\\\ \\n").unwrap();
        assert_eq!(b.text, "$1 costs  } $x \\ \\n");
        assert_eq!(b.placeholders[0], ph(5, 9..9));
        assert_eq!(b.placeholders.len(), 2);
    }

    #[test]
    fn closing_brace_is_literal_at_top_level() {
        assert_eq!(parse_body("a } b").unwrap().text, "a } b");
    }

    #[test]
    fn unclosed_is_error_with_line() {
        let e = parse_body("a\n${1:b").unwrap_err();
        assert_eq!(e.line, 2);
        let e = parse_body("a\nb\n${").unwrap_err();
        assert_eq!(e.line, 3);
        let e = parse_body("${x}").unwrap_err();
        assert_eq!(e.line, 1);
    }

    #[test]
    fn implicit_final_position() {
        let b = parse_body("héllo ${1:wörld}").unwrap();
        assert_eq!(b.placeholders, vec![ph(1, 6..11), ph(0, 11..11)]);
        let b = parse_body("").unwrap();
        assert_eq!(b.placeholders, vec![ph(0, 0..0)]);
    }

    #[test]
    fn carriage_returns_normalise_to_newlines() {
        let b = parse_body("a\r\nb ${1:cd} e\rf").unwrap();
        assert_eq!(b.text, "a\nb cd e\nf");
        assert_eq!(b.placeholders, vec![ph(1, 4..6), ph(0, 10..10)]);
        let e = parse_body("a\r\nb\r${1:x").unwrap_err();
        assert_eq!(e.line, 3);
    }
}
