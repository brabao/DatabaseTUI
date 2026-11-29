//! The vim command line (`:`, `/`, `?`), drawn on the editor's last line.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Widget,
};
use unicode_width::UnicodeWidthStr;

use crate::ui::find_bar::tail_fitting;
use crate::ui::Theme;

/// One line: the prefix char and the text typed, the cursor after it. A
/// text too long for the line shows its end.
pub struct CmdLine<'a> {
    /// `:`, `/` or `?`.
    pub prefix: char,
    /// The text typed so far.
    pub text: &'a str,
    /// Colors.
    pub theme: &'a Theme,
}

impl CmdLine<'_> {
    /// The part of the text shown in `area`: its end, leaving a cell after
    /// the prefix and the text for the cursor.
    fn visible(&self, area: Rect) -> &str {
        let room = usize::from(area.width).saturating_sub(2);
        tail_fitting(self.text, room)
    }

    /// Screen position of the cursor: after the text (within `area`).
    pub fn cursor(&self, area: Rect) -> (u16, u16) {
        let w = 1 + self.visible(area).width();
        let x = u16::try_from(w)
            .unwrap_or(u16::MAX)
            .min(area.width.saturating_sub(1));
        (area.x + x, area.y)
    }
}

impl Widget for CmdLine<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let area = area.intersection(buf.area);
        if area.width == 0 || area.height == 0 {
            return;
        }
        let style = Style::default().fg(self.theme.text);
        buf.set_style(Rect { height: 1, ..area }, style);
        let line = Line::from(vec![
            Span::styled(self.prefix.to_string(), style),
            Span::styled(self.visible(area).to_string(), style),
        ]);
        buf.set_line(area.x, area.y, &line, area.width);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(prefix: char, text: &str, w: u16) -> (Buffer, (u16, u16)) {
        let theme = Theme::default();
        let area = Rect::new(2, 1, w, 1);
        let mut buf = Buffer::empty(Rect::new(0, 0, w + 4, 3));
        let line = CmdLine {
            prefix,
            text,
            theme: &theme,
        };
        let cursor = line.cursor(area);
        line.render(area, &mut buf);
        (buf, cursor)
    }

    fn row(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
    }

    #[test]
    fn renders_prefix_and_text() {
        let (buf, cursor) = draw('/', "from", 10);
        assert_eq!(row(&buf, 1), "  /from       ");
        assert_eq!(cursor, (7, 1));
        assert_eq!(buf[(2, 1)].fg, Theme::default().text);
        let (buf, cursor) = draw(':', "", 10);
        assert_eq!(row(&buf, 1), "  :           ");
        assert_eq!(cursor, (3, 1));
        // Wide chars count by their cells.
        let (_, cursor) = draw('?', "東京", 10);
        assert_eq!(cursor, (7, 1));
    }

    #[test]
    fn long_text_shows_its_end() {
        let (buf, cursor) = draw('/', "abcdefghijklmnop", 10);
        // The prefix stays; the end of the text shows, room left for the
        // cursor.
        assert_eq!(row(&buf, 1), "  /ijklmnop   ");
        assert_eq!(cursor, (11, 1));
        let (_, cursor) = draw('/', "ab東京東京東京", 8);
        assert_eq!(cursor, (9, 1));
    }
}
