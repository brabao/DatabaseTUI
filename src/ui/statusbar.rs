//! Bottom status line: what matters now on the left (built by the app as
//! one styled line, cut with `…` when it does not fit), the panel and
//! command icons on the right.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::ui::button_bar::ButtonId;
use crate::ui::hit::HitMap;
use crate::ui::icon_bar::{IconBar, IconButton};
use crate::ui::icons::IconSet;
use crate::ui::theme::Theme;

/// Severity of a status message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MessageLevel {
    /// Informational.
    Info,
    /// Something needs attention.
    Warning,
    /// An operation failed.
    Error,
}

/// The status bar widget.
pub struct StatusBar<'a> {
    /// The left side, already styled.
    pub left: Line<'a>,
    /// Drawn whole after `left` (three columns apart), which is cut first
    /// to make room for it: the agent's open transaction.
    pub tail: Line<'a>,
    /// Colors.
    pub theme: &'a Theme,
    /// The icons at the end of the line; `None` draws none.
    pub buttons: Option<&'a [IconButton]>,
    /// The icon set.
    pub set: IconSet,
    /// The button under the pointer.
    pub hovered: Option<ButtonId>,
    /// Where the icons register their click targets and tooltips.
    pub hits: Option<&'a mut HitMap>,
}

/// `line` cut to `max` columns, its last column a `…` when it is cut.
pub fn cut_line(line: Line<'_>, max: usize) -> Line<'static> {
    let mut out: Vec<Span<'static>> = Vec::new();
    // The line's own style goes on each span, under the span's.
    let base = line.style;
    let line = Line::from(
        line.spans
            .into_iter()
            .map(|s| Span::styled(s.content, base.patch(s.style)))
            .collect::<Vec<_>>(),
    );
    if line.width() <= max {
        out.extend(
            line.spans
                .into_iter()
                .map(|s| Span::styled(s.content.into_owned(), s.style)),
        );
        return Line::from(out);
    }
    if max == 0 {
        return Line::default();
    }
    // Everything up to `max - 1` columns, then the `…` in the style of
    // the span it cuts.
    let budget = max - 1;
    let mut used = 0;
    for s in line.spans {
        let mut kept = String::new();
        // By grapheme: an emoji sequence is one glyph, its width the
        // terminal's, not the sum of its characters'.
        for g in s.content.graphemes(true) {
            let gw = g.width();
            if used + gw > budget {
                kept.push('…');
                out.push(Span::styled(kept, s.style));
                return Line::from(out);
            }
            kept.push_str(g);
            used += gw;
        }
        out.push(Span::styled(kept, s.style));
    }
    Line::from(out)
}

impl Widget for StatusBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        buf.set_string(
            area.x,
            area.y,
            " ".repeat(usize::from(area.width)),
            Style::default().fg(self.theme.dim),
        );
        // The icons first, up to half the line, one column from its end.
        let mut room = area.width;
        if let Some(buttons) = self.buttons {
            let bar = IconBar {
                buttons,
                theme: self.theme,
                panel: None,
                set: self.set,
                hovered: self.hovered,
            };
            let used = bar
                .rects(0, area.y, area.width / 2)
                .last()
                .map_or(0, |(_, r)| r.right());
            if used > 0 {
                let x = area.right().saturating_sub(used + 1);
                bar.draw(buf, x, area.y, used, self.hits);
                room = x.saturating_sub(area.x).saturating_sub(1);
            }
        }
        let room = usize::from(room);
        let tail_w = self.tail.width();
        let (left_room, gap) = match (tail_w, self.left.width()) {
            (0, _) => (room, 0),
            (_, 0) => (0, 0),
            _ => (room.saturating_sub(tail_w + 3), 3),
        };
        let left = cut_line(self.left, left_room);
        let left_w = left.width();
        let to_u16 = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
        buf.set_line(area.x, area.y, &left, to_u16(left_room));
        let at = if left_w == 0 { 0 } else { left_w + gap };
        let tail = cut_line(self.tail, room.saturating_sub(at));
        buf.set_line(
            area.x + to_u16(at),
            area.y,
            &tail,
            to_u16(room.saturating_sub(at)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::keys::Action;
    use crate::ui::button_bar::Tone;
    use crate::ui::icons::Icon;
    use ratatui::style::Modifier;

    fn row(buf: &Buffer) -> String {
        buf.content().iter().map(|c| c.symbol()).collect()
    }

    fn render(left: Line<'_>, buttons: Option<&[IconButton]>, w: u16) -> (Buffer, HitMap) {
        render_tail(left, Line::default(), buttons, w)
    }

    fn render_tail(
        left: Line<'_>,
        tail: Line<'_>,
        buttons: Option<&[IconButton]>,
        w: u16,
    ) -> (Buffer, HitMap) {
        let theme = Theme::default();
        let area = Rect::new(0, 0, w, 1);
        let mut buf = Buffer::empty(area);
        let mut hits = HitMap::default();
        StatusBar {
            left,
            tail,
            theme: &theme,
            buttons,
            set: IconSet::Emoji,
            hovered: None,
            hits: Some(&mut hits),
        }
        .render(area, &mut buf);
        (buf, hits)
    }

    fn icon(action: Action, icon: Icon, group: u8, active: bool) -> IconButton {
        IconButton {
            id: ButtonId::Action(action),
            icon,
            label: format!("{icon:?}"),
            key: None,
            description: String::new(),
            group,
            enabled: true,
            active,
            tone: Tone::Toggle,
            priority: 2,
        }
    }

    fn icons() -> Vec<IconButton> {
        vec![
            icon(Action::ToggleFiles, Icon::PanelFiles, 1, true),
            icon(Action::ToggleResult, Icon::PanelResult, 1, false),
            icon(Action::Fullscreen, Icon::Fullscreen, 2, false),
        ]
    }

    #[test]
    fn left_line_keeps_its_styles() {
        let theme = Theme::default();
        let left = Line::from(vec![
            Span::styled(" F5", Style::default().fg(theme.text)),
            Span::styled(" Run", Style::default().fg(theme.dim)),
        ]);
        let (buf, _) = render(left, None, 20);
        assert_eq!(row(&buf), " F5 Run             ");
        assert_eq!(buf[(1, 0)].fg, theme.text);
        assert_eq!(buf[(4, 0)].fg, theme.dim);
    }

    #[test]
    fn left_side_is_cut_with_an_ellipsis() {
        let left = Line::from(vec![Span::raw("abc"), Span::raw("defghij")]);
        let (buf, _) = render(left, None, 6);
        assert_eq!(row(&buf), "abcde…");
        let left = Line::from(vec![Span::raw("abcdef"), Span::raw("ghij")]);
        let (buf, _) = render(left, None, 6);
        assert_eq!(row(&buf), "abcde…");
    }

    #[test]
    fn icons_sit_at_the_end_and_the_left_side_stops_before_them() {
        let left = Line::raw("x".repeat(40));
        let (buf, hits) = render(left, Some(&icons()), 30);
        let r = row(&buf);
        assert!(r.ends_with("▤ ▦  ⤢ "), "{r:?}");
        // "▤ ▦  ⤢ " takes 7 columns; one blank column before it.
        assert!(r.starts_with(&format!("{}… ", "x".repeat(21))), "{r:?}");
        let (_, tip) = hits.tip_at(23, 0).expect("the first icon's tip");
        assert_eq!(tip.name, "PanelFiles");
    }

    #[test]
    fn shown_panels_are_lit_hidden_ones_dim() {
        let theme = Theme::default();
        let (buf, _) = render(Line::default(), Some(&icons()), 30);
        let shown = &buf[(23, 0)];
        assert_eq!(shown.symbol(), "▤");
        assert_eq!(shown.fg, theme.accent);
        assert!(shown.modifier.contains(Modifier::BOLD));
        let hidden = &buf[(25, 0)];
        assert_eq!(hidden.symbol(), "▦");
        assert_eq!(hidden.fg, theme.dim);
    }

    #[test]
    fn the_tail_stays_whole_and_the_left_is_cut_first() {
        let (buf, _) = render_tail(Line::raw("abcdefgh"), Line::raw("TX"), None, 10);
        assert_eq!(row(&buf), "abcd…   TX");
        let (buf, _) = render_tail(Line::raw("ab"), Line::raw("TX"), None, 10);
        assert_eq!(row(&buf), "ab   TX   ");
        let (buf, _) = render_tail(Line::default(), Line::raw("TX"), None, 10);
        assert_eq!(row(&buf), "TX        ");
        // Too narrow even for the tail: it is cut too.
        let (buf, _) = render_tail(Line::raw("ab"), Line::raw("TRANSACTION"), None, 6);
        assert_eq!(row(&buf), "TRANS…");
    }

    #[test]
    fn a_styled_line_keeps_its_color() {
        let theme = Theme::default();
        let tail = Line::styled("TX", Style::default().fg(theme.warning));
        let (buf, _) = render_tail(Line::raw("ab"), tail, None, 10);
        assert_eq!(buf[(5, 0)].fg, theme.warning);
        let cut = cut_line(Line::styled("abcdef", Style::default().fg(theme.error)), 3);
        assert_eq!(cut.spans[0].style.fg, Some(theme.error));
    }

    #[test]
    fn cut_line_keeps_emoji_sequences_whole() {
        use unicode_width::UnicodeWidthStr;
        let text = |l: &Line<'_>| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        // A ZWJ family is one glyph of two columns.
        let cut = cut_line(Line::raw("👨\u{200d}👩\u{200d}👧xyz"), 4);
        assert_eq!(text(&cut), "👨\u{200d}👩\u{200d}👧x…");
        // An emoji with VS16 takes two columns, not one.
        for max in 1..6 {
            let cut = cut_line(Line::raw("🛢\u{fe0f}abcdef"), max);
            assert!(text(&cut).width() <= max, "{max}: {:?}", text(&cut));
        }
    }

    #[test]
    fn zero_area_is_safe() {
        render(Line::raw("hint"), Some(&icons()), 0);
        for w in 1..12 {
            render(Line::raw("a long hint text"), Some(&icons()), w);
        }
    }
}
