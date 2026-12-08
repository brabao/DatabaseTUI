//! The editor's find/replace bar, drawn on the bottom lines of the editor.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Widget,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::layout::Focus;
use crate::editor::{FindField, FindState};
use crate::i18n::{tr, trf, Msg};
use crate::ui::button_bar::{ButtonId, FindButton};
use crate::ui::hit::{HitMap, Target, Tip};
use crate::ui::icons::{glyph, Icon, IconSet};
use crate::ui::Theme;

/// The find bar widget: `Find: {query}  {i}/{n}  Aa W .*  ↑ ↓  ×`, plus a
/// `Replace: {replace}  Replace  Replace all` line in replace mode (the
/// arrows, `×` and the replace buttons only with buttons on).
pub struct FindBar<'a> {
    /// Bar state.
    pub state: &'a FindState,
    /// Colors.
    pub theme: &'a Theme,
    /// Whether the buttons (options, previous/next, close, replace) show.
    pub buttons: bool,
    /// The icon set of the buttons.
    pub set: IconSet,
}

/// One styled piece of a bar line; a clickable one carries its button.
type Segment = (String, Style, Option<FindButton>);

/// Option markers: case, whole word, regex.
const OPTIONS: [FindButton; 3] = [FindButton::Case, FindButton::Word, FindButton::Regex];

/// Previous and next, then close (two columns apart).
const NAV: [FindButton; 3] = [FindButton::Prev, FindButton::Next, FindButton::Close];

/// A find button's icon, name, key (the bar's own, not a binding) and
/// description.
fn button_info(b: FindButton) -> (Icon, Msg, &'static str, Msg) {
    match b {
        FindButton::Case => (Icon::Case, Msg::BtnCase, "Alt+C", Msg::TipCase),
        FindButton::Word => (Icon::Word, Msg::BtnWord, "Alt+W", Msg::TipWord),
        FindButton::Regex => (Icon::Regex, Msg::BtnRegex, "Alt+R", Msg::TipRegex),
        FindButton::Prev => (Icon::PrevMatch, Msg::BtnPrev, "↑", Msg::TipFindPrev),
        FindButton::Next => (Icon::NextMatch, Msg::BtnNext, "Enter / ↓", Msg::TipFindNext),
        FindButton::Close => (Icon::Close, Msg::BtnClose, "Esc", Msg::TipFindClose),
        FindButton::Replace => (Icon::Rename, Msg::BtnReplace, "Enter", Msg::TipReplace),
        FindButton::ReplaceAll => (
            Icon::Rename,
            Msg::BtnReplaceAll,
            "Alt+A",
            Msg::TipReplaceAll,
        ),
    }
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
    /// What button `b` shows: its icon (with the column a Nerd glyph
    /// needs after it), or its name for the replace buttons.
    fn label(&self, b: FindButton) -> String {
        let (icon, name, _, _) = button_info(b);
        if matches!(b, FindButton::Replace | FindButton::ReplaceAll) {
            return tr(name).to_string();
        }
        let g = glyph(self.set, icon).unwrap_or("?");
        if self.set == IconSet::Nerd {
            format!("{g} ")
        } else {
            g.to_string()
        }
    }

    /// The tooltip of button `b`.
    pub fn tip(&self, b: FindButton) -> Tip {
        let (icon, name, key, description) = button_info(b);
        let icon = match b {
            FindButton::Replace | FindButton::ReplaceAll => "",
            _ => glyph(self.set, icon).unwrap_or(""),
        };
        Tip {
            icon: icon.to_string(),
            name: tr(name).to_string(),
            key: Some(key.to_string()),
            description: tr(description).to_string(),
            enabled: true,
        }
    }

    /// Registers each button's click target (in `panel`) and tooltip.
    pub fn push_hits(&self, area: Rect, panel: Option<Focus>, hits: &mut HitMap) {
        for (b, rect) in self.button_rects(area) {
            hits.push(
                rect,
                Target::Button {
                    id: ButtonId::Find(b),
                    panel,
                },
            );
            hits.push_tip(rect, self.tip(b));
        }
    }

    /// The previous/next/close group's width, with its leading spaces.
    fn nav_width(&self) -> usize {
        let w: usize = NAV.iter().map(|b| self.label(*b).width()).sum();
        // "  ↑ ↓  ×": two, one and two spaces.
        w + 5
    }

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
        let opts: usize = OPTIONS.iter().map(|b| self.label(*b).width() + 1).sum();
        let nav = if self.buttons { self.nav_width() } else { 0 };
        2 + status.width() + 1 + opts + nav
    }

    /// Cells the replace line's buttons take, with their leading spaces
    /// (two before each).
    fn replace_buttons_width(&self) -> usize {
        if !self.buttons {
            return 0;
        }
        [FindButton::Replace, FindButton::ReplaceAll]
            .iter()
            .map(|b| self.label(*b).width() + 2)
            .sum()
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
            for (on, button) in [q.case_sensitive, q.whole_word, q.regex]
                .into_iter()
                .zip(OPTIONS)
            {
                let style = if on {
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(t.dim)
                };
                segs.push((" ".into(), plain, None));
                segs.push((self.label(button), style, self.buttons.then_some(button)));
            }
            if self.buttons {
                let style = Style::default().fg(t.accent);
                for (gap, button) in ["  ", " ", "  "].into_iter().zip(NAV) {
                    segs.push((gap.into(), plain, None));
                    segs.push((self.label(button), style, Some(button)));
                }
            }
        } else {
            let prefix = self.prefix(Msg::ReplaceLabel);
            let reserve = self.replace_buttons_width();
            let text = self.visible(&st.replace, area, reserve, prefix.width());
            segs.push((prefix, self.label_style(FindField::Replace), None));
            segs.push((text.to_string(), plain, None));
            if self.buttons {
                let style = Style::default().fg(t.accent);
                for button in [FindButton::Replace, FindButton::ReplaceAll] {
                    segs.push(("  ".into(), plain, None));
                    segs.push((self.label(button), style, Some(button)));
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
    use crate::app::layout::Focus;
    use crate::editor::Buffer as TextBuffer;
    use crate::i18n::{init, Locale};
    use crate::ui::button_bar::ButtonId;
    use crate::ui::hit::{HitMap, Target};

    fn draw(st: &FindState, w: u16, h: u16) -> (Buffer, Option<(u16, u16)>) {
        let theme = Theme::default();
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let bar = FindBar {
            state: st,
            theme: &theme,
            buttons: false,
            set: IconSet::Emoji,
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
            set: IconSet::Emoji,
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
        assert!(l0.contains("1/3  Aa W .*  ↑ ↓  ×"), "{l0:?}");
        assert!(
            l1.trim_end().ends_with("  Substituir  Substituir tudo"),
            "{l1:?}"
        );
        let want = [
            (FindButton::Case, "Aa"),
            (FindButton::Word, "W"),
            (FindButton::Regex, ".*"),
            (FindButton::Prev, "↑"),
            (FindButton::Next, "↓"),
            (FindButton::Close, "×"),
            (FindButton::Replace, "Substituir"),
            (FindButton::ReplaceAll, "Substituir tudo"),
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
            set: IconSet::Emoji,
        };
        assert!(bar.button_rects(area).is_empty());
        let (buf, _) = draw(&st, 80, 2);
        assert!(!row(&buf, 0).contains('↑'));
        assert!(!row(&buf, 1).contains(tr(Msg::BtnReplaceAll)));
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
            line.starts_with(&format!("{prefix}ab  2/3  Aa W .*")),
            "{line:?}"
        );
        let theme = Theme::default();
        let x = |s: &str| u16::try_from(line[..line.find(s).unwrap()].width()).unwrap();
        assert_eq!(buf[(x("Aa"), 0)].fg, theme.accent);
        assert_eq!(buf[(x(" W ") + 1, 0)].fg, theme.dim);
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

    #[test]
    fn find_bar_without_brackets() {
        init(Locale::PtBr);
        let st = FindState::new(true, "ab");
        let (buf, _) = draw_buttons(&st, 80, 2);
        let l0 = row(&buf, 0);
        assert!(l0.contains("  Aa W .*  ↑ ↓  ×"), "{l0:?}");
        assert!(!l0.contains('['), "{l0:?}");
        let l1 = row(&buf, 1);
        assert!(
            l1.trim_end().ends_with("  Substituir  Substituir tudo"),
            "{l1:?}"
        );
    }

    #[test]
    fn find_bar_buttons_have_tips() {
        init(Locale::PtBr);
        let st = FindState::new(true, "ab");
        let theme = Theme::default();
        let area = Rect::new(0, 0, 80, 2);
        let bar = FindBar {
            state: &st,
            theme: &theme,
            buttons: true,
            set: IconSet::Emoji,
        };
        let mut hits = HitMap::default();
        bar.push_hits(area, Some(Focus::Editor), &mut hits);
        let rects = bar.button_rects(area);
        let at = |b| rects.iter().find(|(x, _)| *x == b).unwrap().1;
        let r = at(FindButton::Case);
        let (_, tip) = hits.tip_at(r.x, r.y).expect("the case tip");
        assert_eq!(tip.icon, "Aa");
        assert_eq!(tip.name, tr(Msg::BtnCase));
        assert_eq!(tip.key.as_deref(), Some("Alt+C"));
        assert_eq!(tip.description, tr(Msg::TipCase));
        let r = at(FindButton::Close);
        assert_eq!(hits.tip_at(r.x, r.y).unwrap().1.key.as_deref(), Some("Esc"));
        let r = at(FindButton::ReplaceAll);
        let (_, tip) = hits.tip_at(r.x, r.y).unwrap();
        assert_eq!(tip.key.as_deref(), Some("Alt+A"));
        assert_eq!(tip.description, tr(Msg::TipReplaceAll));
        // Each button is a click target too.
        assert_eq!(
            hits.rect_of(Target::Button {
                id: ButtonId::Find(FindButton::Case),
                panel: Some(Focus::Editor),
            }),
            Some(at(FindButton::Case))
        );
    }

    #[test]
    fn nerd_find_bar_uses_nerd_glyphs() {
        init(Locale::PtBr);
        let st = FindState::new(false, "ab");
        let theme = Theme::default();
        let area = Rect::new(0, 0, 80, 1);
        let mut buf = Buffer::empty(area);
        let bar = FindBar {
            state: &st,
            theme: &theme,
            buttons: true,
            set: IconSet::Nerd,
        };
        let rects = bar.button_rects(area);
        bar.render(area, &mut buf);
        let case = rects[0].1;
        assert_eq!(buf[(case.x, 0)].symbol(), "\u{f0b34}");
        // Every target stays inside the bar.
        assert!(rects.iter().all(|(_, r)| r.right() <= 80));
    }
}
