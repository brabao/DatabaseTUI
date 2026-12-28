//! Where the analysis of a MongoDB script may start: statement starts kept
//! across edits, so that autocomplete reads only the cursor's statement
//! instead of lexing the whole buffer on every key (plan 2b, decision 24).

use crate::lang::token::TokenKind;

use super::sql::line_end;
use super::{split_statements, tokenize};

/// How many bytes past the end of a token the lexer may read to end it (a
/// UTF-8 char, `?.` followed by a digit, `1.` followed by a digit...), with
/// room to spare.
const LOOKAHEAD: usize = 8;

/// The statement starts found in the text an editor tab last analyzed.
///
/// [`split_statements`] is a forward scan that decides where a statement
/// ends by looking at most one token of code past it (the first token of the
/// next statement). So a start stays a start of any text that keeps the same
/// bytes up to the end of that token, and a few past it that the lexer may
/// read to end it: there the lexer is in top-level code (no comment, string,
/// template or `${` substitution is open: a statement never ends inside one,
/// and the splitter counts a substitution open until the `}` that closes it,
/// as the lexer does, whatever `)` or `]` comes first) and the splitter starts
/// afresh, as it does at the start of a text. Each start is kept with that
/// length, the prefix it needs.
///
/// Whether a statement that starts with `select` or `with` is SQL, and so
/// where it ends, depends on the whole line of that word
/// (see [`super::sql`]): its start and every later
/// one need the text up to the end of that line.
///
/// A `--` comment between statements ends the one before it, and the lexer and
/// the splitter start afresh after it too.
#[derive(Debug, Default, Clone)]
pub struct StatementStarts {
    /// The text the starts were found in.
    text: String,
    /// `(start, needs)`: the byte where a statement starts and the length of
    /// the prefix it depends on, in order.
    starts: Vec<(usize, usize)>,
}

impl StatementStarts {
    /// The byte of `text` from which reading up to byte `cut` (a char
    /// boundary) gives the same statements as reading `text` from its
    /// beginning: the last statement start at or before `cut` that the text
    /// before `cut` settles (`0` when none does).
    ///
    /// The starts kept from the last call that `text` did not change are
    /// reused: the first byte that differs (a common-prefix compare) drops
    /// the starts that depend on it, and only the text between the last
    /// start left and `cut` is split again. After an edit near the cursor
    /// that is the cursor's statement; after an edit far before it, or with
    /// nothing kept, the text is split from its beginning up to `cut`, once.
    pub fn window_start(&mut self, text: &str, cut: usize) -> usize {
        let same = common_prefix(self.text.as_bytes(), text.as_bytes());
        self.starts.retain(|&(_, needs)| needs <= same);
        let settled = |&(start, needs): &(usize, usize)| start <= cut && needs <= cut;
        let base_at = self.starts.iter().rposition(settled);
        // What the base depends on, the starts after it depend on too.
        let (base, base_needs) = base_at.map_or((0, 0), |i| self.starts[i]);
        self.starts.truncate(base_at.unwrap_or(0));
        // The line of `cut` whole, as `opens_select` asks for.
        self.starts.extend(
            starts_of(&text[base..line_end(text, cut)])
                .into_iter()
                .map(|(start, needs)| (base + start, base_needs.max(base + needs)))
                .filter(|&(_, needs)| needs <= cut),
        );
        self.text.clear();
        self.text.push_str(text);
        self.starts
            .iter()
            .rev()
            .find(|s| settled(s))
            .map_or(0, |&(start, _)| start)
    }
}

/// The statement starts of `src`, each with the prefix it needs (see
/// [`StatementStarts`]): the end of its first token of code plus
/// [`LOOKAHEAD`], and the end of the line of the last `select` or `with` that
/// started a statement.
fn starts_of(src: &str) -> Vec<(usize, usize)> {
    let tokens = tokenize(src);
    let mut at = 0;
    let mut decided = 0;
    split_statements(src)
        .into_iter()
        .filter_map(|r| {
            at += tokens[at..].partition_point(|t| t.start < r.start);
            let first = tokens[at..]
                .iter()
                .find(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))?;
            let word = &src[first.start..first.end];
            let maybe_sql = ["select", "with"]
                .iter()
                .any(|w| word.eq_ignore_ascii_case(w));
            // A line may hold many of them.
            if maybe_sql && first.start >= decided {
                decided = line_end(src, first.start);
            }
            Some((r.start, decided.max(first.end + LOOKAHEAD)))
        })
        .collect()
}

/// The length of the longest common prefix of `a` and `b`, compared a block
/// at a time.
fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    const BLOCK: usize = 256;
    let n = a.len().min(b.len());
    let mut i = 0;
    while i + BLOCK <= n && a[i..i + BLOCK] == b[i..i + BLOCK] {
        i += BLOCK;
    }
    while i < n && a[i] == b[i] {
        i += 1;
    }
    i
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::mongo::complete::{analyze, Context};

    /// The window start from scratch: the last start of the whole text's
    /// split that the text before `cut` settles.
    fn from_scratch(text: &str, cut: usize) -> usize {
        starts_of(text)
            .into_iter()
            .filter(|&(start, needs)| start <= cut && needs <= cut)
            .map(|(start, _)| start)
            .next_back()
            .unwrap_or(0)
    }

    /// `analyze` from `from`, its offsets moved back into `text`.
    fn analyze_from(text: &str, from: usize, cut: usize) -> Context {
        let mut c = analyze(&text[from..], cut - from);
        c.start += from;
        c.word_end += from;
        c
    }

    /// Every char boundary of `text`.
    fn cuts(text: &str) -> Vec<usize> {
        (0..=text.len())
            .filter(|&i| text.is_char_boundary(i))
            .collect()
    }

    /// Checks the cut `cut` of `text` against a split from scratch.
    fn check(starts: &mut StatementStarts, text: &str, cut: usize, what: &str) {
        let got = starts.window_start(text, cut);
        assert_eq!(
            got,
            from_scratch(text, cut),
            "{what}: window start at {cut} of {text:?}"
        );
        assert_eq!(
            analyze_from(text, got, cut),
            analyze(text, cut),
            "{what}: context at {cut} of {text:?}"
        );
    }

    const SCRIPT: &str = "// pedidos é ☕\n\
        db.pedidos.find({a: 1}).sort({b: -1})\n\
        db.getCollection(\"açaí\").find({nome: 'Zé; não'})\n\
        /* bloco; com\n\nlinhas */ db.c.aggregate([{$match: {x: `t ${db.y} z`}}])\n\
        if (x) { f() } else { g() }; db.z\n\
        let a = 1 +\n  2\n\
        db.x.find()\n  .limit(2)\n";

    /// An edit: the range of `SCRIPT`'s text replaced and the new text.
    type Edit = (&'static str, &'static str, &'static str);

    /// Edits as `(what, marker, replacement)`: the first occurrence of
    /// `marker` in the current text is replaced.
    const EDITS: &[Edit] = &[
        ("inside a line comment", "pedidos é", "pedidos é; x\n"),
        (
            "inside a block comment",
            "com\n\nlinhas",
            "com */ db.q\n/* x",
        ),
        ("inside a string", "'Zé; não'", "'Zé;\\n não'"),
        (
            "inside a template",
            "`t ${db.y} z`",
            "`t ${db.y}\n${a;b} z`",
        ),
        ("opening a template", "db.z", "db.z`"),
        ("closing it again", "db.z`", "db.z"),
        ("right before the cursor", "db.x.find()", "db.x.fin"),
        (
            "before an earlier start",
            "db.pedidos",
            "\nx = 1\ndb.pedidos",
        ),
        ("deleting a `;`", "}; db.z", "} db.z"),
        ("inserting a `;`", "let a = 1 +", "let a = 1; +"),
        ("an else that continues", "else { g() }", "\nels"),
        ("finishing the else", "\nels", "\nelse {}"),
        (
            "a paste spanning statements",
            ".sort({b: -1})\n",
            ".sort({b: -1})\ndb.a.find()\nuse loja\nshow dbs\ndb.é.insertOne({})\n",
        ),
        (
            "a do-while over lines",
            "db.é.insertOne({})",
            "db.é.insertOne({})\ndo {\n  i++\n}\nwhile (i < 3)\ndb.w",
        ),
        ("an edit inside the do body", "  i++", "  i++; f(\n)\n  g"),
        ("the while half deleted", "\nwhile (i", "\nwhil (i"),
        ("the while typed again", "\nwhil (i", "\nwhile (i"),
        ("the do removed", "do {\n  i++", "{\n  i++"),
        ("the do put back", "{\n  i++", "do {\n  i++"),
        ("the while removed", "while (i < 3)", "(i < 3)"),
        ("the while inserted", "}\n(i < 3)", "}\nwhile (i < 3)"),
        (
            "a do-while on one line",
            "db.w",
            "do f(); while (y); while (z) {}\ndb.w",
        ),
        ("its while dropped", "; while (y)", ";"),
        ("a do left open", "db.w", "do f()\ng(); while (q) {}\ndb.w"),
        ("an unterminated string", "use loja", "use 'loja"),
        ("a block comment left open", "show dbs", "/* show dbs"),
    ];

    /// A `)` and a `]` that close past a `${`: the substitution is still open at the line
    /// breaks after them, so no statement starts there.
    const PAST_A_SUBSTITUTION: &str = "'s;'[`t ${☕ x?.5:1x++\n{}.sért())]/0x1\ndb.c.find();}`/\n";

    #[test]
    fn reused_starts_match_a_split_from_scratch() {
        let mut starts = StatementStarts::default();
        for (text, what) in [
            (PAST_A_SUBSTITUTION, "brackets closing past a `${`"),
            (SCRIPT, "the script"),
        ] {
            for &c in &cuts(text) {
                check(&mut starts, text, c, what);
            }
        }
        let mut text = SCRIPT.to_string();
        for (what, marker, replacement) in EDITS {
            // Every start of the text kept, as with the cursor at its end.
            check(&mut starts, &text, text.len(), "before the edit");
            let at = text
                .find(marker)
                .unwrap_or_else(|| panic!("{what}: no {marker:?} in {text:?}"));
            text.replace_range(at..at + marker.len(), replacement);
            // The cursor at the end (past the edit), where the edit ended,
            // then everywhere, forwards and backwards.
            check(&mut starts, &text, text.len(), what);
            let end = at + replacement.len();
            check(&mut starts, &text, end, what);
            let all = cuts(&text);
            for &c in &all {
                check(&mut starts, &text, c, what);
            }
            for &c in all.iter().rev().step_by(3) {
                check(&mut starts, &text, c, what);
            }
        }
    }

    /// `SELECT`s among JavaScript, and names spelled like them.
    const WITH_SQL: &str = "db.a.find()\n\
        select /* c; */ = 1; db.b.find()\n\
        SELECT a, 'x;''y' -- c;\n  FROM b\nWHERE c = \";\"; db.d.find()\n\
        with x AS (SELECT 1; select é FROM ` ;`\n\n\
        select.x; with (o) {}\nselect\n(1)\n \ndb.e.fi";

    #[test]
    fn a_select_cut_anywhere_is_decided_by_its_line() {
        let mut starts = StatementStarts::default();
        let all = cuts(WITH_SQL);
        for &c in &all {
            check(&mut starts, WITH_SQL, c, "kept");
            let mut fresh = StatementStarts::default();
            check(&mut fresh, WITH_SQL, c, "fresh");
        }
        for &c in all.iter().rev() {
            check(&mut starts, WITH_SQL, c, "backwards");
        }
        // What is after the cursor makes the word a name, or not.
        let mut starts = StatementStarts::default();
        let text = "a()\nselect  1; b()\nc()";
        let cut = text.find(" 1").unwrap();
        assert_eq!(starts.window_start(text, cut), 0, "not settled yet");
        assert_eq!(starts.window_start(text, text.len() - 3), 4);
        let name = text.replace(" 1", "=1");
        check(&mut starts, &name, name.len(), "the word is a name now");
        check(&mut starts, text, text.len(), "and SQL again");
    }

    #[test]
    fn a_dash_comment_cut_anywhere_ends_the_statement_before_it() {
        const TEXT: &str = "-- a; 'b\ndb.a.find()\n-- c\n/x/.test(y); -- `d\n.e()\n\
            f(\n-- i\n)\ng +\n-- i\n--i\n--\nselect 1 -- h\n\n-- select 2\nelse\n--";
        let mut starts = StatementStarts::default();
        let all = cuts(TEXT);
        for &c in all.iter().chain(all.iter().rev()) {
            check(&mut starts, TEXT, c, "kept");
            check(&mut StatementStarts::default(), TEXT, c, "fresh");
        }
        // Typed after the dashes, the blank makes the comment.
        for text in ["a()\n--b\n.c()", "a()\n-- b\n.c()", "a()\n--b\n.c()"] {
            check(&mut starts, text, text.len(), "the blank typed or not");
        }
    }

    #[test]
    fn a_window_starts_at_the_cursors_statement() {
        let script = "db.a.find()\n".repeat(50);
        let text = format!("{script}db.pedidos.fi");
        let mut starts = StatementStarts::default();
        assert_eq!(starts.window_start(&text, text.len()), script.len());
        // One more key: the cursor's statement is still where it was.
        let typed = format!("{text}i");
        assert_eq!(starts.window_start(&typed, typed.len()), script.len());
        // An edit at the top: what follows it is split again.
        let edited = format!("x\n{typed}");
        assert_eq!(starts.window_start(&edited, edited.len()), script.len() + 2);
    }

    /// A xorshift generator: the random test needs no dependency and draws the same
    /// sequence on every run.
    pub(in crate::mongo) struct Rng(pub(in crate::mongo) u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// A number in `0..n`.
        pub(in crate::mongo) fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next() % n as u64).expect("below n")
        }

        /// A fragment: often one of [`NESTING`], so that brackets, templates and their
        /// `${` meet, or of [`SQL`].
        fn fragment(&mut self) -> &'static str {
            let items = [NESTING, FRAGMENTS, SQL][self.below(3)];
            items[self.below(items.len())]
        }

        /// A char boundary of `text`.
        fn boundary(&mut self, text: &str) -> usize {
            let mut at = self.below(text.len() + 1);
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            at
        }
    }

    /// What the random scripts are made of: where the lexer reads ahead or keeps state
    /// across a line (regular expression or division, `?.5`, `1.`, `0x1`, comments,
    /// strings, templates and their `${ }`), what the splitter reads (do/while, else,
    /// brackets, operators, line breaks, `;`) and multibyte chars.
    pub(in crate::mongo) const FRAGMENTS: &[&str] = &[
        "db.c.find({a: 1})",
        "db.",
        ".sort({b: -1})",
        "db.getSiblingDB('x').",
        "db.getCollection(\"a\").find()",
        "x",
        "sért",
        " ",
        "\n",
        "\n  ",
        ";",
        ",",
        ":",
        "+",
        "x++",
        "(",
        ")",
        "[",
        "]",
        "{",
        "}",
        "${",
        "`",
        "`t ${db.y} z`",
        "`a ${ {b: `c ${d}`} } e`",
        "/re;[/]g/.test(s)",
        "a / b / c",
        "/",
        "x?.5:1",
        "?.",
        "1.",
        "1.5",
        ".5",
        "0x1f",
        "do f(); while (x)",
        "do {",
        "} while (i < 3)",
        "while (y) {}",
        "if (x) f(); else g()",
        "else",
        "// c; d\n",
        "/* b;\n c */",
        "/*",
        "*/",
        "'s;\\'q'",
        "\"d\\\n\"",
        "'",
        "\\",
        "☕",
        "é",
        "return ",
        "use loja",
        "show dbs",
    ];

    /// The fragments that open and close brackets, templates and `${`.
    pub(in crate::mongo) const NESTING: &[&str] = &[
        "(", ")", "[", "]", "{", "}", "${", "`", "`t ${x", "})]", "}`/", "x", "\n",
    ];

    /// `SELECT`s, whole and unfinished, what makes their first word a name of JavaScript,
    /// and what ends them.
    const SQL: &[&str] = &[
        "SELECT a FROM b",
        "\nselect ",
        "select",
        "\nselect\n",
        "WITH ",
        "x AS (",
        "= 1",
        ".f()",
        "(x)",
        "/* c */",
        " in ",
        "'a;''",
        "\"b;",
        "-- c;",
        "\n\n",
        "; ",
        "\n",
        "db.c.find()",
        "\n-- c; 'd\n",
        "; -- `e\n",
        "--\n",
        "-- ",
        "\n--i",
        "\n--- `f",
        "// g\u{2028}",
        "\n.f()",
        "/x/",
        "else",
        "+\n",
        "(\n",
    ];

    #[test]
    fn random_edits_keep_the_context_of_a_whole_analysis() {
        const ROUNDS: usize = 1500;
        const EDITS: usize = 6;
        const CURSORS: usize = 4;
        let mut rng = Rng(0xd1b5_4a32_d192_ed03);
        for round in 0..ROUNDS {
            let mut text: String = (0..=rng.below(14)).map(|_| rng.fragment()).collect();
            let mut starts = StatementStarts::default();
            let what = format!("round {round}");
            for _ in 0..EDITS {
                // Every start of the text kept, as with the cursor at its end.
                check(&mut starts, &text, text.len(), &what);
                let at = rng.boundary(&text);
                let mut end = (at + rng.below(12)).min(text.len());
                while !text.is_char_boundary(end) {
                    end += 1;
                }
                match rng.below(3) {
                    0 => text.insert_str(at, rng.fragment()),
                    1 => text.replace_range(at..end, ""),
                    _ => text.replace_range(at..end, rng.fragment()),
                }
                for _ in 0..CURSORS {
                    let cut = rng.boundary(&text);
                    check(&mut starts, &text, cut, &what);
                }
            }
        }
    }
}
