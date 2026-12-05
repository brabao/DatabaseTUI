//! Keyword phrases: runs of words whose case changes together (design
//! §6.9).
//!
//! The keyword case option applies to the tokens the lexer marks as
//! keywords. Some keywords are written with words the lexer reads as names
//! (`TIME`, `MODE`, `TRUE`), because those words are also common column
//! names. Inside one of the phrases below they are keywords too, so
//! `timestamp with time zone` becomes `timestamp WITH TIME ZONE` and not
//! `timestamp WITH time ZONE`. Outside a phrase such a word is a name, and
//! a name never changes case.
//!
//! A phrase is recognized by its sequence of code tokens, without case:
//! each word is a keyword or an unquoted name with the phrase's text, and
//! comments between them do not count. A word in a name position (next to
//! a `.`, a function name, a table…) breaks the phrase. Both the formatter
//! ([`super::structure`]) and the guard ([`super::guard`]) use [`mark`],
//! each with its own idea of a name position: the guard's is meant to be
//! narrower, so that every phrase the formatter recases is one the guard
//! accepts (where it is not, the guard refuses the statement, which then
//! stays as it was; see `guard::phrase_words`). In both, no phrase of more
//! than one word starts right after a comma.
//!
//! # Adding a phrase
//!
//! Append its words, uppercase, to [`PHRASES`]. A phrase made only of lexer
//! keywords changes nothing (keywords already change case) and is listed
//! for completeness. Prefer whole phrases over single words: a lone word
//! here (`TRUE`) changes case wherever it is not in a name position. The
//! formatter's tests (`phrase_keyword_case`, `phrase_words_as_names_keep_case`)
//! show what each phrase does.

use std::sync::OnceLock;

/// The keyword phrases, each a sequence of uppercase words.
pub(crate) const PHRASES: &[&[&str]] = &[
    // Time zones (PostgreSQL types and the `AT TIME ZONE` operator).
    &["WITH", "TIME", "ZONE"],
    &["WITHOUT", "TIME", "ZONE"],
    &["AT", "TIME", "ZONE"],
    &["AT", "LOCAL"],
    // MySQL's locking read.
    &["LOCK", "IN", "SHARE", "MODE"],
    // Window frames: `ROWS | RANGE | GROUPS BETWEEN … AND …` and their
    // bounds and exclusions.
    // (`GROUPS BETWEEN` alone could be a column named `groups` in a
    // `BETWEEN` predicate, so the bound is part of the phrase.)
    &["ROWS", "BETWEEN"],
    &["RANGE", "BETWEEN"],
    &["GROUPS", "BETWEEN", "UNBOUNDED"],
    &["GROUPS", "BETWEEN", "CURRENT", "ROW"],
    &["GROUPS", "UNBOUNDED"],
    &["GROUPS", "CURRENT", "ROW"],
    &["UNBOUNDED", "PRECEDING"],
    &["UNBOUNDED", "FOLLOWING"],
    &["CURRENT", "ROW"],
    &["EXCLUDE", "CURRENT", "ROW"],
    &["EXCLUDE", "GROUP"],
    &["EXCLUDE", "TIES"],
    &["EXCLUDE", "NO", "OTHERS"],
    // Ordering of nulls.
    &["NULLS", "FIRST"],
    &["NULLS", "LAST"],
    // Comparisons.
    &["IS", "DISTINCT", "FROM"],
    &["IS", "NOT", "DISTINCT", "FROM"],
    &["IS", "UNKNOWN"],
    &["IS", "NOT", "UNKNOWN"],
    // Boolean literals in expressions.
    &["TRUE"],
    &["FALSE"],
];

/// Whether some phrase holds the word `word` (any case). Runs for many
/// names, so it searches a sorted list of the phrases' words, built once.
pub(crate) fn may_hold(word: &str) -> bool {
    static WORDS: OnceLock<Vec<&'static str>> = OnceLock::new();
    let words = WORDS.get_or_init(|| {
        let mut all: Vec<&'static str> = PHRASES.iter().flat_map(|p| p.iter().copied()).collect();
        all.sort_unstable();
        all.dedup();
        all
    });
    let upper = || word.bytes().map(|b| b.to_ascii_uppercase());
    words.binary_search_by(|w| w.bytes().cmp(upper())).is_ok()
}

/// Marks the code words that belong to a phrase.
///
/// `words` holds the code tokens of a text in order (comments left out):
/// `Some(text)` for a word that may be part of a phrase (a keyword or an
/// unquoted name, not in a name position), `Some(",")` for a comma and
/// `None` for any other token. No phrase crosses a comma or a `None`, and
/// no phrase of more than one word starts right after a comma: what follows
/// a comma starts a list item, such as a table of a `FROM` list
/// (`FROM t1, exclude ties` names a table `exclude`), never the middle of
/// an expression a phrase belongs to. Returns, for each one, whether a
/// phrase holds it. Every match counts, overlapping ones too, so a word
/// that some phrase holds is marked whatever other phrases do around it.
pub(crate) fn mark(words: &[Option<&str>]) -> Vec<bool> {
    let mut marked = vec![false; words.len()];
    for start in 0..words.len() {
        let Some(first) = words[start] else {
            continue;
        };
        let after_comma = start > 0 && words[start - 1] == Some(",");
        for phrase in PHRASES {
            if !phrase[0].eq_ignore_ascii_case(first) || (after_comma && phrase.len() > 1) {
                continue;
            }
            let matches = phrase.len() <= words.len() - start
                && phrase
                    .iter()
                    .zip(&words[start..])
                    .all(|(p, w)| w.is_some_and(|w| p.eq_ignore_ascii_case(w)));
            if matches {
                marked[start..start + phrase.len()].fill(true);
            }
        }
    }
    marked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrases_are_uppercase_words() {
        for p in PHRASES {
            assert!(!p.is_empty());
            for w in *p {
                assert!(
                    !w.is_empty() && w.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'),
                    "{w}"
                );
            }
        }
    }

    #[test]
    fn may_hold_finds_every_word() {
        for p in PHRASES {
            for w in *p {
                assert!(may_hold(w) && may_hold(&w.to_ascii_lowercase()), "{w}");
            }
        }
        for w in ["timezone", "x", "", "modes"] {
            assert!(!may_hold(w), "{w}");
        }
    }

    #[test]
    fn marks_whole_matches_only() {
        fn w(s: &str) -> Vec<Option<&str>> {
            s.split(' ').map(|x| (x != "_").then_some(x)).collect()
        }
        assert_eq!(
            mark(&w("a with Time zone b")),
            [false, true, true, true, false]
        );
        // A word that is not part of one breaks the phrase.
        assert_eq!(mark(&w("with time _ zone")), [false; 4]);
        assert_eq!(mark(&w("time zone")), [false; 2]);
        // At the end of the text.
        assert_eq!(mark(&w("x at time")), [false; 3]);
        // Overlapping matches.
        assert_eq!(
            mark(&w("is not distinct from true")),
            [true, true, true, true, true]
        );
        // No phrase of more than one word starts right after a comma; a
        // one-word phrase does.
        assert_eq!(mark(&w("t , exclude ties , at local")), [false; 7]);
        assert_eq!(mark(&w("a , true")), [false, false, true]);
        assert_eq!(
            mark(&w("a nulls first , b")),
            [false, true, true, false, false]
        );
        assert_eq!(mark(&w("")), [false]);
        assert!(mark(&[]).is_empty());
    }
}
