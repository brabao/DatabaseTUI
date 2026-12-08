//! A [`Backend`] wrapper that draws wide glyphs (emoji) so that no terminal
//! is left with stale text next to them or misplaces the text after them.
//!
//! ratatui's diff never sends the second cell of a wide glyph and trusts the
//! terminal to clear it, so a terminal that draws the glyph one column wide
//! (xterm.js with its default width table, as in VHS or ttyd) keeps whatever
//! was there before. And where the diff measures a glyph narrower than the
//! layout does (🛢️, with U+FE0F), it sends a blank right after it with no
//! cursor move, which a terminal that draws the glyph two columns wide
//! prints one column late.

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use unicode_width::UnicodeWidthStr;

/// Wraps `B`, passing every call through; [`Backend::draw`] handles wide
/// glyphs as the module says.
pub struct WideSafe<B>(pub B);

impl<B: Backend> Backend for WideSafe<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        // Narrow cells in a row go through in one call; each wide glyph
        // gets blanks under it, then a call of its own, so the next call
        // starts with an explicit cursor move.
        let mut run: Vec<(u16, u16, &Cell)> = Vec::new();
        // The cells a wide glyph covers after its first: (row, end column).
        let mut covered: Option<(u16, u16)> = None;
        for (x, y, cell) in content {
            if covered.is_some_and(|(row, end)| y == row && x < end) {
                continue;
            }
            covered = None;
            let w = cell.symbol().width();
            if w < 2 {
                run.push((x, y, cell));
                continue;
            }
            self.0.draw(run.drain(..))?;
            let mut blank = cell.clone();
            blank.set_symbol(" ");
            let cols = (0..w).filter_map(|i| u16::try_from(i).ok().and_then(|i| x.checked_add(i)));
            self.0.draw(cols.map(|cx| (cx, y, &blank)))?;
            self.0.draw(std::iter::once((x, y, cell)))?;
            let end = u16::try_from(w).ok().and_then(|w| x.checked_add(w));
            covered = Some((y, end.unwrap_or(u16::MAX)));
        }
        self.0.draw(run.into_iter())
    }

    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.0.append_lines(n)
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.0.hide_cursor()
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.0.show_cursor()
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.0.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.0.set_cursor_position(position)
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.0.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.0.clear_region(clear_type)
    }

    fn size(&self) -> Result<Size, Self::Error> {
        self.0.size()
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.0.window_size()
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::CrosstermBackend;
    use std::cell::RefCell;
    use std::io::Write;
    use std::rc::Rc;

    /// A writer whose bytes the test can still read once the backend owns it.
    #[derive(Clone, Default)]
    struct Shared(Rc<RefCell<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// What drawing `cells` writes, without the color and attribute codes.
    fn written(cells: &[(u16, u16, &'static str)]) -> String {
        let owned: Vec<(u16, u16, Cell)> = cells
            .iter()
            .map(|(x, y, s)| (*x, *y, Cell::new(s)))
            .collect();
        let out = Shared::default();
        let mut b = WideSafe(CrosstermBackend::new(out.clone()));
        b.draw(owned.iter().map(|(x, y, c)| (*x, *y, c))).unwrap();
        Backend::flush(&mut b).unwrap();
        let out = String::from_utf8(out.0.borrow().clone()).unwrap();
        // Drop SGR sequences (ESC [ … m); keep cursor moves (ESC [ … H).
        let mut s = String::new();
        let mut chars = out.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                let mut seq = String::from(c);
                for d in chars.by_ref() {
                    seq.push(d);
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
                if !seq.ends_with('m') {
                    s.push_str(&seq);
                }
            } else {
                s.push(c);
            }
        }
        s
    }

    #[test]
    fn narrow_cells_are_drawn_as_before() {
        assert_eq!(written(&[(0, 0, "a"), (1, 0, "b")]), "\x1b[1;1Hab");
    }

    #[test]
    fn the_cells_under_a_wide_glyph_are_blanked_first() {
        // The diff skips the 📄's second cell (x 4), where a `c` may be left.
        assert_eq!(
            written(&[(3, 0, "📄"), (5, 0, "c")]),
            "\x1b[1;4H  \x1b[1;4H📄\x1b[1;6Hc"
        );
    }

    #[test]
    fn a_blank_sent_in_a_wide_glyphs_second_cell_is_dropped() {
        // 🛢️ measured one column by the diff: its blank and the name.
        assert_eq!(
            written(&[(4, 0, "🛢️"), (5, 0, " "), (6, 0, "a")]),
            "\x1b[1;5H  \x1b[1;5H🛢️\x1b[1;7Ha"
        );
    }

    #[test]
    fn a_wide_glyph_on_the_next_row_is_not_confused_with_this_one() {
        assert_eq!(
            written(&[(0, 0, "📄"), (1, 1, "x")]),
            "\x1b[1;1H  \x1b[1;1H📄\x1b[2;2Hx"
        );
    }
}
