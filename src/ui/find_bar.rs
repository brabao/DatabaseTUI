//! The editor's find/replace bar, drawn on the bottom lines of the editor.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Widget,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::editor::{FindField, FindState};
use crate::i18n::{tr, trf, Msg};
use crate::ui::Theme;

/// The find bar widget: `Find: {query}  {i}/{n}  [Aa] [W] [.*]`, plus a
/// `Replace: {replace}` line in replace mode.
pub struct FindBar<'a> {
    /// Bar state.
    pub state: &'a FindState,
    /// Colors.
    pub theme: &'a Theme,
}

/// Option markers: case, whole word, regex.
const OPTIONS: [&str; 3] = ["[Aa]", "[W]", "[.*]"];

/// The last chars of `s` that fit in `max` cells.
pub(crate) fn tail_fitting(s: &str, max: usize) -> &str {
    let mut w = 0;
    let mut start = s.len();
    for (i, c) in s.char_indices().rev() {
        w += c.width().unwrap_or(1);
        if w > max {
            break;
        }
        start = i;
    }
    &s[start..]
}

impl FindBar<'_> {
    /// Lines the bar takes: 1, or 2 in replace mode.
    pub fn height(state: &FindState) -> u16 {
        if state.replace_mode {
            2
        } else {
            1
        }
    }

    /// Width of the labels column, so both fields start at the same column.
    fn label_width(&self) -> usize {
        let find = tr(Msg::FindLabel).width();
        if self.state.replace_mode {
            find.max(tr(Msg::ReplaceLabel).width())
        } else {
            find
        }
    }

    /// `"{label}: "` padded to the labels column.
    fn prefix(&self, label: Msg) -> String {
        let l = tr(label);
        let pad = self.label_width().saturating_sub(l.width());
        format!("{l}{}: ", " ".repeat(pad))
    }

    /// The match count, the "no results" notice or the regex error.
    fn status(&self) -> (String, Style) {
        let st = self.state;
        let t = self.theme;
        if let Some(e) = &st.error {
            return (
                trf(Msg::FindInvalidRegex, &[("msg", e)]),
                Style::default().fg(t.error),
            );
        }
        if st.query.pattern.is_empty() {
            return (String::new(), Style::default());
        }
        if st.matches.is_empty() {
            return (
                tr(Msg::FindNoMatch).to_string(),
                Style::default().fg(t.warning),
            );
        }
        let i = st.current.map_or(0, |i| i + 1);
        let more = if st.has_more() { "+" } else { "" };
        (
            format!("{i}/{}{more}", st.matches.len()),
            Style::default().fg(t.dim),
        )
    }

    /// Cells after the query on the first line.
    fn tail_width(&self) -> usize {
        let (status, _) = self.status();
        let opts: usize = OPTIONS.iter().map(|o| o.width() + 1).sum();
        2 + status.width() + 2 + opts
    }

    /// The visible part of a field's text in `area`, after its prefix.
    fn visible<'s>(&self, text: &'s str, area: Rect, reserve: usize, prefix: usize) -> &'s str {
        // One extra cell for the cursor after the text.
        let room = usize::from(area.width).saturating_sub(prefix + reserve + 1);
        tail_fitting(text, room)
    }

    /// Screen position of the cursor: the end of the active field's text.
    pub fn cursor(&self, area: Rect) -> Option<(u16, u16)> {
        let st = self.state;
        let (row, label, text, reserve) = match st.field {
            FindField::Replace if st.replace_mode => (1, Msg::ReplaceLabel, &st.replace, 0),
            _ => (0, Msg::FindLabel, &st.query.pattern, self.tail_width()),
        };
        if row >= area.height {
            return None;
        }
        let prefix = self.prefix(label).width();
        let x = prefix + self.visible(text, area, reserve, prefix).width();
        let x = u16::try_from(x).ok().filter(|x| *x < area.width)?;
        Some((area.x + x, area.y + row))
    }

    fn label_style(&self, field: FindField) -> Style {
        let fg = if self.state.field == field || !self.state.replace_mode {
            self.theme.accent
        } else {
            self.theme.dim
        };
        Style::default().fg(fg)
    }
}

impl Widget for FindBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let area = area.intersection(buf.area);
        if area.width == 0 || area.height == 0 {
            return;
        }
        let t = self.theme;
        let st = self.state;
        buf.set_style(area, Style::default().fg(t.text).bg(t.cursor_line_bg));

        let prefix = self.prefix(Msg::FindLabel);
        let query = self.visible(&st.query.pattern, area, self.tail_width(), prefix.width());
        let (status, status_style) = self.status();
        let q = &st.query;
        let mut spans = vec![
            Span::styled(prefix, self.label_style(FindField::Query)),
            Span::raw(query.to_string()),
            Span::raw("  "),
            Span::styled(status, status_style),
            Span::raw(" "),
        ];
        for (on, label) in [q.case_sensitive, q.whole_word, q.regex]
            .into_iter()
            .zip(OPTIONS)
        {
            let style = if on {
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.dim)
            };
            spans.push(Span::raw(" "));
            spans.push(Span::styled(label, style));
        }
        buf.set_line(area.x, area.y, &Line::from(spans), area.width);

        if st.replace_mode && area.height > 1 {
            let prefix = self.prefix(Msg::ReplaceLabel);
            let text = self.visible(&st.replace, area, 0, prefix.width());
            let line = Line::from(vec![
                Span::styled(prefix, self.label_style(FindField::Replace)),
                Span::raw(text.to_string()),
            ]);
            buf.set_line(area.x, area.y + 1, &line, area.width);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Buffer as TextBuffer;
    use crate::i18n::{init, Locale};

    fn draw(st: &FindState, w: u16, h: u16) -> (Buffer, Option<(u16, u16)>) {
        let theme = Theme::default();
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let bar = FindBar {
            state: st,
            theme: &theme,
        };
        let cursor = bar.cursor(area);
        bar.render(area, &mut buf);
        (buf, cursor)
    }

    fn row(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
    }

    #[test]
    fn shows_query_count_and_options() {
        init(Locale::PtBr);
        let mut text = TextBuffer::from_text("ab ab ab");
        let mut st = FindState::new(false, "ab");
        st.next(&mut text);
        st.next(&mut text);
        st.query.case_sensitive = true;
        st.refresh(&text);
        let (buf, cursor) = draw(&st, 60, 1);
        let line = row(&buf, 0);
        let prefix = format!("{}: ", tr(Msg::FindLabel));
        assert!(
            line.starts_with(&format!("{prefix}ab  2/3  [Aa] [W] [.*]")),
            "{line:?}"
        );
        let theme = Theme::default();
        let x = |s: &str| u16::try_from(line.find(s).unwrap()).unwrap();
        assert_eq!(buf[(x("[Aa]") + 1, 0)].fg, theme.accent);
        assert_eq!(buf[(x("[W]") + 1, 0)].fg, theme.dim);
        let px = u16::try_from(prefix.width()).unwrap();
        assert_eq!(cursor, Some((px + 2, 0)));
    }

    #[test]
    fn shows_more_no_match_and_errors() {
        init(Locale::PtBr);
        let text = TextBuffer::from_text(&"a".repeat(crate::editor::find::MAX_MATCHES + 1));
        let mut st = FindState::new(false, "a");
        st.refresh(&text);
        let (buf, _) = draw(&st, 60, 1);
        assert!(row(&buf, 0).contains(&format!("0/{}+", crate::editor::find::MAX_MATCHES)));

        let mut st = FindState::new(false, "zz");
        st.refresh(&text);
        let (buf, _) = draw(&st, 60, 1);
        assert!(row(&buf, 0).contains(tr(Msg::FindNoMatch)));

        let mut st = FindState::new(false, "(");
        st.query.regex = true;
        st.refresh(&text);
        let msg = trf(
            Msg::FindInvalidRegex,
            &[("msg", st.error.as_ref().unwrap())],
        );
        let (buf, _) = draw(&st, 80, 1);
        let line = row(&buf, 0);
        assert!(line.contains(&msg), "{line:?}");
        let x = u16::try_from(line.find(&msg).unwrap()).unwrap();
        assert_eq!(buf[(x, 0)].fg, Theme::default().error);
    }

    #[test]
    fn replace_mode_has_two_aligned_lines_and_cursor_follows_the_field() {
        init(Locale::PtBr);
        let mut st = FindState::new(true, "x");
        st.replace = "yy".into();
        assert_eq!(FindBar::height(&st), 2);
        assert_eq!(FindBar::height(&FindState::new(false, "")), 1);
        let (buf, cursor) = draw(&st, 60, 2);
        let l0 = row(&buf, 0);
        let l1 = row(&buf, 1);
        assert!(l1.starts_with(tr(Msg::ReplaceLabel)), "{l1:?}");
        let col0 = l0.find(": x").unwrap();
        let col1 = l1.find(": yy").unwrap();
        assert_eq!(l0[..col0].width(), l1[..col1].width(), "fields aligned");
        st.field = FindField::Replace;
        let (_, cursor2) = draw(&st, 60, 2);
        assert_eq!(cursor.map(|c| c.1), Some(0));
        assert_eq!(cursor2.map(|c| c.1), Some(1));
    }

    #[test]
    fn long_queries_keep_their_end_and_tiny_areas_are_safe() {
        init(Locale::PtBr);
        let st = FindState::new(true, &format!("{}END", "x".repeat(200)));
        let (buf, cursor) = draw(&st, 50, 2);
        assert!(row(&buf, 0).contains("END"));
        assert!(cursor.is_some_and(|(x, _)| x < 50));
        for (w, h) in [(0, 0), (1, 1), (5, 1), (10, 2), (3, 0)] {
            draw(&st, w, h);
        }
    }
}
