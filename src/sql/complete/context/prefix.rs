//! The lexical side of the cursor: the identifier typed up to it, its
//! qualifier and whether it sits inside a string, comment or number.

use super::super::super::{tokenize, Dialect, Token, TokenKind};
use super::Prefix;

/// Where the cursor is, before any structure is known.
pub(super) struct Located {
    /// The cursor is inside a string, comment, number or operator.
    pub(super) inside: bool,
    pub(super) prefix: Prefix,
    /// Start byte of the identifier token being typed.
    pub(super) prefix_tok: Option<usize>,
    /// Start of the prefix including its qualifier: the structure seen
    /// before this byte decides the context.
    pub(super) anchor: usize,
}

impl Located {
    pub(super) fn nothing(cursor: usize) -> Located {
        Located {
            inside: true,
            prefix: empty_prefix(cursor),
            prefix_tok: None,
            anchor: cursor,
        }
    }
}

fn empty_prefix(cursor: usize) -> Prefix {
    Prefix {
        text: String::new(),
        quote: None,
        start: cursor,
        word_end: cursor,
        closed: false,
        qualifier: Vec::new(),
    }
}

/// Finds the prefix and its qualifier at `cursor`. `Err(split)` asks for the
/// statement to be lexed again with a break at `split`, where the name typed
/// in an open quote ends.
pub(super) fn locate(
    src: &str,
    toks: &[Token],
    cursor: usize,
    d: Dialect,
) -> Result<Located, usize> {
    let mut prefix = empty_prefix(cursor);
    let mut prefix_tok = None;
    // The token holding the cursor or ending at it.
    let idx = toks.partition_point(|t| t.end < cursor);
    let before = match toks.get(idx).filter(|t| t.start < cursor) {
        None => None,
        Some(t) => {
            let text = &src[t.start..t.end];
            match t.kind {
                TokenKind::Identifier | TokenKind::Keyword => {
                    prefix.text = src[t.start..cursor].to_string();
                    prefix.start = t.start;
                    prefix.word_end = t.end;
                    prefix_tok = Some(t.start);
                    idx.checked_sub(1)
                }
                TokenKind::QuotedIdentifier => {
                    // In a MongoDB script, where no name goes over lines, a quote
                    // that ends on another line is the one that opens the next name.
                    let closed =
                        quoted_closed(text) && !(d == Dialect::Mongodb && text.contains('\n'));
                    if !closed {
                        let end = ident_end(src, cursor);
                        if end < t.end {
                            return Err(end);
                        }
                    }
                    // The opening quote is an ASCII `"` or `` ` ``.
                    let quote = char::from(src.as_bytes()[t.start]);
                    let body_end = if closed && cursor == t.end {
                        t.end - 1
                    } else {
                        cursor
                    };
                    prefix.text = unescape(&src[t.start + 1..body_end], quote);
                    prefix.quote = Some(quote);
                    prefix.start = t.start;
                    prefix.word_end = t.end;
                    prefix.closed = closed;
                    prefix_tok = Some(t.start);
                    idx.checked_sub(1)
                }
                TokenKind::Whitespace => None,
                TokenKind::String if cursor == t.end && string_closed(text, d) => Some(idx),
                TokenKind::Comment if cursor == t.end && block_comment_closed(text, d) => Some(idx),
                TokenKind::String
                | TokenKind::Comment
                | TokenKind::Number
                | TokenKind::Parameter => {
                    return Ok(Located::nothing(cursor));
                }
                _ if cursor < t.end => return Ok(Located::nothing(cursor)),
                _ => Some(idx),
            }
        }
    };
    // The qualifier: `name.` pairs right before the prefix.
    let mut anchor = prefix.start;
    let mut k = before;
    while let Some(dot) = k {
        let t = toks[dot];
        if dot == 0 || t.kind != TokenKind::Punct || &src[t.start..t.end] != "." {
            break;
        }
        let name = toks[dot - 1];
        if !matches!(
            name.kind,
            TokenKind::Identifier | TokenKind::QuotedIdentifier | TokenKind::Keyword
        ) {
            break;
        }
        prefix.qualifier.push(ident_text(src, name));
        anchor = name.start;
        k = (dot - 1).checked_sub(1);
    }
    prefix.qualifier.reverse();
    Ok(Located {
        inside: false,
        prefix,
        prefix_tok,
        anchor,
    })
}

pub(super) fn tokenize_split(src: &str, split: usize, d: Dialect) -> Vec<Token> {
    let mut toks = tokenize(&src[..split], d);
    toks.extend(tokenize(&src[split..], d).into_iter().map(|t| Token {
        start: t.start + split,
        end: t.end + split,
        ..t
    }));
    toks
}

/// End of the identifier characters starting at `from` (always a char
/// boundary: it stops at an ASCII byte or the end).
fn ident_end(src: &str, from: usize) -> usize {
    let b = src.as_bytes();
    let mut i = from;
    while i < b.len()
        && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$' || b[i] >= 0x80)
    {
        i += 1;
    }
    i
}

/// The text of an identifier token, without quotes.
pub(super) fn ident_text(src: &str, t: Token) -> String {
    let text = &src[t.start..t.end];
    if t.kind != TokenKind::QuotedIdentifier {
        return text.to_string();
    }
    let quote = char::from(src.as_bytes()[t.start]);
    let body = if quoted_closed(text) {
        &text[1..text.len() - 1]
    } else {
        &text[1..]
    };
    unescape(body, quote)
}

/// Turns doubled quotes into one.
fn unescape(body: &str, quote: char) -> String {
    let mut doubled = String::with_capacity(2);
    doubled.push(quote);
    doubled.push(quote);
    body.replace(&doubled, &quote.to_string())
}

/// Whether the quoted run opening at `b[open]` closes exactly at the end of
/// `b` (the lexer's rules: a doubled quote escapes it; with `backslash`,
/// `\x` too).
fn quoted_run_closed(b: &[u8], open: usize, backslash: bool) -> bool {
    let Some(&q) = b.get(open) else {
        return false;
    };
    let mut i = open + 1;
    while i < b.len() {
        if backslash && b[i] == b'\\' {
            i += 2;
        } else if b[i] == q {
            if b.get(i + 1) == Some(&q) {
                i += 2;
            } else {
                return i + 1 == b.len();
            }
        } else {
            i += 1;
        }
    }
    false
}

fn quoted_closed(text: &str) -> bool {
    quoted_run_closed(text.as_bytes(), 0, false)
}

/// Whether a string token (as the lexer produced it) has its closing quote.
fn string_closed(text: &str, d: Dialect) -> bool {
    let b = text.as_bytes();
    match b.first() {
        Some(b'$') => {
            let Some(p) = text[1..].find('$') else {
                return false;
            };
            let tag = &text[..p + 2];
            text.len() >= 2 * tag.len() && text.ends_with(tag)
        }
        Some(b'e' | b'E') => quoted_run_closed(b, 1, true),
        _ => quoted_run_closed(b, 0, d == Dialect::Mysql),
    }
}

/// Whether a comment token is a block comment with its closing `*/`. Line
/// comments run to the end of the line, so the cursor at their end is in
/// them.
fn block_comment_closed(text: &str, d: Dialect) -> bool {
    let b = text.as_bytes();
    if !text.starts_with("/*") {
        return false;
    }
    if d != Dialect::Postgres {
        return b.len() >= 4 && text.ends_with("*/");
    }
    // PostgreSQL block comments nest.
    let mut depth = 0usize;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
            depth = depth.saturating_sub(1);
            i += 2;
            if depth == 0 {
                return i == b.len();
            }
        } else {
            i += 1;
        }
    }
    false
}
