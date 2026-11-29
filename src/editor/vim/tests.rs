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
