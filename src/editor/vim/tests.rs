//! Table tests of the vim engine: "text with cursor + keys → text with
//! cursor". A `|` marks the cursor: it stands before the char under it.

use super::notation::keys;
use super::*;
use crate::i18n::trf;

/// The context every table runs with.
const CX: VimContext = VimContext { page: 20 };

/// Every line, for [`Vim::highlights`].
const ALL: std::ops::Range<usize> = 0..usize::MAX;

/// A buffer holding `start` without its `|`, the cursor where it was (at
/// (0,0) without one).
pub(super) fn buffer(start: &str) -> Buffer {
    let (text, at) = match start.find('|') {
        Some(i) => (
            format!("{}{}", &start[..i], &start[i + 1..]),
            start[..i].chars().count(),
        ),
        None => (start.to_string(), 0),
    };
    let mut buf = Buffer::from_text(&text);
    let p = buf.pos_at_char(at);
    buf.set_cursor(p);
    buf
}

/// The text of `buf` with a `|` before the cursor's char.
pub(super) fn marked(buf: &Buffer) -> String {
    let at = buf.char_index(buf.cursor());
    let text = buf.text();
    let byte = text.char_indices().nth(at).map_or(text.len(), |(b, _)| b);
    format!("{}|{}", &text[..byte], &text[byte..])
}

/// Feeds `notation` to `vim` over `buf`, collecting the outcomes.
pub(super) fn feed(
    vim: &mut Vim,
    sh: &mut VimShared,
    buf: &mut Buffer,
    notation: &str,
) -> Vec<VimOutcome> {
    // A paste request is resolved at once with the register's text, as the
    // app does with a clipboard that holds it.
    keys(notation)
        .into_iter()
        .map(|k| match vim.handle_key(sh, buf, k, &CX) {
            VimOutcome::Paste(req) => {
                let text = sh.register.text.clone();
                vim.apply_paste(sh, buf, &text, &req)
            }
            out => out,
        })
        .collect()
}

/// Runs `notation` from `start` with the shared state `sh` (to preset the
/// register); returns the buffer and the tab's vim state too.
pub(super) fn run_buf(
    sh: &mut VimShared,
    start: &str,
    notation: &str,
) -> (Buffer, Vim, Vec<VimOutcome>) {
    let mut buf = buffer(start);
    let mut vim = Vim::default();
    let out = feed(&mut vim, sh, &mut buf, notation);
    (buf, vim, out)
}

/// Like [`run`], with the shared state `sh`.
pub(super) fn run_with(
    sh: &mut VimShared,
    start: &str,
    notation: &str,
) -> (String, Mode, Vec<VimOutcome>) {
    let (buf, vim, out) = run_buf(sh, start, notation);
    (marked(&buf), vim.mode(), out)
}

/// Runs `notation` from `start` (see the module docs for the `|`): the
/// marked text, the final mode and the outcome of every key.
pub(super) fn run(start: &str, notation: &str) -> (String, Mode, Vec<VimOutcome>) {
    run_with(&mut VimShared::default(), start, notation)
}

/// Asserts that `notation` from `start` leaves `want` (both marked).
pub(super) fn case(start: &str, notation: &str, want: &str) {
    let (got, _, _) = run(start, notation);
    assert_eq!(got, want, "{start:?} + {notation:?}");
}

#[test]
fn harness_marks_the_cursor() {
    assert_eq!(marked(&buffer("ab|c")), "ab|c");
    assert_eq!(marked(&buffer("abc")), "|abc");
    assert_eq!(marked(&buffer("ação|東京")), "ação|東京");
    assert_eq!(marked(&buffer("a\n|")), "a\n|");
    assert_eq!(buffer("a\n|b").cursor(), Pos { line: 1, col: 0 });
}

#[test]
fn skeleton() {
    for (start, notation, want) in [
        ("|ab", "ix<Esc>", "|xab"),
        ("|ab", "ax<Esc>", "a|xb"),
        // The brief lists "a\n|yb", but the `x` typed before `<CR>` stays,
        // as in vim.
        ("a|b", "ix<CR>y<Esc>", "ax\n|yb"),
        ("a|b", "i<CR>y<Esc>", "a\n|yb"),
        ("|ab", "l", "a|b"),
        ("a|b", "l", "a|b"),
        ("|a\nbc", "jl", "a\nb|c"),
        ("|ab", "ixy<BS><Esc>", "|xab"),
        // `x` exists since the operators (plan ruling R2).
        ("|ab", "x", "|b"),
        // Esc/Ctrl+C never go past column 0; `a` on an empty line.
        ("|ab", "i<Esc>", "|ab"),
        ("a|b", "i<C-c>", "|ab"),
        ("|", "ax<Esc>", "|x"),
        ("|", "hjkl", "|"),
        // `h` stops at column 0; `j`/`k` keep the wanted column.
        ("a\n|b", "h", "a\n|b"),
        ("abc|d\nx\nabcd", "jj", "abcd\nx\nabc|d"),
        ("ab|c\n", "j", "abc\n|"),
        // Insert-mode keys: Enter keeps the indentation, Delete, arrows.
        ("  |x", "a<CR>y<Esc>", "  x\n  |y"),
        ("|abc", "i<Del><Esc>", "|bc"),
        ("|abc", "i<End>z<Esc>", "abc|z"),
        ("ab|c", "i<Home>z<Esc>", "|zabc"),
        ("|ab\ncd", "i<Down><Right>z<Esc>", "ab\nc|zd"),
        ("a|b\ncd", "i<Left><Left>z<Esc>", "|zab\ncd"),
    ] {
        case(start, notation, want);
    }
}

#[test]
fn insert_tab_follows_indent_settings() {
    let mut buf = buffer("|x");
    buf.set_indent_size(2);
    let mut vim = Vim::default();
    feed(&mut vim, &mut VimShared::default(), &mut buf, "i<Tab><Esc>");
    assert_eq!(marked(&buf), " | x");
}

#[test]
fn insert_is_one_undo_group() {
    let (mut buf, vim, _) = run_buf(&mut VimShared::default(), "|ab", "ixy<Esc>");
    assert_eq!(buf.text(), "xyab");
    assert!(!buf.in_group());
    assert_eq!(vim.mode(), Mode::Normal);
    buf.undo();
    assert_eq!(buf.text(), "ab");
    // `u` and `Ctrl+r` in normal: the cursor at the change, no selection.
    let (got, mode, _) = run("a|b", "ixy<Esc>u");
    assert_eq!((got.as_str(), mode), ("a|b", Mode::Normal));
    let (got, _, _) = run("a|b", "ixy<Esc>u<C-r>");
    assert_eq!(got.replace('|', ""), "axyb");
    case("|ab", "ax<Esc>ay<Esc>u", "ax|b");
    case("|ab", "ax<Esc>ay<Esc>uu", "a|b");
}

#[test]
fn modes_and_shapes() {
    let mut buf = buffer("|ab");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    assert_eq!(
        (vim.mode(), vim.cursor_shape()),
        (Mode::Normal, CursorShape::Block)
    );
    assert_eq!(vim.pending_keys(), "");
    assert_eq!(
        feed(&mut vim, &mut sh, &mut buf, "i"),
        vec![VimOutcome::Handled]
    );
    assert_eq!(
        (vim.mode(), vim.cursor_shape()),
        (Mode::Insert, CursorShape::Bar)
    );
    feed(&mut vim, &mut sh, &mut buf, "<Esc>");
    assert_eq!(
        (vim.mode(), vim.cursor_shape()),
        (Mode::Normal, CursorShape::Block)
    );
    // Esc in normal only cancels: still normal, nothing changes.
    feed(&mut vim, &mut sh, &mut buf, "<Esc><Esc>");
    assert_eq!((vim.mode(), marked(&buf)), (Mode::Normal, "|ab".into()));
    for (m, msg) in [
        (Mode::Normal, Msg::VimNormal),
        (Mode::Insert, Msg::VimInsert),
        (Mode::Visual, Msg::VimVisual),
        (Mode::VisualLine, Msg::VimVisualLine),
        (Mode::VisualBlock, Msg::VimVisualBlock),
    ] {
        assert_eq!(m.label(), msg);
    }
}

#[test]
fn release_events_are_not_handled() {
    let mut buf = buffer("|ab");
    let mut vim = Vim::default();
    let k = KeyEvent::new_with_kind(
        KeyCode::Char('i'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
    );
    let out = vim.handle_key(&mut VimShared::default(), &mut buf, k, &CX);
    assert_eq!((out, vim.mode()), (VimOutcome::NotHandled, Mode::Normal));
}

#[test]
fn reset_closes_the_insert_and_clamps() {
    let (mut buf, mut vim, _) = run_buf(&mut VimShared::default(), "|ab", "laxy");
    assert!(buf.in_group());
    vim.reset(&mut VimShared::default(), &mut buf);
    assert_eq!((vim.mode(), marked(&buf)), (Mode::Normal, "abx|y".into()));
    assert!(!buf.in_group());
    // The insert is one step; typing after the reset is a step of its own.
    buf.insert_str("z");
    buf.undo();
    assert_eq!(buf.text(), "abxy");
    buf.undo();
    assert_eq!(buf.text(), "ab");
    // A reset without an insert leaves the buffer's groups alone.
    let mut buf = buffer("a|b");
    buf.begin_group();
    Vim::default().reset(&mut VimShared::default(), &mut buf);
    assert!(buf.in_group());
}

#[test]
fn normal_cursor_is_clamped_after_outside_edits() {
    let mut buf = buffer("abc|");
    let mut vim = Vim::default();
    let mut sh = VimShared::default();
    feed(&mut vim, &mut sh, &mut buf, "k");
    assert_eq!(marked(&buf), "ab|c");
}

#[test]
fn motions() {
    for (start, notation, want) in [
        // words
        ("|foo bar", "w", "foo |bar"),
        ("|foo.bar baz", "w", "foo|.bar baz"),
        ("|foo.bar baz", "W", "foo.bar |baz"),
        ("foo |bar", "b", "|foo bar"),
        ("|foo bar", "e", "fo|o bar"),
        ("|foo bar", "ee", "foo ba|r"),
        ("|a b c d", "3w", "a b c |d"),
        ("|foo\n\nbar", "w", "foo\n|\nbar"),
        ("|foo\n\nbar", "ww", "foo\n\n|bar"),
        ("foo |bar", "w", "foo ba|r"),
        ("|ação x", "w", "ação |x"),
        ("|ação x", "e", "açã|o x"),
        ("x |a.b y", "B", "|x a.b y"),
        ("|a.b c", "E", "a.|b c"),
        // line
        ("  |x", "0", "|  x"),
        ("|  x", "^", "  |x"),
        ("|abc", "$", "ab|c"),
        ("|abc\nx", "$j", "abc\n|x"),
        ("|abcdef\nx\nabcdef", "$jj", "abcdef\nx\nabcde|f"),
        ("ab|cdef\nx\nabcdef", "jj", "abcdef\nx\nab|cdef"),
        ("\t|x", "0", "|\tx"),
        // document
        ("|a\nb\nc\nd", "G", "a\nb\nc\n|d"),
        ("a\nb\nc\n|d", "gg", "|a\nb\nc\nd"),
        ("|a\nb\nc\nd", "2G", "a\n|b\nc\nd"),
        ("|a\nb\nc\nd", "3gg", "a\nb\n|c\nd"),
        ("  a\n|b", "gg", "  |a\nb"),
        ("|a\nb\nc", "5j", "a\nb\n|c"),
        ("|a", "5j", "|a"),
        // chars
        ("|select (a, b)", "fa", "select (|a, b)"),
        ("|select (a, b)", "ta", "select |(a, b)"),
        ("|a,b,c", "f,;", "a,b|,c"),
        ("|a,b,c", "f,;,", "a|,b,c"),
        ("a,b,|c", "F,", "a,b|,c"),
        ("a,b,c|d", "T,", "a,b,|cd"),
        ("|abc", "fz", "|abc"),
        ("|a,b,c", "2f,", "a,b|,c"),
        // pairs and paragraphs
        ("|(a (b) c)", "%", "(a (b) c|)"),
        ("(a |(b) c)", "%", "(a (b|) c)"),
        ("|x (a)", "%", "x (a|)"),
        ("|abc", "%", "|abc"),
        ("a\n|b\n\nc\nd\n\ne", "}", "a\nb\n|\nc\nd\n\ne"),
        ("a\n|b\n\nc\nd\n\ne", "2}", "a\nb\n\nc\nd\n|\ne"),
        ("a\n\nc\n|d", "{", "a\n|\nc\nd"),
        // no wrapping at line edges
        ("ab|c", "l", "ab|c"),
        ("a\n|b", "h", "a\n|b"),
        // arrows, Home/End
        ("|ab\ncd", "<Right><Down>", "ab\nc|d"),
        ("a|b", "<Home>", "|ab"),
        ("|ab", "<End>", "a|b"),
        // counts and pending keys that do not make a command
        ("|abcdef", "3l", "abc|def"),
        ("|abcdef", "10l", "abcde|f"),
        ("|abcdef", "20l0", "|abcdef"),
        ("|abc", "3<Esc>l", "a|bc"),
        ("|abc", "gx", "|abc"),
        ("|a,b", "f<Esc>l", "a|,b"),
        // the last find survives other keys; `t` then `;` moves on
        ("|a,b,c,d", "t,;", "a,|b,c,d"),
        // a count over the cap is ignored beyond 99999
        ("|a\nb", "999999j", "a\n|b"),
    ] {
        case(start, notation, want);
    }
}

#[test]
fn half_page_motions() {
    let text = (0..30)
        .map(|i| format!("l{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (got, _, _) = run(&text, "<C-d>");
    assert!(got.starts_with(&format!(
        "{}|l10",
        text.lines()
            .take(10)
            .map(|l| format!("{l}\n"))
            .collect::<String>()
    )));
    case(&text, "<C-d><C-u>", &format!("|{text}"));
    // The count is ignored.
    let (a, _, _) = run(&text, "<C-d>");
    let (b, _, _) = run(&text, "3<C-d>");
    assert_eq!(a, b);
}

#[test]
fn pending_keys_show_count_and_prefix() {
    let mut buf = buffer("|abc");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "12");
    assert_eq!(vim.pending_keys(), "12");
    feed(&mut vim, &mut sh, &mut buf, "g");
    assert_eq!(vim.pending_keys(), "12g");
    feed(&mut vim, &mut sh, &mut buf, "g");
    assert_eq!(vim.pending_keys(), "");
    feed(&mut vim, &mut sh, &mut buf, "2f");
    assert_eq!(vim.pending_keys(), "2f");
    assert_eq!(vim.cursor_shape(), CursorShape::Underline);
    feed(&mut vim, &mut sh, &mut buf, "c");
    assert_eq!(
        (vim.pending_keys().as_str(), vim.cursor_shape()),
        ("", CursorShape::Block)
    );
    // `f` remembered for `;` even though it failed.
    assert_eq!(
        sh.last_find,
        Some(FindSpec {
            ch: 'c',
            forward: true,
            till: false
        })
    );
    feed(&mut vim, &mut sh, &mut buf, "3<Esc>");
    assert_eq!(vim.pending_keys(), "");
}

#[test]
fn edge_cases_never_panic() {
    let seqs = [
        "w", "b", "e", "W", "B", "E", "0", "^", "$", "gg", "G", "%", "{", "}", "j", "k", "h", "l",
        "fx", "Fx", "tx", "Tx", ";", ",", "<C-d>", "<C-u>", "99999j",
    ];
    for text in ["", "\n", "a", "ação\n東京", "\t\tx\n\n"] {
        let probe = Buffer::from_text(text);
        for line in 0..probe.line_count() {
            for col in 0..probe.line_len(line).max(1) {
                for seq in seqs {
                    let mut buf = Buffer::from_text(text);
                    buf.set_cursor(Pos { line, col });
                    let mut vim = Vim::default();
                    let mut sh = VimShared::default();
                    // Seed a find so `;` and `,` have something to repeat.
                    feed(&mut vim, &mut sh, &mut buf, "fx");
                    buf.set_cursor(Pos { line, col });
                    feed(&mut vim, &mut sh, &mut buf, seq);
                    let c = buf.cursor();
                    assert!(c.line < buf.line_count(), "{text:?} {line},{col} {seq}");
                    assert!(
                        c.col <= buf.line_len(c.line).saturating_sub(1),
                        "{text:?} {line},{col} {seq}: {c:?}"
                    );
                    assert_eq!(buf.text(), text);
                }
            }
        }
    }
    operators_at_edges();
    text_objects_at_edges();
    block_at_edges();
    search_at_edges();
}

#[test]
fn operators() {
    for (start, notation, want) in [
        // words
        ("foo |bar baz", "dw", "foo |baz"),
        ("foo |bar", "dw", "foo| "),
        ("foo |bar\nbaz", "dw", "foo| \nbaz"),
        ("|foo bar", "cwX<Esc>", "|X bar"),
        ("|foo bar", "de", "| bar"),
        ("a |b c d", "d2w", "a |d"),
        ("a |b c d", "2dw", "a |d"),
        ("|a b c d e f g", "2d3w", "|g"),
        // lines
        ("a\n|b\nc", "dd", "a\n|c"),
        ("a\nb\n|c", "dd", "a\n|b"),
        ("|a", "dd", "|"),
        ("|a\nb\nc\nd", "2dd", "|c\nd"),
        ("|a\nb\nc\nd", "dj", "|c\nd"),
        ("a\nb\n|c", "dk", "|a"),
        ("a\n|b\nc", "dG", "|a"),
        ("a\n|b\nc", "dgg", "|c"),
        ("  x\n|y", "kccz<Esc>", "  |z\ny"),
        ("|a\nb\n\nc", "d}", "|\nc"),
        // end of line and chars
        ("ab|cd", "D", "a|b"),
        ("ab|cd", "CX<Esc>", "ab|X"),
        ("|abc", "x", "|bc"),
        ("|abc", "3x", "|"),
        ("ab|c", "x", "a|b"),
        ("a|bc", "X", "|bc"),
        ("|abc", "sX<Esc>", "|Xbc"),
        ("(a|, b)", "dt)", "(a|)"),
        ("(|a, b)", "df,", "(| b)"),
        ("|(a) b", "d%", "| b"),
        // join, replace, case
        ("|a\n  b\nc", "J", "a| b\nc"),
        ("|a\nb\nc", "3J", "a b| c"),
        ("|a", "J", "|a"),
        ("|abc", "rx", "|xbc"),
        ("|abc", "3rx", "xx|x"),
        ("|abc", "5rx", "|abc"),
        ("|aBc", "~", "A|Bc"),
        ("|aBc", "3~", "Ab|C"),
        // insert
        ("|a", "oX<Esc>", "a\n|X"),
        ("|a", "OX<Esc>", "|X\na"),
        ("  |a", "oX<Esc>", "  a\n  |X"),
        ("a|bc", "iX<Esc>", "a|Xbc"),
        ("a|bc", "aX<Esc>", "ab|Xc"),
        ("  a|bc", "IX<Esc>", "  |Xabc"),
        ("  a|bc", "AX<Esc>", "  abc|X"),
        ("|", "3ix<Esc>", "xx|x"),
        ("|", "2oa<Esc>", "\na\n|a"),
        // undo / redo
        ("|foo bar", "dwu", "|foo bar"),
        ("|foo bar", "dwu<C-r>", "|bar"),
        ("|foo bar", "ciwX<Esc>u", "|foo bar"),
        ("|abc", "3xu", "|abc"),
        ("|abc", "d<Esc>x", "|bc"),
        // The brief lists `("|a", "99999999dd", "|")`, but vim's `{n}dd`
        // fails on the last line (`cursor_down` cannot move): nothing
        // changes. From an earlier line the count stops at the last line.
        ("|a", "99999999dd", "|a"),
        ("|a\nb", "99999999dd", "|"),
        ("a\n|b\nc", "99999999dd", "|a"),
    ] {
        case(start, notation, want);
    }
}

#[test]
fn operator_edges() {
    for (start, notation, want) in [
        // An empty line: `$` has no char to take, nothing joins.
        ("a\n|\nb", "D", "a\n|\nb"),
        ("a\n|\nb", "d$", "a\n|\nb"),
        ("a\n|\nb", "CX<Esc>", "a\n|X\nb"),
        ("a\n|\nb", "x", "a\n|\nb"),
        ("a\n|\nb", "sX<Esc>", "a\n|X\nb"),
        ("a\n|\nb", "rx", "a\n|\nb"),
        ("a\n|\nb", "~", "a\n|\nb"),
        // `}` at the end of the text acts on the rest of it.
        ("a\nb|c", "d}", "a\n|b"),
        ("a\n|bc", "d}", "a\n|"),
        ("a\nb|c", "c}X<Esc>", "a\nb|X"),
        ("ab|c", "d{", "|c"),
        // `cw` on a blank acts as `dw`; on a word's last char it keeps to it.
        ("a|  b", "cwX<Esc>", "a|Xb"),
        ("a|b c", "cwX<Esc>", "a|X c"),
        ("|a b", "cwX<Esc>", "|X b"),
        ("|foo bar baz", "c2wX<Esc>", "|X baz"),
        ("|a.b c", "cWX<Esc>", "|X c"),
        // `dw` at the end of the text, and across lines.
        ("ab|c", "dw", "a|b"),
        ("a |b\nc d", "d2w", "a |d"),
        ("|foo\n\nbar", "dw", "|\n\nbar"),
        // `:h exclusive`: ending in column 0 of a later line.
        ("a|b\ncd", "dj", "|"),
        ("x a|b\n\ncd", "d}", "x |a\n\ncd"),
        ("  |a\n  b\n\nc", "d}", "|\nc"),
        // `c` over lines keeps the first line's indentation.
        ("  a\n|  b\nc", "cjX<Esc>", "  a\n  |X"),
        ("  |a", "SX<Esc>", "  |X"),
        // a failed motion cancels the operator
        ("|abc", "dfz", "|abc"),
        ("|abc", "dj", "|abc"),
        ("a\n|b", "2dd", "a\n|b"),
        ("|abc", "dqx", "|bc"),
        // join: leading blanks go, `)` and empty lines get no space
        ("|a \nb", "J", "a |b"),
        ("|a\n)", "J", "a|)"),
        ("|a\n\nb", "3J", "a| b"),
        // The blank test looks at the line before only (vim's do_join).
        ("|a \n\nb", "3J", "a | b"),
        ("|a\nb", "5J", "a| b"),
        ("|\nb", "J", "|b"),
        // replace with a line break, toggle case of non-ASCII
        ("a|bc", "r<CR>", "a\n|c"),
        ("  a|bc", "r<CR>", "  a\n  |c"),
        ("|ação", "4~", "AÇÃ|O"),
        // counted inserts
        ("|ab", "2Ax<Esc>", "abx|x"),
        ("|b", "3Oa<Esc>", "a\na\n|a\nb"),
        ("|ab", "2ixy<BS>z<Esc>", "xzx|zab"),
        ("|a", "3o<Esc>", "a\n\n\n|"),
        ("  |a", "2Ox<Esc>", "  x\n  |x\n  a"),
        // Cursor keys drop the count (the typing is no longer one run).
        ("|ab", "3ix<Left><Esc>", "|xab"),
        // `u`/`Ctrl+r` with a count, and at the start of the change.
        ("|a b c", "dwdw2u", "|a b c"),
        ("|a b c", "dwdwuu2<C-r>", "|c"),
        // vim: the first changed line, at its first non-blank.
        ("a\nb\n|c", "dku", "a\n|b\nc"),
        ("a|bc", "Xu<C-r>", "|bc"),
        // A backward range: the change starts at its start (vim 9.1).
        ("a|bc", "Xu", "|abc"),
        ("foo ba|r", "dbu", "foo |bar"),
        ("abc d|ef", "d0u<C-r>", "|ef"),
        ("foo b|ar baz", "dTou", "foo| bar baz"),
        // Whole lines: one line from its first non-blank, several from the
        // earlier end of the motion.
        ("a\n|bcd", "llddu", "a\n|bcd"),
        ("  a\n  b|cd\ne", "lddu", "  a\n  |bcd\ne"),
        ("a\nbc|d\ne", "ccX<Esc>u", "a\n|bcd\ne"),
        ("a\n  b|cd\ne", "2ddu", "a\n  b|cd\ne"),
        ("a\n  b|cd\ne", "2ddu<C-r>", "|a"),
        ("x   y\n  b|c\nz", "dku", "x  | y\n  bc\nz"),
        ("a\n  bc\n d|e", "dggu", "|a\n  bc\n de"),
        ("  |a\n  b\n\nc", "d}u", "  |a\n  b\n\nc"),
        ("a\n|b\nc", "ddu<C-r>", "a\n|c"),
    ] {
        case(start, notation, want);
    }
}

#[test]
fn registers() {
    let mut sh = VimShared::default();
    let (_, _, out) = run_with(&mut sh, "|a\nb", "yy");
    assert_eq!(
        sh.register,
        Register {
            text: "a\n".into(),
            kind: RegisterKind::Line
        }
    );
    assert_eq!(out.last(), Some(&VimOutcome::Copied("a\n".into())));
    let reg = |start: &str, notation: &str| {
        let mut sh = VimShared::default();
        let (got, _, out) = run_with(&mut sh, start, notation);
        assert_eq!(
            out.last(),
            Some(&VimOutcome::Copied(sh.register.text.clone())),
            "{start:?} + {notation:?}"
        );
        (got, sh.register.text, sh.register.kind)
    };
    assert_eq!(
        reg("|foo bar", "yw"),
        ("|foo bar".into(), "foo ".into(), RegisterKind::Char)
    );
    assert_eq!(
        reg("a b|c", "yb"),
        ("a |bc".into(), "b".into(), RegisterKind::Char)
    );
    assert_eq!(
        reg("|abc", "x"),
        ("|bc".into(), "a".into(), RegisterKind::Char)
    );
    assert_eq!(
        reg("|a\nb", "dd"),
        ("|b".into(), "a\n".into(), RegisterKind::Line)
    );
    assert_eq!(
        reg("|a\nb", "cw"),
        ("|\nb".into(), "a".into(), RegisterKind::Char)
    );
    assert_eq!(
        reg("a\nb|c", "y}"),
        ("a\nb|c".into(), "c".into(), RegisterKind::Char)
    );
    assert_eq!(
        reg("x\n|a\nb", "2Y"),
        ("x\n|a\nb".into(), "a\nb\n".into(), RegisterKind::Line)
    );
    assert_eq!(
        reg("x\n  |a\nb", "yj"),
        ("x\n  |a\nb".into(), "  a\nb\n".into(), RegisterKind::Line)
    );
    assert_eq!(
        reg("x\n  a\n|b", "yk"),
        ("x\n|  a\nb".into(), "  a\nb\n".into(), RegisterKind::Line)
    );
    // Nothing to take: the register keeps its text and nothing is copied
    // (`dd`/`cc` on an empty buffer too; `yy` there takes a line break).
    for (start, notation) in [("a\n|\nb", "D"), ("|", "dd"), ("|", "ccx<Esc>")] {
        let mut sh = VimShared::default();
        sh.register.text = "keep".into();
        let (_, _, out) = run_with(&mut sh, start, notation);
        assert_eq!(sh.register.text, "keep", "{start:?} + {notation:?}");
        assert!(!out.iter().any(|o| matches!(o, VimOutcome::Copied(_))));
    }
    assert_eq!(
        reg("|", "yy"),
        ("|".into(), "\n".into(), RegisterKind::Line)
    );
}

#[test]
fn changes_are_one_undo_group() {
    for (start, notation) in [
        ("|foo bar", "cwX<Esc>"),
        ("|foo bar", "ccX<CR>Y<Esc>"),
        ("|a\nb", "3oX<Esc>"),
        ("|a\nb", "J"),
        ("|abc", "3~"),
        ("|abc", "2rx"),
        ("|  a", "SX<Esc>"),
    ] {
        let (mut buf, vim, _) = run_buf(&mut VimShared::default(), start, notation);
        assert!(!buf.in_group(), "{start:?} + {notation:?}");
        assert_eq!(vim.mode(), Mode::Normal);
        assert!(buf.undo());
        assert_eq!(marked(&buf).replace('|', ""), start.replace('|', ""));
        assert!(!buf.undo(), "{start:?} + {notation:?}: more than one step");
    }
}

#[test]
fn operator_pending_state() {
    let mut buf = buffer("|abc");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "2d3");
    assert_eq!(vim.pending_keys(), "2d3");
    assert_eq!(vim.cursor_shape(), CursorShape::Underline);
    feed(&mut vim, &mut sh, &mut buf, "<Esc>");
    assert_eq!(
        (vim.pending_keys().as_str(), vim.cursor_shape()),
        ("", CursorShape::Block)
    );
    feed(&mut vim, &mut sh, &mut buf, "r");
    assert_eq!(vim.cursor_shape(), CursorShape::Underline);
    feed(&mut vim, &mut sh, &mut buf, "<Esc>l");
    assert_eq!(marked(&buf), "a|bc");
}

#[test]
fn curswant_survives_a_failed_motion() {
    case("|abc\nx\nabcd", "$lj", "abc\n|x\nabcd");
    case("|abc\nx\nabcd", "$ljj", "abc\nx\nabc|d");
}

#[test]
fn count_too_large() {
    let typed = "x".repeat(101);
    let (got, mode, out) = run("|", &format!("99999i{typed}<Esc>"));
    assert_eq!(got.replace('|', ""), typed);
    assert_eq!(mode, Mode::Normal);
    assert!(out.contains(&VimOutcome::Error(
        crate::i18n::tr(Msg::VimCountTooLarge).to_string()
    )));
    let (got, _, _) = run("|a", "123456789x");
    assert_eq!(got, "|");
    // Digits past the cap are ignored: the count is 12345.
    let text = "y".repeat(12_346);
    let (got, _, _) = run(&format!("|{text}"), "123456789x");
    assert_eq!(got, "|y");
}

/// The operator half of [`edge_cases_never_panic`]: every edit at every
/// position of the edge texts keeps the cursor in the text, ends in normal
/// mode with no undo group open, and one `u` brings the text back.
fn operators_at_edges() {
    let seqs = [
        "dw", "de", "db", "dd", "cc<Esc>", "yy", "D", "C<Esc>", "x", "X", "J", "r!", "~",
        "cw<Esc>", "d}", "d{", "y}", "dG", "dgg", "d$", "3dd", "3J", "3x", "s<Esc>", "S<Esc>",
        "o<Esc>", "O<Esc>", "3ix<Esc>", "dj", "dk", "d%", "3~", "3rx",
    ];
    for text in ["", "\n", "a", "ação\n東京", "\t\tx\n\n", "a \n  b"] {
        let probe = Buffer::from_text(text);
        for line in 0..probe.line_count() {
            for col in 0..probe.line_len(line).max(1) {
                for seq in seqs {
                    let mut buf = Buffer::from_text(text);
                    buf.set_cursor(Pos { line, col });
                    let mut vim = Vim::default();
                    let mut sh = VimShared::default();
                    feed(&mut vim, &mut sh, &mut buf, seq);
                    let c = buf.cursor();
                    let what = format!("{text:?} {line},{col} {seq}");
                    assert_eq!(vim.mode(), Mode::Normal, "{what}");
                    assert!(!buf.in_group(), "{what}");
                    assert!(c.line < buf.line_count(), "{what}");
                    assert!(
                        c.col <= buf.line_len(c.line).saturating_sub(1),
                        "{what}: {c:?}"
                    );
                    // One undo step brings the text back.
                    feed(&mut vim, &mut sh, &mut buf, "u");
                    assert_eq!(buf.text(), text, "{what}");
                    let c = buf.cursor();
                    assert!(
                        c.col <= buf.line_len(c.line).saturating_sub(1),
                        "{what}: {c:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn paste() {
    case("|ab", "ylp", "a|ab");
    case("a|bc", "ylP", "a|bbc");
    case("|a\nb", "yyp", "a\n|a\nb");
    case("|a\nb", "yyP", "|a\na\nb");
    case("|ab", "xp", "b|a");
    case("|a\nb", "ddp", "b\n|a");
    case("|a", "yy3p", "a\n|a\na\na");
    case("  |a", "yyp", "  a\n  |a");
    // The last line without a line break, an empty buffer.
    case("a\n|b", "yyp", "a\nb\n|b");
    case("|", "ixy<Esc>yyddp", "\n|xy");
    // Chars on an empty line; several lines of chars start at the text.
    case("|", "ixy<Esc>xxp", "|x");
    let mut sh = VimShared {
        register: Register {
            text: "X\nY".into(),
            kind: RegisterKind::Char,
        },
        ..Default::default()
    };
    assert_eq!(run_with(&mut sh, "a|bc", "p").0, "ab|X\nYc");
    assert_eq!(run_with(&mut sh, "a|bc", "P").0, "a|X\nYbc");
    // One undo step puts the cursor back where it was.
    case("a|bc", "yl3pu", "a|bc");
    case("|a\nb", "yy2pu", "|a\nb");
    case("|a\nb", "yy2pu<C-r>", "|a\na\na\nb");
}

#[test]
fn terminal_paste_text() {
    let mut buf = buffer("a|b");
    let mut vim = Vim::default();
    vim.paste_text(&mut buf, "xy\r\nz");
    assert_eq!(marked(&buf), "ax|y\nzb".replace("x|y", "|xy"));
    assert_eq!(vim.mode(), Mode::Normal);
    feed(&mut vim, &mut VimShared::default(), &mut buf, "u");
    assert_eq!(marked(&buf), "a|b");
    // In insert mode it is typed.
    feed(&mut vim, &mut VimShared::default(), &mut buf, "i");
    vim.paste_text(&mut buf, "xy");
    assert_eq!(vim.mode(), Mode::Insert);
    assert_eq!(marked(&buf), "axy|b");
}

#[test]
fn paste_kind_from_outside_text() {
    let sh = &mut VimShared {
        register: Register {
            text: "x".into(),
            kind: RegisterKind::Char,
        },
        ..Default::default()
    };
    let mut try_paste = |text: &str| {
        let mut buf = buffer("|ab");
        let mut vim = Vim::default();
        let req = PasteRequest {
            before: false,
            count: 1,
            version: buf.version(),
            visual: None,
        };
        vim.apply_paste(sh, &mut buf, text, &req);
        marked(&buf)
    };
    assert_eq!(try_paste("l1\nl2\n"), "ab\n|l1\nl2");
    assert_eq!(try_paste("zz"), "az|zb");
    assert_eq!(try_paste("x"), "a|xb");
}

#[test]
fn stale_paste_is_dropped() {
    let sh = &mut VimShared::default();
    let mut buf = buffer("|abc");
    let mut vim = Vim::default();
    feed(&mut vim, sh, &mut buf, "yl");
    let out = vim.handle_key(sh, &mut buf, keys("p")[0], &CX);
    let VimOutcome::Paste(req) = out else {
        panic!("{out:?}")
    };
    feed(&mut vim, sh, &mut buf, "x");
    let out = vim.apply_paste(sh, &mut buf, "a", &req);
    assert_eq!(out, VimOutcome::Error(tr(Msg::VimPasteStale).to_string()));
    assert_eq!(marked(&buf), "|bc");
    // An insert in progress drops it too.
    let mut buf = buffer("|abc");
    let req = PasteRequest {
        version: buf.version(),
        before: false,
        count: 1,
        visual: None,
    };
    feed(&mut vim, sh, &mut buf, "i");
    let out = vim.apply_paste(sh, &mut buf, "a", &req);
    assert!(matches!(out, VimOutcome::Error(_)));
    assert_eq!(buf.text(), "abc");
}

#[test]
fn paste_count_too_large() {
    let mut sh = VimShared {
        register: Register {
            text: "a".repeat(1000),
            kind: RegisterKind::Char,
        },
        ..Default::default()
    };
    let (text, _, out) = run_with(&mut sh, "|x", "20000p");
    assert_eq!(text, "|x");
    assert_eq!(
        out.last(),
        Some(&VimOutcome::Error(tr(Msg::VimCountTooLarge).to_string()))
    );
    // Exactly at the limit still goes in.
    let mut sh = VimShared {
        register: Register {
            text: "a".repeat(1000),
            kind: RegisterKind::Char,
        },
        ..Default::default()
    };
    let (text, _, _) = run_with(&mut sh, "|x", "10000p");
    assert_eq!(text.chars().count(), 10_000_001 + 1);
}

#[test]
fn text_objects() {
    for (start, notation, want) in [
        // words
        ("foo b|ar baz", "diw", "foo | baz"),
        ("foo b|ar baz", "daw", "foo |baz"),
        ("foo b|ar baz", "ciwX<Esc>", "foo |X baz"),
        ("foo |bar", "daw", "fo|o"),
        ("x |a.b y", "diW", "x | y"),
        ("a\n|\nb", "daw", "|a"),
        ("a\n|\n\nb", "daw", "a\n|b"),
        ("a\n|\nb", "diw", "a\n|\nb"),
        ("a\n|\nb", "ciwX<Esc>", "a\n|X\nb"),
        ("foo  |\n  bar baz", "daw", "foo| baz"),
        ("foo |  ", "daw", "foo |  "),
        ("a\tb|\tc", "diw", "a\tb|c"),
        // quotes
        ("a 'b|c' d", "di'", "a '|' d"),
        ("a 'b|c' d", "da'", "a |d"),
        ("x = 'it''|s'", "di'", "x = '|'"),
        ("|x = 'abc'", "ci'Z<Esc>", "x = '|Z'"),
        ("say \"h|i\"", "di\"", "say \"|\""),
        ("select `a|b` x", "di`", "select `|` x"),
        // Outside any string: the first complete string ahead.
        ("a 'b' |c 'd'", "di'", "a 'b' c '|'"),
        ("a 'b' |c", "di'x", "a 'b'| "),
        ("a 'b|' c 'd'", "di'", "a '|' c 'd'"),
        ("a '|' b", "ci'X<Esc>", "a '|X' b"),
        ("x 'a|b'", "da'", "|x"),
        ("a 'b|c", "di'", "a 'b|c"),
        // brackets
        ("f(a, |b)", "di(", "f(|)"),
        ("f(a, |b)", "da(", "|f"),
        ("f(a, |b)", "dib", "f(|)"),
        ("f(a, |b)", "di)", "f(|)"),
        ("f(a, g(|b))", "di(", "f(a, g(|))"),
        ("f(a, g|(b))", "di(", "f(a, g(|))"),
        ("f(a, g(b)|)", "di(", "f(|)"),
        ("in (\n  1,\n  |2\n)", "di(", "in (\n|)"),
        ("a[1|2]", "di[", "a[|]"),
        ("{|x}", "da{", "|"),
        ("{|x}", "diB", "{|}"),
        ("(a,\n  |b\n)", "di(", "|(\n)"),
        ("(\n|)", "ci(X<Esc>", "(\n|X)"),
        ("f(\n a, |b)", "di(", "f(\n|)"),
        ("(|)", "ci(X<Esc>", "(|X)"),
        // paragraphs
        ("a\n|b\nc\n\nd", "dip", "|\nd"),
        ("a\n|b\nc\n\nd", "dap", "|d"),
        ("a\n\n|b\nc", "dap", "|a"),
        ("a\n|\nb\nc", "dap", "|a"),
        // not found
        ("|abc", "di(x", "|bc"),
        ("|abc", "da\"x", "|bc"),
    ] {
        case(start, notation, want);
    }
    let mut sh = VimShared::default();
    run_with(&mut sh, "a\n|b\nc\n\nd", "yip");
    assert_eq!(
        (sh.register.text.as_str(), sh.register.kind),
        ("a\nb\nc\n", RegisterKind::Line)
    );
    // `aw` on an empty line takes the line below too, as a linewise delete.
    let mut sh = VimShared::default();
    run_with(&mut sh, "a\n|\nb", "daw");
    assert_eq!(
        (sh.register.text.as_str(), sh.register.kind),
        ("\nb\n", RegisterKind::Line)
    );
    // The lines between brackets are taken as lines.
    let mut sh = VimShared::default();
    run_with(&mut sh, "(\n  a\n  |)x", "di(");
    assert_eq!(
        (sh.register.text.as_str(), sh.register.kind),
        ("  a\n", RegisterKind::Line)
    );
}

/// The text-object half of [`edge_cases_never_panic`].
fn text_objects_at_edges() {
    let seqs = [
        "diw", "daw", "diW", "daW", "di'", "da\"", "di(", "da(", "dip", "dap", "ci(<Esc>",
        "ci'<Esc>", "ciw<Esc>", "yip", "yap", "da{", "di[", "dib", "diB",
    ];
    for text in [
        "",
        "\n",
        "a",
        "ação\n東京",
        "\t\tx\n\n",
        "a \n  b",
        "'",
        "''",
        "()",
        "(\n)",
        "( \n )",
        "'a''",
        "\n\n",
    ] {
        let probe = Buffer::from_text(text);
        for line in 0..probe.line_count() {
            for col in 0..probe.line_len(line).max(1) {
                for seq in seqs {
                    let mut buf = Buffer::from_text(text);
                    buf.set_cursor(Pos { line, col });
                    let mut vim = Vim::default();
                    let mut sh = VimShared::default();
                    feed(&mut vim, &mut sh, &mut buf, seq);
                    let c = buf.cursor();
                    let what = format!("{text:?} {line},{col} {seq}");
                    assert_eq!(vim.mode(), Mode::Normal, "{what}");
                    assert!(!buf.in_group(), "{what}");
                    assert!(c.line < buf.line_count(), "{what}");
                    assert!(
                        c.col <= buf.line_len(c.line).saturating_sub(1),
                        "{what}: {c:?}"
                    );
                    feed(&mut vim, &mut sh, &mut buf, "u");
                    assert_eq!(buf.text(), text, "{what}");
                }
            }
        }
    }
}

#[test]
fn dot_repeat() {
    for (start, notation, want) in [
        ("|a b c d", "dw.", "|c d"),
        ("|a b c d e f g", "d3w.", "|g"),
        ("|a b c d e f g", "d3w2.", "|f g"),
        ("|a b c d", "dw2.", "|d"),
        ("|x\ny", "ciwA<Esc>j.", "A\n|A"),
        ("|a\nb", "A;<Esc>j.", "a;\nb|;"),
        ("|a", "ox<Esc>.", "a\nx\n|x"),
        ("|a", "yyp.", "a\na\n|a"),
        ("|abc", "x..", "|"),
        ("|a b c", "dw.u", "|b c"),
        ("|a b", "dwu.", "|b"),
        ("|abc", "~.", "AB|c"),
        ("|a\nb\nc", "J.", "a b| c"),
        // `.` replaces the same char again.
        ("|ab", "rx.", "|xb"),
        // A yank is no change: `.` with no change before does nothing.
        ("|a b", "yw.", "|a b"),
        // A count given to `.` stays for the next ones, as in vim.
        ("|a b c d e f g", "d3w2..", "|"),
        ("|abcdef", "3x.", "|"),
        ("|x", "3ia<Esc>.", "aaaa|aax"),
        ("|x", "3ia<Esc>2.", "aaa|aax"),
        ("|abc", "yl3p2.", "aaaaa|abc"),
        ("|a\nb\nc\nd\ne", "2dd.", "|e"),
        // Motions, `u` and `Ctrl+r` are not changes.
        ("|a b c d", "dwuw.", "a |c d"),
        ("|a b c d", "dw.u<C-r>.", "|d"),
        // Arrows in an insert are part of the change (Decision 12).
        ("|ab\ncd", "ix<Right>y<Esc>j0.", "xayb\nxc|yd"),
        // A command that fails drops the rest of the change, as in vim.
        ("|axb\ncd", "cfxZ<Esc>j.", "Zb\n|cd"),
        ("|axb\ncd", "cfxoq<Esc>j.", "oqb\nc|d"),
    ] {
        case(start, notation, want);
    }
}

#[test]
fn dot_repeat_is_one_undo_group() {
    for (start, notation, after_first) in [
        ("|a b c d", "dw.", "b c d"),
        ("|x\ny", "ciwAB<Esc>j.", "AB\ny"),
        ("|a", "3ox<Esc>.", "a\nx\nx\nx"),
        ("|abc", "yl3p.", "aaaabc"),
        ("|a\nb\nc", "J.", "a b\nc"),
    ] {
        let (mut buf, vim, _) = run_buf(&mut VimShared::default(), start, notation);
        let what = format!("{start:?} + {notation:?}");
        assert!(!buf.in_group(), "{what}");
        assert_eq!(vim.mode(), Mode::Normal, "{what}");
        assert!(buf.undo(), "{what}");
        assert_eq!(buf.text(), after_first, "{what}");
    }
    // A failed repeat adds no undo step.
    case("|axb\ncd", "cfxZ<Esc>j.u", "|axb\ncd");
}

#[test]
fn dot_repeat_outcome_and_register() {
    // The replayed delete still reports its text for the clipboard.
    let mut sh = VimShared::default();
    let (got, _, out) = run_with(&mut sh, "|ab cd", "dw.");
    assert_eq!(got, "|");
    assert_eq!(out.last(), Some(&VimOutcome::Copied("cd".into())));
    assert_eq!(sh.register.text, "cd");
    // A change replayed reports its text even though the insert follows.
    let (_, _, out) = run_with(&mut VimShared::default(), "|a b", "cwX<Esc>w.");
    assert_eq!(out.last(), Some(&VimOutcome::Copied("b".into())));
    // `p` replayed reads the register at once, with no clipboard round trip.
    let mut buf = buffer("|ab");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "ylp");
    let out = vim.handle_key(&mut sh, &mut buf, keys(".")[0], &CX);
    assert_eq!(out, VimOutcome::Handled);
    assert_eq!(marked(&buf), "aa|ab");
    // The change is shared between tabs, as in vim.
    let mut other = buffer("|xyz");
    let mut vim2 = Vim::default();
    feed(&mut vim2, &mut sh, &mut other, ".");
    assert_eq!(marked(&other), "x|ayz");
}

#[test]
fn dot_repeat_recording() {
    let mut buf = buffer("|abc");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    // Counts are not part of the keys: `.` takes the count apart.
    feed(&mut vim, &mut sh, &mut buf, "2d1l");
    let change = sh.last_change.clone().map(|c| (c.keys, c.count));
    assert_eq!(change, Some((rec(keys("dl")), Some(2))));
    // An insert is recorded up to its Esc, a terminal paste in it too.
    feed(&mut vim, &mut sh, &mut buf, "ix");
    vim.paste_text(&mut buf, "y\r\nz");
    feed(&mut vim, &mut sh, &mut buf, "<Esc>");
    let change = sh.last_change.clone().map(|c| (c.keys, c.count));
    let mut want = keys("ix");
    want.extend(keys("y").into_iter().chain(keys("z")));
    want.insert(3, KeyEvent::from(KeyCode::Char('\n')));
    want.extend(keys("<Esc>"));
    assert_eq!(change, Some((rec(want), None)));
    // A command left half typed and `reset` record nothing; an insert
    // ended by `reset` is the last change, as any insert left in vim.
    feed(&mut vim, &mut sh, &mut buf, "d");
    vim.reset(&mut sh, &mut buf);
    assert_eq!(sh.last_change.as_ref().map(|c| c.keys.len()), Some(6));
    feed(&mut vim, &mut sh, &mut buf, "ixx");
    vim.reset(&mut sh, &mut buf);
    assert_eq!(
        sh.last_change.clone().map(|c| c.keys),
        Some(rec(keys("ixx")))
    );
    // `.` itself, `u` and `Ctrl+r` never become the last change.
    feed(&mut vim, &mut sh, &mut buf, ".u<C-r>");
    assert_eq!(
        sh.last_change.clone().map(|c| c.keys),
        Some(rec(keys("ixx")))
    );
}

#[test]
fn dot_repeat_at_edges() {
    let seqs = [
        "x.",
        "dw.",
        "dd.",
        "J.",
        "~.",
        "rx.",
        "ox<Esc>.",
        "ciwx<Esc>.",
        "yyp.",
        "3x.",
        "2dd3.",
        "A!<Esc>j.",
        "S<Esc>.",
        "D.",
        "cc<Esc>k.",
    ];
    for text in ["", "\n", "a", "ação\n東京", "\t\tx\n\n", "a \n  b"] {
        let probe = Buffer::from_text(text);
        for line in 0..probe.line_count() {
            for col in 0..probe.line_len(line).max(1) {
                for seq in seqs {
                    let mut buf = Buffer::from_text(text);
                    buf.set_cursor(Pos { line, col });
                    let mut vim = Vim::default();
                    let mut sh = VimShared::default();
                    feed(&mut vim, &mut sh, &mut buf, seq);
                    let c = buf.cursor();
                    let what = format!("{text:?} {line},{col} {seq}");
                    assert_eq!(vim.mode(), Mode::Normal, "{what}");
                    assert!(!buf.in_group(), "{what}");
                    assert!(c.line < buf.line_count(), "{what}");
                    assert!(
                        c.col <= buf.line_len(c.line).saturating_sub(1),
                        "{what}: {c:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn paste_undo_cursor_below_the_first_line() {
    // Checked against vim 9.1.
    case("|a\nb\nc", "jyyPu", "a\n|b\nc");
    case("|a\nb\nc", "jyypu", "a\n|b\nc");
    case("|a\nb\nc", "jyy2pu", "a\n|b\nc");
    case("|a\nb\nc", "jyyjpu", "a\nb\n|c");
    case("|a\nb\nc", "jyyjPu", "a\nb\n|c");
}

#[test]
fn visual() {
    // Every expected value checked against vim 9.1.
    for (start, notation, want) in [
        ("|abc def", "vlld", "| def"),
        ("|a\nb\nc", "Vjd", "|c"),
        ("|abc", "vlcX<Esc>", "|Xc"),
        ("|abc", "vl~", "|ABc"),
        ("|abc", "vlU", "|ABc"),
        ("|ABc", "vlu", "|abc"),
        ("|abc", "vlrx", "|xxc"),
        ("|a\nb\nc", "VjJ", "a| b\nc"),
        ("|abcd", "vllold", "a|d"),
        ("|abc", "vl<Esc>gvd", "|c"),
        ("|ab", "v<Esc>", "|ab"),
        ("|ab cd", "yiwwviwp", "ab a|b"),
        ("|abcd abcd", "vldw.", "cd |cd"),
        ("|foo bar", "vawd", "|bar"),
        // On an empty line the selection holds its line break.
        ("a\n|\nb", "vd", "a\n|b"),
        // `$` takes the line break too (none on the last line).
        ("a|bc", "v$d", "|a"),
        ("a|bc\ndef", "v$cX<Esc>", "a|Xdef"),
        ("a|bc\ndef", "v$jd", "|a"),
        // `j` keeps the wanted column, up to the line break.
        ("ab|c\ncd\nef", "vjd", "ab|ef"),
        ("ab|c\ndef", "vhjd", "ab|f"),
        // Motions and `o` move the free end only.
        ("|ab\ncd", "vjohd", "|d"),
        ("ab |cd\nef", "vwd", "ab |f"),
        // `l` reaches the line break (and stops there).
        ("ab|c\ndef", "vld", "ab|def"),
        ("ab|c\ndef", "v2ld", "ab|def"),
        ("a|bc\ndef", "v5ld", "a|def"),
        ("ab|c\ndef", "vllld", "ab|def"),
        ("ab|c\ndef", "vlhd", "a|b\ndef"),
        ("ab|c", "vld", "a|b"),
        // A charwise object makes a linewise selection charwise.
        ("|foo bar\nbaz", "Viwd", "| bar\nbaz"),
        ("x(a |b)y\nz", "Vi(d", "x(|)y\nz"),
        ("|foo bar\nbaz", "Vawd", "|bar\nbaz"),
        // A text object over lines turns the selection linewise.
        ("a\n|b\nc\n\nd", "vipd", "|\nd"),
        ("a\n|b\nc\n\nd", "vip<Esc>", "a\nb\n|c\n\nd"),
        // Case, `r` and `J` over lines; the cursor at the start.
        ("ab|c\ndef\nghi", "vj~", "ab|C\nDEF\nghi"),
        ("ab|c\ndef\nghi", "Vj~", "|ABC\nDEF\nghi"),
        ("ab|c\ndef\nghi", "vjrx", "ab|x\nxxx\nghi"),
        ("ab|c\ndef\nghi", "Vjrx", "|xxx\nxxx\nghi"),
        ("ab|c\ndef\nghi", "vjJ", "abc| def\nghi"),
        ("a\nb\nc\nd", "VjjJ", "a b| c\nd"),
        ("|abc\nd", "vlJ", "abc| d"),
        // Counts do not change what a visual command takes.
        ("|abc", "vl3~", "|ABc"),
        ("|abc\ndef\nghi", "Vj3J", "abc| def\nghi"),
        // Esc: the cursor stays (back within the line); `r<Esc>` only
        // cancels the `r`.
        ("ab|c\ndef", "vj<Esc>", "abc\nde|f"),
        ("|abc\nd", "v$<Esc>", "ab|c\nd"),
        ("|abc", "vlr<Esc>d", "|c"),
        ("|abc", "vl2<Esc>d", "a|bc"),
        // `v`/`V` switch the kind of selection, keeping its ends.
        ("a|bc\ndef", "vVd", "|def"),
        ("a|bc\ndef", "Vvd", "a|c\ndef"),
        // `gv` in normal and in visual (swapping with the current one).
        ("ab|c\ndef", "vjoh<Esc>gv<Esc>", "a|bc\ndef"),
        ("|abc\ndef", "vl<Esc>jvgvd", "|c\ndef"),
        ("|abc\ndef", "vl<Esc>jvgv<Esc>", "a|bc\ndef"),
        ("|abc\ndef", "v$<Esc>jgvd", "|def"),
        ("|abc def", "vlld<Esc>gvd", "|f"),
        ("|ab", "gvd", "|ab"),
        // `.` after a visual change: a region of the same shape.
        ("|a\nb\nc\nd\ne", "Vjdj.", "|c"),
        ("|abcd\nefgh\nijkl\nmnop", "vjld.", "|kl\nmnop"),
        ("|abc\nd\nef", "vjd.", "|f"),
        ("|abc def ghi", "v$d.", "|"),
        ("|abc\ndef\nghi", "v$d.", "|ghi"),
        ("|abc", "vl~.", "|abc"),
        ("|abcdef", "vlrxll.", "xx|xxef"),
        // Undo puts the cursor at the start of the change.
        ("ab|c\ndef", "vjdu", "ab|c\ndef"),
        ("ab|c\ndef", "vjhhdu", "ab|c\ndef"),
        ("a|bc\ndef", "Vjdu", "|abc\ndef"),
        ("  a|b", "Vdu", "|  ab"),
        ("x\n  a|b\ncd", "Vjdu", "x\n|  ab\ncd"),
        ("x\nab|c\ndef", "vk~u", "|x\nabc\ndef"),
        ("a\nb\nc\nd", "VjjJu", "|a\nb\nc\nd"),
        ("a|b\ncd\nef", "yyjVjpu", "ab\n|cd\nef"),
        ("a|b\ncd", "ylvpu", "a|b\ncd"),
    ] {
        case(start, notation, want);
    }
}

#[test]
fn visual_paste() {
    let reg = |text: &str, kind| VimShared {
        register: Register {
            text: text.into(),
            kind,
        },
        ..VimShared::default()
    };
    use RegisterKind::{Char, Line};
    // (start, keys, register, want, register after); checked against vim.
    for (start, notation, preset, want, after) in [
        ("|ab\ncd", "vp", ("xy\n", Line), "\n|xy\nb\ncd", ("a", Char)),
        ("|ab\ncd", "Vp", ("xy", Char), "|xy\ncd", ("ab\n", Line)),
        (
            "a|bc\ncd",
            "vlp",
            ("xy\n", Line),
            "a\n|xy\n\ncd",
            ("bc", Char),
        ),
        (
            "a|bc\ncd",
            "vlp",
            ("x\ny", Char),
            "a|x\ny\ncd",
            ("bc", Char),
        ),
        (
            "ab\n|cd\nef",
            "Vp",
            ("x\ny\n", Line),
            "ab\n|x\ny\nef",
            ("cd\n", Line),
        ),
        (
            "ab\n|cd\nef",
            "Vjp",
            ("x\n", Line),
            "ab\n|x",
            ("cd\nef\n", Line),
        ),
        ("|abc", "v$p", ("x", Char), "|x", ("abc", Char)),
        ("|ab\ncd", "V2p", ("x", Char), "|x\nx\ncd", ("ab\n", Line)),
        (
            "|ab\ncd",
            "v2p",
            ("x\n", Line),
            "\n|x\nx\nb\ncd",
            ("a", Char),
        ),
        // An empty register still deletes the selection.
        ("|ab\ncd", "vlp", ("", Char), "|\ncd", ("ab", Char)),
        // `P` keeps the register (vim 9).
        ("|ab\ncd", "VP", ("xy", Char), "|xy\ncd", ("xy", Char)),
        ("a|bc\ncd", "vlP", ("xy", Char), "ax|y\ncd", ("xy", Char)),
    ] {
        let mut sh = reg(preset.0, preset.1);
        let (got, mode, out) = run_with(&mut sh, start, notation);
        let what = format!("{start:?} + {notation:?}");
        assert_eq!(got, want, "{what}");
        assert_eq!(mode, Mode::Normal, "{what}");
        assert_eq!(
            (sh.register.text.as_str(), sh.register.kind),
            after,
            "{what}"
        );
        // `p` sends the replaced text to the clipboard; `P` sends nothing.
        let copied = out.iter().any(|o| matches!(o, VimOutcome::Copied(_)));
        assert_eq!(copied, notation.ends_with('p'), "{what}");
    }
    // The request carries the selection.
    let mut buf = buffer("a|bc");
    let mut vim = Vim::default();
    let mut sh = VimShared::default();
    feed(&mut vim, &mut sh, &mut buf, "vl");
    let out = vim.handle_key(&mut sh, &mut buf, keys("p")[0], &CX);
    let VimOutcome::Paste(req) = out else {
        panic!("{out:?}");
    };
    assert_eq!(
        req.visual,
        Some(VisualSpan::Chars {
            start: Pos { line: 0, col: 1 },
            end: Pos { line: 0, col: 2 },
        })
    );
    assert_eq!(vim.mode(), Mode::Normal);
}

#[test]
fn visual_registers() {
    use RegisterKind::{Char, Line};
    for (start, notation, want, text, kind) in [
        ("a|bc", "vy", "a|bc", "b", Char),
        ("|a\nb\nc", "Vjy", "|a\nb\nc", "a\nb\n", Line),
        ("|abc\nde", "v$y", "|abc\nde", "abc\n", Char),
        ("|foo bar", "viwy", "|foo bar", "foo", Char),
        ("|ab cd", "yiwwviwp", "ab a|b", "cd", Char),
        // A yank puts the cursor at the start (linewise: column 0 unless
        // the cursor is on the first line), as vim does.
        ("ab|c\ndef", "vhjy", "ab|c\ndef", "c\nde", Char),
        ("ab\n|cd\nef", "Vky", "|ab\ncd\nef", "ab\ncd\n", Line),
        ("ab\ncd|e\nef", "Vky", "a|b\ncde\nef", "ab\ncde\n", Line),
        ("a|bc\ndef", "Vjy", "|abc\ndef", "abc\ndef\n", Line),
        ("ab|c", "Vhy", "|abc", "abc\n", Line),
        ("|abc\nde\nfgh", "v$jy", "|abc\nde\nfgh", "abc\nde\n", Char),
        (
            "|abc\nde\nfghij",
            "lllvjjy",
            "ab|c\nde\nfghij",
            "c\nde\nfgh",
            Char,
        ),
        ("ab|c\ndef", "vly", "ab|c\ndef", "c\n", Char),
        ("|foo bar\nbaz", "Viwy", "|foo bar\nbaz", "foo", Char),
        ("x(a |b)y\nz", "Vi(y", "x(|a b)y\nz", "a b", Char),
    ] {
        let mut sh = VimShared::default();
        let (got, mode, _) = run_with(&mut sh, start, notation);
        let what = format!("{start:?} + {notation:?}");
        assert_eq!((got.as_str(), mode), (want, Mode::Normal), "{what}");
        assert_eq!(
            (sh.register.text.as_str(), sh.register.kind),
            (text, kind),
            "{what}"
        );
    }
    // `y` reports the text for the clipboard.
    let (_, _, out) = run("a|bc", "vly");
    assert_eq!(out.last(), Some(&VimOutcome::Copied("bc".into())));
}

#[test]
fn visual_modes() {
    for (notation, mode) in [
        ("v", Mode::Visual),
        ("vV", Mode::VisualLine),
        ("Vv", Mode::Visual),
        ("vv", Mode::Normal),
        ("VV", Mode::Normal),
        ("v<Esc>", Mode::Normal),
        ("v<C-c>", Mode::Normal),
        ("vlx", Mode::Normal),
        ("vlc", Mode::Insert),
        ("vlr", Mode::Visual),
        ("viw", Mode::Visual),
    ] {
        let (_, got, _) = run("|ab cd", notation);
        assert_eq!(got, mode, "{notation:?}");
    }
    // The leader runs, in normal and in visual (which stays).
    let (_, mode, out) = run("|ab", "<Space>r");
    assert_eq!((mode, out.last()), (Mode::Normal, Some(&VimOutcome::Run)));
    let (_, mode, out) = run("|ab", "vl<Space>r");
    assert_eq!((mode, out.last()), (Mode::Visual, Some(&VimOutcome::Run)));
    // The leader shows as pending; another key after it does nothing.
    let mut buf = buffer("|ab");
    let mut vim = Vim::default();
    let mut sh = VimShared::default();
    feed(&mut vim, &mut sh, &mut buf, "<Space>");
    assert_eq!(vim.pending_keys(), "<Space>");
    let out = feed(&mut vim, &mut sh, &mut buf, "x");
    assert_eq!(out, vec![VimOutcome::Handled]);
    assert_eq!(
        (marked(&buf), vim.pending_keys()),
        ("|ab".into(), "".into())
    );
    // Visual mode keeps the block cursor; waiting for `r`'s char, an
    // underline.
    feed(&mut vim, &mut sh, &mut buf, "v");
    assert_eq!(vim.cursor_shape(), CursorShape::Block);
    feed(&mut vim, &mut sh, &mut buf, "r");
    assert_eq!(vim.cursor_shape(), CursorShape::Underline);
}

#[test]
fn visual_span_and_text() {
    let span = |start: &str, notation: &str| {
        let (buf, vim, _) = run_buf(&mut VimShared::default(), start, notation);
        (vim.visual_span(&buf), vim.selected_text(&buf))
    };
    let p = |line, col| Pos { line, col };
    assert_eq!(span("|ab", "l"), (None, None));
    assert_eq!(
        span("a|bc\nde", "vj"),
        (
            Some(VisualSpan::Chars {
                start: p(0, 1),
                end: p(1, 1)
            }),
            Some("bc\nde".into())
        )
    );
    // Backwards: the ends come ordered.
    assert_eq!(
        span("ab\nc|d", "vk").0,
        Some(VisualSpan::Chars {
            start: p(0, 1),
            end: p(1, 1)
        })
    );
    assert_eq!(
        span("ab\n|cd\nef", "Vk"),
        (
            Some(VisualSpan::Lines { first: 0, last: 1 }),
            Some("ab\ncd\n".into())
        )
    );
    // `$` reaches the line break.
    assert_eq!(
        span("|ab\ncd", "v$"),
        (
            Some(VisualSpan::Chars {
                start: p(0, 0),
                end: p(0, 2)
            }),
            Some("ab\n".into())
        )
    );
    // An empty buffer selects nothing.
    assert_eq!(span("", "v").1, Some(String::new()));
    // The last selection is kept for `gv` and the marks.
    let (buf, vim, _) = run_buf(&mut VimShared::default(), "|abc\nd", "vj$<Esc>");
    let last = vim.last_visual().expect("last visual");
    assert_eq!(
        (last.mode, last.anchor, last.cursor, last.dollar),
        (Mode::Visual, p(0, 0), p(1, 1), true)
    );
    assert_eq!(vim.visual_span(&buf), None);
}

#[test]
fn visual_dot_records_from_the_operator() {
    let mut buf = buffer("|abc def");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    // `v` and the motions are not replayed: only the operator, and the
    // shape of the region taken before it.
    feed(&mut vim, &mut sh, &mut buf, "vlld");
    let change = sh.last_change.clone().expect("change");
    assert_eq!(change.keys, rec(keys("d")));
    assert_eq!(
        change.visual,
        Some(VisualShape {
            mode: Mode::Visual,
            lines: 1,
            width: Some(3),
        })
    );
    feed(&mut vim, &mut sh, &mut buf, "Vc");
    feed(&mut vim, &mut sh, &mut buf, "xy<Esc>");
    let change = sh.last_change.clone().expect("change");
    assert_eq!(change.keys, rec(keys("cxy<Esc>")));
    assert_eq!(
        change.visual,
        Some(VisualShape {
            mode: Mode::VisualLine,
            lines: 1,
            width: None,
        })
    );
    // A yank, a motion or leaving the selection is no change.
    feed(&mut vim, &mut sh, &mut buf, "vy");
    feed(&mut vim, &mut sh, &mut buf, "vl<Esc>");
    assert_eq!(
        sh.last_change.clone().map(|c| c.keys),
        Some(rec(keys("cxy<Esc>")))
    );
    // Multi-line charwise: the end column; `$`: to the end of the line.
    let (_, _, _) = run_with(&mut sh, "|ab\ncd\nef", "vjjld");
    assert_eq!(
        sh.last_change.clone().and_then(|c| c.visual),
        Some(VisualShape {
            mode: Mode::Visual,
            lines: 3,
            width: Some(1),
        })
    );
    let (_, _, _) = run_with(&mut sh, "|ab\ncd", "v$d");
    assert_eq!(
        sh.last_change.clone().and_then(|c| c.visual),
        Some(VisualShape {
            mode: Mode::Visual,
            lines: 1,
            width: None,
        })
    );
    // `.` replays as one undo step, leaving visual mode.
    let (mut buf, vim, _) = run_buf(&mut VimShared::default(), "|ab\ncd\nef\ngh", "Vjdj.");
    assert_eq!(vim.mode(), Mode::Normal);
    assert!(!buf.in_group());
    buf.undo();
    assert_eq!(buf.text(), "ef\ngh");
}

#[test]
fn reset_commits_an_insert_for_dot() {
    let mut buf = buffer("|a");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "ix");
    vim.reset(&mut sh, &mut buf);
    assert_eq!(
        sh.last_change.clone().map(|c| c.keys),
        Some(rec(keys("ix")))
    );
    feed(&mut vim, &mut sh, &mut buf, "l.");
    assert_eq!(marked(&buf), "x|xa");
    // A reset in visual mode leaves it, keeping the selection for `gv`.
    feed(&mut vim, &mut sh, &mut buf, "0vl");
    vim.reset(&mut sh, &mut buf);
    assert_eq!(vim.mode(), Mode::Normal);
    feed(&mut vim, &mut sh, &mut buf, "gvd");
    assert_eq!(marked(&buf), "|a");
}

#[test]
fn async_paste_is_dropped_in_visual_or_pending() {
    for pending in ["v", "V", "d", "2", "g", "<Space>"] {
        let mut buf = buffer("|ab");
        let mut sh = VimShared::default();
        let mut vim = Vim::default();
        let req = PasteRequest {
            before: false,
            count: 1,
            version: buf.version(),
            visual: None,
        };
        feed(&mut vim, &mut sh, &mut buf, pending);
        let out = vim.apply_paste(&mut sh, &mut buf, "x", &req);
        assert_eq!(
            out,
            VimOutcome::Error(tr(Msg::VimPasteStale).to_string()),
            "{pending:?}"
        );
        assert_eq!(buf.text(), "ab", "{pending:?}");
    }
}

#[test]
fn visual_at_edges() {
    let seqs = [
        "vd",
        "vx",
        "vjd",
        "Vd",
        "Vjd",
        "v$d",
        "vjc<Esc>",
        "Vc<Esc>",
        "vy",
        "Vjy",
        "vp",
        "VP",
        "vr-",
        "v~",
        "VU",
        "vu",
        "vJ",
        "VjJ",
        "voh<Esc>",
        "viwd",
        "vawd",
        "vipd",
        "vi(d",
        "vjd.",
        "Vd.",
        "vl<Esc>gvd",
        "v$jy",
        "vkd",
        "Vkd",
    ];
    for text in ["", "\n", "a", "ação\n東京", "\t\tx\n\n", "a \n  b"] {
        let probe = Buffer::from_text(text);
        for line in 0..probe.line_count() {
            for col in 0..probe.line_len(line).max(1) {
                for seq in seqs {
                    let mut buf = Buffer::from_text(text);
                    buf.set_cursor(Pos { line, col });
                    let mut vim = Vim::default();
                    let mut sh = VimShared {
                        register: Register {
                            text: "z".into(),
                            kind: RegisterKind::Char,
                        },
                        ..VimShared::default()
                    };
                    feed(&mut vim, &mut sh, &mut buf, seq);
                    let c = buf.cursor();
                    let what = format!("{text:?} {line},{col} {seq}");
                    assert_eq!(vim.mode(), Mode::Normal, "{what}");
                    assert!(!buf.in_group(), "{what}");
                    assert!(c.line < buf.line_count(), "{what}");
                    assert!(
                        c.col <= buf.line_len(c.line).saturating_sub(1),
                        "{what}: {c:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn visual_block() {
    // Every expected value checked against vim 9.1.
    for (start, notation, want) in [
        ("|1\n2\n3", "<C-v>jjI'<Esc>", "|'1\n'2\n'3"),
        // The flow the block exists for: a list into SQL values.
        (
            "|10\n20\n300",
            "<C-v>jjI'<Esc>gv$A',<Esc>",
            "|'10',\n'20',\n'300',",
        ),
        // `I` skips the lines that end before the block; `A` pads them;
        // `$A` appends at every line's end.
        ("ab|cd\nx\nabcd", "<C-v>jjI-<Esc>", "ab|-cd\nx\nab-cd"),
        ("ab|cd\nab\nabcd", "<C-v>jjI-<Esc>", "ab|-cd\nab-\nab-cd"),
        ("a|bc\nx\nabc", "<C-v>jjA-<Esc>", "a|b-c\nx -\nab-c"),
        ("|ab\nx\nabc", "<C-v>jj$A;<Esc>", "|ab;\nx;\nabc;"),
        ("|a\n\nb", "<C-v>jjI-<Esc>", "|-a\n-\n-b"),
        ("|a\n\nb", "<C-v>jjA-<Esc>", "|a-\n -\nb-"),
        ("|a\n\nb", "<C-v>jj$A-<Esc>", "|a-\n-\nb-"),
        // After `I`/`A` the cursor goes to the block's left column; with
        // nothing typed, or off the first line, it stays as `Esc` leaves it.
        ("a|bc\nabc\nabc", "<C-v>jjIxy<Esc>", "a|xybc\naxybc\naxybc"),
        ("a|bc\nabc\nabc", "<C-v>jjlAxy<Esc>", "a|bcxy\nabcxy\nabcxy"),
        ("a|bc", "<C-v>Ixy<Esc>", "a|xybc"),
        ("a|bc", "<C-v>Axy<Esc>", "a|bxyc"),
        ("a|bc\nabc", "<C-v>jI<Esc>", "|abc\nabc"),
        ("a|bc\nabc", "<C-v>jIx<Left>y<Esc>", "a|yxbc\nayxbc"),
        ("a|bc\nabc", "<C-v>jIx<Down>y<Esc>", "axbc\nab|yc"),
        (
            "a|bc\nabc\nabc",
            "<C-v>jj3Ix<Esc>",
            "a|xxxbc\naxxxbc\naxxxbc",
        ),
        // A line break typed keeps the text on the first line only.
        ("|a\nb", "<C-v>jIx<CR>y<Esc>", "x\n|ya\nb"),
        ("a|bc\nabc", "<C-v>jlAx<CR>y<Esc>", "abcx\n|y\nabc"),
        // Delete and change; the cursor at the top-left corner.
        ("|abc\nabc\nabc", "<C-v>jjld", "|c\nc\nc"),
        ("a|bc\nx\nabc", "<C-v>jjld", "|a\nx\na"),
        ("ab|c\nabc", "<C-v>jhd", "|a\na"),
        ("abc\nab|c", "<C-v>khd", "|a\na"),
        ("ab|cdef\nx\nabc", "<C-v>jj$d", "a|b\nx\nab"),
        ("|abc\nabc", "<C-v>jlcX<Esc>", "|Xc\nXc"),
        ("a|bcd\nabcd\nabcd", "<C-v>jjlcxy<Esc>", "ax|yd\naxyd\naxyd"),
        ("a|bc\nx\nabc", "<C-v>jjlcxy<Esc>", "ax|y\nxxy\naxy"),
        ("ab|c\nx\nabc", "<C-v>jjcxy<Esc>", "abx|y\nx\nabxy"),
        ("a|bc\nx\nabc", "<C-v>jj$cxy<Esc>", "ax|y\nxxy\naxy"),
        ("a|bc\nabc", "<C-v>jlc<Esc>", "|a\na"),
        // Replace and case, on what each line has.
        ("|abc\nabc", "<C-v>jlrx", "|xxc\nxxc"),
        ("|abc\nabc", "<C-v>jl~", "|ABc\nABc"),
        ("a|bc\nx\nabc", "<C-v>jjlrx", "a|xx\nx\naxx"),
        ("a|bc\nx\nabc", "<C-v>jj$rx", "a|xx\nx\naxx"),
        ("a|bc\nx\nabc", "<C-v>jj$U", "a|BC\nx\naBC"),
        ("abc\nx\na|bc", "<C-v>kklU", "a|BC\nx\naBC"),
        ("a|BC\nABC", "<C-v>jlu", "a|bc\nAbc"),
        // Corners: `o` goes diagonally, `O` along the line.
        ("|abc\nabc", "<C-v>jlOld", "a|c\nac"),
        ("|abc\nabc", "<C-v>jlold", "a|c\nac"),
        ("a|bcd\nab", "<C-v>jllOd", "a|d\na"),
        ("abcd\na|b", "<C-v>kllOd", "a|d\na"),
        ("a|bcd\nabcd", "<C-v>j$Od", "|a\na"),
        ("a|bcd\nabcd", "<C-v>j$od", "|a\na"),
        // Ctrl+v switches to and from the other visual modes.
        ("a|bcd\nabcd", "vjl<C-v>d", "a|d\nad"),
        ("a|bcd\nabcd", "Vjl<C-v>d", "a|d\nad"),
        ("a|bcd\nabcd", "<C-v>jlvd", "a|d"),
        ("a|bcd\nabcd", "<C-v>jlVd", "|"),
        ("a|bcd\nabcd", "<C-v>jl<C-v>d", "abcd\nab|cd"),
        // Putting a block.
        ("|abc\nabc", "<C-v>jly$p", "abc|ab\nabcab"),
        ("|Z\n1\n2", "ylj<C-v>jp", "Z\n|Z\nZ"),
        // Repeat and undo.
        (
            "|1\n2\n3\n4\n5\n6",
            "<C-v>jI-<Esc>jj.",
            "-1\n-2\n|-3\n-4\n5\n6",
        ),
        (
            "|1\n2\n3\n4\n5\n6",
            "<C-v>j$A,<Esc>jj.",
            "1,\n2,\n|3,\n4,\n5\n6",
        ),
        (
            "|12\n2\n3\n4\n5\n6",
            "<C-v>jlA,<Esc>jj.",
            "12,\n2 ,\n|3 ,\n4 ,\n5\n6",
        ),
        (
            "|abc\nabc\nabc\nabc",
            "<C-v>jlcX<Esc>jj.",
            "Xc\nXc\n|Xc\nXc",
        ),
        ("a|bc\nabc\nabc", "<C-v>jjd.", "|a\na\na"),
        ("|1\n2\n3", "<C-v>jjI'<Esc>u", "|1\n2\n3"),
        ("a|bc\nabc\nabc", "<C-v>jjIxy<Esc>u", "a|bc\nabc\nabc"),
        ("a|bc\nx\nabc", "<C-v>jjAxy<Esc>u", "ab|c\nx\nabc"),
        ("|abc\nabc", "<C-v>jl$A,<Esc>u", "ab|c\nabc"),
        (
            "|abc\nabc\nabc\nabc",
            "<C-v>jlcX<Esc>u",
            "|abc\nabc\nabc\nabc",
        ),
        ("a|bc\nabc", "<C-v>jlcX<Esc>u", "a|bc\nabc"),
        // `gv` after a change selects the same corners again.
        ("a|bc\nx\nabc", "<C-v>jjAxy<Esc>gvd", "a|xyc\nxxy\naxyc"),
        ("a|bc\nabc\nabc", "<C-v>jjIxy<Esc>gvd", "a|ybc\naybc\naybc"),
        ("a|bcde\nabcde\nabcde", "<C-v>jjdgvd", "a|de\nade\nade"),
    ] {
        case(start, notation, want);
    }
}

#[test]
fn visual_block_corners_state() {
    let block = Some(VisualSpan::Block {
        first: 0,
        last: 1,
        left: 0,
        right: Some(1),
    });
    for (notation, cursor) in [
        ("<C-v>jlO", Pos { line: 1, col: 0 }),
        ("<C-v>jlo", Pos { line: 0, col: 0 }),
    ] {
        let (buf, vim, _) = run_buf(&mut VimShared::default(), "|abc\nabc", notation);
        assert_eq!(vim.mode(), Mode::VisualBlock, "{notation}");
        assert_eq!(buf.cursor(), cursor, "{notation}");
        assert_eq!(vim.visual_span(&buf), block, "{notation}");
    }
    // `$` makes the block run to the end of every line.
    let (buf, vim, _) = run_buf(&mut VimShared::default(), "a|bc\nx\nabcd", "<C-v>jj$");
    assert_eq!(
        vim.visual_span(&buf),
        Some(VisualSpan::Block {
            first: 0,
            last: 2,
            left: 1,
            right: None
        })
    );
    assert_eq!(vim.selected_text(&buf), Some("bc\n\nbcd".into()));
}

#[test]
fn visual_block_registers() {
    use RegisterKind::Block;
    // (start, keys, want, register text); checked against vim 9.1. A
    // line that ends before the block gives spaces as wide as the block
    // (with `$`, as wide as the longest line's part), one that reaches
    // it the part it has.
    for (start, notation, want, text) in [
        ("|abc\nabc", "<C-v>jly", "|abc\nabc", "ab\nab"),
        ("abc\na|bc", "<C-v>kly", "a|bc\nabc", "bc\nbc"),
        ("ab|c\nabc", "<C-v>jhy", "a|bc\nabc", "bc\nbc"),
        ("ab|c\nx\nabc", "<C-v>jjy", "ab|c\nx\nabc", "c\n \nc"),
        ("ab|c\n\nabc", "<C-v>jjy", "ab|c\n\nabc", "c\n \nc"),
        ("a|bc\nx\nabcd", "<C-v>jj$y", "a|bc\nx\nabcd", "bc\n\nbcd"),
        ("ab|c\nx\nabcd", "<C-v>jj$y", "ab|c\nx\nabcd", "c\n   \ncd"),
        ("|abc\nabc", "<C-v>jl$y", "|abc\nabc", "abc\nabc"),
        ("ab|c\nx\nabc", "<C-v>jjd", "a|b\nx\nab", "c\n \nc"),
        ("a|bc\nx\nabc", "<C-v>jjld", "|a\nx\na", "bc\n\nbc"),
        (
            "ab|cdef\nx\nabc",
            "<C-v>jj$d",
            "a|b\nx\nab",
            "cdef\n     \nc",
        ),
        ("|abc\nabc", "<C-v>jlcX<Esc>", "|Xc\nXc", "ab\nab"),
    ] {
        let mut sh = VimShared::default();
        let (got, mode, _) = run_with(&mut sh, start, notation);
        let what = format!("{start:?} + {notation:?}");
        assert_eq!((got.as_str(), mode), (want, Mode::Normal), "{what}");
        assert_eq!(
            sh.register,
            Register {
                text: text.into(),
                kind: Block
            },
            "{what}"
        );
    }
    let (_, _, out) = run("|abc\nabc", "<C-v>jly");
    assert_eq!(out.last(), Some(&VimOutcome::Copied("ab\nab".into())));
}

#[test]
fn block_paste() {
    use RegisterKind::{Block, Char, Line};
    // (start, keys, register, want, register after); checked against vim
    // 9.1. A row is padded to the block's width when text follows it.
    for (start, notation, preset, want, after) in [
        ("|ab", "p", ("1\n2", Block), "a|1b\n 2", ("1\n2", Block)),
        (
            "a|bcd\nabcd\nabcd",
            "p",
            ("X\nYY", Block),
            "ab|X cd\nabYYcd\nabcd",
            ("X\nYY", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "P",
            ("X\nYY", Block),
            "a|X bcd\naYYbcd\nabcd",
            ("X\nYY", Block),
        ),
        (
            "a|bcd\nab\nabcd",
            "p",
            ("X\nYY\nZ", Block),
            "ab|X cd\nabYY\nabZ cd",
            ("X\nYY\nZ", Block),
        ),
        (
            "a|bcd\nab\nabcd",
            "lp",
            ("X\nYY\nZ", Block),
            "abc|X d\nab YY\nabcZ d",
            ("X\nYY\nZ", Block),
        ),
        (
            "abc|d\nab",
            "p",
            ("X\nYY\nZ", Block),
            "abcd|X\nab  YY\n    Z",
            ("X\nYY\nZ", Block),
        ),
        (
            "a|bcd\nabcd",
            "3p",
            ("X\nYY", Block),
            "ab|X X X cd\nabYYYYYYcd",
            ("X\nYY", Block),
        ),
        (
            "abc|d\nab",
            "3p",
            ("X\nYY", Block),
            "abcd|X X X\nab  YYYYYY",
            ("X\nYY", Block),
        ),
        ("|", "p", ("X\nYY", Block), "|X\nYY", ("X\nYY", Block)),
        ("|", "P", ("X\nYY", Block), "|X\nYY", ("X\nYY", Block)),
        (
            "\n|\nab",
            "p",
            ("X\nYY", Block),
            "\n|X\nYYab",
            ("X\nYY", Block),
        ),
        ("a|b\nab", "p", ("X\n", Block), "ab|X\nab", ("X\n", Block)),
        (
            "a|bcd\nabcd\nabcd",
            "pu",
            ("X\nYY", Block),
            "a|bcd\nabcd\nabcd",
            ("X\nYY", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "jpu",
            ("X\nYY", Block),
            "abcd\na|bcd\nabcd",
            ("X\nYY", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "p.",
            ("X\nYY", Block),
            "abX|X  cd\nabYYYYcd\nabcd",
            ("X\nYY", Block),
        ),
        (
            "a|b\tc\nab\tc",
            "p",
            ("X\nYY", Block),
            "ab|X \tc\nabYY\tc",
            ("X\nYY", Block),
        ),
        // A block over chars goes in as a block from their start.
        (
            "a|bcd\nabcd",
            "vlp",
            ("X\nYY", Block),
            "a|X d\naYYbcd",
            ("bc", Char),
        ),
        (
            "a|bcd\nabcd",
            "vjp",
            ("X\nYY", Block),
            "a|X cd\n YY",
            ("bcd\nab", Char),
        ),
        (
            "a|bcd\nabcd",
            "viwp",
            ("X\nYY", Block),
            "|X\nYYabcd",
            ("abcd", Char),
        ),
        (
            "a|bcd\nabcd",
            "vl2p",
            ("X\nYY", Block),
            "a|X X d\naYYYYbcd",
            ("bc", Char),
        ),
        (
            "ab|c\nabcd",
            "vlp",
            ("X\nYY", Block),
            "ab|X abcd\n  YY",
            ("c\n", Char),
        ),
        // Over a block: a block goes in its place…
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jlp",
            ("X\nYY", Block),
            "a|X d\naYYd\nabcd",
            ("bc\nbc", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jlP",
            ("X\nYY", Block),
            "a|X d\naYYd\nabcd",
            ("X\nYY", Block),
        ),
        (
            "ab|c\nabc\nabc",
            "<C-v>jlp",
            ("X\nYY", Block),
            "ab|X\nabYY\nabc",
            ("c\nc", Block),
        ),
        (
            "abcd\na|bcd\nabcd",
            "<C-v>klp",
            ("X\nYY", Block),
            "a|X d\naYYd\nabcd",
            ("bc\nbc", Block),
        ),
        (
            "a|bcd\nabcd",
            "<C-v>jlp",
            ("X\nYY\nZ", Block),
            "a|X d\naYYd\n Z",
            ("bc\nbc", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jl2p",
            ("X\nYY", Block),
            "a|X X d\naYYYYd\nabcd",
            ("bc\nbc", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jlpu",
            ("X\nYY", Block),
            "a|bcd\nabcd\nabcd",
            ("bc\nbc", Block),
        ),
        // …one line of chars replaces it on every line that reaches it…
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jjlp",
            ("Z", Char),
            "a|Zd\naZd\naZd",
            ("bc\nbc\nbc", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jjlP",
            ("Z", Char),
            "a|Zd\naZd\naZd",
            ("Z", Char),
        ),
        (
            "a|bcd\nx\nabcd",
            "<C-v>jjlp",
            ("Z", Char),
            "a|Zd\nxZ\naZd",
            ("bc\n\nbc", Block),
        ),
        (
            "ab|cd\nx\nabcd",
            "<C-v>jjlp",
            ("Z", Char),
            "ab|Z\nx\nabZ",
            ("cd\n  \ncd", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jjl2p",
            ("Z", Char),
            "aZ|Zd\naZZd\naZZd",
            ("bc\nbc\nbc", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jjlp",
            ("XY", Char),
            "aX|Yd\naXYd\naXYd",
            ("bc\nbc\nbc", Block),
        ),
        (
            "a|bc\nabc\nabc",
            "<C-v>jj$p",
            ("Z", Char),
            "a|Z\naZ\naZ",
            ("bc\nbc\nbc", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jlp",
            ("", Char),
            "a|d\nad\nabcd",
            ("bc\nbc", Block),
        ),
        // …lines go below it (above for `P`), other chars at its corner.
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jlp",
            ("L1\nL2\n", Line),
            "ad\nad\n|L1\nL2\nabcd",
            ("bc\nbc", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jlP",
            ("L1\nL2\n", Line),
            "|L1\nL2\nad\nad\nabcd",
            ("L1\nL2\n", Line),
        ),
        (
            "ab|c\nabc\nabc",
            "<C-v>jlp",
            ("L1\nL2\n", Line),
            "ab\nab\n|L1\nL2\nabc",
            ("c\nc", Block),
        ),
        (
            "a|bcd\n  abcd\nabcd",
            "<C-v>jlp",
            ("  L1\nL2\n", Line),
            "ad\n bcd\n  |L1\nL2\nabcd",
            ("bc\n a", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jlp",
            ("M1\nM2", Char),
            "a|M1\nM2d\nad\nabcd",
            ("bc\nbc", Block),
        ),
        (
            "a|bcd\nabcd\nabcd",
            "<C-v>jlP",
            ("M1\nM2", Char),
            "a|M1\nM2d\nad\nabcd",
            ("M1\nM2", Char),
        ),
        (
            "ab|c\nabc\nabc",
            "<C-v>jlp",
            ("M1\nM2", Char),
            "ab|M1\nM2\nab\nabc",
            ("c\nc", Block),
        ),
    ] {
        let mut sh = VimShared {
            register: Register {
                text: preset.0.into(),
                kind: preset.1,
            },
            ..VimShared::default()
        };
        let (got, mode, _) = run_with(&mut sh, start, notation);
        let what = format!("{start:?} + {notation:?}");
        assert_eq!((got.as_str(), mode), (want, Mode::Normal), "{what}");
        assert_eq!(
            (sh.register.text.as_str(), sh.register.kind),
            after,
            "{what}"
        );
    }
}

#[test]
fn block_paste_count_too_large() {
    // The padded block is what counts: 3 rows × 5000 chars × 1000.
    let row = "x".repeat(5000);
    let mut sh = VimShared {
        register: Register {
            text: format!("{row}\n\n"),
            kind: RegisterKind::Block,
        },
        ..VimShared::default()
    };
    let (got, _, out) = run_with(&mut sh, "|ab", "1000p");
    assert_eq!(got, "|ab");
    assert_eq!(
        out.last(),
        Some(&VimOutcome::Error(tr(Msg::VimCountTooLarge).to_string()))
    );
}

#[test]
fn block_insert_is_one_undo_group() {
    let (mut buf, vim, _) = run_buf(&mut VimShared::default(), "|a\nb\nc", "<C-v>jjAxy<Esc>");
    assert_eq!(buf.text(), "axy\nbxy\ncxy");
    assert_eq!(vim.mode(), Mode::Normal);
    assert!(!buf.in_group());
    buf.undo();
    assert_eq!(buf.text(), "a\nb\nc");
    // The text appears on the other lines only when the insert ends.
    let mut buf = buffer("|a\nb\nc");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "<C-v>jjIxy");
    assert_eq!(
        (vim.mode(), buf.text().as_str()),
        (Mode::Insert, "xya\nb\nc")
    );
    // A reset (the keymap switch) ends the insert without replicating it,
    // as one undo step.
    vim.reset(&mut sh, &mut buf);
    assert_eq!(
        (vim.mode(), buf.text().as_str()),
        (Mode::Normal, "xya\nb\nc")
    );
    assert!(!buf.in_group());
    // Cut off, it is no change for `.` (which would replicate it).
    assert_eq!(sh.last_change, None);
    buf.undo();
    assert_eq!(buf.text(), "a\nb\nc");
}

#[test]
fn block_dot_records_the_shape() {
    let mut sh = VimShared::default();
    run_with(&mut sh, "|abc\nabc\nabc", "<C-v>jjlIx<Esc>");
    let change = sh.last_change.clone().expect("change");
    assert_eq!(change.keys, rec(keys("Ix<Esc>")));
    assert_eq!(
        change.visual,
        Some(VisualShape {
            mode: Mode::VisualBlock,
            lines: 3,
            width: Some(2),
        })
    );
    run_with(&mut sh, "|abc\nabc", "<C-v>j$A,<Esc>");
    assert_eq!(
        sh.last_change.clone().and_then(|c| c.visual),
        Some(VisualShape {
            mode: Mode::VisualBlock,
            lines: 2,
            width: None,
        })
    );
    // `.` replicates as one undo step.
    let (mut buf, _, _) = run_buf(&mut VimShared::default(), "|a\nb\nc\nd", "<C-v>jI-<Esc>jj.");
    assert_eq!(buf.text(), "-a\n-b\n-c\n-d");
    assert!(!buf.in_group());
    buf.undo();
    assert_eq!(buf.text(), "-a\n-b\nc\nd");
}

/// Block commands from every position of awkward texts: back in normal
/// mode, no undo group left open, the cursor within the text, and one undo
/// step bringing the text back.
fn block_at_edges() {
    let seqs = [
        "<C-v>jjI-<Esc>",
        "<C-v>jj$A-<Esc>",
        "<C-v>Gd",
        "<C-v>jlrx",
        "<C-v>jlA-<Esc>",
        "<C-v>jlc-<Esc>",
        "<C-v>j$c-<Esc>",
        "<C-v>Gy",
        "<C-v>jl~",
        "<C-v>jlp",
        "<C-v>jlP",
        "<C-v>jI-<CR>-<Esc>",
        "<C-v>jI<BS><BS>-<Esc>",
        "p",
        "P",
        "3p",
    ];
    for text in ["", "\n", "a", "ação\n東京", "\t\tx\n\n", "a \n  b"] {
        let probe = Buffer::from_text(text);
        for line in 0..probe.line_count() {
            for col in 0..probe.line_len(line).max(1) {
                for seq in seqs {
                    for preset in ["z\nyy", "q"] {
                        let mut buf = Buffer::from_text(text);
                        buf.set_cursor(Pos { line, col });
                        let mut vim = Vim::default();
                        let mut sh = VimShared {
                            register: Register {
                                text: preset.into(),
                                kind: if preset.contains('\n') {
                                    RegisterKind::Block
                                } else {
                                    RegisterKind::Char
                                },
                            },
                            ..VimShared::default()
                        };
                        feed(&mut vim, &mut sh, &mut buf, seq);
                        let c = buf.cursor();
                        let what = format!("{text:?} {line},{col} {seq} {preset:?}");
                        assert_eq!(vim.mode(), Mode::Normal, "{what}");
                        assert!(!buf.in_group(), "{what}");
                        assert!(c.line < buf.line_count(), "{what}");
                        assert!(
                            c.col <= buf.line_len(c.line).saturating_sub(1),
                            "{what}: {c:?}"
                        );
                        feed(&mut vim, &mut sh, &mut buf, "u");
                        assert_eq!(buf.text(), text, "{what}");
                    }
                }
            }
        }
    }
}

#[test]
fn search() {
    for (start, notation, want) in [
        ("|a foo b foo", "/foo<CR>", "a |foo b foo"),
        ("|a foo b foo", "/foo<CR>n", "a foo b |foo"),
        ("|a foo b foo", "/foo<CR>nn", "a |foo b foo"),
        ("|a foo b foo", "/foo<CR>nN", "a |foo b foo"),
        ("a foo b |foo", "?foo<CR>", "a |foo b foo"),
        ("|foo foobar foo", "*", "foo foobar |foo"),
        ("foo foobar |foo", "#", "|foo foobar foo"),
        ("|a b", "d/b<CR>", "|b"),
        ("|x a a a", "/a<CR>2n", "x a a |a"),
        ("|x FOO", "/\\cfoo<CR>", "x |FOO"),
        // An empty pattern is the last one.
        ("|a foo", "/foo<CR>0/<CR>", "a |foo"),
        ("|x a a a", "?a<CR>", "x a a |a"),
        ("|x a a a", "?a<CR>n", "x a |a a"),
        ("|x a a a", "?a<CR>N", "x |a a a"),
        ("|x a a a", "2/a<CR>", "x a |a a"),
        ("|x\ny a", "/a<CR>", "x\ny |a"),
        ("|x\ny a", "/\\<y<CR>", "x\n|y a"),
        // `*`/`#` start from the word's start; `#` from its middle.
        ("foo |foo", "#", "|foo foo"),
        ("fo|o x foo", "#", "foo x |foo"),
        ("|.. x ..", "*", ".. |x .."),
        ("|.. ..", "*", ".. |.."),
        ("|Foo foo Foo", "*", "Foo foo |Foo"),
        // As operator motions, repeated by `.`.
        ("|a b a b", "d/b<CR>.", "|b"),
        ("a b |c", "d?b<CR>", "a |c"),
        ("|a b c", "c/c<CR>X<Esc>", "|Xc"),
        ("|a b a b", "dn", "|a b a b"),
        ("|a b a b", "/b<CR>0dn", "|b a b"),
        ("|foo x foo", "d*", "|foo"),
        ("|a b c", "y/c<CR>P", "a b| a b c"),
        // From visual mode, the selection follows.
        ("|a b c", "v/b<CR>d", "| c"),
        ("|a b c", "v/b<CR><Esc>", "a |b c"),
        // Not found, invalid, cancelled: nothing moves.
        ("|abc", "/zzz<CR>", "|abc"),
        ("|abc", "/(<CR>", "|abc"),
        ("|abc", "/x<Esc>", "|abc"),
        ("|abc", "/x<C-c>", "|abc"),
        ("|abc", "/<BS>x", "|bc"),
        ("|abc", "/zz<BS><BS>c<CR>", "ab|c"),
        ("|abc", "/zz<C-u>c<CR>", "ab|c"),
        ("|abc", "n", "|abc"),
        ("|a b", "d/x<Esc>", "|a b"),
        ("|a b", "d/x<Esc>x", "| b"),
        ("|  ", "*", "|  "),
        // Matches as vim 9.1 takes them (default `cpoptions`): from the
        // line start, each search goes on at the previous match's end.
        ("|aaaa", "/aa<CR>", "aa|aa"),
        ("|aaaa", "/aa<CR>n", "|aaaa"),
        ("a|aaa", "/aa<CR>", "aa|aa"),
        ("aaa|a", "?aa<CR>", "aa|aa"),
        ("|xaaaa", "/aa<CR>nn", "x|aaaa"),
        ("f|oo bar", "/\\w+<CR>", "foo |bar"),
        ("fo|o bar", "/\\w+<CR>", "foo |bar"),
        ("foo b|ar", "?\\w+<CR>", "foo |bar"),
        ("foo bar ba|z", "?\\w+<CR>", "foo bar |baz"),
        // Far apart: the search reads more lines until it finds one.
        (
            &format!("|x\n{}y", "\n".repeat(1000)),
            "/y<CR>",
            &format!("x\n{}|y", "\n".repeat(1000)),
        ),
        (
            &format!("y\n{}|x", "\n".repeat(1000)),
            "?y<CR>",
            &format!("|y\n{}x", "\n".repeat(1000)),
        ),
        (
            &format!("|y\n{}x", "\n".repeat(1000)),
            "?y<CR>",
            &format!("|y\n{}x", "\n".repeat(1000)),
        ),
        (
            &format!("y\n{}|x", "\n".repeat(1000)),
            "/y<CR>",
            &format!("|y\n{}x", "\n".repeat(1000)),
        ),
    ] {
        case(start, notation, want);
    }
}

#[test]
fn search_outcomes() {
    let (got, _, out) = run("|a foo b foo", "/foo<CR>nn");
    assert_eq!(got, "a |foo b foo");
    let wrapped = VimOutcome::Info(tr(Msg::VimSearchWrapped).to_string());
    assert_eq!(out.iter().filter(|o| **o == wrapped).count(), 1, "{out:?}");
    let (got, _, out) = run("|abc", "/zzz<CR>");
    assert_eq!(got, "|abc");
    let not_found = VimOutcome::Error(trf(Msg::VimPatternNotFound, &[("pattern", &"zzz")]));
    assert_eq!(out.last(), Some(&not_found));
    let (got, _, out) = run("|abc", "/(<CR>");
    assert_eq!(got, "|abc");
    let prefix = trf(Msg::VimInvalidPattern, &[("msg", &"")]);
    let errors = out
        .iter()
        .filter(|o| matches!(o, VimOutcome::Error(m) if m.starts_with(&prefix)))
        .count();
    assert_eq!(errors, 1, "{out:?}");
    // An invalid pattern is not remembered.
    let mut sh = VimShared::default();
    run_with(&mut sh, "|abc", "/b<CR>/(<CR>");
    assert_eq!(sh.last_search(), Some("b"));
    // The not-found pattern is (as in vim).
    run_with(&mut sh, "|abc", "/zzz<CR>");
    assert_eq!(sh.last_search(), Some("zzz"));
    // `*` remembers its pattern; a wrap with an operator still copies.
    let mut sh = VimShared::default();
    run_with(&mut sh, "|foo x foo", "*");
    assert_eq!(sh.last_search(), Some("\\<foo\\>"));
    let (got, _, out) = run("b a |b", "d/b<CR>");
    assert_eq!(got, "|b");
    assert!(
        matches!(out.last(), Some(VimOutcome::Copied(t)) if t == "b a "),
        "{out:?}"
    );
}

#[test]
fn command_line_state() {
    let mut buf = buffer("|abc");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    assert_eq!(vim.cmdline(), None);
    feed(&mut vim, &mut sh, &mut buf, "/ab");
    assert_eq!(vim.cmdline(), Some(('/', "ab")));
    assert_eq!(vim.cursor_shape(), CursorShape::Bar);
    feed(&mut vim, &mut sh, &mut buf, "<Esc>?x");
    assert_eq!(vim.cmdline(), Some(('?', "x")));
    feed(&mut vim, &mut sh, &mut buf, "<C-u>");
    assert_eq!(vim.cmdline(), Some(('?', "")));
    feed(&mut vim, &mut sh, &mut buf, "<BS>");
    assert_eq!(vim.cmdline(), None);
    assert_eq!(vim.cursor_shape(), CursorShape::Block);
    feed(&mut vim, &mut sh, &mut buf, ":ab");
    assert_eq!(vim.cmdline(), Some((':', "ab")));
    // After an operator, the operator stays pending (and shown).
    feed(&mut vim, &mut sh, &mut buf, "<Esc>d/x");
    assert_eq!(vim.cmdline(), Some(('/', "x")));
    assert_eq!(vim.pending_keys(), "d");
    // Keys the line leaves to the app: F keys, Ctrl chords it does not
    // use, Alt chords. AltGr (Ctrl+Alt+char) types the char.
    for k in ["<F5>", "<C-q>", "<C-PageDown>", "<A-x>", "<C-CR>", "<C-h>"] {
        let out = feed(&mut vim, &mut sh, &mut buf, k);
        assert_eq!(out, vec![VimOutcome::NotHandled], "{k}");
    }
    assert_eq!(vim.cmdline(), Some(('/', "x")));
    feed(&mut vim, &mut sh, &mut buf, "<C-A-\\><Left><Right><Tab>");
    assert_eq!(vim.cmdline(), Some(('/', "x\\")));
    // A terminal paste goes on the line (without line breaks).
    vim.paste_text(&mut buf, "y\nz");
    assert_eq!(vim.cmdline(), Some(('/', "x\\yz")));
    assert_eq!(buf.text(), "abc");
    // A reset closes it.
    vim.reset(&mut sh, &mut buf);
    assert_eq!(vim.cmdline(), None);
    assert_eq!(vim.pending_keys(), "");
    // Enter on `:` closes the line (the commands come with `:` support).
    let (_, vim, _) = run_buf(&mut sh, "|abc", ":zz<CR>");
    assert_eq!(vim.cmdline(), None);
}

#[test]
// Slices of byte ranges, not ranges to expand.
#[allow(clippy::single_range_in_vec_init)]
fn highlights_read_only_the_lines_on_screen() {
    // A 20 MB buffer with the highlight on: one insert keystroke and the
    // highlight of the screen only touch the screen's lines.
    let line = "select a from t where b = 1;\n";
    let text = line.repeat(20 * 1024 * 1024 / line.len());
    let mut sh = VimShared::default();
    let mut buf = Buffer::from_text(&text);
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "/from<CR>");
    assert_eq!(buf.cursor(), Pos { line: 0, col: 9 });
    let screen = 1000..1040;
    let lo = buf.byte_offset(Pos { line: 1000, col: 0 });
    let hi = buf.byte_offset(Pos { line: 1040, col: 0 });
    let hl = vim.highlights(&sh, &buf, screen.clone()).unwrap().to_vec();
    assert_eq!(hl.len(), 40);
    assert!(hl.iter().all(|r| r.start >= lo && r.end <= hi), "{hl:?}");
    assert_eq!(hl[0], lo + 9..lo + 13);
    // An edit above the screen: recomputed, still only the screen's lines.
    feed(&mut vim, &mut sh, &mut buf, "ix");
    let hl2 = vim.highlights(&sh, &buf, screen.clone()).unwrap().to_vec();
    assert_eq!(hl2.len(), 40);
    assert_eq!(hl2[0], lo + 1 + 9..lo + 1 + 13);
    // While typing a new search, the same: the screen's lines only.
    feed(&mut vim, &mut sh, &mut buf, "<Esc>/where");
    let typed = vim.highlights(&sh, &buf, 5..7).unwrap().to_vec();
    let at = buf.byte_offset(Pos { line: 5, col: 16 });
    assert_eq!(
        typed,
        vec![at..at + 5, at + line.len()..at + line.len() + 5]
    );
    // `n`/`N` find the next match nearby, and wrap from the far end.
    feed(&mut vim, &mut sh, &mut buf, "<Esc>n");
    assert_eq!(buf.cursor(), Pos { line: 0, col: 10 });
    feed(&mut vim, &mut sh, &mut buf, "n");
    assert_eq!(buf.cursor(), Pos { line: 1, col: 9 });
    feed(&mut vim, &mut sh, &mut buf, "ggN");
    assert_eq!(buf.cursor().line, buf.line_count() - 2);
    // A screen past the end, or empty: nothing, no panic.
    let n = buf.line_count();
    assert_eq!(vim.highlights(&sh, &buf, n + 5..n + 9), Some(&[][..]));
    assert_eq!(vim.highlights(&sh, &buf, 0..0).map(<[_]>::len), Some(1));
}

#[test]
fn search_dot_skips_unhandled_keys() {
    // Keys the line left to the app are not part of the change `.` repeats.
    let mut buf = buffer("|a b a b");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "d/<F5>b<CR>");
    assert_eq!(marked(&buf), "|b a b");
    feed(&mut vim, &mut sh, &mut buf, ".");
    assert_eq!(marked(&buf), "|b");
    // `.` after a search motion alone repeats the change before it.
    case("|a b c d", "x/c<CR>.", " b | d");
    // One undo step for the change.
    let (mut buf, _, _) = run_buf(&mut VimShared::default(), "|a b a b", "d/b<CR>.");
    assert!(!buf.in_group());
    buf.undo();
    assert_eq!(buf.text(), "b a b");
}

#[test]
// Slices of byte ranges, not ranges to expand.
#[allow(clippy::single_range_in_vec_init)]
fn highlights() {
    let mut sh = VimShared::default();
    let (buf, mut vim, _) = run_buf(&mut sh, "|abcb", "/b<CR>");
    assert_eq!(vim.highlights(&sh, &buf, ALL), Some(&[1..2, 3..4][..]));
    assert_eq!(sh.last_search(), Some("b"));
    assert!(sh.highlight());
    // While typing: the matches of the text typed so far.
    let mut sh = VimShared::default();
    let (buf, mut vim, _) = run_buf(&mut sh, "|abcb", "/bc");
    assert_eq!(vim.highlights(&sh, &buf, ALL), Some(&[1..3][..]));
    // An invalid pattern being typed: no highlight and no error.
    let (buf, mut vim, out) = run_buf(&mut sh, "|abcb", "/(");
    assert_eq!(vim.highlights(&sh, &buf, ALL), None);
    assert!(out.iter().all(|o| *o == VimOutcome::Handled), "{out:?}");
    // Nothing searched yet: nothing highlighted.
    let mut sh = VimShared::default();
    let (buf, mut vim, _) = run_buf(&mut sh, "|abcb", "l");
    assert_eq!(vim.highlights(&sh, &buf, ALL), None);
    // The highlight follows edits, goes off and comes back with `n`.
    let mut sh = VimShared::default();
    let mut buf = buffer("|abcb");
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "/b<CR>x");
    assert_eq!(buf.text(), "acb");
    assert_eq!(vim.highlights(&sh, &buf, ALL), Some(&[2..3][..]));
    sh.set_highlight(false);
    assert_eq!(vim.highlights(&sh, &buf, ALL), None);
    // While typing with the highlight off, the typed text still shows.
    feed(&mut vim, &mut sh, &mut buf, "/c");
    assert_eq!(vim.highlights(&sh, &buf, ALL), Some(&[1..2][..]));
    feed(&mut vim, &mut sh, &mut buf, "<Esc>");
    assert_eq!(vim.highlights(&sh, &buf, ALL), None);
    feed(&mut vim, &mut sh, &mut buf, "n");
    assert_eq!(vim.highlights(&sh, &buf, ALL), Some(&[2..3][..]));
    // `:` shows the last search's matches.
    feed(&mut vim, &mut sh, &mut buf, ":x");
    assert_eq!(vim.highlights(&sh, &buf, ALL), Some(&[2..3][..]));
    // At most MAX_MATCHES.
    let mut sh = VimShared::default();
    let text = "a".repeat(crate::editor::find::MAX_MATCHES + 5);
    let (buf, mut vim, _) = run_buf(&mut sh, &text, "/a<CR>");
    assert_eq!(
        vim.highlights(&sh, &buf, ALL).map(<[_]>::len),
        Some(crate::editor::find::MAX_MATCHES)
    );
    // `set_last_search` (for `:s`) sets the pattern and turns it on.
    let mut sh = VimShared::default();
    sh.set_last_search("c");
    let (buf, mut vim, _) = run_buf(&mut sh, "|abcb", "n");
    assert_eq!(marked(&buf), "ab|cb");
    assert_eq!(vim.highlights(&sh, &buf, ALL), Some(&[2..3][..]));
}

/// The search half of [`edge_cases_never_panic`].
fn search_at_edges() {
    let seqs = [
        "*",
        "#",
        "*n",
        "#N",
        "n",
        "/a<CR>",
        "?a<CR>",
        "/<CR>",
        "/\\<<CR>",
        "/$<CR>",
        "/.<CR>3n",
        "?.<CR>99999n",
        "/\\n<CR>",
        "/東<CR>",
        "?ç<CR>",
        "/x<Esc>",
        "/<BS>",
        "v/a<CR>",
    ];
    let ops = [
        "d/a<CR>",
        "d*",
        "c#<Esc>",
        "y?a<CR>",
        "d/.<CR>",
        "dn",
        "d?\\n<CR>",
    ];
    for text in ["", "\n", "a", "ação\n東京", "\t\tx\n\n", "a \n  b"] {
        let probe = Buffer::from_text(text);
        for line in 0..probe.line_count() {
            for col in 0..probe.line_len(line).max(1) {
                for seq in seqs.iter().chain(&ops) {
                    let mut buf = Buffer::from_text(text);
                    buf.set_cursor(Pos { line, col });
                    let mut vim = Vim::default();
                    let mut sh = VimShared::default();
                    feed(&mut vim, &mut sh, &mut buf, seq);
                    feed(&mut vim, &mut sh, &mut buf, "<Esc>");
                    let what = format!("{text:?} {line},{col} {seq}");
                    let c = buf.cursor();
                    assert_eq!(vim.mode(), Mode::Normal, "{what}");
                    assert!(!buf.in_group(), "{what}");
                    assert!(c.line < buf.line_count(), "{what}");
                    assert!(
                        c.col <= buf.line_len(c.line).saturating_sub(1),
                        "{what}: {c:?}"
                    );
                    vim.highlights(&sh, &buf, ALL);
                    if seqs.contains(seq) {
                        assert_eq!(buf.text(), text, "{what}");
                    } else {
                        feed(&mut vim, &mut sh, &mut buf, "u");
                        assert_eq!(buf.text(), text, "{what}");
                    }
                }
            }
        }
    }
}

#[test]
fn ex_in_buffer() {
    for (start, notation, want) in [
        ("|a\nb\nc", ":3<CR>", "a\nb\n|c"),
        ("|a\nb", ":999<CR>", "a\n|b"),
        ("a\n|b", ":0<CR>", "|a\nb"),
        ("|a\n  b", ":2<CR>", "a\n  |b"),
        ("|x a a", ":s/a/b/g<CR>", "|x b b"),
        ("a\n|b", ":%s/\\w/z/<CR>", "z\n|z"),
        ("|a a\na a\na", ":%s/a/b/<CR>", "b a\nb a\n|b"),
        ("|  x,y", ":s/,/\\r/<CR>", "  x\n|y"),
        // A range from a count: `2:` is `.,.+1`.
        ("|a\na\na", "2:s/a/b/<CR>", "b\n|b\na"),
        // `'<,'>` from a visual selection.
        ("a\n|a\na\na", "Vj<Esc>gg:'<,'>s/a/b/<CR>", "a\nb\n|b\na"),
        ("a\n|a\na\na", "Vj:s/a/b/<CR>", "a\nb\n|b\na"),
        // `i`/`I`; `\C` wins over `i`.
        ("|A", ":s/a/x/i<CR>", "|x"),
        ("|a", ":s/A/x/I<CR>", "|a"),
        ("|A", ":s/a\\C/x/i<CR>", "|A"),
        // An empty pattern is the last search.
        ("|ab", "/b<CR>:s//x/<CR>", "|ax"),
        // `:` lines never land in `.`: `x` stays the last change.
        ("|abcd", "x:s/b/z/<CR>.", "|cd"),
    ] {
        case(start, notation, want);
    }
    let (_, _, out) = run("|abc", ":s/zzz/y/<CR>");
    assert_eq!(
        out.last(),
        Some(&VimOutcome::Error(trf(
            Msg::VimPatternNotFound,
            &[("pattern", &"zzz")]
        )))
    );
    let (_, _, out) = run("|a\na", ":%s/a/b/<CR>");
    assert_eq!(
        out.last(),
        Some(&VimOutcome::Info(trf(
            Msg::VimSubstituted,
            &[("n", &2), ("lines", &2)]
        )))
    );
    let (_, _, out) = run("|a", ":foo<CR>");
    assert_eq!(
        out.last(),
        Some(&VimOutcome::Error(trf(
            Msg::VimUnknownCommand,
            &[("cmd", &"foo")]
        )))
    );
    let (_, _, out) = run("|a", ":'<,'>s/a/b/<CR>");
    assert_eq!(
        out.last(),
        Some(&VimOutcome::Error(tr(Msg::VimNoVisual).to_string()))
    );
    let (_, _, out) = run("|a", ":s//b/<CR>");
    assert_eq!(
        out.last(),
        Some(&VimOutcome::Error(
            tr(Msg::VimNoPreviousPattern).to_string()
        ))
    );
    // The commands for the app.
    let (_, _, out) = run("|a", ":w x.sql<CR>");
    assert_eq!(
        out.last(),
        Some(&VimOutcome::Ex(ExCommand::Write {
            path: Some("x.sql".into())
        }))
    );
    let (_, _, out) = run("|a", ":q!<CR>");
    assert_eq!(
        out.last(),
        Some(&VimOutcome::Ex(ExCommand::Quit { force: true }))
    );
    // An empty line does nothing.
    let (got, _, out) = run("|a", ":<CR>");
    assert_eq!(
        (got.as_str(), out.last()),
        ("|a", Some(&VimOutcome::Handled))
    );
}

#[test]
fn ex_line_prefill() {
    let mut buf = buffer("|a\nb\nc\nd");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "Vj:");
    assert_eq!(vim.cmdline(), Some((':', "'<,'>")));
    assert_eq!(vim.mode(), Mode::Normal);
    feed(&mut vim, &mut sh, &mut buf, "<Esc>3:");
    assert_eq!(vim.cmdline(), Some((':', ".,.+2")));
    feed(&mut vim, &mut sh, &mut buf, "<Esc>1:");
    assert_eq!(vim.cmdline(), Some((':', ".")));
    feed(&mut vim, &mut sh, &mut buf, "<Esc>:");
    assert_eq!(vim.cmdline(), Some((':', "")));
    // `gv` still finds the selection `:` left.
    feed(&mut vim, &mut sh, &mut buf, "<Esc>gv");
    assert_eq!(vim.mode(), Mode::VisualLine);
}

#[test]
fn ex_substitute_is_one_undo_step_and_sets_the_search() {
    let mut sh = VimShared::default();
    let (buf, _, _) = run_buf(&mut sh, "|a a\na", ":%s/a/b/g<CR>");
    assert_eq!(buf.text(), "b b\nb");
    assert_eq!(sh.last_search(), Some("a"));
    assert!(sh.highlight());
    let (got, _, _) = run("|a a\na", ":%s/a/b/g<CR>u");
    assert_eq!(got, "|a a\na");
    // `:noh` turns the highlight off; a search turns it back on.
    let mut buf = buffer("|a a");
    let mut vim = Vim::default();
    let mut sh = VimShared::default();
    feed(&mut vim, &mut sh, &mut buf, "/a<CR>");
    assert!(vim.highlights(&sh, &buf, ALL).is_some());
    feed(&mut vim, &mut sh, &mut buf, ":noh<CR>");
    assert_eq!(vim.highlights(&sh, &buf, ALL), None);
    feed(&mut vim, &mut sh, &mut buf, "n");
    assert!(vim.highlights(&sh, &buf, ALL).is_some());
    // A failed `:s` changes nothing, not even the version.
    let mut buf = buffer("|abc");
    let v = buf.version();
    feed(&mut vim, &mut sh, &mut buf, ":s/z/y/<CR>");
    assert_eq!(buf.version(), v);
    assert!(!buf.in_group());
}

#[test]
fn rec_key_edit_replays() {
    let mut buf = buffer("|foo bar");
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    // An item accepted in an insert (`cu` → `customers`): the app edits the
    // buffer and records the edit.
    feed(&mut vim, &mut sh, &mut buf, "ciwcu");
    buf.replace_chars(0, 2, "customers", 9);
    vim.record_edit(0, 2, 0, "customers", 9);
    feed(&mut vim, &mut sh, &mut buf, "<Esc>");
    assert_eq!(marked(&buf), "customer|s bar");
    let mut want = rec(keys("ciwcu"));
    want.push(RecKey::Edit {
        before: 2,
        after: 0,
        text: "customers".into(),
        cursor: 9,
    });
    want.extend(rec(keys("<Esc>")));
    assert_eq!(sh.last_change.clone().map(|c| c.keys), Some(want));
    feed(&mut vim, &mut sh, &mut buf, "w.");
    assert_eq!(marked(&buf), "customers customer|s");
    // One undo step for the replay, one for the insert.
    feed(&mut vim, &mut sh, &mut buf, "u");
    assert_eq!(buf.text(), "customers bar");
    feed(&mut vim, &mut sh, &mut buf, "u");
    assert_eq!(buf.text(), "foo bar");

    // Chars after the cursor go too, and the cursor lands inside the text.
    let mut buf = buffer("|ab\ncd");
    feed(&mut vim, &mut sh, &mut buf, "i");
    buf.replace_chars(0, 1, "f()", 2);
    vim.record_edit(0, 0, 1, "f()", 2);
    feed(&mut vim, &mut sh, &mut buf, "x<Esc>");
    assert_eq!(marked(&buf), "f(|x)b\ncd");
    feed(&mut vim, &mut sh, &mut buf, "j0.");
    assert_eq!(marked(&buf), "f(x)b\nf(|x)d");

    // While paused, neither keys nor edits are recorded.
    let mut buf = buffer("|");
    feed(&mut vim, &mut sh, &mut buf, "isel");
    vim.set_recording_paused(true);
    feed(&mut vim, &mut sh, &mut buf, "abc");
    vim.record_edit(2, 1, 0, "zz", 2);
    vim.set_recording_paused(false);
    vim.record_edit(0, 3, 0, "SELECT", 6);
    feed(&mut vim, &mut sh, &mut buf, "<Esc>");
    let mut want = rec(keys("isel"));
    want.push(RecKey::Edit {
        before: 3,
        after: 0,
        text: "SELECT".into(),
        cursor: 6,
    });
    want.extend(rec(keys("<Esc>")));
    assert_eq!(sh.last_change.clone().map(|c| c.keys), Some(want));
    // A command started in normal mode records again even when an insert
    // was left paused.
    feed(&mut vim, &mut sh, &mut buf, "a");
    vim.set_recording_paused(true);
    feed(&mut vim, &mut sh, &mut buf, "<Esc>x");
    assert_eq!(sh.last_change.clone().map(|c| c.keys), Some(rec(keys("x"))));
}

#[test]
fn rec_key_edit_drops_the_count_when_not_contiguous() {
    let mut sh = VimShared::default();
    let mut vim = Vim::default();
    // An item whose cursor ends inside it (`count()`): the count is
    // dropped, as for a cursor key.
    let mut buf = buffer("|x\ny");
    feed(&mut vim, &mut sh, &mut buf, "3a");
    buf.replace_chars(1, 1, "f()", 3);
    vim.record_edit(1, 0, 0, "f()", 2);
    feed(&mut vim, &mut sh, &mut buf, "z<Esc>");
    assert_eq!(buf.text(), "xf(z)\ny");
    // Replayed (with its count, or another one), the same.
    feed(&mut vim, &mut sh, &mut buf, "j.");
    assert_eq!(buf.text(), "xf(z)\nyf(z)");
    // `3.` of an uncounted insert holding such an item.
    let mut buf = buffer("|a\nb");
    feed(&mut vim, &mut sh, &mut buf, "a");
    buf.replace_chars(1, 1, "f()", 3);
    vim.record_edit(1, 0, 0, "f()", 2);
    feed(&mut vim, &mut sh, &mut buf, "z<Esc>");
    assert_eq!(buf.text(), "af(z)\nb");
    feed(&mut vim, &mut sh, &mut buf, "j3.");
    assert_eq!(buf.text(), "af(z)\nbf(z)");

    // An item replacing chars typed before the insert started (`cu` at the
    // end of the line, then `A`): the count is dropped too.
    let mut buf = buffer("|cu\ncu");
    feed(&mut vim, &mut sh, &mut buf, "3A");
    buf.replace_chars(0, 2, "customers", 9);
    vim.record_edit(0, 2, 0, "customers", 9);
    feed(&mut vim, &mut sh, &mut buf, "<Esc>");
    assert_eq!(buf.text(), "customers\ncu");
    // `.` at the end of another line.
    feed(&mut vim, &mut sh, &mut buf, "j.");
    assert_eq!(buf.text(), "customers\ncustomers");

    // A contiguous item at the end of what was typed keeps the count.
    let mut buf = buffer("|");
    feed(&mut vim, &mut sh, &mut buf, "3icu");
    buf.replace_chars(0, 2, "customers", 9);
    vim.record_edit(0, 2, 0, "customers", 9);
    feed(&mut vim, &mut sh, &mut buf, " <Esc>");
    assert_eq!(buf.text(), "customers customers customers ");
}

/// `keys` as recorded keys.
fn rec(keys: Vec<KeyEvent>) -> Vec<RecKey> {
    keys.into_iter().map(RecKey::Key).collect()
}

/// The `Format` outcome for `lines`.
fn fmt(lines: std::ops::Range<usize>) -> VimOutcome {
    VimOutcome::Format { lines: Some(lines) }
}

#[test]
fn format_operator_ranges() {
    let text4 = "a\nb\nc\nd";
    let para = "x\n\na\n|b\nc\n\ny";
    for (start, notation, want, mode) in [
        // `==`: the cursor's line; with a count, that many lines.
        ("a\n|b\nc", "==", fmt(1..2), Mode::Normal),
        ("|a\nb\nc\nd", "3==", fmt(0..3), Mode::Normal),
        ("|a\nb\nc\nd", "2=2=", fmt(0..4), Mode::Normal),
        // A count past the last line stops there.
        ("a\n|b\nc", "9==", fmt(1..3), Mode::Normal),
        // `=` with a motion: the lines the motion covers, always whole.
        (para, "=ip", fmt(2..5), Mode::Normal),
        (para, "=ap", fmt(2..6), Mode::Normal),
        ("a\n|b\nc\nd", "=G", fmt(1..4), Mode::Normal),
        ("a\nb\n|c\nd", "=gg", fmt(0..3), Mode::Normal),
        ("a\n|b\nc\nd", "=j", fmt(1..3), Mode::Normal),
        ("a\n|b\nc\nd", "=k", fmt(0..2), Mode::Normal),
        ("a|bc\nd", "=l", fmt(0..1), Mode::Normal),
        ("a b|c\nd", "=iw", fmt(0..1), Mode::Normal),
        // An exclusive motion ending at column 0 of a later line stops on
        // the line before (`:h exclusive`), as `=}` does in vim.
        ("|a\nb\n\nc", "=}", fmt(0..2), Mode::Normal),
        // A search motion (to column 0 of a later line: the line before).
        ("|a\nb\nxc\nd", "=/c<CR>", fmt(0..3), Mode::Normal),
        ("|a\nb\nc\nd", "=/c<CR>", fmt(0..2), Mode::Normal),
        // In visual modes: the lines the selection touches.
        ("a\n|b\nc\nd", "Vj=", fmt(1..3), Mode::Normal),
        ("a\n|b\nc\nd", "vjl=", fmt(1..3), Mode::Normal),
        ("ab\n|cd\nef\ngh", "<C-v>jjl=", fmt(1..4), Mode::Normal),
        ("ab\ncd\nef\n|gh", "<C-v>kk$=", fmt(1..4), Mode::Normal),
        // The leader: the whole file, or the selection's lines.
        (
            text4,
            "<Space>f",
            VimOutcome::Format { lines: None },
            Mode::Normal,
        ),
        ("a\n|b\nc\nd", "Vj<Space>f", fmt(1..3), Mode::Normal),
        ("a\n|b\nc\nd", "<C-v>j<Space>f", fmt(1..3), Mode::Normal),
        // EXPLAIN and EXPLAIN ANALYZE, in normal and visual (which stays,
        // as for `<Space>r`).
        (
            text4,
            "<Space>e",
            VimOutcome::Explain { analyze: false },
            Mode::Normal,
        ),
        (
            text4,
            "<Space>E",
            VimOutcome::Explain { analyze: true },
            Mode::Normal,
        ),
        (
            text4,
            "vl<Space>e",
            VimOutcome::Explain { analyze: false },
            Mode::Visual,
        ),
        (
            text4,
            "Vj<Space>E",
            VimOutcome::Explain { analyze: true },
            Mode::VisualLine,
        ),
        // `<Space>r` still runs.
        (text4, "<Space>r", VimOutcome::Run, Mode::Normal),
    ] {
        let (got, got_mode, out) = run(start, notation);
        let what = format!("{start:?} + {notation:?}");
        assert_eq!(out.last(), Some(&want), "{what}");
        assert_eq!(got_mode, mode, "{what}");
        // The engine never edits: the app formats.
        let plain = start.replace('|', "");
        assert_eq!(got.replace('|', ""), plain, "{what}");
    }
    // The cursor stays where it was (the app keeps it on its token).
    let (got, _, _) = run("a\n|b\nc\nd", "=G");
    assert_eq!(got, "a\n|b\nc\nd");
    let (got, _, _) = run("a\nb\n|c\nd", "=gg");
    assert_eq!(got, "a\nb\n|c\nd");
    // Only the leader's `f`, `e`, `E` and `r` mean something; a cancelled
    // or failed `=` asks for nothing.
    for (start, notation) in [
        (text4, "<Space>x"),
        (text4, "=<Esc>"),
        (text4, "=x"),
        ("a\nb\nc\n|d", "3=="),
        ("a\nb\nc\n|d", "=j"),
    ] {
        let (_, mode, out) = run(start, notation);
        assert_eq!(mode, Mode::Normal, "{start:?} + {notation:?}");
        assert!(
            out.iter().all(|o| *o == VimOutcome::Handled),
            "{start:?} + {notation:?}: {out:?}"
        );
    }
    // `=` waits for its motion with an underline and shows as pending.
    let mut buf = buffer(text4);
    let mut vim = Vim::default();
    let mut sh = VimShared::default();
    feed(&mut vim, &mut sh, &mut buf, "2=");
    assert_eq!(vim.pending_keys(), "2=");
    assert_eq!(vim.cursor_shape(), CursorShape::Underline);
}

#[test]
fn format_dot_repeat() {
    let para = "|a\nb\n\nc\nd\ne\n\nf";
    // `.` repeats `=ip` on the paragraph under the cursor, `==` with its
    // count, a visual `=` on a selection of the same shape.
    for (start, notation, want) in [
        (para, "=ipjjj.", fmt(3..6)),
        ("|a\nb\nc\nd\ne", "2==jj.", fmt(2..4)),
        ("|a\nb\nc\nd\ne", "2==jj3.", fmt(2..5)),
        // The cursor stays where the selection left it.
        ("|a\nb\nc\nd\ne", "Vj=j.", fmt(2..4)),
        ("|ab\ncd\nef\ngh", "<C-v>jl=j.", fmt(2..4)),
    ] {
        let (_, mode, out) = run(start, notation);
        assert_eq!(out.last(), Some(&want), "{start:?} + {notation:?}");
        assert_eq!(mode, Mode::Normal, "{start:?} + {notation:?}");
    }
    // The leader's format is no change for `.`: the change before stays.
    let (got, _, out) = run("|a b c d", "dw<Space>f.");
    assert_eq!(got, "|c d");
    assert_eq!(out.last(), Some(&VimOutcome::Copied("b ".into())));
    // Nor are EXPLAIN and a run.
    let (got, _, _) = run("|a b c d", "dw<Space>e<Space>r.");
    assert_eq!(got, "|c d");
    // A cancelled `=` keeps the change before.
    let (got, _, _) = run("|a b c d", "dw=<Esc>.");
    assert_eq!(got, "|c d");
}

#[test]
fn custom_leader_keys() {
    let mut sh = VimShared::default();
    sh.set_leader_keys(LeaderKeys {
        leader: ',',
        run: 'x',
        explain: 'q',
        ..LeaderKeys::default()
    });
    // `,x` runs, `,q` explains, `,E` and `,f` keep their defaults; the old
    // keys after the leader do nothing.
    let (_, _, out) = run_with(&mut sh, "|ab", ",x");
    assert_eq!(out.last(), Some(&VimOutcome::Run));
    let (_, _, out) = run_with(&mut sh, "|ab", "vl,q");
    assert_eq!(out.last(), Some(&VimOutcome::Explain { analyze: false }));
    let (_, _, out) = run_with(&mut sh, "|ab", ",E");
    assert_eq!(out.last(), Some(&VimOutcome::Explain { analyze: true }));
    let (got, _, out) = run_with(&mut sh, "|ab", ",r");
    assert_eq!(
        (got.as_str(), out.last()),
        ("|ab", Some(&VimOutcome::Handled))
    );
    // The space is `l` now, also as an operator's motion; `,` no longer
    // repeats a find.
    let (got, _, _) = run_with(&mut sh, "|abc", "<Space>");
    assert_eq!(got, "a|bc");
    let (got, _, _) = run_with(&mut sh, "|abc", "d<Space>");
    assert_eq!(got, "|bc");
    let (got, _, _) = run_with(&mut sh, "|a.b.c", "f.,x");
    assert_eq!(got, "a|.b.c");
    // With an operator pending the leader char is the motion it always was.
    let (got, _, _) = run_with(&mut sh, "a.b.|c", "F.;d,");
    assert_eq!(got, "a|c");
}

/// A mouse event for [`mouse_modes`], as the app sends them: every press
/// is a click first; a double click then selects the word, a triple click
/// the line; a drag presses at its start and drags to its end.
#[derive(Clone, Copy, Debug)]
enum Me {
    /// Keys, in vim notation.
    K(&'static str),
    /// A click at `(line, col)`.
    Click(usize, usize),
    /// A press at the first position, dragged to the second.
    Drag((usize, usize), (usize, usize)),
    /// A double click.
    Double(usize, usize),
    /// A triple click.
    Triple(usize, usize),
    /// A `Shift`+click.
    Shift(usize, usize),
    /// The app puts this text in at the cursor and records it as an edit
    /// (an accepted completion item).
    Accept(&'static str),
    /// Text pasted by the terminal.
    Paste(&'static str),
}

/// Plays `events` from `start`: the marked text, the mode, the selected
/// text (in visual mode) and the vim state.
fn mouse_run(start: &str, events: &[Me]) -> (String, Mode, Option<String>, Vim) {
    let mut sh = VimShared::default();
    let mut buf = buffer(start);
    let mut vim = Vim::default();
    let p = |(line, col): (usize, usize)| Pos { line, col };
    for ev in events {
        match *ev {
            Me::K(n) => {
                feed(&mut vim, &mut sh, &mut buf, n);
            }
            Me::Click(l, c) => vim.mouse_click(&mut sh, &mut buf, p((l, c))),
            Me::Drag(from, to) => {
                vim.mouse_click(&mut sh, &mut buf, p(from));
                vim.mouse_drag(&mut sh, &mut buf, p(from), p(to));
            }
            Me::Double(l, c) => {
                vim.mouse_click(&mut sh, &mut buf, p((l, c)));
                vim.mouse_word(&mut sh, &mut buf, p((l, c)));
            }
            Me::Triple(l, c) => {
                vim.mouse_click(&mut sh, &mut buf, p((l, c)));
                vim.mouse_word(&mut sh, &mut buf, p((l, c)));
                vim.mouse_line(&mut sh, &mut buf, p((l, c)));
            }
            Me::Shift(l, c) => {
                vim.mouse_extend(&mut sh, &mut buf, p((l, c)));
            }
            Me::Accept(text) => {
                let at = buf.char_index(buf.cursor());
                let n = text.chars().count();
                buf.replace_chars(at, at, text, at + n);
                vim.record_edit(at, 0, 0, text, n);
            }
            Me::Paste(text) => vim.paste_text(&mut buf, text),
        }
    }
    let selected = vim.selected_text(&buf);
    (marked(&buf), vim.mode(), selected, vim)
}

/// A row of [`mouse_modes`]: start, events, then the marked text, the mode
/// and the selected text expected.
type MouseCase = (
    &'static str,
    &'static [Me],
    &'static str,
    Mode,
    Option<&'static str>,
);

#[test]
fn mouse_modes() {
    use Me::*;
    use Mode::*;
    let cases: &[MouseCase] = &[
        // Normal: the cursor never goes past the last char.
        ("|abc\ndef", &[Click(1, 9)], "abc\nde|f", Normal, None),
        ("|abc\ndef", &[Click(0, 1)], "a|bc\ndef", Normal, None),
        // Insert stays insert, the cursor may rest after the last char.
        (
            "|abc\ndef",
            &[K("i"), Click(1, 9)],
            "abc\ndef|",
            Insert,
            None,
        ),
        // Visual (each kind) leaves for normal.
        (
            "|abc\ndef",
            &[K("vl"), Click(1, 1)],
            "abc\nd|ef",
            Normal,
            None,
        ),
        (
            "|abc\ndef",
            &[K("Vj"), Click(0, 2)],
            "ab|c\ndef",
            Normal,
            None,
        ),
        (
            "|abc\ndef",
            &[K("<C-v>j"), Click(0, 2)],
            "ab|c\ndef",
            Normal,
            None,
        ),
        // Dragging selects charwise from the press to the pointer.
        (
            "|abc\ndef",
            &[Drag((0, 1), (1, 1))],
            "abc\nd|ef",
            Visual,
            Some("bc\nde"),
        ),
        // Backwards too; past the end of a line it takes the line break.
        (
            "|abc\ndef",
            &[Drag((1, 2), (0, 9))],
            "abc|\ndef",
            Visual,
            Some("\ndef"),
        ),
        // From visual: a new selection from the press.
        (
            "|abc def",
            &[K("vl"), Drag((0, 4), (0, 6))],
            "abc de|f",
            Visual,
            Some("def"),
        ),
        // From insert: the text typed stays; visual from the press.
        (
            "|abc def",
            &[K("ixy"), Drag((0, 2), (0, 4))],
            "xyab|c def",
            Visual,
            Some("abc"),
        ),
        // ... and `.` is that insertion.
        (
            "|abc def",
            &[K("ixy"), Drag((0, 2), (0, 4)), K("<Esc>0.")],
            "x|yxyabc def",
            Normal,
            None,
        ),
        // Dragging within the char pressed is no selection yet.
        ("|abc", &[Drag((0, 1), (0, 1))], "a|bc", Normal, None),
        // A double click selects the word (`viw`), a triple the line (`V`).
        (
            "|select a_b, c",
            &[Double(0, 8)],
            "select a_|b, c",
            Visual,
            Some("a_b"),
        ),
        (
            "ab\n|cd\nef",
            &[Triple(1, 1)],
            "ab\nc|d\nef",
            VisualLine,
            Some("cd\n"),
        ),
        // From insert too, the insertion kept for `.`.
        (
            "|abc def",
            &[K("ix"), Double(0, 6), K("<Esc>0.")],
            "|xxabc def",
            Normal,
            None,
        ),
        // A count and an operator pending are cancelled.
        (
            "|abc def ghi",
            &[K("3d"), Click(0, 4), K("x")],
            "abc |ef ghi",
            Normal,
            None,
        ),
        (
            "|abcdef",
            &[K("3"), Click(0, 1), K("x")],
            "a|cdef",
            Normal,
            None,
        ),
        (
            "|abc def ghi",
            &[K("d"), Click(0, 4), K("w")],
            "abc def |ghi",
            Normal,
            None,
        ),
        // `.` after a click repeats the last edit.
        (
            "|abc abc",
            &[K("x"), Click(0, 3), K(".")],
            "bc |bc",
            Normal,
            None,
        ),
        // `u` does not undo clicks.
        (
            "|abc def",
            &[K("x"), Click(0, 4), K("u")],
            "|abc def",
            Normal,
            None,
        ),
        // In insert, a click ends the change typed so far (`.` and `u`
        // take it apart from what is typed after it), as arrows do in vim.
        (
            "|abc",
            &[K("ix"), Click(0, 3), K("y<Esc>u")],
            "xab|c",
            Normal,
            None,
        ),
        (
            "|abc",
            &[K("ix"), Click(0, 3), K("y<Esc>0.")],
            "|yxabyc",
            Normal,
            None,
        ),
        (
            "|abc",
            &[K("ix"), Click(0, 3), K("<Esc>0.")],
            "|xxabc",
            Normal,
            None,
        ),
        // An edit of the app (a completion item) or a paste right after
        // the click is the change `.` repeats once the next click ends it.
        (
            "|abc",
            &[
                K("ix"),
                Click(0, 3),
                Accept("ZZ"),
                Click(0, 0),
                K("<Esc>$."),
            ],
            "xabZZZ|Zc",
            Normal,
            None,
        ),
        (
            "|abc",
            &[K("ix"), Click(0, 3), Paste("P"), Click(0, 0), K("<Esc>$.")],
            "xabP|Pc",
            Normal,
            None,
        ),
        // Outside insert the app's edit is no change: `.` stays the `x`.
        (
            "|abc",
            &[K("x"), Accept("ZZ"), K("$.")],
            "ZZ|b",
            Normal,
            None,
        ),
        // A click where the cursor is changes nothing.
        (
            "|abc",
            &[K("ix"), Click(0, 1), K("y<Esc>u")],
            "|abc",
            Normal,
            None,
        ),
        // A counted insert is put in once (the count dropped), and `.`
        // puts it in once.
        (
            "|ab",
            &[K("3ix"), Click(0, 2), K("<Esc>")],
            "x|ab",
            Normal,
            None,
        ),
        (
            "|ab",
            &[K("3ix"), Click(0, 2), K("<Esc>0.")],
            "|xxab",
            Normal,
            None,
        ),
        // `Shift`+click extends: from the cursor in charwise visual mode,
        // or the cursor end of a selection (its kind kept).
        (
            "|abc def",
            &[K("l"), Shift(0, 5)],
            "abc d|ef",
            Visual,
            Some("bc de"),
        ),
        (
            "|abc def",
            &[K("l"), Shift(0, 5), Shift(0, 0)],
            "|abc def",
            Visual,
            Some("ab"),
        ),
        (
            "|abc def",
            &[K("vl"), Shift(0, 5)],
            "abc d|ef",
            Visual,
            Some("abc de"),
        ),
        (
            "|ab\ncd\nef",
            &[K("V"), Shift(2, 1)],
            "ab\ncd\ne|f",
            VisualLine,
            Some("ab\ncd\nef\n"),
        ),
        (
            "|ab\ncd",
            &[K("<C-v>"), Shift(1, 1)],
            "ab\nc|d",
            VisualBlock,
            Some("ab\ncd"),
        ),
        // Past the end of a line: its line break.
        (
            "|abc\nd",
            &[K("l"), Shift(0, 9)],
            "abc|\nd",
            Visual,
            Some("bc\n"),
        ),
        // From insert: the insert ends as with `Esc` (`.` is it), the
        // selection from where `Esc` left the cursor.
        (
            "|abc def",
            &[K("ixy"), Shift(0, 6)],
            "xyabc |def",
            Visual,
            Some("yabc d"),
        ),
        (
            "|abc def",
            &[K("ixy"), Shift(0, 6), K("<Esc>0.")],
            "x|yxyabc def",
            Normal,
            None,
        ),
        // A pending operator is dropped, not applied.
        (
            "|abc def",
            &[K("d"), Shift(0, 2)],
            "ab|c def",
            Visual,
            Some("abc"),
        ),
        // `gv` selects again what the mouse selected.
        (
            "|abc def",
            &[Drag((0, 1), (0, 5)), K("<Esc>"), Click(0, 0), K("gv")],
            "abc d|ef",
            Visual,
            Some("bc de"),
        ),
        (
            "|abc def",
            &[Drag((0, 1), (0, 5)), Click(0, 7), K("gv")],
            "abc d|ef",
            Visual,
            Some("bc de"),
        ),
        (
            "|abc def",
            &[Double(0, 5), Click(0, 0), K("gv")],
            "abc de|f",
            Visual,
            Some("def"),
        ),
    ];
    for (start, events, want, mode, selected) in cases {
        let (got, got_mode, got_sel, _) = mouse_run(start, events);
        assert_eq!(
            (got.as_str(), got_mode, got_sel.as_deref()),
            (*want, *mode, *selected),
            "{start:?} + {events:?}"
        );
    }
}

#[test]
fn mouse_click_clears_pending_state() {
    // The keys shown, the operator's cursor shape, the command line.
    for keys in ["3", "d", "2d", "g", "f", "r", "di", "<Space>", ":", "/ab"] {
        let (_, mode, _, vim) = mouse_run("|abc def", &[Me::K(keys), Me::Click(0, 2)]);
        assert_eq!(mode, Mode::Normal, "{keys}");
        assert_eq!(vim.pending_keys(), "", "{keys}");
        assert!(vim.cmdline().is_none(), "{keys}");
        assert_eq!(vim.cursor_shape(), CursorShape::Block, "{keys}");
    }
}

#[test]
fn mouse_scroll_clamp_keeps_the_mode() {
    let text = "abcdef\nab\n\nabcdef\nabcdef";
    let mut sh = VimShared::default();
    // Normal: on screen nothing moves; off it, the nearest line, within
    // its last char, the wanted column kept for the next `j`.
    let mut buf = buffer(text);
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "5l");
    vim.mouse_scroll_clamp(&mut sh, &mut buf, 0, 2);
    assert_eq!(buf.cursor(), Pos { line: 0, col: 5 });
    vim.mouse_scroll_clamp(&mut sh, &mut buf, 1, 3);
    assert_eq!(buf.cursor(), Pos { line: 1, col: 1 });
    feed(&mut vim, &mut sh, &mut buf, "jj");
    assert_eq!(buf.cursor(), Pos { line: 3, col: 5 });
    // Insert: after the last char is fine; the mode stays.
    let mut buf = buffer("abcdef\nab\nx");
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "Ayz");
    vim.mouse_scroll_clamp(&mut sh, &mut buf, 1, 2);
    assert_eq!(
        (buf.cursor(), vim.mode()),
        (Pos { line: 1, col: 2 }, Mode::Insert)
    );
    // ... and what was typed before is the change `.` repeats.
    feed(&mut vim, &mut sh, &mut buf, "<Esc>.");
    assert_eq!(buf.line(1), "abyz");
    // Visual: the selection grows with the cursor, on the line break if
    // the column is past the end.
    let mut buf = buffer(text);
    let mut vim = Vim::default();
    feed(&mut vim, &mut sh, &mut buf, "4lv");
    vim.mouse_scroll_clamp(&mut sh, &mut buf, 1, 2);
    assert_eq!(vim.mode(), Mode::Visual);
    assert_eq!(buf.cursor(), Pos { line: 1, col: 2 });
    assert_eq!(vim.selected_text(&buf).as_deref(), Some("ef\nab\n"));
}
