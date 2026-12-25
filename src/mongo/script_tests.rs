//! The lexer and the splitter of MongoDB scripts together: what each text of a
//! list is read as, and that a text with SQL among the JavaScript is read as its
//! pieces are, each by the functions of its language.

use std::fmt::Write;
use std::ops::Range;

use super::lexer::{is_unfinished, track_substitutions};
use super::sql::{self, opens_select, Kind};
use super::starts::tests::{Rng, FRAGMENTS, NESTING};
use super::{split_statements, tokenize, tokenize_from, LexState};
use crate::lang::token::{Token, TokenKind};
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

/// Where the first `--` comment of `src` starts, by its `tokens` up to there: a
/// `--` with a blank, a `-` or nothing after it, where a statement may start
/// (outside every bracket, with no code before it, or none after a line
/// break that leaves the line above complete). It is found again here, and any
/// other `--` that is a comment fails.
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
        let may_start =
            || last.is_none_or(|l| broken && !is_unfinished(l.kind, &src[l.start..l.end]));
        match t.kind {
            TokenKind::Operator | TokenKind::Comment if text.starts_with("--") => {
                if outside && blank(&src[t.start + 2..]) && may_start() {
                    return Some(t.start);
                }
                assert_eq!(t.kind, TokenKind::Operator, "{text:?} of {src:?}");
                (last, broken) = (Some(*t), false);
            }
            TokenKind::Comment => {}
            TokenKind::Whitespace => broken |= text.contains('\n'),
            TokenKind::Semicolon if outside => last = None,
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

/// Each text of [`CORPUS`] with its tokens and, below, its statements and a hash of how the
/// texts are read that end in the middle of it, as while it is typed: the ones without
/// SQL, which `select ` alone is. The snapshot
/// was made with the lexer and the splitter from before they knew SQL: a script
/// without SQL is still read that way.
#[test]
fn what_a_script_is_read_as() {
    let mut all = String::new();
    for src in CORPUS {
        write_reading(&mut all, src, &tokenize(src), &split_statements(src));
        let mut starts = String::new();
        for (end, _) in src.char_indices() {
            let start = &src[..end];
            let (tokens, statements) = (tokenize(start), split_statements(start));
            let is_select = |s| opens_select(start, first_code(&tokens, s));
            if !statements.iter().any(is_select) && first_dash_comment(start, &tokens).is_none() {
                write_reading(&mut starts, start, &tokens, &statements);
            }
        }
        // FNV-1a: the same on every version of Rust.
        let hash = starts.bytes().fold(0xcbf2_9ce4_8422_2325, |hash: u64, b| {
            (hash ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        writeln!(all, "  cut short: {hash:016x}\n").unwrap();
    }
    insta::assert_snapshot!(all);
}

fn write_reading(out: &mut String, src: &str, tokens: &[Token], statements: &[Range<usize>]) {
    writeln!(out, "{src:?}").unwrap();
    let mut end = 0;
    for t in tokens {
        // The tokens cover the text, so their lengths say where each one is.
        assert_eq!(t.start, end, "{src:?}");
        end = t.end;
        if t.kind == TokenKind::Whitespace {
            write!(out, "  {:?}", &src[t.start..t.end]).unwrap();
        } else {
            write!(out, "  {:?} {:?}", t.kind, &src[t.start..t.end]).unwrap();
        }
    }
    assert_eq!(end, src.len(), "{src:?}");
    out.push('\n');
    for r in statements {
        writeln!(out, "  = {:?}", &src[r.clone()]).unwrap();
    }
}

/// The tokens of `src` and its statements, each with whether it is a
/// `SELECT`, read a piece at a time: the script up to a `SELECT` or a `--`
/// comment alone, as a text that ends there; the `SELECT` with the functions
/// of a SQL tab; and what is after either as a new script.
fn by_pieces(src: &str) -> (Vec<Token>, Vec<(Range<usize>, bool)>) {
    let mut out: (Vec<Token>, Vec<(Range<usize>, bool)>) = Default::default();
    let mut from = 0;
    while from < src.len() {
        let rest = &src[from..];
        // Where the first `SELECT` starts, with the comments before it, and its word.
        let all = tokenize(rest);
        let select = split_statements(rest).into_iter().find_map(|s| {
            let word = first_code(&all, &s);
            opens_select(rest, word).then_some((s.start, word))
        });
        let script = &rest[..select.map_or(rest.len(), |(_, word)| word)];
        let tokens = tokenize(script);
        let comment = first_dash_comment(script, &tokens);
        let script = &script[..comment.unwrap_or(script.len())];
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
        for &t in tokens.iter().filter(|t| t.end <= script.len()) {
            add(t, 0);
        }
        let before = split_statements(script).into_iter();
        out.1
            .extend(before.map(|r| (from + r.start..from + r.end, false)));
        if let Some(at) = comment {
            let end = rest[at..].find(['\n', '\r']).map_or(rest.len(), |p| at + p);
            let kind = TokenKind::Comment;
            let start = at;
            add(Token { kind, start, end }, 0);
            from += end;
            continue;
        }
        let Some((start, word)) = select else {
            break;
        };
        let sql = &rest[word..];
        let tokens = crate::sql::tokenize(sql, Dialect::Mongodb);
        let mut end = sql.len();
        for &t in &tokens {
            add(t, word);
            let blank_line =
                t.kind == TokenKind::Whitespace && sql[t.start..t.end].matches('\n').count() >= 2;
            if blank_line || t.kind == TokenKind::Semicolon {
                end = t.end;
                break;
            }
        }
        let first = &crate::sql::split_statements(sql, Dialect::Mongodb)[0];
        out.1.push((from + start..from + word + first.end, true));
        from += word + end;
    }
    out
}

/// The tokens of `src` lexed line by line, as the editor does.
fn by_lines(src: &str) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let (mut state, mut base) = (LexState::default(), 0);
    for line in src.split_inclusive('\n') {
        let open = !state.is_normal();
        let (tokens, next) = tokenize_from(line, state);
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
    for i in 0..60_000 {
        let src = match i % 3 {
            0 => text(&mut rng, &[FRAGMENTS, FRAGMENTS, NESTING, WORDS]),
            _ => text(&mut rng, &[FRAGMENTS, NESTING, SQL, SQL, SQL]),
        };
        let (tokens, statements) = by_pieces(&src);
        assert_eq!(tokenize(&src), tokens, "{src:?}");
        assert_eq!(by_lines(&src), tokens, "by lines: {src:?}");
        let ranges: Vec<_> = statements.iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(split_statements(&src), ranges, "{src:?}");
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
            let word = first_code(&tokens, &r) - r.start;
            let statement = &src[r];
            // The word alone, or with comments only, is a name.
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
