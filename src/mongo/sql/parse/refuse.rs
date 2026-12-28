//! What to say of a token that does not fit where it is.

use crate::lang::token::{Token, TokenKind};

use super::super::error::{NameFault, SqlErrorKind, Wanted};
use super::super::{ast::Span, literal, words};
use super::{is_word, refusal_at, span, Parser, Refusal};

/// The operators of a `SELECT`.
const OPERATORS: &[&str] = &[
    "=", "<>", "!=", "<", "<=", ">", ">=", "+", "-", "*", "/", "%", "||",
];

/// The words and the signs that test a text with a regular expression.
const REGEXPS: &[&str] = &["REGEXP", "RLIKE", "SIMILAR", "~", "~*"];

impl Parser<'_> {
    /// The refusal of the next token, or of the end of the text, where `wanted`
    /// goes.
    pub(super) fn refuse(&self, wanted: Wanted) -> Refusal {
        let Some(t) = self.peek() else {
            return match self.open_comment {
                Some(at) => refusal_at(SqlErrorKind::UnclosedComment, at),
                None => refusal_at(SqlErrorKind::Unfinished(wanted), self.last_end()),
            };
        };
        let refusal = self.refuse_token(t, wanted);
        // On a line that goes on with the `SELECT`, the token is what is wrong.
        match self.script() {
            Some((script, true)) => script,
            _ => refusal,
        }
    }

    /// The refusal of `t`, the next token, by what it is.
    fn refuse_token(&self, t: Token, wanted: Wanted) -> Refusal {
        let text = self.text(t);
        let to = |end: usize| Span { end, ..span(t) };
        // The word glued to the token, as in `@x`.
        let next = self.peek_at(1);
        let glued = next.filter(|next| next.start == t.end && is_word(*next));
        let before = self.pos.checked_sub(1).map(|i| self.tokens[i]);
        let after_value = before.is_some_and(|t| self.ends_a_value(t));
        let after_name = before.is_some_and(|t| t.kind != TokenKind::Number) && after_value;
        let is_open = || literal::unquote(text).is_none();
        // `'D\'Avila'`.
        let quote = before.filter(|b| b.kind == TokenKind::String && b.end == t.start);
        if let Some(cut) = quote.filter(|b| self.text(*b).ends_with("\\'")) {
            return self.refusal(SqlErrorKind::EscapedQuote, span(cut));
        }
        let kind: fn(String) -> SqlErrorKind = match t.kind {
            TokenKind::Parameter => SqlErrorKind::Parameter,
            TokenKind::String if is_open() => SqlErrorKind::UnclosedText,
            TokenKind::QuotedIdentifier if is_open() => SqlErrorKind::UnclosedName,
            TokenKind::Number if text.starts_with('.') && after_name => SqlErrorKind::ArrayIndex,
            TokenKind::Punct if text == "[" && after_value => {
                let rest = &self.tokens[self.pos..];
                let close = rest.iter().find(|t| self.text(**t) == "]");
                let index = to(close.map_or(t.end, |close| close.end));
                return self.refusal(SqlErrorKind::ArrayIndex, index);
            }
            TokenKind::Punct if self.subquery_at(0) => {
                let select = next.map_or(t.start, |next| next.start);
                return refusal_at(SqlErrorKind::Subquery, select);
            }
            TokenKind::Operator if text == "::" => |_| SqlErrorKind::CastOperator,
            TokenKind::Operator => match glued {
                // `=:x` starts with one operator for the lexer, `=:`.
                Some(name) if text == "@" || text.ends_with(':') => {
                    let (start, end) = (t.end - 1, name.end);
                    return self.refusal(SqlErrorKind::Parameter, Span { start, end });
                }
                _ => return self.refuse_operator(t, wanted),
            },
            TokenKind::Unknown if text == "$" && glued.is_some() => {
                let name = to(glued.map_or(t.end, |name| name.end));
                return self.refusal(|p| SqlErrorKind::Name(p, NameFault::Dollar), name);
            }
            _ if is_word(t) => return self.refuse_word(t, wanted),
            _ => return self.unexpected(t, wanted),
        };
        self.refusal(kind, span(t))
    }

    fn unexpected(&self, t: Token, wanted: Wanted) -> Refusal {
        self.refusal(|p| SqlErrorKind::Unexpected(p, wanted), span(t))
    }

    fn refuse_operator(&self, t: Token, wanted: Wanted) -> Refusal {
        let text = self.text(t);
        if OPERATORS.contains(&text) {
            return self.unexpected(t, wanted);
        }
        // `!~` is two signs for the lexer.
        let after = self.peek_at(1).filter(|_| text == "!");
        let end = match after.filter(|next| next.start == t.end && self.text(*next) == "~") {
            Some(tilde) => tilde.end,
            None => t.end,
        };
        if REGEXPS.contains(&text) || end > t.end {
            return self.refusal(SqlErrorKind::Regexp, Span { end, ..span(t) });
        }
        if let Some(other) = words::elsewhere(text) {
            return self.instead(other, span(t));
        }
        let instead = match text {
            "==" => Some("="),
            "&&" => Some("AND"),
            "!" => Some("NOT"),
            "=>" => Some(">="),
            "=<" => Some("<="),
            _ => None,
        };
        self.refusal(|p| SqlErrorKind::Operator(p, instead), span(t))
    }

    /// The refusal of `span`, which other databases have, with the `other` to write here.
    pub(super) fn instead(&self, other: &str, span: Span) -> Refusal {
        self.refusal(|p| SqlErrorKind::Instead(p, other.into()), span)
    }

    /// The refusal of the word `t`, the next token.
    fn refuse_word(&self, t: Token, wanted: Wanted) -> Refusal {
        if let Err(odd) = self.check_word(t) {
            return odd;
        }
        // Here a word is no name.
        if matches!(wanted, Wanted::Comparison | Wanted::Either("IN", _)) {
            if self.at_any(REGEXPS) {
                return self.refusal(SqlErrorKind::Regexp, span(t));
            }
            if let Some(other) = words::elsewhere(self.text(t)) {
                return self.instead(other, span(t));
            }
        }
        let ends_select = wanted == Wanted::Clause;
        let locks = ["UPDATE", "SHARE", "NO", "KEY"].iter();
        let next = self.word_at(1);
        let kind: fn(String) -> SqlErrorKind = match self.text(t).to_ascii_uppercase().as_str() {
            word if words::is_reserved(word) && self.is_meant_as_a_name(wanted) => {
                SqlErrorKind::ReservedName
            }
            "UNION" | "INTERSECT" | "EXCEPT" => SqlErrorKind::SetOperation,
            "FETCH" if ends_select => |_| SqlErrorKind::Fetch,
            "FOR" if locks.clone().any(|w| w.eq_ignore_ascii_case(next)) => {
                let end = self.peek_at(1).map_or(t.end, |next| next.end);
                return self.refusal(SqlErrorKind::Lock, Span { end, ..span(t) });
            }
            "FROM" | "JOIN" | "INNER" | "LEFT" | "WHERE" | "GROUP" | "HAVING" | "ORDER"
            | "LIMIT" | "OFFSET"
                if ends_select =>
            {
                SqlErrorKind::ClauseOrder
            }
            _ => return self.unexpected(t, wanted),
        };
        self.refusal(kind, span(t))
    }

    /// Whether the next token, a reserved word where `wanted` goes, seems to be
    /// a name: a value or a name goes there, and what comes after it goes after
    /// one.
    fn is_meant_as_a_name(&self, wanted: Wanted) -> bool {
        let after = ["FROM", "AS", "ASC", "DESC"].iter();
        matches!(wanted, Wanted::Value | Wanted::Name | Wanted::Collection)
            && match self.peek_at(1) {
                None => true,
                Some(t) if t.kind == TokenKind::Punct => matches!(self.text(t), "," | "." | ")"),
                Some(t) if t.kind == TokenKind::Operator => self.text(t) != "*",
                Some(_) => after
                    .clone()
                    .any(|w| w.eq_ignore_ascii_case(self.word_at(1))),
            }
    }

    /// The refusal of the line of the next token when it does not start as SQL
    /// does, and seems to be JavaScript after a `SELECT` with no `;`. With it,
    /// whether the `SELECT` may have ended before that line.
    pub(super) fn script(&self) -> Option<(Refusal, bool)> {
        let first = (1..=self.pos).rev().find(|&i| self.starts_line(i))?;
        let (before, rest) = self.tokens.split_at(first);
        // Inside parentheses or a `CASE`, the `SELECT` cannot have ended.
        let (mut open, mut from, mut after_dot) = (0usize, false, false);
        for &t in before {
            match self.text(t).to_ascii_uppercase().as_str() {
                "(" => open += 1,
                ")" => open = open.saturating_sub(1),
                "CASE" if !after_dot => open += 1,
                "END" if !after_dot => open = open.saturating_sub(1),
                "FROM" => from = true,
                _ => {}
            }
            after_dot = self.text(t) == ".";
        }
        // Before the `FROM`, a line is a column with no `,` before it; `.from(x)`
        // is a method.
        let from_at = |i: usize| self.text(rest[i]).eq_ignore_ascii_case("FROM");
        let is_method = |i: usize| i > 0 && self.text(rest[i - 1]) == ".";
        let from_ahead = (0..rest.len()).any(|i| from_at(i) && !is_method(i));
        if open > 0 || (!from && from_ahead) {
            return None;
        }
        let may_end = match before {
            // `BY` is no reserved word: alone, it is a name.
            [.., clause, by] if self.is_group_or_order_by(*clause, *by) => false,
            [.., last] => self.ends_a_value(*last),
            [] => false,
        };
        let t = rest[0];
        let text = self.text(t);
        let is_sql = match t.kind {
            TokenKind::Punct => matches!(text, "," | ")") || text == "(" && !may_end,
            // `/` starts a regular expression, and `!` a negation.
            TokenKind::Operator => !text.starts_with(['/', '!']),
            TokenKind::Semicolon => true,
            _ if is_word(t) && words::continues_a_select(text) => {
                // `last = 3`, `first.x`, `desc(1)`, `for (…)`.
                let after = rest.get(1).map_or("", |t| self.text(*t));
                let is_code = after.starts_with(['=', '.', '['])
                    || after == "(" && !words::may_go_before_parenthesis(text);
                !(is_code && may_end)
            }
            _ => false,
        };
        if is_sql {
            return None;
        }
        let line_end = self.src[t.start..].find('\n');
        let line = Span {
            start: t.start,
            end: line_end.map_or(self.src.len(), |end| t.start + end),
        };
        let script = self.refusal(SqlErrorKind::Script, line);
        Some((script, may_end))
    }

    /// Whether `clause` and `by` are the words of a `GROUP BY` or an `ORDER BY`.
    fn is_group_or_order_by(&self, clause: Token, by: Token) -> bool {
        let is = |t: Token, word: &str| self.text(t).eq_ignore_ascii_case(word);
        is(by, "BY") && (is(clause, "GROUP") || is(clause, "ORDER"))
    }

    /// Whether a value, a name or a clause may end with `t`.
    fn ends_a_value(&self, t: Token) -> bool {
        let text = self.text(t);
        let ends = ["NULL", "TRUE", "FALSE", "END"].iter();
        match t.kind {
            TokenKind::Punct => text == ")",
            TokenKind::Operator => false,
            _ if is_word(t) => {
                !words::is_reserved(text) || ends.clone().any(|w| w.eq_ignore_ascii_case(text))
            }
            _ => true,
        }
    }
}
