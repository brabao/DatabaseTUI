//! Visual mode (charwise, linewise and block): the selection between the
//! anchor and the cursor, its keys, the commands on it, `gv`, and the
//! shape `.` takes again. The block's edits live in [`super::block`].

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::ops::{self, Case, Operator};
use super::{
    clamp_normal, clamp_visual_pos, is_escape, LastVisual, Mode, MotionKind, Vim, VimContext,
    VimOutcome, VimShared, VisualShape, VisualSpan,
};
use crate::editor::buffer::{Buffer, Pos};

impl Vim {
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
    pub(super) fn is_visual(&self) -> bool {
        matches!(
            self.mode,
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock
        )
    }

    /// The shape of the visual selection, for `.` (`None` outside visual
    /// mode).
    pub(super) fn visual_shape(&self, buf: &Buffer) -> Option<VisualShape> {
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
    pub(super) fn select_shape(&mut self, buf: &mut Buffer, shape: VisualShape) {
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

    /// A key in visual mode.
    pub(super) fn visual_key(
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
                self.leave_visual(buf);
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
    /// is ignored. Counts make no difference here, except to `p`/`P` and
    /// the block's `I`/`A`.
    fn visual_command(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
    ) -> VimOutcome {
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let ctrl_only = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        if key.code == KeyCode::Char('v') && ctrl_only {
            self.clear_pending();
            self.switch_visual(buf, Mode::VisualBlock);
            return VimOutcome::Handled;
        }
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
            // In a block, `O` goes to the other corner of the same line.
            'O' if self.mode == Mode::VisualBlock => {
                let cur = buf.cursor();
                let anchor = self.anchor;
                self.anchor = clamp_visual_pos(
                    buf,
                    Pos {
                        line: anchor.line,
                        col: cur.col,
                    },
                );
                buf.set_cursor(clamp_visual_pos(
                    buf,
                    Pos {
                        line: cur.line,
                        col: anchor.col,
                    },
                ));
                self.curswant = None;
            }
            'o' | 'O' => {
                let cur = buf.cursor();
                buf.set_cursor(self.anchor);
                self.anchor = cur;
                self.curswant = None;
            }
            ':' => self.open_ex_line_on_selection(buf),
            'd' | 'x' => return self.visual_operate(sh, buf, Operator::Delete),
            'c' | 's' => return self.visual_operate(sh, buf, Operator::Change),
            'y' => return self.visual_operate(sh, buf, Operator::Yank),
            // The lines the selection touches (a block's rows too); the app
            // formats them, the cursor left where it is.
            '=' => {
                let Some(span) = self.take_visual(buf) else {
                    return VimOutcome::Handled;
                };
                self.curswant = None;
                clamp_normal(buf);
                return VimOutcome::Format {
                    lines: Some(ops::span_lines(span)),
                };
            }
            'I' | 'A' if self.mode == Mode::VisualBlock => {
                if let Some(span) = self.take_visual(buf) {
                    self.start_block_insert(buf, span, c == 'A', n);
                }
            }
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
    pub(super) fn enter_visual(&mut self, buf: &Buffer, mode: Mode) {
        self.anchor = buf.cursor();
        self.mode = mode;
    }

    /// `v`/`V` (`mode`) in visual mode: leaves it when already in `mode`,
    /// else turns the selection into one of that kind.
    fn switch_visual(&mut self, buf: &mut Buffer, mode: Mode) {
        if self.mode == mode {
            self.leave_visual(buf);
        } else {
            self.mode = mode;
        }
    }

    /// Leaves visual mode (when on) for normal mode, keeping the selection
    /// for `gv`, the cursor within the normal-mode limits.
    pub(super) fn leave_visual(&mut self, buf: &mut Buffer) {
        if self.is_visual() {
            self.take_visual(buf);
            clamp_normal(buf);
        }
    }

    /// Leaves visual mode for a command on the selection: remembers it for
    /// `gv` and returns it. The mode becomes normal; the cursor stays where
    /// it is (the command moves it).
    pub(super) fn take_visual(&mut self, buf: &Buffer) -> Option<VisualSpan> {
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
    pub(super) fn reselect(&mut self, buf: &mut Buffer) {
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
    /// selection linewise, any other a linewise one charwise.
    pub(super) fn select_object(&mut self, buf: &mut Buffer, from: Pos, to: Pos, kind: MotionKind) {
        let end = if kind == MotionKind::Exclusive {
            let (a, b) = (buf.char_index(from), buf.char_index(to));
            if b <= a {
                return;
            }
            buf.pos_at_char(b - 1)
        } else {
            to
        };
        // As vim: a linewise object makes the selection linewise, any other
        // makes a linewise one charwise.
        match (kind, self.mode) {
            (MotionKind::Linewise, Mode::Visual) => self.mode = Mode::VisualLine,
            (MotionKind::Inclusive | MotionKind::Exclusive, Mode::VisualLine) => {
                self.mode = Mode::Visual
            }
            _ => {}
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
        let out = self.finish_operator(sh, buf, op, taken);
        if op == Operator::Change && matches!(span, VisualSpan::Block { .. }) {
            self.start_block_change(buf, span);
        }
        out
    }

    /// Runs `f` over the selection (leaving visual mode) as one undo step,
    /// then the cursor within the normal-mode limits.
    pub(super) fn on_selection(
        &mut self,
        buf: &mut Buffer,
        f: impl FnOnce(&mut Buffer, VisualSpan),
    ) {
        if let Some(span) = self.take_visual(buf) {
            self.change(buf, |buf| f(buf, span));
        }
    }
}
