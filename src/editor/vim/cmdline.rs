//! The command line (`:`, `/`, `?`) the engine types on: opening it (with
//! the range a count or a visual selection gives `:`), its keys, a
//! terminal paste on it, and `Enter`, which hands a `/`/`?` line to the
//! search ([`super::search`]) and a `:` line to the ex commands
//! ([`super::ex`]).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{is_escape, RecKey, Vim, VimContext, VimOutcome, VimShared};
use crate::editor::buffer::Buffer;

/// The state of the command line being typed: `:`, `/` or `?`, and its
/// text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CmdLineState {
    pub(super) kind: char,
    pub(super) text: String,
}

impl Vim {
    /// The command line being typed: its kind (`:`, `/` or `?`) and text.
    pub fn cmdline(&self) -> Option<(char, &str)> {
        self.cmdline.as_ref().map(|l| (l.kind, l.text.as_str()))
    }

    /// Closes the command line, if open, dropping what was pending with
    /// it (a count, an operator), as `Esc` would.
    pub fn close_cmdline(&mut self) {
        if self.cmdline.is_some() {
            self.clear_pending();
        }
    }

    /// Opens the command line for `kind` (`:`, `/`, `?`); a count or an
    /// operator typed before it stays pending.
    pub(super) fn open_cmdline(&mut self, kind: char) {
        self.open_cmdline_with(kind, String::new());
    }

    /// Opens the command line for `kind` with `text` already typed.
    fn open_cmdline_with(&mut self, kind: char, text: String) {
        self.cmdline = Some(CmdLineState { kind, text });
    }

    /// `:` in normal mode, after `count` (if any): the line opens with the
    /// range of `count` lines from the cursor's (`.` or `.,.+{count-1}`),
    /// as in vim. A `:` line is never a change for `.` (Decision 11), so
    /// the command is not recorded.
    pub(super) fn open_ex_line(&mut self, count: Option<usize>) {
        self.rec = None;
        let text = match count {
            None => String::new(),
            Some(1) => ".".to_string(),
            Some(n) => format!(".,.+{}", n - 1),
        };
        self.open_cmdline_with(':', text);
    }

    /// `:` in visual mode: leaves it (keeping the selection for `gv` and
    /// the `'<`/`'>` marks) and opens the line with `'<,'>` (Decision 16).
    /// Not recorded for `.` either.
    pub(super) fn open_ex_line_on_selection(&mut self, buf: &mut Buffer) {
        self.rec = None;
        self.leave_visual(buf);
        self.open_cmdline_with(':', "'<,'>".to_string());
    }

    /// A key while the command line is open (Decision 16): chars (AltGr's
    /// too) are typed, `Backspace` deletes (on an empty line it closes it),
    /// `Ctrl+U` clears, `Enter` runs, `Esc`/`Ctrl+C` cancel the line and
    /// whatever was pending (a count, an operator). F keys, `Alt` chords
    /// and the `Ctrl` chords the line does not use are left to the app
    /// ([`VimOutcome::NotHandled`]); other keys do nothing.
    pub(super) fn cmdline_key(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
        cx: &VimContext,
    ) -> VimOutcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if is_escape(&key) {
            self.clear_pending();
            return VimOutcome::Handled;
        }
        let Some(line) = self.cmdline.as_mut() else {
            return VimOutcome::NotHandled;
        };
        match key.code {
            KeyCode::F(_) => return VimOutcome::NotHandled,
            // AltGr arrives as Ctrl+Alt+char and types the char.
            KeyCode::Char(c) if ctrl == alt => line.text.push(c),
            KeyCode::Char('u' | 'U') if ctrl && !alt => line.text.clear(),
            _ if ctrl || alt => return VimOutcome::NotHandled,
            KeyCode::Backspace if line.text.is_empty() => self.clear_pending(),
            KeyCode::Backspace => {
                line.text.pop();
            }
            KeyCode::Enter => return self.cmdline_enter(sh, buf, cx),
            _ => {}
        }
        VimOutcome::Handled
    }

    /// Text pasted by the terminal while the command line is open: typed
    /// on it, without line breaks (and recorded for `.` as typed keys, for
    /// a search an operator waits for).
    pub(super) fn paste_on_cmdline(&mut self, text: &str) {
        let Some(line) = self.cmdline.as_mut() else {
            return;
        };
        for c in text.chars().filter(|c| !matches!(c, '\n' | '\r')) {
            line.text.push(c);
            if let Some(r) = self.rec.as_mut() {
                r.keys.push(RecKey::Key(KeyEvent::from(KeyCode::Char(c))));
            }
        }
    }

    /// `Enter` on the command line: a `/`/`?` search moves the cursor or
    /// gives the pending operator its range; a `:` line runs as an ex
    /// command.
    fn cmdline_enter(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        cx: &VimContext,
    ) -> VimOutcome {
        let Some(line) = self.cmdline.take() else {
            return VimOutcome::Handled;
        };
        if line.kind == ':' {
            self.clear_pending();
            return self.ex_command(sh, buf, &line.text);
        }
        self.search_enter(sh, buf, line.kind == '/', line.text, cx)
    }
}
