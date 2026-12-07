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
use crate::ui::button_bar::FindButton;
use crate::ui::Theme;

/// The find bar widget: `Find: {query}  {i}/{n}  [Aa] [W] [.*]`, plus a
/// `Replace: {replace}` line in replace mode.
pub struct FindBar<'a> {
    /// Bar state.
    pub state: &'a FindState,
    /// Colors.
    pub theme: &'a Theme,
    /// Whether the buttons (options, previous/next, close, replace) show.
    pub buttons: bool,
}

/// One styled piece of a bar line; a clickable one carries its button.
type Segment = (String, Style, Option<FindButton>);

/// Previous, next and close, after the option markers.
const NAV: [(&str, FindButton); 3] = [
    ("[↑]", FindButton::Prev),
    ("[↓]", FindButton::Next),
    ("[×]", FindButton::Close),
];

/// Option markers: case, whole word, regex.
const OPTIONS: [(&str, FindButton); 3] = [
    ("[Aa]", FindButton::Case),
    ("[W]", FindButton::Word),
    ("[.*]", FindButton::Regex),
];

/// Width of the previous/next/close group, with its leading space.
fn nav_width() -> usize {
    1 + NAV.iter().map(|(l, _)| l.width()).sum::<usize>()
}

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
        let opts: usize = OPTIONS.iter().map(|(o, _)| o.width() + 1).sum();
        let nav = if self.buttons { nav_width() } else { 0 };
        2 + status.width() + 2 + opts + nav
    }

    /// The replace buttons' labels, in order.
    fn replace_labels() -> [(&'static str, FindButton); 2] {
        [
            (tr(Msg::BtnReplace), FindButton::Replace),
            (tr(Msg::BtnReplaceAll), FindButton::ReplaceAll),
        ]
    }

    /// Cells the replace line's buttons take, with their leading spaces.
    fn replace_buttons_width(&self) -> usize {
        if !self.buttons {
            return 0;
        }
        2 + Self::replace_labels()
            .iter()
            .map(|(l, _)| l.width() + 2)
            .sum::<usize>()
    }

    /// The pieces of line `row` (0: find, 1: replace), as drawn in `area`.
    fn segments(&self, area: Rect, row: u16) -> Vec<Segment> {
        let t = self.theme;
        let st = self.state;
        let q = &st.query;
        let plain = Style::default();
        let mut segs: Vec<Segment> = Vec::new();
        if row == 0 {
            let prefix = self.prefix(Msg::FindLabel);
            let query = self.visible(&q.pattern, area, self.tail_width(), prefix.width());
            let (status, status_style) = self.status();
            segs.push((prefix, self.label_style(FindField::Query), None));
            segs.push((query.to_string(), plain, None));
            segs.push(("  ".into(), plain, None));
            segs.push((status, status_style, None));
            segs.push((" ".into(), plain, None));
            for (on, (label, button)) in [q.case_sensitive, q.whole_word, q.regex]
                .into_iter()
                .zip(OPTIONS)
            {
                let style = if on {
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(t.dim)
                };
                segs.push((" ".into(), plain, None));
                segs.push((label.into(), style, self.buttons.then_some(button)));
            }
            if self.buttons {
                segs.push((" ".into(), plain, None));
                let style = Style::default().fg(t.accent);
                for (label, button) in NAV {
                    segs.push((label.into(), style, Some(button)));
                }
            }
        } else {
            let prefix = self.prefix(Msg::ReplaceLabel);
            let reserve = self.replace_buttons_width();
            let text = self.visible(&st.replace, area, reserve, prefix.width());
            segs.push((prefix, self.label_style(FindField::Replace), None));
            segs.push((text.to_string(), plain, None));
            if self.buttons {
                segs.push(("  ".into(), plain, None));
                for (label, button) in Self::replace_labels() {
                    let style = Style::default().fg(t.accent);
                    segs.push((format!("[{label}]"), style, Some(button)));
                }
            }
        }
        segs
    }

    /// Where each button is drawn in `area` (none without buttons).
    pub fn button_rects(&self, area: Rect) -> Vec<(FindButton, Rect)> {
        let mut out = Vec::new();
        if !self.buttons {
            return out;
        }
        let rows = if self.state.replace_mode { 2 } else { 1 };
        for row in 0..rows.min(area.height) {
            let mut x = 0usize;
            for (text, _, button) in self.segments(area, row) {
                let w = text.width();
                if let Some(b) = button {
                    let right = (x + w).min(usize::from(area.width));
                    if x < right {
                        let rect = Rect::new(
                            area.x + u16::try_from(x).unwrap_or(0),
                            area.y + row,
                            u16::try_from(right - x).unwrap_or(0),
                            1,
                        );
                        out.push((b, rect));
                    }
                }
                x += w;
            }
        }
        out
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
            FindField::Replace if st.replace_mode => (
                1,
                Msg::ReplaceLabel,
                &st.replace,
                self.replace_buttons_width(),
            ),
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

        for row in 0..Self::height(st).min(area.height) {
            let spans: Vec<Span> = self
                .segments(area, row)
                .into_iter()
                .map(|(text, style, _)| Span::styled(text, style))
                .collect();
            buf.set_line(area.x, area.y + row, &Line::from(spans), area.width);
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
            buttons: false,
        };
        let cursor = bar.cursor(area);
        bar.render(area, &mut buf);
        (buf, cursor)
    }

    fn draw_buttons(st: &FindState, w: u16, h: u16) -> (Buffer, Vec<(FindButton, Rect)>) {
        let theme = Theme::default();
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let bar = FindBar {
            state: st,
            theme: &theme,
            buttons: true,
        };
        let rects = bar.button_rects(area);
        bar.render(area, &mut buf);
        (buf, rects)
    }

    fn cells(buf: &Buffer, r: Rect) -> String {
        (r.x..r.right()).map(|x| buf[(x, r.y)].symbol()).collect()
    }

    #[test]
    fn buttons_are_drawn_and_registered() {
        init(Locale::PtBr);
        let mut text = TextBuffer::from_text("ab ab ab");
        let mut st = FindState::new(true, "ab");
        st.next(&mut text);
        let (buf, rects) = draw_buttons(&st, 80, 2);
        let l0 = row(&buf, 0);
        let l1 = row(&buf, 1);
        assert!(l0.contains("1/3  [Aa] [W] [.*] [↑][↓][×]"), "{l0:?}");
        assert!(
            l1.trim_end().ends_with("[Substituir][Substituir tudo]"),
            "{l1:?}"
        );
        let want = [
            (FindButton::Case, "[Aa]"),
            (FindButton::Word, "[W]"),
            (FindButton::Regex, "[.*]"),
            (FindButton::Prev, "[↑]"),
            (FindButton::Next, "[↓]"),
            (FindButton::Close, "[×]"),
            (FindButton::Replace, "[Substituir]"),
            (FindButton::ReplaceAll, "[Substituir tudo]"),
        ];
        assert_eq!(rects.len(), want.len());
        for ((b, text), (rb, r)) in want.iter().zip(&rects) {
            assert_eq!(b, rb);
            assert_eq!(&cells(&buf, *r), text);
        }
    }

    #[test]
    fn without_buttons_the_bar_is_unchanged() {
        init(Locale::PtBr);
        let st = FindState::new(true, "ab");
        let theme = Theme::default();
        let area = Rect::new(0, 0, 80, 2);
        let bar = FindBar {
            state: &st,
            theme: &theme,
            buttons: false,
        };
        assert!(bar.button_rects(area).is_empty());
        let (buf, _) = draw(&st, 80, 2);
        assert!(!row(&buf, 0).contains('↑'));
        assert!(!row(&buf, 1).contains('['));
    }

    #[test]
    fn narrow_bars_with_buttons_are_safe() {
        init(Locale::PtBr);
        let st = FindState::new(true, &"x".repeat(100));
        for (w, h) in [(0, 0), (1, 1), (5, 2), (20, 2), (40, 1), (60, 2)] {
            let (_, rects) = draw_buttons(&st, w, h);
            assert!(rects.iter().all(|(_, r)| r.right() <= w));
        }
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
