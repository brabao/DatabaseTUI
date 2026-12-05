//! The mouse in vim mode, as Neovim does with `mouse=a` (design §6.5): a
//! click is a motion without a count, dragging selects charwise, a double
//! click selects the word (`viw`), a triple click the line (`V`),
//! `Shift`+click extends the selection (Neovim's default `mousemodel`,
//! `popup_setpos`), and the wheel keeps the cursor on screen without
//! changing the mode.
//!
//! None of it is a change: clicks never reach the `.` register nor the
//! undo history. A click cancels a pending count or operator, as `Esc`
//! does, but never leaves insert mode: there it ends the insert typed so
//! far (one undo step, the last change for `.`) and takes it up again at
//! the new place, as moving the cursor with the arrows does in vim.
//! Leaving insert mode for visual mode (a drag, a double or triple click,
//! a `Shift`+click) ends the insert exactly as `Esc` does.

use crossterm::event::{KeyCode, KeyEvent};

use super::textobj::{self, TextObject};
use super::{
    clamp_visual_pos, last_col, Mode, RecKey, Recording, Vim, VimContext, VimOutcome, VimShared,
};
use crate::editor::buffer::{Buffer, Pos};

/// `p` within the text, its column on a char (normal mode's rule; column
/// 0 on an empty line).
fn on_char(buf: &Buffer, p: Pos) -> Pos {
    let line = p.line.min(buf.line_count() - 1);
    Pos {
        line,
        col: p.col.min(last_col(buf, line)),
    }
}

impl Vim {
    /// A click at `pos` (the pointer's position, at most the end of its
    /// line). Whatever was pending (a count, an operator, `g`, the command
    /// line) is dropped. In normal mode the cursor goes to `pos`, never past
    /// the last char; a visual selection ends (kept for `gv`) and the
    /// cursor goes there in normal mode; insert mode stays, the cursor at
    /// `pos` (after the last char, too), the insert typed so far ended and
    /// taken up again there (see the module docs).
    pub fn mouse_click(&mut self, sh: &mut VimShared, buf: &mut Buffer, pos: Pos) {
        self.clear_pending();
        self.curswant = None;
        if self.mode == Mode::Insert {
            let to = clamp_visual_pos(buf, pos);
            if to == buf.cursor() && buf.selection().is_none() {
                return;
            }
            self.break_insert(sh, buf);
            buf.set_cursor(to);
            return;
        }
        // A command in progress is no change.
        self.rec = None;
        self.leave_visual(buf);
        self.mode = Mode::Normal;
        buf.set_cursor(on_char(buf, pos));
    }

    /// `Shift`+click at `pos`, as Neovim's default `mousemodel`
    /// (`popup_setpos`) has it: the selection grows to `pos`. Outside
    /// visual mode a charwise selection starts from the cursor (insert
    /// mode ends first, as with `Esc`, the cursor where `Esc` leaves it);
    /// in visual mode (any kind) the cursor end moves there, the anchor
    /// kept. Whatever was pending is dropped. Returns what ending an insert
    /// asked of the app.
    pub fn mouse_extend(&mut self, sh: &mut VimShared, buf: &mut Buffer, pos: Pos) -> VimOutcome {
        let mut out = VimOutcome::Handled;
        if !self.is_visual() {
            out = self.end_insert_as_escape(sh, buf);
            self.mode = Mode::Visual;
            self.anchor = on_char(buf, buf.cursor());
        }
        self.rec = None;
        self.clear_pending();
        self.curswant = None;
        buf.set_cursor(clamp_visual_pos(buf, pos));
        out
    }

    /// Whether the pointer at `pos`, the button pressed at `anchor`, makes
    /// a drag that selects: it left the char pressed (past the end of a
    /// line counts as its last char). Before that a drag is still a click,
    /// and the app must not act as if insert mode were left.
    pub fn drag_selects(buf: &Buffer, anchor: Pos, pos: Pos) -> bool {
        on_char(buf, anchor) != clamp_visual_pos(buf, pos)
    }

    /// The pointer dragged to `pos`, the button pressed at `anchor` (a
    /// click there came first). Outside visual mode this starts a charwise
    /// selection from `anchor` (insert mode ends first, as with `Esc`),
    /// unless the pointer is still on the char pressed; in visual mode the
    /// cursor follows the pointer, onto the line break past the end of a
    /// line. Returns what ending an insert asked of the app.
    pub fn mouse_drag(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        anchor: Pos,
        pos: Pos,
    ) -> VimOutcome {
        let to = clamp_visual_pos(buf, pos);
        let mut out = VimOutcome::Handled;
        if !self.is_visual() {
            // Still on the char pressed: no selection yet.
            if !Vim::drag_selects(buf, anchor, pos) {
                return out;
            }
            let from = on_char(buf, anchor);
            out = self.end_insert_as_escape(sh, buf);
            self.rec = None;
            self.clear_pending();
            self.mode = Mode::Visual;
            self.anchor = from;
        }
        self.curswant = None;
        buf.set_cursor(to);
        out
    }

    /// A double click at `pos`: the word under it in charwise visual mode,
    /// as `viw` selects it (insert mode ends first, as with `Esc`).
    pub fn mouse_word(&mut self, sh: &mut VimShared, buf: &mut Buffer, pos: Pos) -> VimOutcome {
        let out = self.start_mouse_selection(sh, buf, pos, Mode::Visual);
        let p = buf.cursor();
        if let Some((from, to, kind)) =
            textobj::select(buf, p, TextObject::Word { big: false }, false)
        {
            self.select_object(buf, from, to, kind);
        }
        out
    }

    /// A triple click at `pos`: its line in linewise visual mode, as `V`
    /// (insert mode ends first, as with `Esc`).
    pub fn mouse_line(&mut self, sh: &mut VimShared, buf: &mut Buffer, pos: Pos) -> VimOutcome {
        self.start_mouse_selection(sh, buf, pos, Mode::VisualLine)
    }

    /// After the wheel scrolled the view to lines `first..=last`: the
    /// cursor moves only when it is off them, to the nearest of them, at
    /// the column `j`/`k` aim for, within the limits of the mode (normal:
    /// on a char; insert and visual: up to the end of the line). The mode
    /// stays; an insert typed so far ends and is taken up again there, as
    /// after a click.
    pub fn mouse_scroll_clamp(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        first: usize,
        last: usize,
    ) {
        let Some(to) = self.mouse_scroll_target(buf, first, last) else {
            return;
        };
        let want = self.curswant.unwrap_or(buf.cursor().col);
        if self.mode == Mode::Insert {
            self.break_insert(sh, buf);
            buf.set_cursor(to);
        } else {
            buf.set_cursor(to);
            self.curswant = Some(want);
        }
    }

    /// Where [`Vim::mouse_scroll_clamp`] would put the cursor for the
    /// lines `first..=last`; `None` when it stays (it is on them).
    pub fn mouse_scroll_target(&self, buf: &Buffer, first: usize, last: usize) -> Option<Pos> {
        let cur = buf.cursor();
        let line = cur.line.clamp(first, last.max(first));
        if line == cur.line {
            return None;
        }
        let to = Pos {
            line,
            col: self.curswant.unwrap_or(cur.col),
        };
        Some(match self.mode {
            Mode::Normal => on_char(buf, to),
            _ => clamp_visual_pos(buf, to),
        })
    }

    /// A double or triple click: ends an insert as `Esc` does and drops
    /// what was pending, then starts a selection of `mode` on the char at
    /// `pos`.
    fn start_mouse_selection(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        pos: Pos,
        mode: Mode,
    ) -> VimOutcome {
        let out = self.end_insert_as_escape(sh, buf);
        self.rec = None;
        self.clear_pending();
        self.curswant = None;
        let p = on_char(buf, pos);
        buf.set_cursor(p);
        self.mode = mode;
        self.anchor = p;
        out
    }

    /// In insert mode, ends the insert exactly as `Esc` would (the key
    /// goes through the engine and into the change `.` repeats). Nothing
    /// outside insert mode.
    fn end_insert_as_escape(&mut self, sh: &mut VimShared, buf: &mut Buffer) -> VimOutcome {
        if self.mode != Mode::Insert {
            return VimOutcome::Handled;
        }
        // `Esc` in insert mode never reads the page.
        let cx = VimContext { page: 1 };
        self.handle_key(sh, buf, KeyEvent::from(KeyCode::Esc), &cx)
    }

    /// The cursor is about to move by the mouse in insert mode: the insert
    /// typed so far ends (one undo step; the last change for `.`, as `Esc`
    /// would make it, unless it was a block insert, whose text is not
    /// copied to the other lines now) and is taken up again at the new
    /// place, recorded as an `i` that becomes a change once something is
    /// typed. A counted insert drops its count (its text went in once).
    /// While a snippet is filled in (recording paused) the insert goes on:
    /// the app records the snippet as one edit when it ends.
    fn break_insert(&mut self, sh: &mut VimShared, buf: &mut Buffer) {
        if self.rec_paused {
            return;
        }
        let block_cut = self.block_insert.take().is_some();
        let counted = self.insert_repeat.take().is_some();
        if let Some(mut r) = self.rec.take().filter(|r| r.insert && !block_cut) {
            if counted {
                r.count = None;
            }
            sh.last_change = Some(r.into());
        }
        self.close_group(buf);
        self.open_group(buf);
        self.rec = Some(Recording {
            keys: vec![RecKey::Key(KeyEvent::from(KeyCode::Char('i')))],
            count: None,
            version: buf.version(),
            insert: false,
            visual: None,
            restarted: true,
        });
    }
}
