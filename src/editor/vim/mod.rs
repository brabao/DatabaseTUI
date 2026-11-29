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

pub mod motion;
pub mod notation;
pub mod ops;
#[cfg(test)]
mod tests;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::buffer::{Buffer, Motion, Pos};
use crate::i18n::Msg;
pub use motion::{FindSpec, MotionKind};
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

/// The largest count the engine accepts; further digits are ignored.
pub const MAX_COUNT: usize = 99_999;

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
    /// The last `f`/`F`/`t`/`T`, repeated by `;` and `,`.
    pub last_find: Option<FindSpec>,
}

/// Per-tab vim state: the mode and the command being typed.
#[derive(Debug, Clone, Default)]
pub struct Vim {
    mode: Mode,
    /// Keys of the command typed so far (shown in the status bar).
    pending: Vec<KeyEvent>,
    /// Column `j`/`k` aim for; `None` follows the cursor.
    curswant: Option<usize>,
    /// The count typed so far (capped at [`MAX_COUNT`]).
    count: Option<usize>,
    /// A `g` was typed and waits for its second key.
    g_pending: bool,
    /// An `f`/`F`/`t`/`T` (direction, till) waits for its char.
    find_pending: Option<(bool, bool)>,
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
            _ if self.find_pending.is_some() => CursorShape::Underline,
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
        self.clear_pending();
        self.curswant = None;
        buf.clear_selection();
        clamp_normal(buf);
    }

    /// Drops the keys of a command in progress (count, `g`, `f`…).
    fn clear_pending(&mut self) {
        self.pending.clear();
        self.count = None;
        self.g_pending = false;
        self.find_pending = None;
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
                self.normal_key(sh, buf, key, cx)
            }
        }
    }

    fn normal_key(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
        cx: &VimContext,
    ) -> VimOutcome {
        // The text may have changed under the cursor since the last key.
        clamp_normal(buf);
        if is_escape(&key) {
            self.clear_pending();
            self.mode = Mode::Normal;
            return VimOutcome::Handled;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let plain = !ctrl && !alt;
        // The char `f`/`F`/`t`/`T` waits for (AltGr types a char).
        if let Some((forward, till)) = self.find_pending.take() {
            if let (KeyCode::Char(ch), true) = (key.code, ctrl == alt) {
                sh.last_find = Some(FindSpec { ch, forward, till });
                let count = self.count.take().unwrap_or(1);
                self.pending.clear();
                self.run_motion(
                    sh,
                    buf,
                    motion::Motion::Find { ch, forward, till },
                    count,
                    cx,
                );
            } else {
                self.clear_pending();
            }
            return VimOutcome::Handled;
        }
        // Counts: `0` only continues one.
        if let (KeyCode::Char(d @ '0'..='9'), true) = (key.code, plain) {
            if d != '0' || self.count.is_some() {
                let n = self.count.unwrap_or(0) * 10 + (d as usize - '0' as usize);
                if n <= MAX_COUNT {
                    self.count = Some(n);
                }
                self.pending.push(key);
                return VimOutcome::Handled;
            }
        }
        if self.g_pending {
            self.g_pending = false;
            let count = self.count.take();
            self.pending.clear();
            if let (KeyCode::Char('g'), true) = (key.code, plain) {
                self.run_motion(sh, buf, motion::Motion::GotoLine(count), 1, cx);
            }
            return VimOutcome::Handled;
        }
        use motion::Motion as M;
        let motion = match key.code {
            KeyCode::Char('h') | KeyCode::Left if plain => Some(M::Left),
            KeyCode::Char('l') | KeyCode::Right if plain => Some(M::Right),
            KeyCode::Char('j') | KeyCode::Down if plain => Some(M::Down),
            KeyCode::Char('k') | KeyCode::Up if plain => Some(M::Up),
            KeyCode::Char('w') if plain => Some(M::WordFwd { big: false }),
            KeyCode::Char('W') if plain => Some(M::WordFwd { big: true }),
            KeyCode::Char('b') if plain => Some(M::WordBack { big: false }),
            KeyCode::Char('B') if plain => Some(M::WordBack { big: true }),
            KeyCode::Char('e') if plain => Some(M::WordEnd { big: false }),
            KeyCode::Char('E') if plain => Some(M::WordEnd { big: true }),
            KeyCode::Char('0') | KeyCode::Home if plain => Some(M::LineStart),
            KeyCode::Char('^') if plain => Some(M::FirstNonBlank),
            KeyCode::Char('$') | KeyCode::End if plain => Some(M::LineEnd),
            KeyCode::Char('G') if plain => Some(M::LastLine(self.count.take())),
            KeyCode::Char(';') if plain => Some(M::RepeatFind { reverse: false }),
            KeyCode::Char(',') if plain => Some(M::RepeatFind { reverse: true }),
            KeyCode::Char('%') if plain => Some(M::MatchPair),
            KeyCode::Char('}') if plain => Some(M::ParagraphFwd),
            KeyCode::Char('{') if plain => Some(M::ParagraphBack),
            KeyCode::Char('d') if ctrl && !alt => Some(M::HalfPageDown),
            KeyCode::Char('u') if ctrl && !alt => Some(M::HalfPageUp),
            _ => None,
        };
        if let Some(m) = motion {
            // `G` took its count as a line number; the others repeat.
            let count = self.count.take().unwrap_or(1);
            self.pending.clear();
            self.run_motion(sh, buf, m, count, cx);
            return VimOutcome::Handled;
        }
        // PageUp/PageDown: a page of lines (the last line stays on screen).
        if let (KeyCode::PageUp | KeyCode::PageDown, true) = (key.code, plain) {
            let count = self.count.take().unwrap_or(1);
            self.pending.clear();
            let page = cx.page.saturating_sub(1).max(1).saturating_mul(count);
            let m = if key.code == KeyCode::PageUp {
                M::Up
            } else {
                M::Down
            };
            self.run_motion(sh, buf, m, page, cx);
            return VimOutcome::Handled;
        }
        match key.code {
            KeyCode::Char('g') if plain => {
                self.g_pending = true;
                self.pending.push(key);
                return VimOutcome::Handled;
            }
            KeyCode::Char(c @ ('f' | 'F' | 't' | 'T')) if plain => {
                self.find_pending = Some((c.is_ascii_lowercase(), c.eq_ignore_ascii_case(&'t')));
                self.pending.push(key);
                return VimOutcome::Handled;
            }
            _ => {}
        }
        self.clear_pending();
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

    /// Moves the cursor by `m` (a failed motion changes nothing).
    fn run_motion(
        &mut self,
        sh: &VimShared,
        buf: &mut Buffer,
        m: motion::Motion,
        count: usize,
        cx: &VimContext,
    ) {
        let cur = buf.cursor();
        let want = self.curswant.unwrap_or(cur.col);
        if let Some(t) = motion::target(buf, cur, want, m, count, sh.last_find, cx) {
            buf.set_cursor(t.pos);
            clamp_normal(buf);
            self.curswant = t.curswant;
        }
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
        self.clear_pending();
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
