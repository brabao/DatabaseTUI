//! Table tests of the vim engine: "text with cursor + keys → text with
//! cursor". A `|` marks the cursor: it stands before the char under it.

use super::notation::keys;
use super::*;

/// The context every table runs with.
const CX: VimContext = VimContext { page: 20 };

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
    // A paste request (added later) is resolved here with the register.
    keys(notation)
        .into_iter()
        .map(|k| vim.handle_key(sh, buf, k, &CX))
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
        ("|ab", "x", "|ab"),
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
    vim.reset(&mut buf);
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
    Vim::default().reset(&mut buf);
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
}
