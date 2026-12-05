//! The last step of formatting: proof that only whitespace and keyword case
//! changed (design §6.6.4).
//!
//! The formatter re-lexes what it wrote and compares it with what it read:
//!
//! 1. the tokens other than whitespace are the same, in the same order, of the
//!    same kind and with the same text, except that a keyword's text, and
//!    that of a name inside a keyword phrase of the input
//!    ([`phrases`] module: `TIME` of `WITH TIME ZONE`, `TRUE`), is
//!    compared without ASCII case (so a name outside a phrase never changes
//!    case, and a word that stops being a keyword is a change). A word next
//!    to a `.`, a name before `(` and a name right after `AS`, `FROM`,
//!    `JOIN`, `STRAIGHT_JOIN` (not a `SELECT` modifier), `INTO`, `UPDATE`
//!    or `TABLE` is in no phrase here, and no phrase of more than one word
//!    starts right after a `,` (a table of a `FROM t1, …` list). Any lexer
//!    keyword still may change case anywhere: the formatter alone keeps a
//!    table named like a keyword (`FROM t1, nulls`) as it was;
//! 2. strings, comments and quoted names are therefore byte for byte the same;
//! 3. [`split_statements`](crate::sql::split_statements) finds as many
//!    statements in both, each with the same tokens other than comments.
//!    Comments are left out here because which statement a comment belongs
//!    to is an artifact of the splitter (a comment after `;` belongs to the
//!    next statement unless a blank line follows it), while rule 1 already
//!    holds every comment in its place among the tokens;
//! 4. no line comment swallowed a token, which rule 1 implies.

use std::ops::Range;

use super::phrases;
use super::structure::SELECT_MODIFIERS;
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
    // Which tokens a phrase holds is only needed when a name changed case,
    // which is rare: it is worked out then, once.
    let mut phrase: Option<Vec<bool>> = None;
    let same_sequence = before.iter().filter(significant).count()
        == after.iter().filter(significant).count()
        && before
            .iter()
            .filter(significant)
            .zip(after.iter().filter(significant))
            .enumerate()
            .all(
                |(k, (a, b))| match same_token(before_src, a, after_src, b) {
                    Same::Yes => true,
                    Same::No => false,
                    Same::NameCase => phrase.get_or_insert_with(|| {
                        let code: Vec<&Token> = before.iter().filter(significant).collect();
                        phrase_words(before_src, &code)
                    })[k],
                },
            );
    // With the sequences equal, the n-th code token is the same token on
    // both sides, so statements are compared by which code tokens they
    // span.
    same_sequence && statement_spans(before_src, before) == statement_spans(after_src, after)
}

/// How two tokens compare.
enum Same {
    /// Same kind and text (a keyword's without case).
    Yes,
    /// An unquoted name whose case changed: equal only inside a phrase.
    NameCase,
    /// Different.
    No,
}

/// Compares two tokens: same kind and text, keywords without case.
fn same_token(a_src: &str, a: &Token, b_src: &str, b: &Token) -> Same {
    let (x, y) = (&a_src[a.start..a.end], &b_src[b.start..b.end]);
    if a.kind != b.kind {
        Same::No
    } else if x == y || (a.kind == TokenKind::Keyword && x.eq_ignore_ascii_case(y)) {
        Same::Yes
    } else if a.kind == TokenKind::Identifier && x.eq_ignore_ascii_case(y) {
        Same::NameCase
    } else {
        Same::No
    }
}

/// For each of `tokens` (none of them whitespace), whether a keyword phrase
/// holds it, outside the name positions of the module's rule 1.
///
/// Those name positions are meant to be among the formatter's, so that the
/// guard accepts every phrase the formatter recases. They are not strictly
/// so: the guard takes the word after `FROM`, `UPDATE`… for a name without
/// asking whether that keyword is itself a name or part of another clause
/// (`t.from at local`, `x AS from at local`, `FOR UPDATE`, where the
/// formatter sees no table position). In such text
/// a phrase the formatter recased is refused, and the statement is left as
/// it was: a refusal, never a wrong result.
fn phrase_words(src: &str, tokens: &[&Token]) -> Vec<bool> {
    let text = |t: &Token| &src[t.start..t.end];
    let code: Vec<usize> = (0..tokens.len())
        .filter(|&i| tokens[i].kind != TokenKind::Comment)
        .collect();
    let punct = |k: Option<&usize>, p: &str| {
        k.is_some_and(|&i| tokens[i].kind == TokenKind::Punct && text(tokens[i]) == p)
    };
    let is_word = |k: Option<&usize>, kinds: &[TokenKind], set: &[&str]| {
        k.is_some_and(|&i| {
            kinds.contains(&tokens[i].kind)
                && set.iter().any(|w| text(tokens[i]).eq_ignore_ascii_case(w))
        })
    };
    let keyword = |k: Option<&usize>, set: &[&str]| is_word(k, &[TokenKind::Keyword], set);
    let words: Vec<Option<&str>> = code
        .iter()
        .enumerate()
        .map(|(k, &i)| {
            let t = tokens[i];
            if t.kind == TokenKind::Punct && text(t) == "," {
                return Some(",");
            }
            if !matches!(t.kind, TokenKind::Keyword | TokenKind::Identifier) {
                return None;
            }
            let (prev, next) = (k.checked_sub(1).and_then(|p| code.get(p)), code.get(k + 1));
            let before_prev = k.checked_sub(2).and_then(|p| code.get(p));
            let dotted = punct(prev, ".") || punct(next, ".");
            // `STRAIGHT_JOIN` (a name to the lexer) joins a table, unless it
            // is a modifier of MySQL's `SELECT` list.
            let word_kinds = [TokenKind::Keyword, TokenKind::Identifier];
            let straight_join = is_word(prev, &[TokenKind::Identifier], &["STRAIGHT_JOIN"])
                && !is_word(before_prev, &word_kinds, &["SELECT"])
                && !is_word(before_prev, &word_kinds, SELECT_MODIFIERS);
            let named = t.kind == TokenKind::Identifier
                && (punct(next, "(")
                    || keyword(prev, &["AS", "JOIN", "INTO", "UPDATE", "TABLE"])
                    || (keyword(prev, &["FROM"]) && !keyword(before_prev, &["DISTINCT"]))
                    || straight_join);
            (!dotted && !named).then(|| text(t))
        })
        .collect();
    let mut out = vec![false; tokens.len()];
    for (&i, m) in code.iter().zip(phrases::mark(&words)) {
        out[i] = m;
    }
    out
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
