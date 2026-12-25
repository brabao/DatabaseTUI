//! What the words of a `SELECT` of a MongoDB script are.

use super::{Token, TokenKind};
use crate::mongo::sql::words;

/// Makes names of the keywords in `toks`, the tokens of `src`, that the reader of a `SELECT` of
/// a MongoDB script reads as names: the ones it does not reserve (`key`, `values`), and any
/// word right after a dot (`msg.from`). The `BY` of `GROUP BY` and `ORDER BY` stays.
pub(super) fn unreserve(src: &str, toks: &mut [Token]) {
    let mut before: Option<Token> = None;
    for t in toks {
        if matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment) {
            continue;
        }
        if t.kind == TokenKind::Keyword {
            let word = &src[t.start..t.end];
            let last = before.map_or("", |b| &src[b.start..b.end]);
            let after_dot = last == "." && before.is_some_and(|b| b.end == t.start);
            let by = word.eq_ignore_ascii_case("BY")
                && ["GROUP", "ORDER"]
                    .iter()
                    .any(|w| last.eq_ignore_ascii_case(w));
            if after_dot || !(by || words::is_reserved(word)) {
                t.kind = TokenKind::Identifier;
            }
        }
        before = Some(*t);
    }
}
