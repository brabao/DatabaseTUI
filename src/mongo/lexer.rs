//! Byte-oriented JavaScript lexer that never fails.
//!
//! It reads the JavaScript of mongosh-style scripts, tolerating whatever the
//! user is in the middle of typing: unterminated strings end at the end of
//! the line, unterminated comments and templates run to the end of the input.
//! The tokens cover the input without gaps.

use crate::lang::token::{Token, TokenKind};

/// Where the lexer stands at the end of a piece of source: between tokens,
/// or inside a token that the next piece continues.
///
/// [`tokenize_from`] returns the state at the end of its input and takes it
/// back to lex the text that follows, so a text can be lexed in pieces cut at
/// the start of a line (as the editor does). The state holds what crosses a
/// line: an open block comment, a string whose line ends in `\`, a template
/// literal (with the brace depth of each `${` open inside it), and whether the
/// next `/` divides or opens a regular expression.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LexState {
    mode: Mode,
    /// For each `${` that is open, the depth of `{` opened inside it.
    braces: Vec<usize>,
    /// Whether the last significant token ends an operand, so a `/` after it
    /// divides instead of opening a regular expression.
    divides: bool,
    /// Whether the last significant token is a `.` or `?.`, so the word that
    /// follows is a property name, whatever it spells.
    prev_dot: bool,
}

impl LexState {
    /// Returns whether the lexer is in top-level code: no comment, string,
    /// template or `${` open.
    pub fn is_normal(&self) -> bool {
        self.mode == Mode::Normal && self.braces.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    /// Code (inside a `${` when `braces` is not empty).
    #[default]
    Normal,
    /// Inside a `/* */` comment.
    BlockComment,
    /// Inside a `'` or `"` string continued past a `\` at the end of a line.
    Quoted(u8),
    /// Inside the text of a template literal.
    Template,
}

/// How the scan of a string or template body ended.
enum End {
    /// At the closing quote.
    Closed,
    /// At the end of the line (or input) with the string open.
    Open,
    /// At the end of the input right after an escaped line break.
    Escaped,
    /// Before a `${`.
    Subst,
}

fn is_keyword(w: &str) -> bool {
    matches!(
        w,
        "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "debugger"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "enum"
            | "export"
            | "extends"
            | "false"
            | "finally"
            | "for"
            | "function"
            | "if"
            | "import"
            | "in"
            | "instanceof"
            | "let"
            | "new"
            | "null"
            | "return"
            | "static"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "true"
            | "try"
            | "typeof"
            | "var"
            | "void"
            | "while"
            | "with"
            | "yield"
            | "undefined"
            | "NaN"
            | "Infinity"
            | "of"
            | "async"
            | "await"
    )
}

/// Reserved words after which a `/` still divides (they are operands).
fn is_operand_keyword(w: &str) -> bool {
    matches!(
        w,
        "this" | "super" | "true" | "false" | "null" | "undefined" | "NaN" | "Infinity"
    )
}

fn char_at(src: &str, i: usize) -> char {
    src[i..].chars().next().unwrap_or('\0')
}

fn is_ident_start(c: char) -> bool {
    c == '$' || c == '_' || c.is_alphabetic()
}

/// Whether `c` can continue a JavaScript identifier.
pub(crate) fn is_ident_part(c: char) -> bool {
    is_ident_start(c) || c.is_alphanumeric()
}

/// Operators by length, longest first, so the first match is the longest.
const OPERATORS: &[&str] = &[
    ">>>=", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "...", "==", "!=", "<=",
    ">=", "=>", "&&", "||", "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    "<<", ">>", "**", "+", "-", "*", "/", "%", "=", "<", ">", "!", "&", "|", "^", "~", "?",
];

/// The length of the operator at `i`, if there is one.
fn operator_len(src: &str, i: usize) -> Option<usize> {
    let rest = &src[i..];
    let op = OPERATORS.iter().find(|op| rest.starts_with(**op))?;
    // `a?.5:1` is a conditional, not an optional chain.
    if *op == "?." && rest.as_bytes().get(2).is_some_and(u8::is_ascii_digit) {
        return Some(1);
    }
    Some(op.len())
}

/// Scans the body of a `'` or `"` string from `i`, after the opening quote.
fn scan_quoted(src: &str, mut i: usize, quote: u8) -> (usize, End) {
    let b = src.as_bytes();
    while i < b.len() {
        match b[i] {
            b'\\' => {
                let Some(&next) = b.get(i + 1) else {
                    return (b.len(), End::Open);
                };
                i += 1;
                if next == b'\r' && b.get(i + 1) == Some(&b'\n') {
                    i += 2;
                } else if next == b'\n' {
                    i += 1;
                } else {
                    i += char_at(src, i).len_utf8();
                    continue;
                }
                if i >= b.len() {
                    return (i, End::Escaped);
                }
            }
            c if c == quote => return (i + 1, End::Closed),
            b'\n' | b'\r' => return (i, End::Open),
            _ => i += 1,
        }
    }
    (b.len(), End::Open)
}

/// Scans the text of a template literal from `i` up to the closing backtick
/// (included) or a `${` (excluded).
fn scan_template(src: &str, mut i: usize) -> (usize, End) {
    let b = src.as_bytes();
    while i < b.len() {
        match b[i] {
            b'\\' => {
                i += 1;
                if i < b.len() {
                    i += char_at(src, i).len_utf8();
                }
            }
            b'`' => return (i + 1, End::Closed),
            b'$' if b.get(i + 1) == Some(&b'{') => return (i, End::Subst),
            _ => i += 1,
        }
    }
    (b.len(), End::Open)
}

/// The end of a regular expression literal whose `/` is at `start`: past the
/// flags, or at the end of the line when it is not closed.
fn scan_regex(src: &str, start: usize) -> usize {
    let b = src.as_bytes();
    let (mut i, mut class) = (start + 1, false);
    while i < b.len() {
        match b[i] {
            b'\n' | b'\r' => return i,
            b'\\' => {
                i += 1;
                if i < b.len() && !matches!(b[i], b'\n' | b'\r') {
                    i += char_at(src, i).len_utf8();
                }
            }
            b'[' => {
                class = true;
                i += 1;
            }
            b']' => {
                class = false;
                i += 1;
            }
            b'/' if !class => {
                i += 1;
                while i < b.len() && is_ident_part(char_at(src, i)) {
                    i += char_at(src, i).len_utf8();
                }
                return i;
            }
            _ => i += 1,
        }
    }
    b.len()
}

/// The end of the number that starts at `i`.
fn scan_number(b: &[u8], mut i: usize) -> usize {
    let digits = |mut i: usize, hex: bool| {
        while i < b.len()
            && (b[i] == b'_' || (hex && b[i].is_ascii_hexdigit()) || b[i].is_ascii_digit())
        {
            i += 1;
        }
        i
    };
    if b[i] == b'0' && matches!(b.get(i + 1), Some(b'x' | b'X' | b'o' | b'O' | b'b' | b'B')) {
        i = digits(i + 2, true);
    } else {
        i = digits(i, false);
        if b.get(i) == Some(&b'.') && b.get(i + 1) != Some(&b'.') {
            i = digits(i + 1, false);
        }
        if matches!(b.get(i), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
            if b.get(i + 1 + sign).is_some_and(u8::is_ascii_digit) {
                i = digits(i + 1 + sign, false);
            }
        }
    }
    if b.get(i) == Some(&b'n') {
        i += 1;
    }
    i
}

/// Updates the open `${` substitutions of template literals for the punctuation token
/// `punct`, with `braces` holding, for each open `${`, the depth of `{` opened inside it:
/// `${` opens one, `{` and `}` nest inside the innermost one, and the `}` at its depth 0
/// closes it. Returns whether `punct` closed one (the template text goes on after it).
///
/// Only `{` and `}` count: a `)` or `]` never closes a `${`, whatever it closes.
pub(crate) fn track_substitutions(braces: &mut Vec<usize>, punct: &str) -> bool {
    match (punct, braces.last_mut()) {
        ("${", _) => braces.push(0),
        ("{", Some(depth)) => *depth += 1,
        ("}", Some(0)) => {
            braces.pop();
            return true;
        }
        ("}", Some(depth)) => *depth -= 1,
        _ => {}
    }
    false
}

/// Splits `src` into tokens, starting in top-level code. It never fails and
/// the tokens cover the whole input.
pub fn tokenize(src: &str) -> Vec<Token> {
    tokenize_from(src, LexState::default()).0
}

/// Splits `src` into tokens, starting in `state` (the state returned for the
/// text before it), and returns the state at its end. It never fails and the
/// tokens cover the whole input.
pub fn tokenize_from(src: &str, state: LexState) -> (Vec<Token>, LexState) {
    let b = src.as_bytes();
    let mut st = state;
    let mut toks: Vec<Token> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let kind;
        match st.mode {
            Mode::BlockComment => {
                kind = TokenKind::Comment;
                match src[i..].find("*/") {
                    Some(p) => {
                        i += p + 2;
                        st.mode = Mode::Normal;
                    }
                    None => i = b.len(),
                }
            }
            Mode::Quoted(q) => {
                kind = TokenKind::String;
                let (end, how) = scan_quoted(src, i, q);
                i = end;
                if !matches!(how, End::Escaped) {
                    st.mode = Mode::Normal;
                    st.divides = true;
                }
            }
            Mode::Template => {
                let (end, how) = scan_template(src, i);
                i = end;
                if matches!(how, End::Closed) {
                    st.mode = Mode::Normal;
                    st.divides = true;
                }
                if matches!(how, End::Subst) {
                    if end > start {
                        toks.push(Token {
                            kind: TokenKind::String,
                            start,
                            end,
                        });
                    }
                    toks.push(Token {
                        kind: TokenKind::Punct,
                        start: end,
                        end: end + 2,
                    });
                    i = end + 2;
                    st.mode = Mode::Normal;
                    track_substitutions(&mut st.braces, "${");
                    st.divides = false;
                    st.prev_dot = false;
                    continue;
                }
                kind = TokenKind::String;
            }
            Mode::Normal => {
                let c = char_at(src, i);
                let rest = &b[i..];
                if c.is_whitespace() {
                    kind = TokenKind::Whitespace;
                    while i < b.len() && char_at(src, i).is_whitespace() {
                        i += char_at(src, i).len_utf8();
                    }
                } else if rest.starts_with(b"//") {
                    kind = TokenKind::Comment;
                    while i < b.len() && !matches!(b[i], b'\n' | b'\r') {
                        i += 1;
                    }
                } else if rest.starts_with(b"/*") {
                    kind = TokenKind::Comment;
                    match src[i + 2..].find("*/") {
                        Some(p) => i += p + 4,
                        None => {
                            i = b.len();
                            st.mode = Mode::BlockComment;
                        }
                    }
                } else if c == '/' && !st.divides {
                    kind = TokenKind::String;
                    i = scan_regex(src, i);
                    st.divides = true;
                } else if c == '\'' || c == '"' {
                    kind = TokenKind::String;
                    let (end, how) = scan_quoted(src, i + 1, c as u8);
                    i = end;
                    if matches!(how, End::Escaped) {
                        st.mode = Mode::Quoted(c as u8);
                    }
                    st.divides = true;
                } else if c == '`' {
                    kind = TokenKind::String;
                    let (end, how) = scan_template(src, i + 1);
                    i = end;
                    match how {
                        End::Closed => st.divides = true,
                        _ => st.mode = Mode::Template,
                    }
                } else if c.is_ascii_digit()
                    || (c == '.' && rest.get(1).is_some_and(u8::is_ascii_digit))
                {
                    kind = TokenKind::Number;
                    i = scan_number(b, i);
                    st.divides = true;
                } else if is_ident_start(c) {
                    while i < b.len() && is_ident_part(char_at(src, i)) {
                        i += char_at(src, i).len_utf8();
                    }
                    let word = &src[start..i];
                    if is_keyword(word) && !st.prev_dot {
                        kind = TokenKind::Keyword;
                        st.divides = is_operand_keyword(word);
                    } else {
                        kind = TokenKind::Identifier;
                        st.divides = true;
                    }
                } else if c == ';' {
                    kind = TokenKind::Semicolon;
                    i += 1;
                    st.divides = false;
                } else if let Some(len) = operator_len(src, i) {
                    kind = TokenKind::Operator;
                    i += len;
                    st.divides = false;
                } else if matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | ',' | '.' | ':') {
                    kind = TokenKind::Punct;
                    i += 1;
                    if track_substitutions(&mut st.braces, &src[start..i]) {
                        // The `}` that closes a `${`: the template text goes
                        // on after it.
                        st.mode = Mode::Template;
                    }
                    st.divides = matches!(c, ')' | ']' | '}');
                } else {
                    kind = TokenKind::Unknown;
                    i += c.len_utf8();
                    st.divides = true;
                }
            }
        }
        if !matches!(kind, TokenKind::Whitespace | TokenKind::Comment) {
            st.prev_dot = kind != TokenKind::String && matches!(&src[start..i], "." | "?.");
        }
        toks.push(Token {
            kind,
            start,
            end: i,
        });
    }
    (toks, st)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::TokenKind::{self, *};

    fn kinds(src: &str) -> Vec<(TokenKind, &str)> {
        tokenize(src)
            .into_iter()
            .filter(|t| t.kind != Whitespace)
            .map(|t| (t.kind, &src[t.start..t.end]))
            .collect()
    }

    /// Lexes `src` line by line carrying the state, then merges tokens of the same kind
    /// that meet at a line start (what one token spanning lines looks like split).
    fn relex_by_lines(src: &str) -> Vec<Token> {
        let mut out: Vec<Token> = Vec::new();
        let (mut state, mut base) = (LexState::default(), 0);
        for line in src.split_inclusive('\n') {
            let (toks, next) = tokenize_from(line, state);
            for t in toks {
                let t = Token {
                    start: t.start + base,
                    end: t.end + base,
                    ..t
                };
                match out.last_mut() {
                    Some(p)
                        if p.kind == t.kind
                            && p.end == t.start
                            && t.start == base
                            && matches!(t.kind, Whitespace | String | Comment) =>
                    {
                        p.end = t.end
                    }
                    _ => out.push(t),
                }
            }
            state = next;
            base += line.len();
        }
        out
    }

    #[test]
    fn tokens_cover_the_input() {
        for src in [
            "db.c.find({a: 1})",
            "x = `a${b}c`",
            "/* open",
            "'open\nnext",
            "a / b",
            "é = 1",
            "",
        ] {
            let toks = tokenize(src);
            assert_eq!(toks.first().map_or(0, |t| t.start), 0, "{src:?}");
            assert_eq!(toks.last().map_or(0, |t| t.end), src.len(), "{src:?}");
            assert!(toks.windows(2).all(|w| w[0].end == w[1].start), "{src:?}");
        }
    }

    #[test]
    fn regex_or_division_by_the_previous_token() {
        assert_eq!(
            kinds("a / b / c"),
            [
                (Identifier, "a"),
                (Operator, "/"),
                (Identifier, "b"),
                (Operator, "/"),
                (Identifier, "c")
            ]
        );
        assert_eq!(
            kinds("x = /a\\/b[/]c/gi.test(s)")[2],
            (String, "/a\\/b[/]c/gi")
        );
        assert_eq!(kinds("f(/x/)")[2], (String, "/x/"));
        assert_eq!(kinds("return /x/")[1], (String, "/x/"));
        assert_eq!(kinds("(a) / 2")[3], (Operator, "/"));
        assert_eq!(kinds("a[0] / 2")[4], (Operator, "/"));
        assert_eq!(kinds("this / 2")[1], (Operator, "/"));
    }

    #[test]
    fn template_literal_with_nested_substitution() {
        assert_eq!(
            kinds("`a ${ `b ${c}` } d`"),
            [
                (String, "`a "),
                (Punct, "${"),
                (String, "`b "),
                (Punct, "${"),
                (Identifier, "c"),
                (Punct, "}"),
                (String, "`"),
                (Punct, "}"),
                (String, " d`"),
            ]
        );
        assert_eq!(
            kinds("`${ {a: 1}.a }`")[2..5],
            [(Punct, "{"), (Identifier, "a"), (Punct, ":")]
        );
    }

    #[test]
    fn words_numbers_strings_comments() {
        assert_eq!(
            kinds("const x = 0x1F + 1_000n + .5e-3 // c"),
            [
                (Keyword, "const"),
                (Identifier, "x"),
                (Operator, "="),
                (Number, "0x1F"),
                (Operator, "+"),
                (Number, "1_000n"),
                (Operator, "+"),
                (Number, ".5e-3"),
                (Comment, "// c"),
            ]
        );
        assert_eq!(
            kinds("a?.b ?? 'x\\'y'; $c"),
            [
                (Identifier, "a"),
                (Operator, "?."),
                (Identifier, "b"),
                (Operator, "??"),
                (String, "'x\\'y'"),
                (Semicolon, ";"),
                (Identifier, "$c"),
            ]
        );
        assert_eq!(
            kinds("/* a */ null"),
            [(Comment, "/* a */"), (Keyword, "null")]
        );
    }

    #[test]
    fn nan_and_infinity_are_operands() {
        let k = kinds("x = Infinity / 2; db.c.find()");
        assert_eq!(k[3], (Operator, "/"));
        assert_eq!(k[5], (Semicolon, ";"));
        assert_eq!(kinds("NaN / 2")[1], (Operator, "/"));
    }

    #[test]
    fn word_after_a_dot_is_a_property() {
        assert_eq!(
            kinds("doc.default / 2"),
            [
                (Identifier, "doc"),
                (Punct, "."),
                (Identifier, "default"),
                (Operator, "/"),
                (Number, "2")
            ]
        );
        assert_eq!(kinds("a.in")[2], (Identifier, "in"));
        assert_eq!(kinds("x?.delete")[2], (Identifier, "delete"));
        assert_eq!(kinds("x.\n  null")[2], (Identifier, "null"));
        assert_eq!(kinds("x. /* c */ new")[2], (Comment, "/* c */"));
        assert_eq!(kinds("x. /* c */ new")[3], (Identifier, "new"));
        assert_eq!(kinds("a.b new")[3], (Keyword, "new"));
        for src in ["doc.\ndefault / 2", "x?.\n  delete\n/2", "a.\n/* c\n*/ in"] {
            assert_eq!(relex_by_lines(src), tokenize(src), "{src:?}");
        }
    }

    #[test]
    fn every_prefix_is_covered_without_panics() {
        for src in [
            "db.c.find({nome: \"São Paulo 🚀\"}) // ação",
            "`${ \"}\" } é ${a}`",
            "x = /ç+/u.test('é')",
            "a = 1\r\nb = 'x\\\r\ny'\r\n/* é\r\n*/ `ü\r\n${é}`",
            "'a\\é' + `\\🚀` + 0x1é + 1.5e+é",
        ] {
            for end in (0..=src.len()).filter(|&e| src.is_char_boundary(e)) {
                let p = &src[..end];
                let toks = tokenize(p);
                assert_eq!(toks.first().map_or(0, |t| t.start), 0, "{p:?}");
                assert_eq!(toks.last().map_or(0, |t| t.end), p.len(), "{p:?}");
                assert!(toks.windows(2).all(|w| w[0].end == w[1].start), "{p:?}");
            }
        }
    }

    #[test]
    fn state_carries_across_lines() {
        for src in [
            "a /* x\ny */ b",
            "`one\ntwo ${x\n} three`",
            "s = 'a\\\nb'",
            "x = 1\n/2",
            "f(\n  /x/\n)",
            "db.c\n  .find({\n a: `x`\n })",
        ] {
            assert_eq!(relex_by_lines(src), tokenize(src), "{src:?}");
        }
        assert!(!tokenize_from("/* open", LexState::default()).1.is_normal());
        assert!(!tokenize_from("`a ${", LexState::default()).1.is_normal());
        assert!(tokenize_from("a = `x${y}z`", LexState::default())
            .1
            .is_normal());
    }
}
