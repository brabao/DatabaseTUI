//! Vim emulation over a [`Buffer`]: a pure state machine, no I/O.
//!
//! Each editor tab owns a [`Vim`] (its mode, the keys of a command being
//! typed and its visual selection); what vim shares between windows lives in
//! one [`VimShared`] (the register, the last change for `.`, the last
//! `f`/`t`, and in later steps the last search).
//! [`Vim::handle_key`] applies one key to the buffer and returns a
//! [`VimOutcome`] for whatever the app has to do outside the buffer (the
//! clipboard, running statements, the status bar).
//!
//! The layer depends only on [`Buffer`], `editor::search`, `i18n` and
//! crossterm's key events. Columns are chars, as in the buffer. In normal
//! mode the cursor never goes past the last char of the line (except on an
//! empty line); in visual mode it may rest on the line break (after `$`, or
//! `j`/`k` aiming past the end), which the selection then takes.
//!
//! Keys go to `Vim::dispatch` by mode: insert keys type; normal and visual
//! keys first pass through the keys both share (`awaited_key`: the char or
//! object a command waits for; `motion_key`: counts, `g` commands,
//! motions), then the operators of normal mode (`operator_key`) and the
//! commands of each mode (`command_key`, `visual_command`).

pub mod motion;
pub mod notation;
pub mod ops;
#[cfg(test)]
mod tests;
pub mod textobj;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::buffer::{Buffer, Motion, Pos, StepStart};
use crate::i18n::{tr, Msg};
pub use motion::{FindSpec, MotionKind};
use motion::{Motion as M, Target};
pub use ops::{Case, Operator, Register, RegisterKind};
use textobj::TextObject;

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

/// The most chars a count may repeat (a counted insert or paste): count ×
/// text length above this is refused with [`Msg::VimCountTooLarge`].
pub const MAX_REPEAT_CHARS: usize = 10_000_000;

/// The visual selection a paste replaces (inclusive ends).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisualSpan {
    /// A charwise selection.
    Chars {
        /// First selected char.
        start: Pos,
        /// Last selected char.
        end: Pos,
    },
    /// Whole lines.
    Lines {
        /// First selected line.
        first: usize,
        /// Last selected line.
        last: usize,
    },
    /// A rectangle of chars.
    Block {
        /// First selected line.
        first: usize,
        /// Last selected line.
        last: usize,
        /// First selected column.
        left: usize,
        /// Last selected column; `None` runs to the end of every line.
        right: Option<usize>,
    },
}

/// A `p`/`P` waiting for the clipboard text (which may arrive later, from
/// the system clipboard); [`Vim::apply_paste`] carries it out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasteRequest {
    /// `P`: put before the cursor instead of after it.
    pub before: bool,
    /// How many times to put the text.
    pub count: usize,
    /// The buffer's version when the key was typed; a paste whose buffer
    /// changed since is dropped.
    pub version: u64,
    /// The selection to replace, for a paste from visual mode.
    pub visual: Option<VisualSpan>,
}

/// The last visual selection of a tab, for `gv` and the `'<`/`'>` marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastVisual {
    /// Its mode.
    pub mode: Mode,
    /// Its fixed end.
    pub anchor: Pos,
    /// The end the cursor was on.
    pub cursor: Pos,
    /// Whether it ran to the end of the line (`$`).
    pub dollar: bool,
}

/// The shape of a visual selection a change was made on, which `.` takes
/// again from the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct VisualShape {
    /// The visual mode.
    mode: Mode,
    /// How many lines it spans.
    lines: usize,
    /// Charwise on one line, or a block: its width in chars; charwise on
    /// several lines: the column it ends at. `None`: to the end of the line.
    width: Option<usize>,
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
    /// Ask the clipboard for its text and give it to [`Vim::apply_paste`].
    Paste(PasteRequest),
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
    /// The last change, repeated by `.`.
    last_change: Option<Change>,
}

/// A change `.` repeats: the keys of the command (and of the insert it
/// opened, up to its `Esc`) without the count, and the count apart, so that
/// `{n}.` can replace it. A change made in visual mode keeps the keys from
/// its operator on, and the shape of the selection it acted on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Change {
    keys: Vec<KeyEvent>,
    count: Option<usize>,
    visual: Option<VisualShape>,
}

/// The command being recorded as a possible [`Change`].
#[derive(Debug, Clone)]
struct Recording {
    /// The keys typed since the command started, its count digits left out.
    keys: Vec<KeyEvent>,
    /// The count the command took.
    count: Option<usize>,
    /// The buffer's version when the command started.
    version: u64,
    /// Whether the command opened an insert.
    insert: bool,
    /// The shape of the selection, for a command typed in visual mode.
    visual: Option<VisualShape>,
}

/// Per-tab vim state: the mode, the command being typed and the visual
/// selection.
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
    /// An operator typed and waiting for its motion or text object.
    op: Option<PendingOp>,
    /// After an operator, `i` (false) or `a` (true) waits for the object.
    obj_pending: Option<bool>,
    /// `r` waits for its char.
    replace_pending: bool,
    /// The leader (`<Space>`) waits for its key.
    leader_pending: bool,
    /// The fixed end of the visual selection (the cursor is the other).
    anchor: Pos,
    /// The last visual selection.
    last_visual: Option<LastVisual>,
    /// What a counted insert (`3ix<Esc>`) repeats when it ends.
    insert_repeat: Option<InsertRepeat>,
    /// Whether this state opened an undo group on the buffer that is still
    /// open (an insert in progress).
    group_open: bool,
    /// The command being typed, recorded for `.`.
    rec: Option<Recording>,
    /// `.` is replaying the last change: keys are not recorded, and `p`/`P`
    /// read the register at once.
    replaying: bool,
}

/// An operator waiting for its motion, with the count typed before it.
#[derive(Debug, Clone, Copy)]
struct PendingOp {
    op: Operator,
    count: Option<usize>,
}

/// A counted `i a I A o O`: the text typed is put in `count` times in all
/// when the insert ends.
#[derive(Debug, Clone, Copy)]
struct InsertRepeat {
    count: usize,
    /// `o`/`O`: every repetition goes on a line of its own.
    new_line: bool,
    /// Char index where the typing started.
    start: usize,
    /// Whether the typing stayed one run of text ending at the cursor (no
    /// cursor keys, no `Delete`, no `Backspace` past its start); otherwise
    /// the count is dropped.
    contiguous: bool,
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
            _ if self.find_pending.is_some()
                || self.op.is_some()
                || self.replace_pending
                || self.obj_pending.is_some() =>
            {
                CursorShape::Underline
            }
            Mode::Normal | Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                CursorShape::Block
            }
        }
    }

    /// Back to normal mode: closes the undo group of an insert in progress
    /// (one undo step, which becomes the last change for `.`, as an insert
    /// left any way does in vim), drops pending keys and any selection
    /// (keeping a visual one for `gv`), and keeps the cursor within the
    /// normal-mode limits.
    pub fn reset(&mut self, sh: &mut VimShared, buf: &mut Buffer) {
        if let Some(r) = self.rec.take().filter(|r| r.insert) {
            sh.last_change = Some(Change {
                keys: r.keys,
                count: r.count,
                visual: r.visual,
            });
        }
        self.insert_repeat = None;
        self.close_group(buf);
        if self.is_visual() {
            self.take_visual(buf);
        }
        self.mode = Mode::Normal;
        self.clear_pending();
        self.curswant = None;
        buf.clear_selection();
        clamp_normal(buf);
    }

    /// The visual selection, while in a visual mode (its ends ordered, a
    /// `$` block running to the end of the lines).
    pub fn visual_span(&self, buf: &Buffer) -> Option<VisualSpan> {
        let a = clamp_visual_pos(buf, self.anchor);
        let c = clamp_visual_pos(buf, buf.cursor());
        let (start, end) = (a.min(c), a.max(c));
        match self.mode {
            Mode::Visual => Some(VisualSpan::Chars { start, end }),
            Mode::VisualLine => Some(VisualSpan::Lines {
                first: start.line,
                last: end.line,
            }),
            Mode::VisualBlock => Some(VisualSpan::Block {
                first: start.line,
                last: end.line,
                left: a.col.min(c.col),
                right: (self.curswant != Some(usize::MAX)).then_some(a.col.max(c.col)),
            }),
            Mode::Normal | Mode::Insert => None,
        }
    }

    /// The text of the visual selection, as `y` would copy it (`None`
    /// outside visual mode).
    pub fn selected_text(&self, buf: &Buffer) -> Option<String> {
        self.visual_span(buf)
            .map(|span| ops::visual_text(buf, span).text)
    }

    /// The last visual selection left (for `gv` and the `'<`/`'>` marks).
    pub fn last_visual(&self) -> Option<LastVisual> {
        self.last_visual
    }

    /// Whether a visual mode is on.
    fn is_visual(&self) -> bool {
        matches!(
            self.mode,
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock
        )
    }

    /// Drops the keys of a command in progress (count, operator, `g`,
    /// `f`…).
    fn clear_pending(&mut self) {
        self.pending.clear();
        self.count = None;
        self.g_pending = false;
        self.find_pending = None;
        self.op = None;
        self.obj_pending = None;
        self.replace_pending = false;
        self.leader_pending = false;
    }

    /// Whether no key of a command is pending (a count, an operator, `g`,
    /// a char argument…).
    fn idle(&self) -> bool {
        self.count.is_none() && !self.waiting()
    }

    /// Whether a command waits for its next key (an operator, `g`, a char
    /// argument, an object, the leader's key); a count alone is not.
    fn waiting(&self) -> bool {
        self.g_pending
            || self.find_pending.is_some()
            || self.op.is_some()
            || self.obj_pending.is_some()
            || self.replace_pending
            || self.leader_pending
    }

    /// Takes the count of the command: the one typed before an operator
    /// times the one typed after it (capped at [`MAX_COUNT`]).
    fn take_count(&mut self) -> Option<usize> {
        let after = self.count.take();
        let before = self.op.as_mut().and_then(|p| p.count.take());
        let count = match (before, after) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(1).saturating_mul(b.unwrap_or(1)).min(MAX_COUNT)),
        };
        if let Some(r) = self.rec.as_mut() {
            r.count = count;
        }
        count
    }

    /// Puts `text` (the clipboard's) as `req` asks. The kind comes from the
    /// register when `text` is its own text, else lines when it ends in a
    /// line break and chars otherwise. A request whose buffer changed since
    /// (or that finds an insert, a visual selection or a command in
    /// progress) is dropped with [`Msg::VimPasteStale`]; a count that would
    /// put more than [`MAX_REPEAT_CHARS`] is refused with
    /// [`Msg::VimCountTooLarge`]. A request from visual mode replaces its
    /// selection, `p` sending the replaced text to the register and out to
    /// the clipboard (`P` keeps the register, as vim 9 does). One undo step,
    /// the cursor as vim leaves it.
    pub fn apply_paste(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        text: &str,
        req: &PasteRequest,
    ) -> VimOutcome {
        if buf.version() != req.version || self.mode != Mode::Normal || !self.idle() {
            return VimOutcome::Error(tr(Msg::VimPasteStale).to_string());
        }
        // Over a selection, nothing to put still deletes it (as vim does).
        if text.is_empty() && req.visual.is_none() {
            return VimOutcome::Handled;
        }
        let count = req.count.max(1);
        if count.saturating_mul(text.chars().count()) > MAX_REPEAT_CHARS {
            return VimOutcome::Error(tr(Msg::VimCountTooLarge).to_string());
        }
        let kind = if text == sh.register.text {
            sh.register.kind
        } else if text.ends_with('\n') {
            RegisterKind::Line
        } else {
            RegisterKind::Char
        };
        clamp_normal(buf);
        let Some(span) = req.visual else {
            self.change(buf, |buf| ops::put(buf, text, kind, req.before, count));
            return VimOutcome::Handled;
        };
        let mut taken = None;
        self.change(buf, |buf| {
            taken = ops::put_over(buf, span, text, kind, count);
        });
        match taken {
            Some(reg) if !req.before => {
                let text = reg.text.clone();
                sh.register = reg;
                VimOutcome::Copied(text)
            }
            _ => VimOutcome::Handled,
        }
    }

    /// Text pasted by the terminal (bracketed paste). In insert mode it is
    /// typed at the cursor; otherwise it goes in like a charwise `P` (one
    /// undo step, the register untouched) and vim stays in, or goes back
    /// to, normal mode.
    pub fn paste_text(&mut self, buf: &mut Buffer, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.mode == Mode::Insert {
            buf.insert_str(text);
            // `.` types it again (a line break as a char: no indentation
            // added, as in the paste).
            if let Some(r) = self.rec.as_mut() {
                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                r.keys
                    .extend(text.chars().map(|c| KeyEvent::from(KeyCode::Char(c))));
            }
            return;
        }
        self.rec = None;
        if self.is_visual() {
            self.take_visual(buf);
        }
        self.clear_pending();
        self.mode = Mode::Normal;
        buf.clear_selection();
        clamp_normal(buf);
        self.change(buf, |buf| {
            ops::put(buf, text, RegisterKind::Char, true, 1);
        });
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
        if self.replaying {
            return self.dispatch(sh, buf, key, cx);
        }
        // A command starts: record it, in case it turns out to be a change.
        // In visual mode only the command typed on the selection is kept
        // (never `v` or the motions), with the selection's shape.
        if self.mode != Mode::Insert && self.idle() {
            self.rec = Some(Recording {
                keys: Vec::new(),
                count: None,
                version: buf.version(),
                insert: false,
                visual: self.visual_shape(buf),
            });
        }
        if let Some(r) = self.rec.as_mut() {
            r.keys.push(key);
        }
        let out = self.dispatch(sh, buf, key, cx);
        self.end_recording(sh, buf, &out);
        out
    }

    fn dispatch(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
        cx: &VimContext,
    ) -> VimOutcome {
        match self.mode {
            Mode::Insert => self.insert_key(buf, key, cx),
            Mode::Normal => self.normal_key(sh, buf, key, cx),
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                self.visual_key(sh, buf, key, cx)
            }
        }
    }

    /// After a key: once the command being recorded is over (back in normal
    /// mode with nothing pending), it becomes the last change if it changed
    /// the buffer, opened an insert or asked for a paste. A key that leaves
    /// visual mode on and idle (a motion, `o`…) was no change.
    fn end_recording(&mut self, sh: &mut VimShared, buf: &Buffer, out: &VimOutcome) {
        let Some(r) = self.rec.as_mut() else {
            return;
        };
        match self.mode {
            Mode::Insert => {
                r.insert = true;
                return;
            }
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                if self.idle() {
                    self.rec = None;
                }
                return;
            }
            Mode::Normal if !self.idle() => return,
            Mode::Normal => {}
        }
        let Some(r) = self.rec.take() else {
            return;
        };
        if r.insert || buf.version() != r.version || matches!(out, VimOutcome::Paste(_)) {
            sh.last_change = Some(Change {
                keys: r.keys,
                count: r.count,
                visual: r.visual,
            });
        }
    }

    /// `.`: replays the last change as one undo step, `count` (when given)
    /// replacing its count from now on. A change made in visual mode acts
    /// on a selection of the same shape from the cursor. When the replayed
    /// command ends before its keys do (its motion failed), the rest is
    /// dropped, as vim does. Returns what the app must do (a delete's text
    /// for the clipboard first of all).
    fn repeat(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        count: Option<usize>,
        cx: &VimContext,
    ) -> VimOutcome {
        // `.` itself is never the last change.
        self.rec = None;
        let Some(change) = sh.last_change.as_mut() else {
            return VimOutcome::Handled;
        };
        if count.is_some() {
            change.count = count;
        }
        let change = change.clone();
        buf.clear_selection();
        buf.begin_group();
        self.replaying = true;
        if let Some(shape) = change.visual {
            self.select_shape(buf, shape);
        }
        self.count = change.count;
        let mut out = VimOutcome::Handled;
        for (i, &key) in change.keys.iter().enumerate() {
            let o = self.handle_key(sh, buf, key, cx);
            // The clipboard must follow the register; other outcomes are
            // messages, the last one shown.
            if !matches!(o, VimOutcome::Handled | VimOutcome::NotHandled)
                && !matches!(out, VimOutcome::Copied(_))
            {
                out = o;
            }
            if self.mode == Mode::Normal && self.idle() && i + 1 < change.keys.len() {
                break;
            }
        }
        // The keys of a change always end its insert; never stay in one,
        // nor in the selection.
        if self.mode == Mode::Insert {
            self.leave_insert(buf);
        }
        if self.is_visual() {
            self.take_visual(buf);
            self.mode = Mode::Normal;
            clamp_normal(buf);
        }
        self.clear_pending();
        self.replaying = false;
        buf.end_group();
        out
    }

    /// The shape of the visual selection, for `.` (`None` outside visual
    /// mode).
    fn visual_shape(&self, buf: &Buffer) -> Option<VisualShape> {
        let dollar = self.curswant == Some(usize::MAX);
        let shape = |mode, first: usize, last: usize, width| VisualShape {
            mode,
            lines: last - first + 1,
            width: if dollar { None } else { width },
        };
        Some(match self.visual_span(buf)? {
            VisualSpan::Chars { start, end } if start.line == end.line => shape(
                Mode::Visual,
                start.line,
                end.line,
                Some(end.col - start.col + 1),
            ),
            VisualSpan::Chars { start, end } => {
                shape(Mode::Visual, start.line, end.line, Some(end.col))
            }
            VisualSpan::Lines { first, last } => VisualShape {
                mode: Mode::VisualLine,
                lines: last - first + 1,
                width: None,
            },
            VisualSpan::Block {
                first,
                last,
                left,
                right,
            } => shape(Mode::VisualBlock, first, last, right.map(|r| r - left + 1)),
        })
    }

    /// Selects a region of `shape` from the cursor (for `.`), as far as the
    /// text goes.
    fn select_shape(&mut self, buf: &mut Buffer, shape: VisualShape) {
        let cur = buf.cursor();
        let line = cur
            .line
            .saturating_add(shape.lines.saturating_sub(1))
            .min(buf.line_count() - 1);
        let col = match (shape.mode, shape.width) {
            (Mode::VisualLine, _) => cur.col,
            (_, None) => usize::MAX,
            (Mode::Visual, Some(w)) if shape.lines > 1 => w,
            (_, Some(w)) => cur.col + w.saturating_sub(1),
        };
        self.mode = shape.mode;
        self.anchor = cur;
        self.curswant =
            (shape.width.is_none() && shape.mode != Mode::VisualLine).then_some(usize::MAX);
        buf.set_cursor(clamp_visual_pos(buf, Pos { line, col }));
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
            return VimOutcome::Handled;
        }
        if let Some(out) = self
            .awaited_key(sh, buf, key, cx)
            .or_else(|| self.motion_key(sh, buf, key, cx))
        {
            return out;
        }
        if let Some(out) = self.operator_key(sh, buf, key) {
            return out;
        }
        self.command_key(sh, buf, key, cx)
    }

    /// The key a command waits for, in normal or visual mode: the char of
    /// `f`/`F`/`t`/`T` or `r`, the object after `i`/`a`, the leader's key.
    /// `None` when no command waits.
    fn awaited_key(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
        cx: &VimContext,
    ) -> Option<VimOutcome> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let plain = !ctrl && !alt;
        // A typed char (AltGr arrives as Ctrl+Alt+char).
        let typed = match key.code {
            KeyCode::Char(ch) if ctrl == alt => Some(ch),
            _ => None,
        };
        // The char `f`/`F`/`t`/`T` waits for.
        if let Some((forward, till)) = self.find_pending.take() {
            let Some(ch) = typed else {
                self.clear_pending();
                return Some(VimOutcome::Handled);
            };
            sh.last_find = Some(FindSpec { ch, forward, till });
            let count = self.take_count().unwrap_or(1);
            return Some(self.motion(sh, buf, M::Find { ch, forward, till }, count, cx));
        }
        // The char `r` waits for.
        if self.replace_pending {
            let ch = match key.code {
                KeyCode::Enter if plain => Some('\n'),
                KeyCode::Tab if plain => Some('\t'),
                _ => typed,
            };
            let count = self.take_count().unwrap_or(1);
            self.clear_pending();
            match ch {
                // Vim puts a literal CR there: not in this editor.
                Some('\n') if self.is_visual() => {}
                Some(ch) if self.is_visual() => {
                    self.on_selection(buf, |buf, span| ops::replace_span(buf, span, ch));
                }
                Some(ch) => {
                    let cur = buf.cursor();
                    self.change(buf, |buf| {
                        ops::replace_with(buf, cur, ch, count);
                    });
                }
                None => {}
            }
            return Some(VimOutcome::Handled);
        }
        // The object after `i`/`a` (its count is ignored): an operator's
        // range, or the selection in visual mode.
        if let Some(around) = self.obj_pending.take() {
            let obj = text_object_for(&key);
            let op = self.op.map(|p| p.op);
            self.clear_pending();
            let cur = buf.cursor();
            let found = obj.and_then(|obj| textobj::select(buf, cur, obj, around));
            if let Some((from, to, kind)) = found {
                match op {
                    Some(op) => {
                        let t = Target {
                            pos: to,
                            kind,
                            curswant: None,
                        };
                        return Some(self.operate(sh, buf, op, from, &t));
                    }
                    None if self.is_visual() => self.select_object(buf, from, to, kind),
                    None => {}
                }
            }
            return Some(VimOutcome::Handled);
        }
        // The key after the leader: only `r` (run) means something.
        if self.leader_pending {
            self.clear_pending();
            return Some(match key.code {
                KeyCode::Char('r') if plain => VimOutcome::Run,
                _ => VimOutcome::Handled,
            });
        }
        None
    }

    /// Keys normal and visual mode share once no command waits: counts,
    /// `g` commands, motions, and `g` and `f`/`F`/`t`/`T` themselves. `None`
    /// when `key` is none of them.
    fn motion_key(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
        cx: &VimContext,
    ) -> Option<VimOutcome> {
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        // Counts: `0` only continues one.
        if let (KeyCode::Char(d @ '0'..='9'), true) = (key.code, plain) {
            if d != '0' || self.count.is_some() {
                let n = self.count.unwrap_or(0) * 10 + (d as usize - '0' as usize);
                if n <= MAX_COUNT {
                    self.count = Some(n);
                }
                // The count is kept apart from the keys `.` replays.
                if let Some(r) = self.rec.as_mut() {
                    r.keys.pop();
                }
                self.pending.push(key);
                return Some(VimOutcome::Handled);
            }
        }
        if self.g_pending {
            self.g_pending = false;
            match key.code {
                KeyCode::Char('g') if plain => {
                    let count = self.take_count();
                    return Some(self.motion(sh, buf, M::GotoLine(count), 1, cx));
                }
                KeyCode::Char('v') if plain && self.op.is_none() => {
                    self.clear_pending();
                    self.reselect(buf);
                }
                _ => self.clear_pending(),
            }
            return Some(VimOutcome::Handled);
        }
        if let Some(m) = motion_for(&key) {
            // `G` takes its count as a line number; the others repeat.
            let count = self.take_count();
            let (m, count) = match m {
                M::LastLine(_) => (M::LastLine(count), 1),
                m => (m, count.unwrap_or(1)),
            };
            return Some(self.motion(sh, buf, m, count, cx));
        }
        // PageUp/PageDown: a page of lines (the last line stays on screen).
        if let (KeyCode::PageUp | KeyCode::PageDown, true) = (key.code, plain) {
            let count = self.take_count().unwrap_or(1);
            let page = cx.page.saturating_sub(1).max(1).saturating_mul(count);
            let m = if key.code == KeyCode::PageUp {
                M::Up
            } else {
                M::Down
            };
            return Some(self.motion(sh, buf, m, page, cx));
        }
        match key.code {
            KeyCode::Char('g') if plain => {
                self.g_pending = true;
                self.pending.push(key);
                Some(VimOutcome::Handled)
            }
            KeyCode::Char(c @ ('f' | 'F' | 't' | 'T')) if plain => {
                self.find_pending = Some((c.is_ascii_lowercase(), c.eq_ignore_ascii_case(&'t')));
                self.pending.push(key);
                Some(VimOutcome::Handled)
            }
            _ => None,
        }
    }

    /// Normal mode's operators: the key after a pending one (doubled, it
    /// acts on lines; `i`/`a` start an object; anything else cancels it),
    /// or `d`/`c`/`y` starting one. `None` when `key` is neither.
    fn operator_key(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
    ) -> Option<VimOutcome> {
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if let Some(p) = self.op {
            match key.code {
                KeyCode::Char(c) if plain && c == p.op.key() => {
                    let count = self.take_count().unwrap_or(1);
                    self.clear_pending();
                    return Some(self.line_op(sh, buf, p.op, count));
                }
                KeyCode::Char(c @ ('i' | 'a')) if plain => {
                    self.obj_pending = Some(c == 'a');
                    self.pending.push(key);
                }
                _ => self.clear_pending(),
            }
            return Some(VimOutcome::Handled);
        }
        let op = match key.code {
            KeyCode::Char('d') if plain => Operator::Delete,
            KeyCode::Char('c') if plain => Operator::Change,
            KeyCode::Char('y') if plain => Operator::Yank,
            _ => return None,
        };
        let count = self.count.take();
        self.op = Some(PendingOp { op, count });
        self.pending.push(key);
        Some(VimOutcome::Handled)
    }

    /// Normal mode's other commands: editing, inserting, pasting, `.`,
    /// undo, entering visual mode, and `r` and the leader waiting for their
    /// key. Anything else is ignored, as vim does without a bell.
    fn command_key(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
        cx: &VimContext,
    ) -> VimOutcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let plain = !ctrl && !alt;
        match key.code {
            KeyCode::Char('r') if plain => self.replace_pending = true,
            KeyCode::Char(' ') if plain => self.leader_pending = true,
            _ => {}
        }
        if self.waiting() {
            self.pending.push(key);
            return VimOutcome::Handled;
        }
        let count = self.take_count();
        let n = count.unwrap_or(1);
        self.clear_pending();
        let cur = buf.cursor();
        match key.code {
            KeyCode::Char('x') if plain => {
                return self.operate_motion(sh, buf, Operator::Delete, M::Right, n, cx)
            }
            KeyCode::Char('X') if plain => {
                return self.operate_motion(sh, buf, Operator::Delete, M::Left, n, cx)
            }
            KeyCode::Char('s') if plain => {
                return self.operate_motion(sh, buf, Operator::Change, M::Right, n, cx)
            }
            KeyCode::Char('D') if plain => {
                return self.operate_motion(sh, buf, Operator::Delete, M::LineEnd, n, cx)
            }
            KeyCode::Char('C') if plain => {
                return self.operate_motion(sh, buf, Operator::Change, M::LineEnd, n, cx)
            }
            KeyCode::Char('S') if plain => return self.line_op(sh, buf, Operator::Change, n),
            KeyCode::Char('Y') if plain => return self.line_op(sh, buf, Operator::Yank, n),
            KeyCode::Char('J') if plain => self.change(buf, |buf| {
                ops::join_lines(buf, cur.line, n);
            }),
            KeyCode::Char('~') if plain => self.change(buf, |buf| {
                ops::toggle_case(buf, cur, n);
            }),
            KeyCode::Char('i') if plain => self.start_insert(buf, n, false),
            KeyCode::Char('a') if plain => {
                if buf.line_len(cur.line) > 0 {
                    buf.set_cursor(Pos {
                        line: cur.line,
                        col: cur.col + 1,
                    });
                }
                self.start_insert(buf, n, false);
            }
            KeyCode::Char('I') if plain => {
                buf.set_cursor(Pos {
                    line: cur.line,
                    col: ops::indent_of(buf, cur.line).chars().count(),
                });
                self.start_insert(buf, n, false);
            }
            KeyCode::Char('A') if plain => {
                buf.set_cursor(Pos {
                    line: cur.line,
                    col: buf.line_len(cur.line),
                });
                self.start_insert(buf, n, false);
            }
            KeyCode::Char(c @ ('o' | 'O')) if plain => self.open_line(buf, c == 'o', n),
            KeyCode::Char(c @ ('p' | 'P')) if plain => {
                return self.paste(sh, buf, c == 'P', n, None);
            }
            KeyCode::Char('.') if plain => return self.repeat(sh, buf, count, cx),
            // Undo and redo are not changes for `.`.
            KeyCode::Char('u') if plain => {
                self.rec = None;
                self.history(buf, n, Buffer::undo_step);
            }
            KeyCode::Char('r') if ctrl && !alt => {
                self.rec = None;
                self.history(buf, n, Buffer::redo_step);
            }
            KeyCode::Char('v') if plain => self.enter_visual(buf, Mode::Visual),
            KeyCode::Char('V') if plain => self.enter_visual(buf, Mode::VisualLine),
            // Not a command (yet): ignored, as vim does without a bell.
            _ => {}
        }
        VimOutcome::Handled
    }

    /// `p`/`P` (over `visual`, a selection just left): asks the app for the
    /// clipboard's text, or puts the register's at once while `.` replays.
    fn paste(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        before: bool,
        count: usize,
        visual: Option<VisualSpan>,
    ) -> VimOutcome {
        let req = PasteRequest {
            before,
            count,
            version: buf.version(),
            visual,
        };
        // `.` puts the register's text, without the clipboard.
        if self.replaying {
            let text = sh.register.text.clone();
            return self.apply_paste(sh, buf, &text, &req);
        }
        VimOutcome::Paste(req)
    }

    /// A key in visual mode.
    fn visual_key(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
        cx: &VimContext,
    ) -> VimOutcome {
        // The text may have changed under the cursor since the last key.
        let cur = buf.cursor();
        let fixed = clamp_visual_pos(buf, cur);
        if fixed != cur {
            buf.set_cursor(fixed);
        }
        // `Esc` cancels a key being waited for, else leaves visual mode.
        if is_escape(&key) {
            let waiting = self.waiting();
            self.clear_pending();
            if !waiting {
                self.take_visual(buf);
                self.mode = Mode::Normal;
                clamp_normal(buf);
            }
            return VimOutcome::Handled;
        }
        if let Some(out) = self
            .awaited_key(sh, buf, key, cx)
            .or_else(|| self.motion_key(sh, buf, key, cx))
        {
            return out;
        }
        self.visual_command(sh, buf, key)
    }

    /// Visual mode's commands on the selection (Decision 13); anything else
    /// is ignored. Counts make no difference here, except to `p`/`P`.
    fn visual_command(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
    ) -> VimOutcome {
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let KeyCode::Char(c) = key.code else {
            self.clear_pending();
            return VimOutcome::Handled;
        };
        if !plain {
            self.clear_pending();
            return VimOutcome::Handled;
        }
        match c {
            'r' => self.replace_pending = true,
            ' ' => self.leader_pending = true,
            'i' | 'a' => self.obj_pending = Some(c == 'a'),
            _ => {}
        }
        if self.waiting() {
            self.pending.push(key);
            return VimOutcome::Handled;
        }
        let n = self.take_count().unwrap_or(1);
        self.clear_pending();
        match c {
            'v' => self.switch_visual(buf, Mode::Visual),
            'V' => self.switch_visual(buf, Mode::VisualLine),
            'o' | 'O' => {
                let cur = buf.cursor();
                buf.set_cursor(self.anchor);
                self.anchor = cur;
                self.curswant = None;
            }
            'd' | 'x' => return self.visual_operate(sh, buf, Operator::Delete),
            'c' | 's' => return self.visual_operate(sh, buf, Operator::Change),
            'y' => return self.visual_operate(sh, buf, Operator::Yank),
            'p' | 'P' => {
                // The selection is replaced when the text arrives; until
                // then the cursor rests as in normal mode.
                let span = self.take_visual(buf);
                clamp_normal(buf);
                return self.paste(sh, buf, c == 'P', n, span);
            }
            '~' => self.on_selection(buf, |buf, span| ops::change_case(buf, span, Case::Toggle)),
            'u' => self.on_selection(buf, |buf, span| ops::change_case(buf, span, Case::Lower)),
            'U' => self.on_selection(buf, |buf, span| ops::change_case(buf, span, Case::Upper)),
            'J' => self.on_selection(buf, |buf, span| {
                let (first, last) = match span {
                    VisualSpan::Chars { start, end } => (start.line, end.line),
                    VisualSpan::Lines { first, last } | VisualSpan::Block { first, last, .. } => {
                        (first, last)
                    }
                };
                buf.set_cursor(ops::span_start(span));
                ops::join_lines(buf, first, last - first + 1);
            }),
            _ => {}
        }
        VimOutcome::Handled
    }

    /// `v`/`V` (`mode`) in normal mode: starts a selection at the cursor.
    fn enter_visual(&mut self, buf: &Buffer, mode: Mode) {
        self.anchor = buf.cursor();
        self.mode = mode;
    }

    /// `v`/`V` (`mode`) in visual mode: leaves it when already in `mode`,
    /// else turns the selection into one of that kind.
    fn switch_visual(&mut self, buf: &mut Buffer, mode: Mode) {
        if self.mode == mode {
            self.take_visual(buf);
            self.mode = Mode::Normal;
            clamp_normal(buf);
        } else {
            self.mode = mode;
        }
    }

    /// Leaves visual mode for a command on the selection: remembers it for
    /// `gv` and returns it. The mode becomes normal; the cursor stays where
    /// it is (the command moves it).
    fn take_visual(&mut self, buf: &Buffer) -> Option<VisualSpan> {
        let span = self.visual_span(buf);
        if self.is_visual() {
            self.last_visual = Some(LastVisual {
                mode: self.mode,
                anchor: self.anchor,
                cursor: buf.cursor(),
                dollar: self.curswant == Some(usize::MAX),
            });
        }
        self.mode = Mode::Normal;
        self.clear_pending();
        span
    }

    /// `gv`: selects the last visual selection again (in visual mode, it
    /// trades places with the current one). Nothing without one.
    fn reselect(&mut self, buf: &mut Buffer) {
        let Some(last) = self.last_visual else {
            return;
        };
        if self.is_visual() {
            self.take_visual(buf);
        }
        self.mode = last.mode;
        self.anchor = clamp_visual_pos(buf, last.anchor);
        let mut cursor = last.cursor;
        if last.dollar {
            cursor.col = usize::MAX;
        }
        buf.set_cursor(clamp_visual_pos(buf, cursor));
        self.curswant = last.dollar.then_some(usize::MAX);
    }

    /// In visual mode, `i`/`a` + object: selects the object from `from` to
    /// `to` (taken as `kind`), or, with more than one char selected, grows
    /// the selection to cover it. A linewise object makes a charwise
    /// selection linewise.
    fn select_object(&mut self, buf: &mut Buffer, from: Pos, to: Pos, kind: MotionKind) {
        let end = if kind == MotionKind::Exclusive {
            let (a, b) = (buf.char_index(from), buf.char_index(to));
            if b <= a {
                return;
            }
            buf.pos_at_char(b - 1)
        } else {
            to
        };
        if kind == MotionKind::Linewise && self.mode == Mode::Visual {
            self.mode = Mode::VisualLine;
        }
        let cur = buf.cursor();
        let (anchor, cursor) = if self.anchor == cur {
            (from, end)
        } else {
            (
                from.min(cur).min(self.anchor),
                end.max(cur).max(self.anchor),
            )
        };
        self.anchor = anchor;
        buf.set_cursor(clamp_visual_pos(buf, cursor));
        self.curswant = None;
    }

    /// `d`, `c`, `y` (and `x`, `s`) on the selection: as [`Vim::operate`],
    /// with visual mode's ranges.
    fn visual_operate(&mut self, sh: &mut VimShared, buf: &mut Buffer, op: Operator) -> VimOutcome {
        let cur = buf.cursor();
        let anchor = self.anchor;
        let Some(span) = self.take_visual(buf) else {
            return VimOutcome::Handled;
        };
        buf.clear_selection();
        if op != Operator::Yank {
            self.open_group(buf);
        }
        let taken = ops::apply_visual(buf, op, span);
        // A linewise yank leaves the cursor where it was when that is on
        // the first line and above the other end (vim's rule).
        if op == Operator::Yank
            && matches!(span, VisualSpan::Lines { .. })
            && cur.line < anchor.line
        {
            buf.set_cursor(cur);
        }
        self.finish_operator(sh, buf, op, taken)
    }

    /// Runs `f` over the selection (leaving visual mode) as one undo step,
    /// then the cursor within the normal-mode limits.
    fn on_selection(&mut self, buf: &mut Buffer, f: impl FnOnce(&mut Buffer, VisualSpan)) {
        if let Some(span) = self.take_visual(buf) {
            self.change(buf, |buf| f(buf, span));
        }
    }

    /// A motion: moves the cursor, or gives the range to the pending
    /// operator.
    fn motion(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        m: M,
        count: usize,
        cx: &VimContext,
    ) -> VimOutcome {
        let op = self.op.map(|p| p.op);
        self.clear_pending();
        match op {
            Some(op) => self.operate_motion(sh, buf, op, m, count, cx),
            None => {
                self.run_motion(sh, buf, m, count, cx);
                VimOutcome::Handled
            }
        }
    }

    /// Moves the cursor by `m` (a failed motion changes nothing). In visual
    /// mode, a motion that aims at a column (`j`, `k`, `$`) may rest on the
    /// line break, as in vim.
    fn run_motion(
        &mut self,
        sh: &VimShared,
        buf: &mut Buffer,
        m: M,
        count: usize,
        cx: &VimContext,
    ) {
        let cur = buf.cursor();
        let want = self.curswant.unwrap_or(cur.col);
        if let Some(t) = motion::target(buf, cur, want, m, count, sh.last_find, cx) {
            match t.curswant {
                Some(want) if self.is_visual() => {
                    let pos = Pos {
                        line: t.pos.line,
                        col: want,
                    };
                    buf.set_cursor(clamp_visual_pos(buf, pos));
                }
                _ => {
                    buf.set_cursor(t.pos);
                    clamp_normal(buf);
                }
            }
            // `l` at the end of the line fails in vim: `$` is remembered.
            let failed = matches!(m, M::Left | M::Right) && buf.cursor() == cur;
            if !failed {
                self.curswant = t.curswant;
            }
        }
    }

    /// `op` over motion `m` from the cursor; a failed motion cancels it.
    fn operate_motion(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        op: Operator,
        m: M,
        count: usize,
        cx: &VimContext,
    ) -> VimOutcome {
        let cur = buf.cursor();
        let want = self.curswant.unwrap_or(cur.col);
        let t = motion::word_for_operator(buf, cur, m, count, op == Operator::Change)
            .or_else(|| motion::target(buf, cur, want, m, count, sh.last_find, cx))
            // `l` on an empty line: an empty range (`cl`/`s` still insert).
            .or_else(|| {
                (m == M::Right && buf.line_len(cur.line) == 0).then_some(Target {
                    pos: cur,
                    kind: MotionKind::Exclusive,
                    curswant: None,
                })
            });
        match t {
            Some(t) => self.operate(sh, buf, op, cur, &t),
            None => VimOutcome::Handled,
        }
    }

    /// `dd`, `cc`, `yy` (and `S`, `Y`): `op` over `count` lines from the
    /// cursor's. As in vim, a count past the last line stops there, but on
    /// the last line itself a count above 1 fails.
    fn line_op(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        op: Operator,
        count: usize,
    ) -> VimOutcome {
        let cur = buf.cursor();
        let last = buf.line_count() - 1;
        if count > 1 && cur.line >= last {
            return VimOutcome::Handled;
        }
        let t = Target {
            pos: Pos {
                line: cur.line.saturating_add(count - 1).min(last),
                col: 0,
            },
            kind: MotionKind::Linewise,
            curswant: None,
        };
        self.operate(sh, buf, op, cur, &t)
    }

    /// Applies `op` from `from` to `t` as one undo step (a change keeps it
    /// open for the insert it starts); the text taken goes to the register
    /// and out to the clipboard.
    fn operate(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        op: Operator,
        from: Pos,
        t: &Target,
    ) -> VimOutcome {
        buf.clear_selection();
        if op != Operator::Yank {
            self.open_group(buf);
        }
        let taken = ops::apply_operator(buf, op, from, t);
        self.finish_operator(sh, buf, op, taken)
    }

    /// After an operator took its text (the group of a delete or change
    /// already open): a change goes on into insert mode, anything else
    /// closes its undo step; the text taken goes to the register and out
    /// to the clipboard.
    fn finish_operator(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        op: Operator,
        taken: Option<Register>,
    ) -> VimOutcome {
        self.curswant = None;
        if op == Operator::Change {
            self.enter_insert(buf);
        } else {
            self.close_group(buf);
            clamp_normal(buf);
        }
        match taken {
            Some(reg) => {
                let text = reg.text.clone();
                sh.register = reg;
                VimOutcome::Copied(text)
            }
            None => VimOutcome::Handled,
        }
    }

    /// Runs `f` on the buffer as one undo step, then puts the cursor back
    /// within the normal-mode limits.
    fn change(&mut self, buf: &mut Buffer, f: impl FnOnce(&mut Buffer)) {
        buf.clear_selection();
        self.open_group(buf);
        f(buf);
        self.close_group(buf);
        self.curswant = None;
        clamp_normal(buf);
    }

    /// `o` (`below`) / `O`: a new line with the cursor line's indentation,
    /// then insert there.
    fn open_line(&mut self, buf: &mut Buffer, below: bool, count: usize) {
        buf.clear_selection();
        self.open_group(buf);
        let line = buf.cursor().line;
        let indent = ops::indent_of(buf, line);
        let n = indent.chars().count();
        if below {
            let at = buf.char_index(Pos {
                line,
                col: buf.line_len(line),
            });
            buf.replace_chars(at, at, &format!("\n{indent}"), at + 1 + n);
        } else {
            let at = buf.char_index(Pos { line, col: 0 });
            buf.replace_chars(at, at, &format!("{indent}\n"), at + n);
        }
        self.start_insert(buf, count, true);
    }

    /// Enters insert mode at the cursor; with a count above 1, what gets
    /// typed is repeated when the insert ends.
    fn start_insert(&mut self, buf: &mut Buffer, count: usize, new_line: bool) {
        self.enter_insert(buf);
        self.insert_repeat = (count > 1).then(|| InsertRepeat {
            count,
            new_line,
            start: buf.char_index(buf.cursor()),
            contiguous: true,
        });
    }

    fn insert_key(&mut self, buf: &mut Buffer, key: KeyEvent, cx: &VimContext) -> VimOutcome {
        if is_escape(&key) {
            return self.leave_insert(buf);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        // AltGr arrives as Ctrl+Alt+char and types the char.
        let typing = ctrl == alt;
        let plain = !ctrl && !alt;
        let c = buf.cursor();
        if let Some(r) = self.insert_repeat.as_mut() {
            let moves = match key.code {
                KeyCode::Backspace => buf.char_index(c) <= r.start,
                KeyCode::Delete
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::PageUp
                | KeyCode::PageDown => true,
                _ => false,
            };
            if moves && plain {
                r.contiguous = false;
            }
        }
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
    /// fills (closed when it ends) unless the command opened it already.
    fn enter_insert(&mut self, buf: &mut Buffer) {
        buf.clear_selection();
        self.open_group(buf);
        self.mode = Mode::Insert;
        self.clear_pending();
        self.curswant = None;
        self.insert_repeat = None;
    }

    /// `Esc` in insert: repeats the text typed for a count, back to normal,
    /// the cursor one char left (never past column 0), the whole command
    /// closed as one undo step.
    fn leave_insert(&mut self, buf: &mut Buffer) -> VimOutcome {
        let out = match self.insert_repeat.take() {
            Some(r) => repeat_insert(buf, &r),
            None => VimOutcome::Handled,
        };
        self.close_group(buf);
        self.mode = Mode::Normal;
        self.curswant = None;
        let c = buf.cursor();
        buf.set_cursor(Pos {
            line: c.line,
            col: c.col.saturating_sub(1),
        });
        clamp_normal(buf);
        out
    }

    /// Opens the undo group of a change, unless one is open already.
    fn open_group(&mut self, buf: &mut Buffer) {
        if !self.group_open {
            buf.begin_group();
            self.group_open = true;
        }
    }

    fn close_group(&mut self, buf: &mut Buffer) {
        if std::mem::take(&mut self.group_open) {
            buf.end_group();
        }
    }

    /// `u` / `Ctrl+r`: `step` (undo or redo) up to `count` times, then the
    /// cursor placed as vim does.
    fn history(
        &mut self,
        buf: &mut Buffer,
        count: usize,
        step: fn(&mut Buffer) -> Option<StepStart>,
    ) {
        let last = (0..count).map_while(|_| step(buf)).last();
        self.after_history(buf, last);
    }

    /// After `u` / `Ctrl+r`: no selection, and the cursor at the start of
    /// the last step undone or redone, where vim puts it: on the first
    /// changed line, at the column the cursor had before the change when
    /// that was on the same line (or on the line just above, as after `o`),
    /// otherwise on the first non-blank.
    fn after_history(&mut self, buf: &mut Buffer, step: Option<StepStart>) {
        buf.clear_selection();
        self.curswant = None;
        if let Some(s) = step {
            let len = buf.len_chars();
            let at = s.at.min(len);
            let p = buf.pos_at_char(at);
            // A change that starts with a line break starts on the next line.
            let first = if p.col >= buf.line_len(p.line) && at < len {
                p.line + 1
            } else {
                p.line
            };
            let before = s.cursor_before;
            let line = if before.line + 1 == first {
                before.line
            } else {
                first
            };
            let col = if before.line == line {
                before.col
            } else {
                motion::first_non_blank(buf, line)
            };
            buf.set_cursor(Pos { line, col });
        }
        clamp_normal(buf);
    }
}

/// The text object a key names after `i`/`a`.
fn text_object_for(key: &KeyEvent) -> Option<TextObject> {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    Some(match key.code {
        KeyCode::Char('w') => TextObject::Word { big: false },
        KeyCode::Char('W') => TextObject::Word { big: true },
        KeyCode::Char(q @ ('"' | '\'' | '`')) => TextObject::Quote(q),
        KeyCode::Char('(' | ')' | 'b') => TextObject::Bracket('('),
        KeyCode::Char('[' | ']') => TextObject::Bracket('['),
        KeyCode::Char('{' | '}' | 'B') => TextObject::Bracket('{'),
        KeyCode::Char('p') => TextObject::Paragraph,
        _ => return None,
    })
}

/// The motion a key stands for in normal mode (`G` without its count).
fn motion_for(key: &KeyEvent) -> Option<M> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let plain = !ctrl && !alt;
    Some(match key.code {
        KeyCode::Char('h') | KeyCode::Left if plain => M::Left,
        KeyCode::Char('l') | KeyCode::Right if plain => M::Right,
        KeyCode::Char('j') | KeyCode::Down if plain => M::Down,
        KeyCode::Char('k') | KeyCode::Up if plain => M::Up,
        KeyCode::Char('w') if plain => M::WordFwd { big: false },
        KeyCode::Char('W') if plain => M::WordFwd { big: true },
        KeyCode::Char('b') if plain => M::WordBack { big: false },
        KeyCode::Char('B') if plain => M::WordBack { big: true },
        KeyCode::Char('e') if plain => M::WordEnd { big: false },
        KeyCode::Char('E') if plain => M::WordEnd { big: true },
        KeyCode::Char('0') | KeyCode::Home if plain => M::LineStart,
        KeyCode::Char('^') if plain => M::FirstNonBlank,
        KeyCode::Char('$') | KeyCode::End if plain => M::LineEnd,
        KeyCode::Char('G') if plain => M::LastLine(None),
        KeyCode::Char(';') if plain => M::RepeatFind { reverse: false },
        KeyCode::Char(',') if plain => M::RepeatFind { reverse: true },
        KeyCode::Char('%') if plain => M::MatchPair,
        KeyCode::Char('}') if plain => M::ParagraphFwd,
        KeyCode::Char('{') if plain => M::ParagraphBack,
        KeyCode::Char('d') if ctrl && !alt => M::HalfPageDown,
        KeyCode::Char('u') if ctrl && !alt => M::HalfPageUp,
        _ => return None,
    })
}

/// At the end of a counted insert: puts the text typed `count - 1` more
/// times after it (each on a new line for `o`/`O`), unless count × length
/// is over [`MAX_REPEAT_CHARS`] (then nothing more goes in).
fn repeat_insert(buf: &mut Buffer, r: &InsertRepeat) -> VimOutcome {
    let cur = buf.cursor();
    let end = buf.char_index(cur);
    // Nothing typed still opens `count` lines for `o`/`O`.
    if !r.contiguous || end < r.start || (end == r.start && !r.new_line) {
        return VimOutcome::Handled;
    }
    let text = buf.slice_chars(r.start, end);
    let unit = if r.new_line {
        // As typing Enter there would: the line's indentation first.
        let indent: String = buf
            .line(cur.line)
            .chars()
            .take(cur.col)
            .take_while(|&c| c == ' ' || c == '\t')
            .collect();
        format!("\n{indent}{text}")
    } else {
        text
    };
    let size = unit.chars().count();
    if r.count.saturating_mul(size) > MAX_REPEAT_CHARS {
        return VimOutcome::Error(tr(Msg::VimCountTooLarge).to_string());
    }
    let more = r.count - 1;
    buf.replace_chars(end, end, &unit.repeat(more), end + more * size);
    VimOutcome::Handled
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

/// `p` within the text, its column allowed on the line break (visual mode).
fn clamp_visual_pos(buf: &Buffer, p: Pos) -> Pos {
    let line = p.line.min(buf.line_count() - 1);
    Pos {
        line,
        col: p.col.min(buf.line_len(line)),
    }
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
