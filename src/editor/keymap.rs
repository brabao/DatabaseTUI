//! Standard editing keymap.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::buffer::{Buffer, Motion};

/// Whether the editor consumed a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    /// The editor handled the key.
    Handled,
    /// The key is not an editing key; the caller should process it.
    NotHandled,
    /// Ctrl+C / Ctrl+X: the text to put on the clipboard (already cut).
    Copied(String),
    /// Ctrl+V: the caller must fetch the clipboard text and [`paste`] it.
    PasteRequested,
}

/// Applies `key` to `buf`.
///
/// `page` is the number of lines moved by PageUp/PageDown. Clipboard keys do
/// not touch a clipboard: see [`KeyOutcome::Copied`] and
/// [`KeyOutcome::PasteRequested`]. Global keys (F-keys, Alt combinations,
/// Ctrl+S/T/W/Q/P/K, Ctrl+Enter, Esc, BackTab) are left to the caller.
pub fn handle_key(buf: &mut Buffer, key: KeyEvent, page: usize) -> KeyOutcome {
    use KeyOutcome::{Copied, Handled, NotHandled, PasteRequested};

    if key.kind == KeyEventKind::Release {
        return NotHandled;
    }
    let mods = key.modifiers;
    if mods.contains(KeyModifiers::ALT) {
        return NotHandled;
    }
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let shift = mods.contains(KeyModifiers::SHIFT);

    let motion = |buf: &mut Buffer, m: Motion| {
        buf.move_cursor(m, shift);
        Handled
    };

    match key.code {
        KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
            'a' => {
                buf.select_all();
                Handled
            }
            'c' => buf.selected_text().map_or(Handled, Copied),
            'x' => buf.cut().map_or(Handled, Copied),
            'v' => PasteRequested,
            'z' if shift => {
                buf.redo();
                Handled
            }
            'z' => {
                buf.undo();
                Handled
            }
            'y' => {
                buf.redo();
                Handled
            }
            _ => NotHandled,
        },
        KeyCode::Char(c) => {
            let mut tmp = [0u8; 4];
            buf.insert_str(c.encode_utf8(&mut tmp));
            Handled
        }
        KeyCode::Enter if ctrl => NotHandled,
        KeyCode::Enter => {
            buf.newline();
            Handled
        }
        KeyCode::Backspace if !ctrl => {
            buf.backspace();
            Handled
        }
        KeyCode::Delete if !ctrl => {
            buf.delete_forward();
            Handled
        }
        KeyCode::Tab if !ctrl => {
            buf.insert_tab();
            Handled
        }
        KeyCode::Left if ctrl => motion(buf, Motion::WordLeft),
        KeyCode::Right if ctrl => motion(buf, Motion::WordRight),
        KeyCode::Home if ctrl => motion(buf, Motion::DocStart),
        KeyCode::End if ctrl => motion(buf, Motion::DocEnd),
        KeyCode::Left => motion(buf, Motion::Left),
        KeyCode::Right => motion(buf, Motion::Right),
        KeyCode::Up if !ctrl => motion(buf, Motion::Up),
        KeyCode::Down if !ctrl => motion(buf, Motion::Down),
        KeyCode::Home => motion(buf, Motion::LineStart),
        KeyCode::End => motion(buf, Motion::LineEnd),
        KeyCode::PageUp if !ctrl => motion(buf, Motion::PageUp(page)),
        KeyCode::PageDown if !ctrl => motion(buf, Motion::PageDown(page)),
        _ => NotHandled,
    }
}

/// Inserts pasted text (bracketed paste), normalizing line endings to `\n`.
pub fn paste(buf: &mut Buffer, text: &str) {
    if text.is_empty() {
        return;
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    buf.insert_str(&normalized);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};

    fn k(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    fn press(buf: &mut Buffer, code: KeyCode, m: KeyModifiers) -> KeyOutcome {
        handle_key(buf, k(code, m), 10)
    }

    #[test]
    fn keymap_shift_arrow_selects() {
        let mut b = Buffer::from_text("abc");
        for _ in 0..2 {
            press(&mut b, KeyCode::Right, KeyModifiers::SHIFT);
        }
        assert_eq!(b.selected_text().as_deref(), Some("ab"));
    }

    #[test]
    fn copy_cut_paste_outcomes() {
        let mut b = Buffer::from_text("abc");
        let ctrl = KeyModifiers::CONTROL;
        press(&mut b, KeyCode::Right, KeyModifiers::NONE);
        press(&mut b, KeyCode::Right, KeyModifiers::NONE);
        press(&mut b, KeyCode::Left, KeyModifiers::SHIFT);
        press(&mut b, KeyCode::Left, KeyModifiers::SHIFT);
        assert_eq!(
            press(&mut b, KeyCode::Char('c'), ctrl),
            KeyOutcome::Copied("ab".into())
        );
        assert_eq!(b.text(), "abc");
        assert_eq!(
            press(&mut b, KeyCode::Char('x'), ctrl),
            KeyOutcome::Copied("ab".into())
        );
        assert_eq!(b.text(), "c");
        assert_eq!(
            press(&mut b, KeyCode::Char('v'), ctrl),
            KeyOutcome::PasteRequested
        );
        // Without a selection copy does nothing.
        assert_eq!(press(&mut b, KeyCode::Char('c'), ctrl), KeyOutcome::Handled);
    }

    #[test]
    fn keymap_global_keys_not_handled() {
        let mut b = Buffer::from_text("abc");
        let ctrl = KeyModifiers::CONTROL;
        assert_eq!(
            press(&mut b, KeyCode::F(5), KeyModifiers::NONE),
            KeyOutcome::NotHandled
        );
        assert_eq!(
            press(&mut b, KeyCode::Char('s'), ctrl),
            KeyOutcome::NotHandled
        );
        assert_eq!(
            press(&mut b, KeyCode::Char('q'), ctrl),
            KeyOutcome::NotHandled
        );
        for c in ['t', 'w', 'p', 'k'] {
            assert_eq!(
                press(&mut b, KeyCode::Char(c), ctrl),
                KeyOutcome::NotHandled
            );
        }
        for (code, m) in [
            (KeyCode::Enter, ctrl),
            (KeyCode::Esc, KeyModifiers::NONE),
            (KeyCode::BackTab, KeyModifiers::SHIFT),
            (KeyCode::Char('x'), KeyModifiers::ALT),
            (KeyCode::Left, KeyModifiers::ALT),
        ] {
            assert_eq!(press(&mut b, code, m), KeyOutcome::NotHandled);
        }
        assert_eq!(b.text(), "abc");
    }

    #[test]
    fn keymap_ignores_release_events() {
        let mut b = Buffer::from_text("");
        let ev = KeyEvent::new_with_kind(
            KeyCode::Char('a'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );
        assert_eq!(handle_key(&mut b, ev, 10), KeyOutcome::NotHandled);
        assert_eq!(b.text(), "");
    }

    #[test]
    fn keymap_typing_editing_and_undo() {
        let mut b = Buffer::from_text("");
        let n = KeyModifiers::NONE;
        press(&mut b, KeyCode::Char('a'), n);
        press(&mut b, KeyCode::Char('B'), KeyModifiers::SHIFT);
        press(&mut b, KeyCode::Enter, n);
        press(&mut b, KeyCode::Char('c'), n);
        assert_eq!(b.text(), "aB\nc");
        press(&mut b, KeyCode::Backspace, n);
        assert_eq!(b.text(), "aB\n");
        press(&mut b, KeyCode::Tab, n);
        assert_eq!(b.text(), format!("aB\n{}", " ".repeat(b.tab_width())));
        let ctrl = KeyModifiers::CONTROL;
        press(&mut b, KeyCode::Char('z'), ctrl);
        assert_eq!(b.text(), "aB\n");
        press(&mut b, KeyCode::Char('Z'), ctrl | KeyModifiers::SHIFT);
        assert_eq!(b.text(), format!("aB\n{}", " ".repeat(b.tab_width())));
        press(&mut b, KeyCode::Char('z'), ctrl);
        press(&mut b, KeyCode::Char('y'), ctrl);
        assert_eq!(b.text(), format!("aB\n{}", " ".repeat(b.tab_width())));
    }

    #[test]
    fn keymap_ctrl_arrows_and_copy() {
        let mut b = Buffer::from_text("foo bar");
        let ctrl = KeyModifiers::CONTROL;
        press(&mut b, KeyCode::End, KeyModifiers::NONE);
        press(&mut b, KeyCode::Left, ctrl | KeyModifiers::SHIFT);
        assert_eq!(
            press(&mut b, KeyCode::Char('c'), ctrl),
            KeyOutcome::Copied("bar".into())
        );
        assert_eq!(b.text(), "foo bar");
        press(&mut b, KeyCode::Home, ctrl);
        assert_eq!(b.cursor().col, 0);
    }

    #[test]
    fn paste_normalizes_crlf() {
        let mut b = Buffer::from_text("");
        paste(&mut b, "a\r\nb\rc");
        assert_eq!(b.text(), "a\nb\nc");
    }
}
