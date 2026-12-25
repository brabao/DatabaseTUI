//! The lexer and the splitter of MongoDB scripts as they were before they knew
//! SQL (test only), copied as they stood: a script without SQL is still read
//! exactly this way, and what is around a `SELECT` too. The properties at the
//! end check it.
//!
//! The copy is here only while SQL is being added: the last task of that stage
//! (Task 10) replaces it by a snapshot of the tokens and statements.

use std::ops::Range;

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
struct LexState {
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
fn is_ident_part(c: char) -> bool {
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
fn track_substitutions(braces: &mut Vec<usize>, punct: &str) -> bool {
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
fn tokenize_from(src: &str, state: LexState) -> (Vec<Token>, LexState) {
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

/// Splits `src` into statements.
///
/// A statement ends at a `;` or at a line break outside every bracket, unless
/// the line is obviously unfinished (it ends in an operator, `.` or `,`) or
/// the next one continues it (it starts with `.`, `?.`, an operator, `,`, a
/// closing bracket, `:`, `else`, `catch` or `finally`); a `;` followed by
/// `else`, `catch` or `finally` does not end it either
/// (`if (x) f(); else g()`). Neither does one followed by the `while` of a
/// `do`: a `while` after a `;` or a line break continues the statement when
/// the statement holds a `do` outside every bracket that no `while` has closed
/// yet (`do f(); while (x)`); without one, `a(); while (x) {}` is two
/// statements. Nor does a statement end inside the `${ }` of a template, as the lexer reads
/// it: only `{` and `}` count there, so a stray `)` or `]` that closes past the `${` (code
/// that cannot run) does not end the substitution, and the text runs as one statement up
/// to past the `}` that does, where the error is reported. Ranges are byte ranges
/// without surrounding whitespace and without the `;`, and start at the
/// first token of code (or at a comment before it on the same line); segments holding only
/// comments are dropped.
///
/// Known limitation: `if (x)\n  f()` without braces is two statements.
pub fn split_statements(src: &str) -> Vec<Range<usize>> {
    let tokens = tokenize(src);
    let mut out = Vec::new();
    let mut span: Option<(usize, usize)> = None;
    let mut has_code = false;
    let mut depth = 0usize;
    // Start of a comment that precedes the code on its own line.
    let mut lead: Option<usize> = None;
    // Last significant token (not whitespace, not comment) of the segment.
    let mut last: Option<Token> = None;
    // The `do` keywords outside every bracket of the segment still without their `while`.
    let mut open_do = 0usize;
    // The `${` open, as the lexer counts them: a statement never ends inside one, even
    // where a stray `)` or `]` has brought `depth` back to 0.
    let mut substitutions = Vec::new();
    for (i, &t) in tokens.iter().enumerate() {
        let text = &src[t.start..t.end];
        let mut flush = false;
        // The next token of code.
        let next = || {
            tokens[i + 1..]
                .iter()
                .find(|n| !matches!(n.kind, TokenKind::Whitespace | TokenKind::Comment))
        };
        match t.kind {
            TokenKind::Whitespace => {
                if text.contains('\n') {
                    lead = None;
                }
                if depth == 0 && substitutions.is_empty() && has_code && text.contains('\n') {
                    flush = !last.is_some_and(|l| continues(src, l))
                        && !next().is_some_and(|n| continued_by(src, *n, open_do));
                }
            }
            TokenKind::Semicolon if depth == 0 && substitutions.is_empty() => {
                flush = !next().is_some_and(|n| is_clause(src, *n, open_do));
            }
            _ => {
                if t.kind == TokenKind::Punct {
                    track_substitutions(&mut substitutions, text);
                }
                match (t.kind, text) {
                    (TokenKind::Punct, "(" | "[" | "{" | "${") => depth += 1,
                    (TokenKind::Punct, ")" | "]" | "}") => depth = depth.saturating_sub(1),
                    (TokenKind::Keyword, "do") if depth == 0 => open_do += 1,
                    (TokenKind::Keyword, "while") if depth == 0 => {
                        open_do = open_do.saturating_sub(1);
                    }
                    _ => {}
                }
                has_code |= t.kind != TokenKind::Comment;
                if t.kind != TokenKind::Comment {
                    last = Some(t);
                }
                if t.kind == TokenKind::Comment && span.is_none() {
                    lead.get_or_insert(t.start);
                } else {
                    let start = span.map_or_else(|| lead.unwrap_or(t.start), |(s, _)| s);
                    span = Some((start, t.end));
                }
            }
        }
        if flush {
            if let (Some((s, e)), true) = (span, has_code) {
                out.push(s..e);
            }
            span = None;
            has_code = false;
            last = None;
            lead = None;
            open_do = 0;
        }
    }
    if let (Some((s, e)), true) = (span, has_code) {
        out.push(s..e);
    }
    out
}

/// Whether a line ending in `t` is unfinished.
fn continues(src: &str, t: Token) -> bool {
    let text = &src[t.start..t.end];
    match t.kind {
        TokenKind::Operator => !matches!(text, "++" | "--"),
        TokenKind::Punct => matches!(text, "." | "," | ":"),
        _ => false,
    }
}

/// Whether a line starting with `t` continues the previous one, with
/// `open_do` the `do` keywords of the statement still without their `while`.
fn continued_by(src: &str, t: Token, open_do: usize) -> bool {
    let text = &src[t.start..t.end];
    match t.kind {
        TokenKind::Operator => true,
        TokenKind::Punct => matches!(text, "." | "," | ")" | "]" | "}" | ":"),
        _ => is_clause(src, t, open_do),
    }
}

/// Whether `t` is `else`, `catch` or `finally`, or `while` when `open_do` (the
/// `do` keywords of the statement still without their `while`) is not zero:
/// the clause that continues the statement before it, past a line break or a
/// `;`.
fn is_clause(src: &str, t: Token, open_do: usize) -> bool {
    matches!(t.kind, TokenKind::Keyword | TokenKind::Identifier)
        && match &src[t.start..t.end] {
            "else" | "catch" | "finally" => true,
            "while" => open_do > 0,
            _ => false,
        }
}

mod properties {
    use super::super::sql::{self, opens_select, Kind};
    use super::super::starts::tests::{Rng, FRAGMENTS, NESTING};
    use super::*;
    use crate::sql::Dialect;

    /// The texts of the lexer's and the splitter's tests, and of the scripts
    /// of `tests/mongo_flow.rs`.
    const CORPUS: &[&str] = &[
        "db.c.find({a: 1})",
        "x = `a${b}c`",
        "/* open",
        "'open\nnext",
        "é = 1",
        "",
        "a / b / c",
        "x = /a\\/b[/]c/gi.test(s)",
        "f(/x/)\nreturn /x/\n(a) / 2; a[0] / 2; this / 2",
        "`a ${ `b ${c}` } d`\n`${ {a: 1}.a }`",
        "const x = 0x1F + 1_000n + .5e-3 // c",
        "a?.b ?? 'x\\'y'; $c\n/* a */ null",
        "x = Infinity / 2; db.c.find(); NaN / 2",
        "doc.default / 2; a.in; x?.delete\nx.\n  null\nx. /* c */ new\na.b new",
        "x?.\n  delete\n/2\na.\n/* c\n*/ in",
        "db.c.find({nome: \"São Paulo 🚀\"}) // ação",
        "`${ \"}\" } é ${a}`\nx = /ç+/u.test('é')",
        "a = 1\r\nb = 'x\\\r\ny'\r\n/* é\r\n*/ `ü\r\n${é}`",
        "'a\\é' + `\\🚀` + 0x1é + 1.5e+é",
        "a /* x\ny */ b\n`one\ntwo ${x\n} three`\ns = 'a\\\nb'\nx = 1\n/2\nf(\n  /x/\n)",
        "db.c\n  .find({\n a: `x`\n })",
        "x = 1; y = 2\n\nz",
        "const x =\n  db.c.countDocuments()\nx\na\n  + b\na?.\nb\nx = c\n  ? 1\n  : 2",
        "if (a) {\n  b()\n}\nelse {\n  c()\n}\ntry {\n f()\n}\ncatch (e) {\n}\nfinally {\n}",
        "if (x) print(1);\n// two\nelse print(2)\ntry { f() }; finally { g() }; elsewhere()",
        "do f(); while (x)\ndo { a(); while (z) {} } while (x); while (y) {}\na.do(); while (x) {}",
        "print('a;b')\n// c; d\nprint(`x\n;y`)\n/a;b/.test(s)\n/* x;\n y */ f()",
        "x = `a ${b)\nc}`\nd\n`${f(]\n;g}` ; h",
        "db.c.find({s: `${'x'}`})",
        "{ db.c.insertOne({_id: 1000}); db.c.find() }",
        "for (let i = 0; i < 3; i++) db.c.insertOne({_id: i})",
        "db.d.insertMany([{_id: 1}, {_id: 2}])\ndb.c.countDocuments()",
        "{ for (let i = 0; i < 99; i++) print('n' + i); db.c.insertOne({}); throw 1 }",
        "use loja; show dbs\nit",
        // The two words, as names and where no statement starts.
        "const s = select\nFROM",
        "f(\nselect 1\n)",
        "a +\nselect b",
        "`${\nselect 1}`; x = [\nselect b\n]",
        "select = 1; select.x\nselect(x); select => 1\nselect, b\nselect ? a : b",
        "with (o) {}; with(o) { f() }\nwith\n(o) {}",
        "select in o; select instanceof O\nselect [0]; select + 1; select++",
        "db.select\nx.with; {select: 1}; selected x",
        // A `/` after an operand that is a keyword.
        "null / 2 / 3; x = null / y\ntrue /",
        // A `\r` alone, which ends a comment and a string but no statement.
        "a()\rb()\r\rc()",
        "// c\rb(); /x/\r/ y // d\r\n'e\rf'",
        // Blanks that are not ASCII.
        "a\u{a0}+\u{3000}b\u{2028}c()\n\u{feff}d()\u{2003}\n\u{a0}.e()",
        "select\u{a0}* 2; select \u{a0}= 1\nselect\u{2028}(x)",
        // Two dashes that are an operator.
        "i--\n--i; --i\n--(i)",
        "f(\n-- i\n); [\n--\ni]; `${\n-- i}`",
        "a =\n-- i\nb,\n--\ni",
        "a() -- b\nc() /* d */ -- e",
    ];

    /// The words that may open a `SELECT`, with and without what makes them a
    /// name, among JavaScript.
    const WORDS: &[&str] = &[
        "select",
        "SELECT",
        "with",
        "select = 1",
        "select.x",
        "select(x)",
        "with (o) {}",
        "\nselect\n",
        "\n(",
        "; select in o",
        ".select",
        " ",
        "null /",
        "\r",
        "// c\r",
        "// c",
        "\u{a0}",
        "\u{2028}",
        "\u{3000}",
        "--",
        "--i",
        "i--\n",
        "-- i",
        "(\n-- i\n",
        "+\n--\n",
        "---",
        "a ---b",
    ];

    /// What the texts with SQL are made of, besides JavaScript.
    const SQL: &[&str] = &[
        "SELECT * FROM a",
        "\nselect ",
        ";select 'it''s; \"' ",
        "SELECT",
        "\nWITH x AS (",
        "SELECT `a;b`, \"c\nd\" FROM e",
        "\nSELECT (\n",
        " -- ; '\n",
        "--",
        "/* ;\n\n */",
        "'",
        "''",
        "\"",
        "\n\n",
        "\n \t\r\n",
        "\u{a0}",
        ";",
        "\n",
        "= 1",
        "WHERE a = ${b} AND c <> :d",
        "db.c.find()",
        "else",
        "/x/",
        "\n-- c; 'd\n",
        "; -- `e\n",
        "--\n",
        "-- ",
        "\n--i",
        "\n---",
        "; ---- 'g",
        "\n.f()",
        "+\n",
        "(\n",
        ")",
    ];

    /// A text of up to 12 pieces, each from one of `lists`.
    fn text(rng: &mut Rng, lists: &[&[&'static str]]) -> String {
        (0..=rng.below(12))
            .map(|_| {
                let list = lists[rng.below(lists.len())];
                list[rng.below(list.len())]
            })
            .collect()
    }

    fn is_code(t: &Token) -> bool {
        !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment)
    }

    /// Where the first token of code of `statement` starts.
    fn first_code(tokens: &[Token], statement: &Range<usize>) -> usize {
        tokens
            .iter()
            .find(|t| t.start >= statement.start && is_code(t))
            .expect("a statement has code")
            .start
    }

    /// Where the first `--` comment of `src` starts, by its old `tokens`: a
    /// `--` with a blank, a `-` or nothing after it, where a statement may start
    /// (outside every bracket, with no code before it, or none after a line
    /// break that leaves the line above complete). It was an operator.
    ///
    /// It and [`with_line_breaks`] are what is read in another way without a
    /// `SELECT`.
    fn first_dash_comment(src: &str, tokens: &[Token]) -> Option<usize> {
        let (mut depth, mut substitutions) = (0usize, Vec::new());
        // The last code of the statement, and whether a line break came after.
        let mut last: Option<Token> = None;
        let mut broken = false;
        for t in tokens {
            let text = &src[t.start..t.end];
            let outside = depth == 0 && substitutions.is_empty();
            let blank = |after: &str| {
                let next = after.chars().next();
                next.is_none_or(|c| c == '-' || c.is_whitespace())
            };
            match t.kind {
                TokenKind::Comment => {}
                TokenKind::Whitespace => broken |= text.contains('\n'),
                TokenKind::Semicolon if outside => last = None,
                TokenKind::Operator
                    if outside
                        && text == "--"
                        && blank(&src[t.end..])
                        && last.is_none_or(|l| broken && !continues(src, l)) =>
                {
                    return Some(t.start);
                }
                _ => {
                    if t.kind == TokenKind::Punct {
                        track_substitutions(&mut substitutions, text);
                        match text {
                            "(" | "[" | "{" | "${" => depth += 1,
                            ")" | "]" | "}" => depth = depth.saturating_sub(1),
                            _ => {}
                        }
                    }
                    (last, broken) = (Some(*t), false);
                }
            }
        }
        None
    }

    /// `src`, with each U+2028 and U+2029 that a `//` comment used to hold
    /// written as a line break that ended it already, of the same length: the
    /// comment ends there now, as it does for the engine.
    fn with_line_breaks(src: &str) -> String {
        let mut out = src.to_string();
        loop {
            let held = tokenize(&out).into_iter().find_map(|t| {
                let text = &out[t.start..t.end];
                let comment = t.kind == TokenKind::Comment && text.starts_with("//");
                let at = text.find(['\u{2028}', '\u{2029}']).filter(|_| comment)?;
                Some(t.start + at)
            });
            match held {
                Some(at) => out.replace_range(at..at + '\u{2028}'.len_utf8(), "\r  "),
                None => return out,
            }
        }
    }

    #[test]
    fn a_script_without_sql_is_read_as_before() {
        let check = |src: &str| {
            // A byte order mark is now a blank, as this one, which is as long.
            let old = with_line_breaks(&src.replace('\u{feff}', "\u{3000}"));
            let (tokens, statements) = (tokenize(&old), split_statements(&old));
            let sql = statements
                .iter()
                .any(|s| opens_select(&old, first_code(&tokens, s)))
                || first_dash_comment(&old, &tokens).is_some();
            if !sql {
                assert_eq!(crate::mongo::tokenize(src), tokens, "{src:?}");
                assert_eq!(crate::mongo::split_statements(src), statements, "{src:?}");
            }
            !sql
        };
        for src in CORPUS {
            assert!(check(src), "SQL in {src:?}");
            // Unfinished too.
            for (end, _) in src.char_indices() {
                check(&src[..end]);
            }
        }
        let mut rng = Rng(0x5851_f42d_4c95_7f2d);
        let mut checked = 0;
        while checked < 20_000 {
            let src = text(&mut rng, &[FRAGMENTS, FRAGMENTS, NESTING, WORDS]);
            checked += usize::from(check(&src));
        }
    }

    /// The tokens of `src` and its statements, each with whether it is a
    /// `SELECT`, read a piece at a time: the script up to a `SELECT` or a `--`
    /// comment as before, as if it ended there; the `SELECT` with the
    /// functions of a SQL tab; and what is after either as a new script.
    fn by_pieces(src: &str) -> (Vec<Token>, Vec<(Range<usize>, bool)>) {
        let mut out: (Vec<Token>, Vec<(Range<usize>, bool)>) = Default::default();
        let mut from = 0;
        while from < src.len() {
            let rest = &src[from..];
            let (tokens, statements) = (tokenize(rest), split_statements(rest));
            let select = statements
                .iter()
                .position(|s| opens_select(rest, first_code(&tokens, s)));
            let word = select.map_or(rest.len(), |n| first_code(&tokens, &statements[n]));
            let comment = first_dash_comment(rest, &tokens).filter(|&at| at < word);
            let mut add = |t: Token, base: usize| {
                let t = Token {
                    kind: t.kind,
                    start: from + base + t.start,
                    end: from + base + t.end,
                };
                match out.0.last_mut() {
                    // A blank line, and blanks only JavaScript knows.
                    Some(last)
                        if last.kind == t.kind
                            && t.kind == TokenKind::Whitespace
                            && last.end == t.start =>
                    {
                        last.end = t.end;
                    }
                    _ => out.0.push(t),
                }
            };
            for &t in tokens.iter().filter(|t| t.end <= comment.unwrap_or(word)) {
                add(t, 0);
            }
            if let Some(at) = comment {
                let end = rest[at..].find(['\n', '\r']).map_or(rest.len(), |p| at + p);
                let kind = TokenKind::Comment;
                add(
                    Token {
                        kind,
                        start: at,
                        end,
                    },
                    0,
                );
                let before = split_statements(&rest[..at]);
                let shift = |r: Range<usize>| from + r.start..from + r.end;
                out.1.extend(before.into_iter().map(|r| (shift(r), false)));
                from += end;
                continue;
            }
            let before = &statements[..select.unwrap_or(statements.len())];
            let shift = |r: &Range<usize>| from + r.start..from + r.end;
            out.1.extend(before.iter().map(|r| (shift(r), false)));
            let Some(n) = select else {
                break;
            };
            let sql = &rest[word..];
            let tokens = crate::sql::tokenize(sql, Dialect::Mongodb);
            let mut end = sql.len();
            for &t in &tokens {
                add(t, word);
                let blank_line = t.kind == TokenKind::Whitespace
                    && sql[t.start..t.end].matches('\n').count() >= 2;
                if blank_line || t.kind == TokenKind::Semicolon {
                    end = t.end;
                    break;
                }
            }
            let first = &crate::sql::split_statements(sql, Dialect::Mongodb)[0];
            let start = from + statements[n].start;
            out.1.push((start..from + word + first.end, true));
            from += word + end;
        }
        out
    }

    /// The tokens of `src` lexed line by line, as the editor does.
    fn by_lines(src: &str) -> Vec<Token> {
        let mut out: Vec<Token> = Vec::new();
        let (mut state, mut base) = (crate::mongo::LexState::default(), 0);
        for line in src.split_inclusive('\n') {
            let open = !state.is_normal();
            let (tokens, next) = crate::mongo::tokenize_from(line, state);
            for (i, t) in tokens.into_iter().enumerate() {
                let goes_on = i == 0 && (open || t.kind == TokenKind::Whitespace);
                match out.last_mut() {
                    Some(last) if goes_on && last.kind == t.kind => last.end = base + t.end,
                    _ => out.push(Token {
                        kind: t.kind,
                        start: base + t.start,
                        end: base + t.end,
                    }),
                }
            }
            state = next;
            base += line.len();
        }
        out
    }

    #[test]
    fn the_lexer_the_splitter_and_kind_agree_on_sql() {
        let mut rng = Rng(0x1405_7b7e_f767_814f);
        let (mut selects, mut comments) = (0, 0);
        for _ in 0..40_000 {
            let src = text(&mut rng, &[FRAGMENTS, NESTING, SQL, SQL, SQL]);
            let (tokens, statements) = by_pieces(&src);
            assert_eq!(crate::mongo::tokenize(&src), tokens, "{src:?}");
            assert_eq!(by_lines(&src), tokens, "by lines: {src:?}");
            let ranges: Vec<_> = statements.iter().map(|(r, _)| r.clone()).collect();
            assert_eq!(crate::mongo::split_statements(&src), ranges, "{src:?}");
            for t in tokens.iter().filter(|t| t.kind == TokenKind::Comment) {
                // In no statement, but for the ones of a `SELECT`.
                if src[t.start..].starts_with("--") {
                    let in_script = |(r, select): &(Range<usize>, bool)| {
                        !select && r.start < t.end && t.start < r.end
                    };
                    assert!(!statements.iter().any(in_script), "{src:?}");
                    comments += 1;
                }
            }
            for (r, select) in statements {
                selects += usize::from(select);
                let statement = &src[r];
                // The word alone, or with comments only, is a name.
                let word = first_code(&tokenize(statement), &(0..statement.len()));
                let sql = crate::sql::tokenize(&statement[word..], Dialect::Mongodb);
                let alone = sql.iter().filter(|t| is_code(t)).count() == 1;
                let kind = sql::kind(statement);
                let is_select = kind == Kind::Select;
                let is_script = kind == Kind::Script;
                assert!(
                    is_script || ranges.len() > 1 || sql::may_be_sql(&src),
                    "{src:?}"
                );
                assert_eq!(is_select, select && !alone, "{statement:?} of {src:?}");
            }
        }
        assert!(selects > 5_000, "{selects}");
        assert!(comments > 5_000, "{comments}");
    }
}
