//! Where the analysis of a MongoDB script may start: statement starts kept
//! across edits, so that autocomplete reads only the cursor's statement
//! instead of lexing the whole buffer on every key (plan 2b, decision 24).

use crate::lang::token::TokenKind;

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
/// read to end it: there the lexer is in plain code (no comment, string or
/// template is open: a statement never ends inside one) and the splitter
/// starts afresh, as it does at the start of a text. Each start is kept with
/// that length, the prefix it needs.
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
        let base = base_at.map_or(0, |i| self.starts[i].0);
        self.starts.truncate(base_at.unwrap_or(0));
        self.starts.extend(
            starts_of(&text[base..cut])
                .into_iter()
                .map(|(start, needs)| (base + start, base + needs))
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
/// [`LOOKAHEAD`].
fn starts_of(src: &str) -> Vec<(usize, usize)> {
    let tokens = tokenize(src);
    let mut at = 0;
    split_statements(src)
        .into_iter()
        .filter_map(|r| {
            at += tokens[at..].partition_point(|t| t.start < r.start);
            let first = tokens[at..]
                .iter()
                .find(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))?;
            Some((r.start, first.end + LOOKAHEAD))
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
mod tests {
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

    #[test]
    fn reused_starts_match_a_split_from_scratch() {
        let mut starts = StatementStarts::default();
        let mut text = SCRIPT.to_string();
        for &c in &cuts(&text) {
            check(&mut starts, &text, c, "the script");
        }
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
}
