//! Which lexer keywords are reserved: words that open or join clauses and
//! never name a column, a table or a CTE.
//!
//! The lexer marks every word of its list as a keyword
//! ([`TokenKind::Keyword`](super::TokenKind::Keyword)), but most of them
//! (`KEY`, `FIRST`, `NEXT`, `ROWS`, `ZONE`, `CURRENT`…) are also common
//! column names. Where a name is expected, the completion analyzer and the
//! formatter read a keyword that is not reserved as a name; a reserved one
//! keeps its keyword role there (`SELECT from FROM t` is never a column
//! named `from`).
//!
//! The list is conservative: it holds only the words that would make a
//! name ambiguous with the structure of a statement. Adding a word makes it
//! stop being a name in those positions.

/// Reserved keywords, uppercase and sorted (binary-searched). Each one is a
/// lexer keyword (a test checks it).
const RESERVED: &[&str] = &[
    "ALL",
    "ALTER",
    "AND",
    "AS",
    "BETWEEN",
    "BY",
    "CASE",
    "CREATE",
    "CROSS",
    "DELETE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "END",
    "EXCEPT",
    "EXISTS",
    "FROM",
    "FULL",
    "GROUP",
    "HAVING",
    "IN",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NATURAL",
    "NOT",
    "NULL",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "RETURNING",
    "RIGHT",
    "SELECT",
    "SET",
    "TABLE",
    "THEN",
    "UNION",
    "UPDATE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "WITH",
];

/// Whether `word` (any case) is a reserved keyword: one that is never read
/// as a name where a name is expected.
pub fn is_reserved(word: &str) -> bool {
    let upper = || word.bytes().map(|b| b.to_ascii_uppercase());
    RESERVED
        .binary_search_by(|k| k.bytes().cmp(upper()))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_words_are_sorted_lexer_keywords() {
        assert!(RESERVED.windows(2).all(|w| w[0] < w[1]));
        for w in RESERVED {
            assert!(super::super::is_keyword(w), "{w} is not a lexer keyword");
        }
    }

    #[test]
    fn lookup_ignores_case() {
        for w in ["select", "From", "WHERE", "with", "null"] {
            assert!(is_reserved(w), "{w}");
        }
        for w in [
            "next", "skip", "first", "key", "rows", "zone", "current", "x", "",
        ] {
            assert!(!is_reserved(w), "{w}");
        }
    }
}
