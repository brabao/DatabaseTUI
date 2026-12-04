//! The last step of formatting: proof that only whitespace and keyword case
//! changed (design §6.6.4).
//!
//! The formatter re-lexes what it wrote and compares it with what it read:
//!
//! 1. the tokens other than whitespace are the same, in the same order, of the
//!    same kind and with the same text, except that a keyword's text is
//!    compared without ASCII case (so a name never changes case, and a word
//!    that stops being a keyword is a change);
//! 2. strings, comments and quoted names are therefore byte for byte the same;
//! 3. [`split_statements`](crate::sql::split_statements) finds as many
//!    statements in both, each with the same tokens other than comments.
//!    Comments are left out here because which statement a comment belongs
//!    to is an artifact of the splitter (a comment after `;` belongs to the
//!    next statement unless a blank line follows it), while rule 1 already
//!    holds every comment in its place among the tokens;
//! 4. no line comment swallowed a token, which rule 1 implies.

use std::ops::Range;

use crate::sql::{split_tokens, Token, TokenKind};
#[cfg(test)]
use crate::sql::{tokenize, Dialect};

/// Whether `after` is a formatting of `before`: the same tokens in the same
/// statements, changed only in whitespace and keyword case. (The formatter
/// itself calls [`verify_tokens`] with the tokens it already has.)
#[cfg(test)]
pub(crate) fn verify(before: &str, after: &str, dialect: Dialect) -> bool {
    verify_tokens(
        before,
        &tokenize(before, dialect),
        after,
        &tokenize(after, dialect),
    )
}

/// [`verify`] over tokens already lexed: `before` and `after` hold the
/// tokens of a part of `before_src` and of `after_src` (whitespace
/// included, with offsets into their texts), each a run of whole
/// statements.
pub(crate) fn verify_tokens(
    before_src: &str,
    before: &[Token],
    after_src: &str,
    after: &[Token],
) -> bool {
    let significant = |t: &&Token| t.kind != TokenKind::Whitespace;
    let same_sequence = before.iter().filter(significant).count()
        == after.iter().filter(significant).count()
        && before
            .iter()
            .filter(significant)
            .zip(after.iter().filter(significant))
            .all(|(a, b)| same_token(before_src, a, after_src, b));
    // With the sequences equal, the n-th code token is the same token on
    // both sides, so statements are compared by which code tokens they
    // span.
    same_sequence && statement_spans(before_src, before) == statement_spans(after_src, after)
}

/// Whether two tokens are equal: same kind and text, keywords without case.
fn same_token(a_src: &str, a: &Token, b_src: &str, b: &Token) -> bool {
    let (x, y) = (&a_src[a.start..a.end], &b_src[b.start..b.end]);
    a.kind == b.kind
        && if a.kind == TokenKind::Keyword {
            x.eq_ignore_ascii_case(y)
        } else {
            x == y
        }
}

/// The statements [`split_tokens`] finds, each as the ordinals of its first
/// and last code tokens (whitespace and comments not counted).
fn statement_spans(src: &str, tokens: &[Token]) -> Vec<Range<usize>> {
    let ranges = split_tokens(src, tokens);
    let mut spans = Vec::with_capacity(ranges.len());
    let mut code = tokens
        .iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .enumerate()
        .peekable();
    for r in ranges {
        while code.next_if(|(_, t)| t.start < r.start).is_some() {}
        let first = code.peek().map_or(usize::MAX, |(n, _)| *n);
        let mut last = first;
        while let Some((n, _)) = code.next_if(|(_, t)| t.end <= r.end) {
            last = n + 1;
        }
        spans.push(first..last);
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: Dialect = Dialect::Postgres;

    #[test]
    fn rejects_token_changes() {
        // Accepted: whitespace and keyword case only.
        assert!(verify("select a from t", "SELECT a\nFROM   t", D));
        assert!(verify("select a,b", "select\n\ta ,\n b", D));
        assert!(verify("select 1;select 2", "SELECT 1;\n\nSELECT 2", D));
        // A token replaced, swapped, joined or removed.
        assert!(!verify("select a from t", "select b from t", D));
        assert!(!verify("select a, b from t", "select b, a from t", D));
        assert!(!verify("select a b from t", "select ab from t", D));
        assert!(!verify("select a from t", "select from t", D));
        assert!(!verify("select a from t", "select a from t t", D));
        // The case of a name, a quoted name, a string or a comment.
        assert!(!verify("select a from t", "select A from t", D));
        assert!(!verify("select \"a\" from t", "select \"A\" from t", D));
        assert!(!verify("select 'a'", "select 'A'", D));
        assert!(!verify("select 1 -- c", "select 1 -- C", D));
        // `- -` glued into a comment that swallows the rest.
        assert!(!verify("select 1 - -1", "select 1 --1", D));
        assert!(!verify("select a - -b from t", "select a --b from t", D));
        // The number of statements.
        assert!(!verify("select 1\n\nselect 2", "select 1\nselect 2", D));
        assert!(!verify("select 1 select 2", "select 1\n\nselect 2", D));
        // Same tokens and count, but a statement boundary moved.
        assert!(!verify(
            "select 1\n\nselect 2 select 3",
            "select 1 select 2\n\nselect 3",
            D
        ));
        // A keyword compared without case only while it stays a keyword.
        assert!(verify("SELECT a", "select a", D));
        assert!(!verify("select a", "select_ a", D));
    }

    #[test]
    fn comments_may_change_statement_only_between_statements() {
        // A trailing comment after `;` that ends up before a blank line moves
        // from the next statement's range to no statement: allowed, since the
        // comments keep their place in the token sequence.
        assert!(verify(
            "select 1; -- one\nselect 2",
            "select 1; -- one\n\nselect 2",
            D
        ));
    }
}
