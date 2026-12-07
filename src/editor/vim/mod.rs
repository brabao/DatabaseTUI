//! Vim emulation over a [`Buffer`]: a pure state machine, no I/O.
//!
//! Each editor tab owns a [`Vim`] (its mode, the keys of a command being
//! typed and its visual selection); what vim shares between windows lives in
//! one [`VimShared`] (the register, the last change for `.`, the last
//! `f`/`t`, the last search and whether its matches are highlighted).
//! [`Vim::handle_key`] applies one key to the buffer and returns a
//! [`VimOutcome`] for whatever the app has to do outside the buffer (the
//! clipboard, running, explaining and formatting statements, the status
//! bar).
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
//! commands of each mode (`command_key`, `visual_command`). While the
//! command line (`:`, `/`, `?`) is open it takes every key (see
//! `cmdline`); `Enter` there runs a search ([`search`]) or an ex command
//! ([`ex`]).

pub mod block;
mod cmdline;
pub mod ex;
pub mod motion;
mod mouse;
pub mod notation;
pub mod ops;
pub mod search;
#[cfg(test)]
mod tests;
pub mod textobj;
mod visual;

use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::buffer::{Buffer, Motion, Pos, StepStart};
use crate::i18n::{tr, Msg};
use block::Block;
use cmdline::CmdLineState;
pub use ex::ExCommand;
pub use motion::{FindSpec, MotionKind};
use motion::{Motion as M, Target};
pub use ops::{Case, Operator, Register, RegisterKind};
use search::{Highlights, LastSearch, TypedRegex};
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
    /// Explain the selection or the statement under the cursor
    /// (`<leader>e`); with `analyze`, EXPLAIN ANALYZE (`<leader>E`).
    Explain {
        /// Whether to run it (EXPLAIN ANALYZE).
        analyze: bool,
    },
    /// Format these lines (end exclusive, always whole lines): the lines
    /// of `=` with a motion, `==` or `=` on a selection, or the visual
    /// selection's for `<leader>f`. `None` (`<leader>f` outside visual
    /// mode) is the whole file. The buffer is untouched: the app formats.
    Format {
        /// The lines to format; `None` for the whole file.
        lines: Option<Range<usize>>,
    },
    /// Show this message in the status bar.
    Info(String),
    /// Show this error in the status bar.
    Error(String),
    /// Carry out this `:` command, which reaches outside the buffer
    /// (saving, closing the tab, opening a file).
    Ex(ExCommand),
}

/// The vim leader and the keys after it (`[keys.vim]` in `config.toml`):
/// by default `<Space>` then `r` (run), `e` (explain), `E` (explain
/// analyze) and `f` (format).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaderKeys {
    /// The leader.
    pub leader: char,
    /// After the leader: run the statement.
    pub run: char,
    /// After the leader: explain it.
    pub explain: char,
    /// After the leader: explain and analyze it.
    pub explain_analyze: char,
    /// After the leader: format the SQL.
    pub format: char,
}

impl Default for LeaderKeys {
    fn default() -> Self {
        LeaderKeys {
            leader: ' ',
            run: 'r',
            explain: 'e',
            explain_analyze: 'E',
            format: 'f',
        }
    }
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
    /// The last search, repeated by `n` and `N`.
    last_search: Option<LastSearch>,
    /// Whether the last search's matches are highlighted (`hlsearch`).
    hlsearch: bool,
    /// The leader and the keys after it.
    leader: LeaderKeys,
}

impl VimShared {
    /// Sets the leader and the keys after it (from `[keys.vim]`).
    pub fn set_leader_keys(&mut self, keys: LeaderKeys) {
        self.leader = keys;
    }
}

/// One step of a recorded change: a key, or an edit the app made in an
/// insert on its own (an accepted completion item, a filled-in snippet),
/// which `.` makes again as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecKey {
    /// A key, replayed through the engine.
    Key(KeyEvent),
    /// An edit at the cursor: on replay, `before` chars before the cursor
    /// and `after` chars after it are replaced with `text`, and the cursor
    /// goes `cursor` chars into `text`.
    Edit {
        /// Chars removed before the cursor.
        before: usize,
        /// Chars removed after the cursor.
        after: usize,
        /// The text put in their place.
        text: String,
        /// The cursor's offset in `text`, in chars.
        cursor: usize,
    },
}

/// A change `.` repeats: the keys of the command (and of the insert it
/// opened, up to its `Esc`, with the edits the app recorded in it) without
/// the count, and the count apart, so that `{n}.` can replace it. A change
/// made in visual mode keeps the keys from its operator on, and the shape
/// of the selection it acted on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Change {
    keys: Vec<RecKey>,
    count: Option<usize>,
    visual: Option<VisualShape>,
}

impl From<Recording> for Change {
    fn from(r: Recording) -> Change {
        Change {
            keys: r.keys,
            count: r.count,
            visual: r.visual,
        }
    }
}

/// The command being recorded as a possible [`Change`].
#[derive(Debug, Clone)]
struct Recording {
    /// The keys typed since the command started, its count digits left out,
    /// and the edits recorded in its insert.
    keys: Vec<RecKey>,
    /// The count the command took.
    count: Option<usize>,
    /// The buffer's version when the command started.
    version: u64,
    /// Whether the command opened an insert.
    insert: bool,
    /// The shape of the selection, for a command typed in visual mode.
    visual: Option<VisualShape>,
    /// An insert taken up again where a click (or the wheel) put the
    /// cursor, recorded as `i` and what is typed from there: it becomes a
    /// change only once the text changes (a key typed, an edit the app
    /// records, a paste; see `Vim::break_insert`).
    restarted: bool,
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
    /// The leader (`<Space>` unless `[keys.vim]` says otherwise) waits for
    /// its key.
    leader_pending: bool,
    /// The fixed end of the visual selection (the cursor is the other).
    anchor: Pos,
    /// The last visual selection.
    last_visual: Option<LastVisual>,
    /// What a counted insert (`3ix<Esc>`) repeats when it ends.
    insert_repeat: Option<InsertRepeat>,
    /// The block an insert started by `I`, `A` or `c` in visual block
    /// mode copies its text to when it ends.
    block_insert: Option<BlockInsert>,
    /// Whether this state opened an undo group on the buffer that is still
    /// open (an insert in progress).
    group_open: bool,
    /// The command being typed, recorded for `.`.
    rec: Option<Recording>,
    /// Keys and edits are not recorded (see [`Vim::set_recording_paused`]).
    rec_paused: bool,
    /// `.` is replaying the last change: keys are not recorded, and `p`/`P`
    /// read the register at once.
    replaying: bool,
    /// The command line (`:`, `/`, `?`) being typed.
    cmdline: Option<CmdLineState>,
    /// The matches last highlighted, kept while the text, the pattern and
    /// the lines on screen stay the same.
    highlights: Option<Highlights>,
    /// The pattern being typed, compiled.
    typed_regex: Option<TypedRegex>,
}

/// An insert on a visual block (`I`, `A`, `c`): when it ends with `Esc`,
/// the text typed on the first line goes on the block's other lines.
#[derive(Debug, Clone, Copy)]
struct BlockInsert {
    /// The block.
    block: Block,
    /// The command that started it.
    kind: BlockInsertKind,
    /// The column the typing started at on the first line.
    col: usize,
    /// How many chars the first line had from that column on.
    rest: usize,
    /// How many lines the text had.
    lines: usize,
}

/// The command a [`BlockInsert`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockInsertKind {
    /// `I`: before the block.
    Insert,
    /// `A`: after the block.
    Append,
    /// `c`: where the block was.
    Change,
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
    /// cursor keys, no `Delete`, no `Backspace` past its start, no edit of
    /// the app leaving the cursor inside its text or reaching before the
    /// start); otherwise the count is dropped.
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
        if self.cmdline.is_some() {
            return CursorShape::Bar;
        }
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
    /// left any way does in vim — except a block insert, which is cut off
    /// before its text went on the other lines, so `.` keeps the change
    /// before it), drops pending keys and any selection
    /// (keeping a visual one for `gv`), and keeps the cursor within the
    /// normal-mode limits.
    pub fn reset(&mut self, sh: &mut VimShared, buf: &mut Buffer) {
        // A block insert is copied to the other lines only by `Esc`; cut
        // off here, it is no change `.` could replay faithfully.
        let block_cut = self.block_insert.take().is_some();
        if let Some(r) = self.rec.take().filter(|r| r.insert && !block_cut) {
            sh.last_change = Some(r.into());
        }
        self.insert_repeat = None;
        self.close_group(buf);
        self.leave_visual(buf);
        self.mode = Mode::Normal;
        self.clear_pending();
        self.curswant = None;
        buf.clear_selection();
        clamp_normal(buf);
    }

    /// Drops the keys of a command in progress (count, operator, `g`,
    /// `f`…) and closes the command line.
    pub(crate) fn clear_pending(&mut self) {
        self.cmdline = None;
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
    /// argument, an object, the leader's key, the command line); a count
    /// alone is not.
    fn waiting(&self) -> bool {
        self.cmdline.is_some()
            || self.g_pending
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
    /// the clipboard (`P` keeps the register, as vim 9 does). A block
    /// counts as padded to its width, and one line of chars over a block
    /// once per line. One undo step, the cursor as vim leaves it.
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
        let kind = if text == sh.register.text {
            sh.register.kind
        } else if text.ends_with('\n') {
            RegisterKind::Line
        } else {
            RegisterKind::Char
        };
        let size = match (kind, req.visual) {
            (RegisterKind::Block, _) => block::put_size(text, count),
            (RegisterKind::Char, Some(VisualSpan::Block { first, last, .. }))
                if !text.contains('\n') =>
            {
                count
                    .saturating_mul(text.chars().count())
                    .saturating_mul(last - first + 1)
            }
            _ => count.saturating_mul(text.chars().count()),
        };
        if size > MAX_REPEAT_CHARS {
            return VimOutcome::Error(tr(Msg::VimCountTooLarge).to_string());
        }
        clamp_normal(buf);
        let Some(span) = req.visual else {
            self.change(buf, |buf| ops::put(buf, text, kind, req.before, count));
            return VimOutcome::Handled;
        };
        let mut taken = None;
        self.change(buf, |buf| {
            taken = ops::put_over(buf, span, text, kind, count, req.before);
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
        if self.cmdline.is_some() {
            self.paste_on_cmdline(text);
            return;
        }
        if self.mode == Mode::Insert {
            buf.insert_str(text);
            // `.` types it again (a line break as a char: no indentation
            // added, as in the paste).
            if let Some(r) = self.rec.as_mut().filter(|_| !self.rec_paused) {
                // A change, as an edit is (see `Vim::record_edit`).
                r.insert = true;
                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                r.keys.extend(
                    text.chars()
                        .map(|c| RecKey::Key(KeyEvent::from(KeyCode::Char(c)))),
                );
            }
            return;
        }
        self.rec = None;
        self.leave_visual(buf);
        self.clear_pending();
        self.mode = Mode::Normal;
        buf.clear_selection();
        clamp_normal(buf);
        self.change(buf, |buf| {
            ops::put(buf, text, RegisterKind::Char, true, 1);
        });
    }

    /// Records, in the insert being typed, an edit the app made at the
    /// cursor itself (an accepted completion item, a snippet once filled
    /// in): `before` chars before the cursor and `after` chars after it
    /// were replaced with `text`, which starts at char `start` of the
    /// buffer, the cursor left `cursor` chars into it. `.` makes the same
    /// edit again at its cursor (see [`RecKey::Edit`]). Nothing is recorded
    /// outside an insert, while `.` replays, or while recording is paused.
    ///
    /// A counted insert (`3a`) keeps its count only while what was typed
    /// stays one run of text ending at the cursor: an edit that leaves the
    /// cursor inside its text, or replaces chars from before where the
    /// insert started, drops it, as a cursor key does.
    pub fn record_edit(
        &mut self,
        start: usize,
        before: usize,
        after: usize,
        text: &str,
        cursor: usize,
    ) {
        if self.replaying || self.rec_paused || self.mode != Mode::Insert {
            return;
        }
        self.edit_in_insert(start, text, cursor);
        if let Some(r) = self.rec.as_mut() {
            // A change, even in an insert taken up again after a click
            // (which becomes one only once the text changes).
            r.insert = true;
            r.keys.push(RecKey::Edit {
                before,
                after,
                text: text.to_string(),
                cursor,
            });
        }
    }

    /// Records `key` in the insert being typed as if it had been typed
    /// while recording: the app lets the key that ended a snippet through
    /// while recording was paused, and records it after the snippet's edit
    /// (see [`Vim::record_edit`]). Nothing is recorded outside an insert,
    /// while `.` replays, or while recording is paused.
    pub fn record_key(&mut self, key: KeyEvent) {
        if self.replaying || self.rec_paused || self.mode != Mode::Insert {
            return;
        }
        if let Some(r) = self.rec.as_mut() {
            r.keys.push(RecKey::Key(key));
        }
    }

    /// An edit of the app (or its replay) in the insert: the text put in
    /// at char `start`, the cursor `cursor` chars into it. A counted insert
    /// drops its count unless the cursor is at the end of the text and the
    /// text starts no earlier than the insert did.
    fn edit_in_insert(&mut self, start: usize, text: &str, cursor: usize) {
        if let Some(r) = self.insert_repeat.as_mut() {
            if cursor != text.chars().count() || start < r.start {
                r.contiguous = false;
            }
        }
    }

    /// Pauses (or resumes) the recording of the insert being typed: while
    /// paused, its keys and edits are not part of the change `.` repeats.
    /// The app pauses it while a snippet is filled in, then records the
    /// snippet's final text as one [`Vim::record_edit`] (and the key that
    /// took the cursor out of it, if one did, with [`Vim::record_key`]).
    /// The next command typed in normal mode records again in any case.
    pub fn set_recording_paused(&mut self, paused: bool) {
        self.rec_paused = paused;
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
            // A pause belongs to the insert it was asked in.
            self.rec_paused = false;
            self.rec = Some(Recording {
                keys: Vec::new(),
                count: None,
                version: buf.version(),
                insert: false,
                visual: self.visual_shape(buf),
                restarted: false,
            });
        }
        let pushed = match self.rec.as_mut().filter(|_| !self.rec_paused) {
            Some(r) => {
                r.keys.push(RecKey::Key(key));
                true
            }
            None => false,
        };
        let out = self.dispatch(sh, buf, key, cx);
        // A key left to the app (by the command line) is no part of it.
        if out == VimOutcome::NotHandled && pushed {
            if let Some(r) = self.rec.as_mut() {
                r.keys.pop();
            }
        }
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
        if self.cmdline.is_some() {
            return self.cmdline_key(sh, buf, key, cx);
        }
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
    /// the buffer, opened an insert, asked for a paste or asked to format
    /// (`=`, which the app carries out). A key that leaves visual mode on
    /// and idle (a motion, `o`…) was no change.
    fn end_recording(&mut self, sh: &mut VimShared, buf: &Buffer, out: &VimOutcome) {
        let Some(r) = self.rec.as_mut() else {
            return;
        };
        match self.mode {
            Mode::Insert => {
                // An insert taken up again after a click is a change once
                // it changed the text.
                if !r.restarted || buf.version() != r.version {
                    r.insert = true;
                }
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
        if r.insert
            || buf.version() != r.version
            || matches!(out, VimOutcome::Paste(_) | VimOutcome::Format { .. })
        {
            sh.last_change = Some(r.into());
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
        for (i, step) in change.keys.iter().enumerate() {
            let o = match step {
                RecKey::Key(key) => self.handle_key(sh, buf, *key, cx),
                RecKey::Edit {
                    before,
                    after,
                    text,
                    cursor,
                } => {
                    let at = buf.char_index(buf.cursor());
                    self.edit_in_insert(at.saturating_sub(*before), text, *cursor);
                    replay_edit(buf, *before, *after, text, *cursor);
                    VimOutcome::Handled
                }
            };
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
        self.leave_visual(buf);
        self.clear_pending();
        self.replaying = false;
        buf.end_group();
        out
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
    /// `f`/`F`/`t`/`T` or `r`, the object after `i`/`a`, the leader's key;
    /// or the leader itself, which starts waiting. `None` otherwise.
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
        // The key after the leader: run, explain, explain analyze and
        // format (`r`, `e`, `E` and `f` unless `[keys.vim]` says otherwise)
        // mean something.
        if self.leader_pending {
            self.clear_pending();
            let l = sh.leader;
            return Some(match key.code {
                KeyCode::Char(c) if plain && c == l.run => VimOutcome::Run,
                KeyCode::Char(c) if plain && c == l.explain => {
                    VimOutcome::Explain { analyze: false }
                }
                KeyCode::Char(c) if plain && c == l.explain_analyze => {
                    VimOutcome::Explain { analyze: true }
                }
                KeyCode::Char(c) if plain && c == l.format => self.leader_format(buf),
                _ => VimOutcome::Handled,
            });
        }
        // The leader itself, unless an operator waits for its motion (then
        // the key is a motion: the space is `l`, as in vim) or `g` waits.
        if let KeyCode::Char(c) = key.code {
            if plain && c == sh.leader.leader && self.op.is_none() && !self.g_pending {
                self.leader_pending = true;
                self.pending.push(key);
                return Some(VimOutcome::Handled);
            }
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
                if let Some(r) = self.rec.as_mut().filter(|_| !self.rec_paused) {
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
            // A search: its count and operator wait for the pattern.
            KeyCode::Char(c @ ('/' | '?')) if plain => {
                self.open_cmdline(c);
                Some(VimOutcome::Handled)
            }
            _ => None,
        }
    }

    /// Normal mode's operators: the key after a pending one (doubled, it
    /// acts on lines; `i`/`a` start an object; anything else cancels it),
    /// or `d`/`c`/`y`/`=` starting one. `None` when `key` is neither.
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
            KeyCode::Char('=') if plain => Operator::Format,
            _ => return None,
        };
        let count = self.count.take();
        self.op = Some(PendingOp { op, count });
        self.pending.push(key);
        Some(VimOutcome::Handled)
    }

    /// Normal mode's other commands: editing, inserting, pasting, `.`,
    /// undo, entering visual mode, and `r` waiting for its key. Anything
    /// else is ignored, as vim does without a bell.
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
            KeyCode::Char('v') if ctrl && !alt => self.enter_visual(buf, Mode::VisualBlock),
            // The count becomes a range (`3:` opens `:.,.+2`).
            KeyCode::Char(':') if plain => self.open_ex_line(count),
            // Not a command (yet): ignored, as vim does without a bell.
            _ => {}
        }
        VimOutcome::Handled
    }

    /// `<leader>f`: asks the app to format the whole file, or in visual mode
    /// the lines of the selection (which ends, the cursor left where it
    /// is). Like `<leader>r`, it is no change for `.`: only `=` is.
    fn leader_format(&mut self, buf: &mut Buffer) -> VimOutcome {
        self.rec = None;
        let lines = self.take_visual(buf).map(ops::span_lines);
        self.curswant = None;
        clamp_normal(buf);
        VimOutcome::Format { lines }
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
        if matches!(m, M::SearchNext { .. } | M::Star | M::Hash) {
            return self.search_motion(sh, buf, op, m, count);
        }
        match op {
            Some(op) => self.operate_motion(sh, buf, op, m, count, cx),
            None => {
                self.run_motion(sh, buf, m, count, cx);
                VimOutcome::Handled
            }
        }
    }

    /// Moves the cursor by `m` (a failed motion changes nothing). In visual
    /// mode, `l` and a motion that aims at a column (`j`, `k`, `$`) may rest
    /// on the line break, as in vim (`l` fails only once on it).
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
                None if m == M::Right && self.is_visual() => {
                    buf.set_cursor(clamp_visual_pos(buf, t.pos));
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
    /// and out to the clipboard. `=` edits nothing: it asks the app to
    /// format the lines the range touches, the cursor left where it is
    /// (formatting keeps it on its token, design §6.6.5).
    fn operate(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        op: Operator,
        from: Pos,
        t: &Target,
    ) -> VimOutcome {
        buf.clear_selection();
        if op == Operator::Format {
            let lines = ops::operator_lines(buf, from, t);
            self.curswant = None;
            clamp_normal(buf);
            return VimOutcome::Format { lines: Some(lines) };
        }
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
        self.block_insert = None;
    }

    /// `Esc` in insert: repeats the text typed for a count and copies it
    /// to the lines of a block insert, back to normal, the cursor one char
    /// left (never past column 0) — after a block's `I`/`A` that copied
    /// something, at the block's left column instead — the whole command
    /// closed as one undo step.
    fn leave_insert(&mut self, buf: &mut Buffer) -> VimOutcome {
        let mut out = match self.insert_repeat.take() {
            Some(r) => repeat_insert(buf, &r),
            None => VimOutcome::Handled,
        };
        let mut placed = false;
        if let Some(bi) = self.block_insert.take() {
            match finish_block_insert(buf, &bi) {
                Ok(p) => placed = p,
                Err(e) => out = e,
            }
        }
        self.close_group(buf);
        self.mode = Mode::Normal;
        self.curswant = None;
        if !placed {
            let c = buf.cursor();
            buf.set_cursor(Pos {
                line: c.line,
                col: c.col.saturating_sub(1),
            });
        }
        clamp_normal(buf);
        out
    }

    /// `I` (`append` false) or `A` on the visual block `span`: inserts
    /// before the block (after it; with `$`, at the end of the line) on its
    /// first line, padding a short line with spaces up to there for `A`;
    /// `Esc` then copies the text to the other lines. `count` repeats the
    /// text typed, as for `i`.
    fn start_block_insert(
        &mut self,
        buf: &mut Buffer,
        span: VisualSpan,
        append: bool,
        count: usize,
    ) {
        let b = Block::from(span);
        buf.clear_selection();
        self.open_group(buf);
        let len = buf.line_len(b.first);
        let (col, kind) = match (append, b.right) {
            (false, _) => (b.left.min(len), BlockInsertKind::Insert),
            (true, Some(r)) => (r.saturating_add(1), BlockInsertKind::Append),
            (true, None) => (len, BlockInsertKind::Append),
        };
        let at = Pos { line: b.first, col };
        buf.set_cursor(at);
        if col > len {
            let end = buf.char_index(at);
            buf.replace_chars(end, end, &" ".repeat(col - len), end + col - len);
        }
        self.start_insert(buf, count, false);
        self.block_insert = Some(BlockInsert {
            block: b,
            kind,
            col,
            rest: buf.line_len(b.first).saturating_sub(col),
            lines: buf.line_count(),
        });
    }

    /// After a visual block's `c` deleted it and opened the insert: `Esc`
    /// copies what is typed to the block's other lines.
    fn start_block_change(&mut self, buf: &Buffer, span: VisualSpan) {
        let b = Block::from(span);
        let col = buf.cursor().col;
        self.block_insert = Some(BlockInsert {
            block: b,
            kind: BlockInsertKind::Change,
            col,
            rest: buf.line_len(b.first).saturating_sub(col),
            lines: buf.line_count(),
        });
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
        // The space moves right when it is not the leader, as in vim.
        KeyCode::Char('l') | KeyCode::Char(' ') | KeyCode::Right if plain => M::Right,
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
        KeyCode::Char('n') if plain => M::SearchNext { reverse: false },
        KeyCode::Char('N') if plain => M::SearchNext { reverse: true },
        KeyCode::Char('*') if plain => M::Star,
        KeyCode::Char('#') if plain => M::Hash,
        _ => return None,
    })
}

/// Makes a recorded [`RecKey::Edit`] again at the cursor: `before` chars
/// before it and `after` chars after it (as many as there are) become
/// `text`, and the cursor goes `cursor` chars into it.
fn replay_edit(buf: &mut Buffer, before: usize, after: usize, text: &str, cursor: usize) {
    buf.clear_selection();
    let at = buf.char_index(buf.cursor());
    let start = at.saturating_sub(before);
    let end = at.saturating_add(after).min(buf.len_chars());
    let cursor = start + cursor.min(text.chars().count());
    if start == end && text.is_empty() {
        buf.set_cursor(buf.pos_at_char(cursor));
        return;
    }
    buf.replace_chars(start, end, text, cursor);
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

/// At the end of a block insert: when the cursor is still on the block's
/// first line (and no line break was left typed), the text typed there —
/// what the line gained from the column the typing started at, as vim
/// measures it — goes on the block's other lines: before the block on
/// every line that reaches its left column (`I`, `c`), after it on every
/// line, short ones padded with spaces (`A`), or at the end of every line
/// (`$A`). `Ok(true)` when the cursor went back to the block's left column
/// (an `I`/`A` that put text in); an error when the copies would take more
/// than [`MAX_REPEAT_CHARS`] (then none is made).
fn finish_block_insert(buf: &mut Buffer, bi: &BlockInsert) -> Result<bool, VimOutcome> {
    let b = bi.block;
    if buf.cursor().line != b.first || buf.line_count() != bi.lines {
        return Ok(false);
    }
    let rest = buf.line_len(b.first).saturating_sub(bi.col);
    if rest <= bi.rest {
        return Ok(false);
    }
    let n = rest - bi.rest;
    if n.saturating_mul(b.last - b.first) > MAX_REPEAT_CHARS {
        return Err(VimOutcome::Error(tr(Msg::VimCountTooLarge).to_string()));
    }
    let text: String = buf.line(b.first).chars().skip(bi.col).take(n).collect();
    let left = b.left;
    match (bi.kind, b.right) {
        (BlockInsertKind::Insert | BlockInsertKind::Change, _) => {
            block::replicate(buf, &b, |len| (len >= left).then_some(left), &text);
        }
        (BlockInsertKind::Append, Some(r)) => {
            block::replicate(buf, &b, |_| Some(r.saturating_add(1)), &text);
        }
        (BlockInsertKind::Append, None) => block::replicate(buf, &b, Some, &text),
    }
    if bi.kind == BlockInsertKind::Change {
        return Ok(false);
    }
    buf.set_cursor(Pos {
        line: b.first,
        col: left,
    });
    Ok(true)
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
