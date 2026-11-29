//! Vim emulation over a [`Buffer`]: a pure state machine, no I/O.
//!
//! Each editor tab owns a [`Vim`] (its mode and the keys of a command being
//! typed); what vim shares between windows lives in one [`VimShared`] (the
//! register, and in later steps the last change, search and `f`/`t`).
//! [`Vim::handle_key`] applies one key to the buffer and returns a
//! [`VimOutcome`] for whatever the app has to do outside the buffer (the
//! clipboard, running statements, the status bar).
//!
//! The layer depends only on [`Buffer`], `editor::search`, `i18n` and
//! crossterm's key events. Columns are chars, as in the buffer. In normal
//! mode the cursor never goes past the last char of the line (except on an
//! empty line).

pub mod notation;
pub mod ops;
#[cfg(test)]
mod tests;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::buffer::{Buffer, Motion, Pos};
use crate::i18n::Msg;
pub use ops::{Register, RegisterKind};

/// The vim mode of a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Commands and motions.
    #[default]
    Normal,
    /// Typing text.
    Insert,
    /// Charwise selection.
    Visual,
    /// Linewise selection.
    VisualLine,
    /// Rectangular selection.
    VisualBlock,
}

impl Mode {
    /// The mode's label, shown in the status bar and on the editor border.
    pub fn label(self) -> Msg {
        match self {
            Mode::Normal => Msg::VimNormal,
            Mode::Insert => Msg::VimInsert,
            Mode::Visual => Msg::VimVisual,
            Mode::VisualLine => Msg::VimVisualLine,
            Mode::VisualBlock => Msg::VimVisualBlock,
        }
    }
}

/// The terminal cursor shape a state asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorShape {
    /// The terminal's own (user-configured) shape.
    #[default]
    Default,
    /// A block over the char (normal and visual modes).
    Block,
    /// A thin bar between chars (insert mode, input lines).
    Bar,
    /// An underline (an operator or a char argument is pending).
    Underline,
}

/// What the engine needs to know about the editor's screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VimContext {
    /// Number of text lines visible in the editor.
    pub page: usize,
}

/// What the app must do after a key, beyond the buffer change itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VimOutcome {
    /// The key was used; nothing else to do.
    Handled,
    /// The key means nothing to vim here.
    NotHandled,
    /// Put this text on the clipboard (a yank, delete or change).
    Copied(String),
    /// Run the selection or the statement under the cursor.
    Run,
    /// Show this message in the status bar.
    Info(String),
    /// Show this error in the status bar.
    Error(String),
}

/// Vim state shared by every tab, as in vim between windows.
#[derive(Debug, Clone, Default)]
pub struct VimShared {
    /// The unnamed register.
    pub register: Register,
}

/// Per-tab vim state: the mode and the command being typed.
#[derive(Debug, Clone, Default)]
pub struct Vim {
    mode: Mode,
    /// Keys of the command typed so far (shown in the status bar).
    pending: Vec<KeyEvent>,
    /// Column `j`/`k` aim for; `None` follows the cursor.
    curswant: Option<usize>,
    /// Whether this state opened an undo group on the buffer that is still
    /// open (an insert in progress).
    group_open: bool,
}

impl Vim {
    /// The current mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The keys of the command being typed, in vim notation (`2d`, `g`).
    pub fn pending_keys(&self) -> String {
        self.pending.iter().map(notation::label).collect()
    }

    /// The cursor shape for the current state.
    pub fn cursor_shape(&self) -> CursorShape {
        match self.mode {
            Mode::Insert => CursorShape::Bar,
            Mode::Normal | Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                CursorShape::Block
            }
        }
    }

    /// Back to normal mode: closes the undo group of an insert in progress
    /// (one undo step), drops pending keys and any selection, and keeps the
    /// cursor within the normal-mode limits.
    pub fn reset(&mut self, buf: &mut Buffer) {
        self.close_group(buf);
        self.mode = Mode::Normal;
        self.pending.clear();
        self.curswant = None;
        buf.clear_selection();
        clamp_normal(buf);
    }

    /// Applies `key` to `buf`. `sh` is the state shared with the other
    /// tabs; `cx` describes the editor's screen.
    pub fn handle_key(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
        cx: &VimContext,
    ) -> VimOutcome {
        if key.kind == KeyEventKind::Release {
            return VimOutcome::NotHandled;
        }
        match self.mode {
            Mode::Insert => self.insert_key(buf, key, cx),
            Mode::Normal | Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                self.normal_key(sh, buf, key)
            }
        }
    }

    fn normal_key(&mut self, _sh: &mut VimShared, buf: &mut Buffer, key: KeyEvent) -> VimOutcome {
        // The text may have changed under the cursor since the last key.
        clamp_normal(buf);
        if is_escape(&key) {
            self.pending.clear();
            self.mode = Mode::Normal;
            return VimOutcome::Handled;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let plain = !ctrl && !alt;
        match key.code {
            KeyCode::Char('i') if plain => self.enter_insert(buf),
            KeyCode::Char('a') if plain => {
                let c = buf.cursor();
                if buf.line_len(c.line) > 0 {
                    buf.set_cursor(Pos {
                        line: c.line,
                        col: c.col + 1,
                    });
                }
                self.enter_insert(buf);
            }
            KeyCode::Char('h') if plain => self.horizontal(buf, false),
            KeyCode::Left if plain => self.horizontal(buf, false),
            KeyCode::Char('l') if plain => self.horizontal(buf, true),
            KeyCode::Right if plain => self.horizontal(buf, true),
            KeyCode::Char('j') if plain => self.vertical(buf, true),
            KeyCode::Down if plain => self.vertical(buf, true),
            KeyCode::Char('k') if plain => self.vertical(buf, false),
            KeyCode::Up if plain => self.vertical(buf, false),
            KeyCode::Char('u') if plain => {
                buf.undo();
                self.after_history(buf);
            }
            KeyCode::Char('r') if ctrl && !alt => {
                buf.redo();
                self.after_history(buf);
            }
            // Not a command (yet): ignored, as vim does without a bell.
            _ => {}
        }
        VimOutcome::Handled
    }

    fn insert_key(&mut self, buf: &mut Buffer, key: KeyEvent, cx: &VimContext) -> VimOutcome {
        if is_escape(&key) {
            self.leave_insert(buf);
            return VimOutcome::Handled;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        // AltGr arrives as Ctrl+Alt+char and types the char.
        let typing = ctrl == alt;
        let plain = !ctrl && !alt;
        let c = buf.cursor();
        match key.code {
            KeyCode::Char(ch) if typing => {
                let mut tmp = [0u8; 4];
                buf.insert_str(ch.encode_utf8(&mut tmp));
            }
            KeyCode::Enter if plain => buf.newline(),
            KeyCode::Backspace if plain => buf.backspace(),
            KeyCode::Delete if plain => buf.delete_forward(),
            KeyCode::Tab if plain => buf.insert_tab(),
            // Arrows stay on their line, as vim's default `whichwrap`.
            KeyCode::Left if plain => buf.set_cursor(Pos {
                line: c.line,
                col: c.col.saturating_sub(1),
            }),
            KeyCode::Right if plain => buf.set_cursor(Pos {
                line: c.line,
                col: (c.col + 1).min(buf.line_len(c.line)),
            }),
            KeyCode::Up if plain => buf.move_cursor(Motion::Up, false),
            KeyCode::Down if plain => buf.move_cursor(Motion::Down, false),
            KeyCode::Home if plain => buf.set_cursor(Pos {
                line: c.line,
                col: 0,
            }),
            KeyCode::End if plain => buf.move_cursor(Motion::LineEnd, false),
            KeyCode::PageUp if plain => buf.move_cursor(Motion::PageUp(cx.page.max(1)), false),
            KeyCode::PageDown if plain => buf.move_cursor(Motion::PageDown(cx.page.max(1)), false),
            // Vim's insert-mode Ctrl chords (Ctrl+W/U/R/O…) do not exist here.
            _ => {}
        }
        VimOutcome::Handled
    }

    /// Enters insert mode at the cursor, opening the undo group the insert
    /// fills (closed when it ends).
    fn enter_insert(&mut self, buf: &mut Buffer) {
        buf.clear_selection();
        if !self.group_open {
            buf.begin_group();
            self.group_open = true;
        }
        self.mode = Mode::Insert;
        self.pending.clear();
        self.curswant = None;
    }

    /// `Esc` in insert: back to normal, the cursor one char left (never
    /// past column 0), the insert closed as one undo step.
    fn leave_insert(&mut self, buf: &mut Buffer) {
        self.close_group(buf);
        self.mode = Mode::Normal;
        self.curswant = None;
        let c = buf.cursor();
        buf.set_cursor(Pos {
            line: c.line,
            col: c.col.saturating_sub(1),
        });
        clamp_normal(buf);
    }

    fn close_group(&mut self, buf: &mut Buffer) {
        if std::mem::take(&mut self.group_open) {
            buf.end_group();
        }
    }

    /// After `u` / `Ctrl+r`: no selection, the cursor where the change
    /// started, within the normal-mode limits.
    fn after_history(&mut self, buf: &mut Buffer) {
        buf.clear_selection();
        self.curswant = None;
        clamp_normal(buf);
    }

    /// `h` / `l`: one char along the line, never wrapping.
    fn horizontal(&mut self, buf: &mut Buffer, right: bool) {
        let c = buf.cursor();
        let col = if right {
            (c.col + 1).min(last_col(buf, c.line))
        } else {
            c.col.saturating_sub(1)
        };
        buf.set_cursor(Pos { line: c.line, col });
        self.curswant = None;
    }

    /// `j` / `k`: one line, aiming for the remembered column.
    fn vertical(&mut self, buf: &mut Buffer, down: bool) {
        let c = buf.cursor();
        let line = if down {
            (c.line + 1).min(buf.line_count() - 1)
        } else {
            c.line.saturating_sub(1)
        };
        let want = self.curswant.unwrap_or(c.col);
        buf.set_cursor(Pos {
            line,
            col: want.min(last_col(buf, line)),
        });
        self.curswant = Some(want);
    }
}

/// `Esc`, or its vim alias `Ctrl+C`.
fn is_escape(key: &KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Esc => !ctrl && !alt,
        KeyCode::Char(c) => ctrl && !alt && c.eq_ignore_ascii_case(&'c'),
        _ => false,
    }
}

/// The last column the normal-mode cursor may take on `line`.
fn last_col(buf: &Buffer, line: usize) -> usize {
    buf.line_len(line).saturating_sub(1)
}

/// Moves the cursor back onto the last char of its line when it is past it
/// (normal mode never rests after the end of a line).
fn clamp_normal(buf: &mut Buffer) {
    let c = buf.cursor();
    let max = last_col(buf, c.line);
    if c.col > max {
        buf.set_cursor(Pos {
            line: c.line,
            col: max,
        });
    }
}
