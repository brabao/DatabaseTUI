//! The mouse in the editor with the standard keymap (design §6.5): a click
//! puts the cursor under the pointer and drops the selection, `Shift`+click
//! and dragging select, a double click selects a word (as `Ctrl+←/→` see
//! words) and a triple click the line. The app turns the pointer into a
//! [`Pos`] with [`EditorGeometry::pos_at`]; vim's own rules are
//! [`Vim::mouse_click`](crate::editor::vim::Vim::mouse_click) and its
//! siblings. Nothing here changes the text.

use super::buffer::{Buffer, Motion, Pos};
use super::view::EditorGeometry;

/// A click at `pos`: the cursor goes there and the selection goes away;
/// with `extend` (`Shift`), the selection grows from its anchor (or from
/// the cursor) to `pos` instead.
pub fn click(buf: &mut Buffer, pos: Pos, extend: bool) {
    if extend {
        buf.extend_selection_to(pos);
    } else {
        buf.set_cursor(pos);
    }
}

/// The pointer dragged to `pos` with the button held: the selection runs
/// from where the button was pressed (the cursor then) to `pos`.
pub fn drag(buf: &mut Buffer, pos: Pos) {
    buf.extend_selection_to(pos);
}

/// A double click at `pos`: selects the word under it, by the rules of
/// `Ctrl+←/→` (a run of word chars, or of the other chars), within its
/// line; the cursor at its end.
pub fn word(buf: &mut Buffer, pos: Pos) {
    let (start, end) = buf.word_at(pos);
    buf.set_cursor(start);
    if end != start {
        buf.extend_selection_to(end);
    }
}

/// A triple click at `pos`: selects its whole line, line break included
/// (the cursor at the start of the next line, or at the end of the last).
pub fn line(buf: &mut Buffer, pos: Pos) {
    let line = pos.line.min(buf.line_count() - 1);
    buf.set_cursor(Pos { line, col: 0 });
    let end = if line + 1 < buf.line_count() {
        Pos {
            line: line + 1,
            col: 0,
        }
    } else {
        Pos {
            line,
            col: buf.line_len(line),
        }
    };
    if end.col > 0 || end.line > line {
        buf.extend_selection_to(end);
    }
}

/// After the wheel scrolled the view to show lines `first..=last`: the
/// cursor moves only when it is off them, to the nearest of them, as `↑`/`↓`
/// would (the column they aim for, as far as the line goes, kept for the
/// next vertical move), a selection following it.
pub fn scroll_clamp(buf: &mut Buffer, first: usize, last: usize) {
    let Some(to) = scroll_target(buf, first, last) else {
        return;
    };
    let cur = buf.cursor();
    // The cursor moves to another line that exists, so neither end of the
    // text stops these moves short.
    let m = if to.line > cur.line {
        Motion::PageDown(to.line - cur.line)
    } else {
        Motion::PageUp(cur.line - to.line)
    };
    buf.move_cursor(m, buf.selection().is_some());
}

/// Where [`scroll_clamp`] would put the cursor for the lines
/// `first..=last`; `None` when it stays (it is on them).
pub fn scroll_target(buf: &Buffer, first: usize, last: usize) -> Option<Pos> {
    let cur = buf.cursor();
    let line = cur.line.clamp(first, last.max(first));
    if line == cur.line || line >= buf.line_count() {
        return None;
    }
    let want = buf.desired_col().unwrap_or(cur.col);
    Some(Pos {
        line,
        col: want.min(buf.line_len(line)),
    })
}

/// Where a drag at `(x, y)` points: the position under it, or, with the
/// pointer above or below the text area, one line past the view's edge,
/// `geom.top_line` scrolling one line (one line per event, as long as
/// there is text that way).
pub fn drag_point(geom: &mut EditorGeometry, buf: &Buffer, x: u16, y: u16) -> Pos {
    let area = geom.area;
    if area.height == 0 {
        return geom.pos_at(x, y, buf);
    }
    let rows = usize::from(area.height);
    let last = buf.line_count() - 1;
    if y < area.y {
        geom.top_line = geom.top_line.saturating_sub(1);
        return geom.pos_at(x, area.y, buf);
    }
    if y >= area.bottom() {
        if geom.top_line + rows <= last {
            geom.top_line += 1;
        }
        return geom.pos_at(x, area.bottom() - 1, buf);
    }
    geom.pos_at(x, y, buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::view::EditorViewState;
    use ratatui::layout::Rect;

    fn p(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }

    #[test]
    fn standard() {
        let mut b = Buffer::from_text("select a_b, c\nfrom t\nwhere x");
        // A click moves the cursor and drops the selection.
        b.set_cursor(p(0, 0));
        b.extend_selection_to(p(0, 3));
        click(&mut b, p(1, 2), false);
        assert_eq!(b.cursor(), p(1, 2));
        assert_eq!(b.selection(), None);
        // `Shift`+click extends from the cursor.
        click(&mut b, p(2, 1), true);
        assert_eq!(b.selection(), Some((p(1, 2), p(2, 1))));
        // And again, from the same anchor.
        click(&mut b, p(0, 1), true);
        assert_eq!(b.selection(), Some((p(0, 1), p(1, 2))));
        // Dragging selects from the press (a click) to the pointer.
        click(&mut b, p(0, 2), false);
        drag(&mut b, p(0, 4));
        drag(&mut b, p(1, 1));
        assert_eq!(b.selection(), Some((p(0, 2), p(1, 1))));
        assert_eq!(b.cursor(), p(1, 1));
        // A double click selects the word, as `Ctrl+←/→` see words.
        word(&mut b, p(0, 8));
        assert_eq!(b.selected_text().as_deref(), Some("a_b"));
        assert_eq!(b.cursor(), p(0, 10));
        word(&mut b, p(0, 2));
        assert_eq!(b.selected_text().as_deref(), Some("select"));
        // Punctuation and blanks are one run, as for `Ctrl+→`.
        word(&mut b, p(0, 10));
        assert_eq!(b.selected_text().as_deref(), Some(", "));
        // Past the end of the line: the last word.
        word(&mut b, p(1, 6));
        assert_eq!(b.selected_text().as_deref(), Some("t"));
        // A triple click selects the line, its break included.
        line(&mut b, p(1, 3));
        assert_eq!(b.selected_text().as_deref(), Some("from t\n"));
        line(&mut b, p(2, 0));
        assert_eq!(b.selected_text().as_deref(), Some("where x"));
        // An empty line: no word, the cursor there.
        let mut e = Buffer::from_text("a\n\nb");
        word(&mut e, p(1, 0));
        assert_eq!((e.selection(), e.cursor()), (None, p(1, 0)));
    }

    #[test]
    fn dragging_past_the_text_area_scrolls_one_line_per_event() {
        let text: Vec<String> = (0..30).map(|i| format!("line {i}")).collect();
        let b = Buffer::from_text(&text.join("\n"));
        let area = Rect::new(0, 2, 20, 5);
        let st = EditorViewState {
            top_line: 10,
            left_col: 0,
        };
        let mut g = EditorGeometry::new(&b, area, &st);
        // Above: one line up per event, the pointer's column kept.
        assert_eq!(drag_point(&mut g, &b, 5, 1), p(9, 2));
        assert_eq!(g.top_line, 9);
        assert_eq!(drag_point(&mut g, &b, 5, 0), p(8, 2));
        assert_eq!(g.top_line, 8);
        // Inside: no scrolling.
        assert_eq!(drag_point(&mut g, &b, 3, 3), p(9, 0));
        assert_eq!(g.top_line, 8);
        // Below: one line down per event.
        assert_eq!(drag_point(&mut g, &b, 3, 9), p(13, 0));
        assert_eq!(g.top_line, 9);
        // Never past the text: at the top, or with the last line shown.
        g.top_line = 0;
        assert_eq!(drag_point(&mut g, &b, 3, 0), p(0, 0));
        assert_eq!(g.top_line, 0);
        g.top_line = 25;
        assert_eq!(drag_point(&mut g, &b, 3, 9), p(29, 0));
        assert_eq!(g.top_line, 25);
    }

    #[test]
    fn wheel_moves_the_cursor_only_off_screen() {
        let text: Vec<String> = (0..30).map(|i| format!("line {i}")).collect();
        let mut b = Buffer::from_text(&text.join("\n"));
        b.set_cursor(p(12, 3));
        scroll_clamp(&mut b, 10, 14);
        assert_eq!(b.cursor(), p(12, 3));
        scroll_clamp(&mut b, 13, 17);
        assert_eq!(b.cursor(), p(13, 3));
        scroll_clamp(&mut b, 2, 6);
        assert_eq!(b.cursor(), p(6, 3));
        // The column survives short lines, as with `↑`/`↓`.
        let mut c = Buffer::from_text("long line\nab\nlong line");
        c.set_cursor(p(0, 7));
        scroll_clamp(&mut c, 1, 1);
        assert_eq!(c.cursor(), p(1, 2));
        scroll_clamp(&mut c, 2, 2);
        assert_eq!(c.cursor(), p(2, 7));
        c.move_cursor(Motion::Up, false);
        assert_eq!(c.cursor(), p(1, 2));
        c.move_cursor(Motion::Up, false);
        assert_eq!(c.cursor(), p(0, 7));
        // A selection follows the cursor.
        b.extend_selection_to(p(6, 5));
        scroll_clamp(&mut b, 8, 12);
        assert_eq!(b.selection(), Some((p(6, 3), p(8, 5))));
    }
}
