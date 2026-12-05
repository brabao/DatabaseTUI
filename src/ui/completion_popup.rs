//! The completion list widget and its placement near the cursor.

use ratatui::{
    buffer::Buffer as Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Widget},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::Theme;
use crate::editor::completion::{CompletionState, VISIBLE_ROWS};
use crate::i18n::{tr, Msg};
use crate::sql::complete::{Item, ItemKind, MetaStatus};
use std::time::Instant;

/// Narrowest the list is drawn.
const MIN_WIDTH: usize = 30;
/// Widest the list is drawn.
const MAX_WIDTH: usize = 60;

/// Where a list of `rows` item rows and `width` columns (border included)
/// goes: below the `cursor` cell, above it if it does not fit below, and
/// shifted left to fit. The border adds two rows. Never outside `area`.
pub fn popup_rect(cursor: (u16, u16), area: Rect, rows: u16, width: u16) -> Rect {
    let w = width.min(area.width);
    let h = rows.saturating_add(2).min(area.height);
    let below = cursor.1.saturating_add(1);
    let y = if below.saturating_add(h) <= area.bottom() {
        below
    } else if cursor.1 >= area.y.saturating_add(h) {
        cursor.1 - h
    } else {
        // Fits neither side: take the end of the area that has more room.
        area.bottom().saturating_sub(h)
    }
    .min(area.bottom().saturating_sub(h))
    .max(area.y);
    let x = cursor.0.min(area.right().saturating_sub(w)).max(area.x);
    Rect::new(x, y, w, h)
}

/// The completion list, drawn over what is below it.
pub struct CompletionPopup<'a> {
    /// The list to draw.
    pub state: &'a CompletionState,
    /// Colors.
    pub theme: &'a Theme,
}

fn status_text(status: MetaStatus) -> Option<&'static str> {
    match status {
        MetaStatus::Ready => None,
        MetaStatus::Loading => Some(tr(Msg::CompletionLoading)),
        MetaStatus::NeedsLogin => Some(tr(Msg::CompletionNeedsLogin)),
        MetaStatus::Failed => Some(tr(Msg::CompletionMetaFailed)),
    }
}

/// `s` cut to at most `max` display columns, with `…` when cut.
fn truncate(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw + 1 > max {
            break;
        }
        out.push(c);
        w += cw;
    }
    if max > 0 {
        out.push('…');
    }
    out
}

impl CompletionPopup<'_> {
    /// Whether an empty list shows its message: for a moment, or while
    /// its metadata loads.
    fn showing_empty(&self, now: Instant) -> bool {
        let s = self.state;
        s.items.is_empty()
            && (s.status == MetaStatus::Loading || s.empty_until.is_some_and(|t| t > now))
    }

    /// The footer of an empty list: why nothing came, if known.
    fn empty_footer(&self) -> Option<String> {
        status_text(self.state.status).map(|t| format!(" {t} "))
    }

    fn footer(&self) -> String {
        let s = self.state;
        let mut f = format!(" {}/{}", s.selected + 1, s.items.len());
        if let Some(t) = status_text(s.status) {
            f.push_str(" · ");
            f.push_str(t);
        }
        f.push(' ');
        f
    }

    /// The width (border included) and number of item rows the list needs,
    /// to pass to [`popup_rect`]. An empty list that is not showing its
    /// message needs nothing: `(0, 0)`.
    pub fn size(&self) -> (u16, u16) {
        let s = self.state;
        if s.items.is_empty() {
            if self.showing_empty(Instant::now()) {
                let footer = self.empty_footer().map_or(0, |f| f.width() + 2);
                let w = (tr(Msg::CompletionNoSuggestions).width() + 4)
                    .max(footer)
                    .clamp(MIN_WIDTH, MAX_WIDTH);
                return (w as u16, 1);
            }
            return (0, 0);
        }
        // Letter and space, the label, two spaces and the detail.
        let body = s
            .items
            .iter()
            .map(|i| {
                let d = i.detail.width();
                2 + i.label.width() + if d > 0 { 2 + d } else { 0 }
            })
            .max()
            .unwrap_or(0);
        let w = (body + 2).max(self.footer().width() + 2);
        let w = w.clamp(MIN_WIDTH, MAX_WIDTH);
        // Both bounded by the clamps above and the 10-row window.
        (w as u16, s.items.len().min(VISIBLE_ROWS) as u16)
    }

    /// The rows of the items drawn in the list at `area` (as
    /// [`popup_rect`] placed it), each with the index of its item: what a
    /// click there selects. None when nothing is drawn or the list is
    /// empty.
    pub fn item_rows(&self, area: Rect) -> Vec<(Rect, usize)> {
        let s = self.state;
        if area.width < 3 || area.height < 3 || s.items.is_empty() {
            return Vec::new();
        }
        let inner = Rect::new(area.x + 1, area.y + 1, area.width - 2, area.height - 2);
        let rows = usize::from(inner.height);
        (s.window_top(rows)..s.items.len())
            .take(rows)
            .enumerate()
            // `row` < `inner.height`, which fits in u16.
            .map(|(row, idx)| {
                (
                    Rect::new(inner.x, inner.y + row as u16, inner.width, 1),
                    idx,
                )
            })
            .collect()
    }

    fn kind_color(&self, k: ItemKind) -> Color {
        let t = self.theme;
        match k {
            ItemKind::Keyword => t.keyword,
            ItemKind::Function => t.number,
            ItemKind::Schema => t.warning,
            ItemKind::Table | ItemKind::View => t.identifier,
            ItemKind::Column => t.text,
            ItemKind::Alias => t.string,
            ItemKind::Join => t.accent,
            ItemKind::Snippet => t.ok,
        }
    }

    fn item_line(&self, item: &Item, width: usize, selected: bool) -> Line<'static> {
        let t = self.theme;
        let bg = |st: Style| if selected { st.bg(t.selection_bg) } else { st };
        let base = bg(Style::default().fg(t.text));
        let avail = width.saturating_sub(2);
        let label_w = item.label.width();
        // The label has priority; the detail takes what is left.
        let detail_room = avail.saturating_sub(label_w + 2);
        let detail = if item.detail.is_empty() || detail_room < 2 {
            String::new()
        } else {
            truncate(&item.detail, detail_room)
        };
        let label = if label_w > avail {
            truncate(&item.label, avail)
        } else {
            item.label.clone()
        };
        let mut spans = vec![
            Span::styled(
                item.kind.letter().to_string(),
                bg(Style::default().fg(self.kind_color(item.kind))),
            ),
            Span::styled(" ", base),
        ];
        let hit = bg(Style::default().fg(t.accent).add_modifier(Modifier::BOLD));
        // The `…` added by truncation is never highlighted.
        let kept = if label.len() != item.label.len() && label.ends_with('…') {
            label.chars().count() - 1
        } else {
            label.chars().count()
        };
        let mut used = 0;
        let mut run = String::new();
        let mut run_style = base;
        for (i, ch) in label.chars().enumerate() {
            let cw = ch.width().unwrap_or(0);
            used += cw;
            // A combining mark takes the style of its base char.
            let st = if cw == 0 && !run.is_empty() {
                run_style
            } else if i < kept && item.positions.contains(&i) {
                hit
            } else {
                base
            };
            if st != run_style && !run.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut run), run_style));
            }
            run_style = st;
            run.push(ch);
        }
        if !run.is_empty() {
            spans.push(Span::styled(run, run_style));
        }
        let dw = detail.width();
        let pad = avail.saturating_sub(used + dw);
        spans.push(Span::styled(" ".repeat(pad), base));
        if dw > 0 {
            spans.push(Span::styled(detail, bg(Style::default().fg(t.dim))));
        }
        Line::from(spans)
    }
}

impl Widget for CompletionPopup<'_> {
    fn render(self, area: Rect, frame: &mut Frame) {
        let area = area.intersection(frame.area);
        let empty = self.showing_empty(Instant::now());
        if area.width < 3 || area.height < 3 || (self.state.items.is_empty() && !empty) {
            return;
        }
        Clear.render(area, frame);
        let t = self.theme;
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(t.border_focused));
        let footer = if self.state.items.is_empty() {
            self.empty_footer()
        } else {
            Some(self.footer())
        };
        if let Some(footer) = footer {
            let inner_w = usize::from(area.width) - 2;
            let footer = truncate(&footer, inner_w);
            block = block.title_bottom(Line::styled(footer, Style::default().fg(t.dim)));
        }
        let inner = block.inner(area);
        block.render(area, frame);
        let w = usize::from(inner.width);
        if empty {
            let msg = truncate(tr(Msg::CompletionNoSuggestions), w.saturating_sub(2));
            frame.set_string(inner.x + 1, inner.y, msg, Style::default().fg(t.dim));
            return;
        }
        let s = self.state;
        let rows = usize::from(inner.height);
        let scroll = s.window_top(rows);
        for (row, idx) in (scroll..s.items.len()).take(rows).enumerate() {
            let line = self.item_line(&s.items[idx], w, idx == s.selected);
            // `row` < `inner.height`, which fits in u16.
            frame.set_line(inner.x, inner.y + row as u16, &line, inner.width);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::completion::CompletionState;
    use crate::i18n::{self, tr, Locale, Msg};
    use crate::sql::complete::{Insertion, Item, ItemKind, MetaStatus};
    use ratatui::{backend::TestBackend, layout::Rect, Terminal};
    use std::time::{Duration, Instant};

    fn item(label: &str, kind: ItemKind, detail: &str, positions: &[usize]) -> Item {
        Item {
            label: label.into(),
            kind,
            detail: detail.into(),
            insertion: Insertion::Text {
                text: label.into(),
                cursor: label.chars().count(),
            },
            positions: positions.to_vec(),
            qualifier: None,
            qualifier_written: false,
            written: None,
        }
    }

    fn sample(status: MetaStatus, n: usize) -> CompletionState {
        let base = [
            item("customer_id", ItemKind::Column, "int4", &[0, 1]),
            item("customers", ItemKind::Table, "public", &[0, 1]),
            item("count", ItemKind::Function, "agg", &[0, 1]),
            item(
                "created_at",
                ItemKind::Column,
                "timestamp with time zone",
                &[0, 1],
            ),
            item("select", ItemKind::Keyword, "", &[]),
            item("sel", ItemKind::Snippet, "SELECT … FROM …", &[]),
            item("cust_view", ItemKind::View, "", &[]),
            item("o", ItemKind::Alias, "orders", &[]),
            item(
                "JOIN orders o ON o.id = c.id",
                ItemKind::Join,
                "fk_orders_customer",
                &[],
            ),
            item("sales", ItemKind::Schema, "", &[]),
            item("canción_de_ñ", ItemKind::Column, "text", &[]),
            item("zz", ItemKind::Column, "int", &[]),
        ];
        let mut s = CompletionState::default();
        s.replace_items(base.into_iter().take(n).collect(), status);
        s
    }

    fn draw(state: &CompletionState, cursor: (u16, u16)) -> Terminal<TestBackend> {
        // Texts are asserted and snapshotted in pt-BR (the first call wins).
        i18n::init(Locale::PtBr);
        let theme = Theme::default();
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| {
            let popup = CompletionPopup {
                state,
                theme: &theme,
            };
            let (w, rows) = popup.size();
            let r = popup_rect(cursor, f.area(), rows, w);
            f.render_widget(popup, r);
        })
        .unwrap();
        term
    }

    #[test]
    fn rect_below_above_and_shifted() {
        let area = Rect::new(0, 0, 80, 24);
        // Below the cursor.
        assert_eq!(popup_rect((10, 5), area, 5, 30), Rect::new(10, 6, 30, 7));
        // Cursor on the last row: above.
        assert_eq!(popup_rect((10, 23), area, 5, 30), Rect::new(10, 16, 30, 7));
        // Column 75 of 80: shifted left to fit.
        assert_eq!(popup_rect((75, 5), area, 5, 30), Rect::new(50, 6, 30, 7));
        // Never outside the area, even when it is tiny.
        let small = Rect::new(2, 3, 20, 6);
        let r = popup_rect((19, 8), small, 10, 60);
        assert!(small.contains((r.x, r.y).into()) && r.right() <= small.right());
        assert!(r.bottom() <= small.bottom() && r.y >= small.y);
    }

    #[test]
    fn list_below() {
        let s = sample(MetaStatus::Ready, 12);
        insta::assert_snapshot!(draw(&s, (10, 2)).backend());
    }

    #[test]
    fn list_above_with_loading_footer() {
        let mut s = sample(MetaStatus::Loading, 6);
        s.move_by(2);
        insta::assert_snapshot!(draw(&s, (12, 22)).backend());
    }

    #[test]
    fn needs_login_footer() {
        let s = sample(MetaStatus::NeedsLogin, 3);
        let term = draw(&s, (5, 3));
        assert!(format!("{}", term.backend()).contains(tr(Msg::CompletionNeedsLogin)));
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn narrow_80x24() {
        let s = sample(MetaStatus::Failed, 12);
        insta::assert_snapshot!(draw(&s, (77, 12)).backend());
    }

    #[test]
    fn no_suggestions() {
        let mut s = CompletionState {
            empty_until: Some(Instant::now() + Duration::from_secs(1)),
            ..CompletionState::default()
        };
        let term = draw(&s, (4, 4));
        assert!(format!("{}", term.backend()).contains(tr(Msg::CompletionNoSuggestions)));
        insta::assert_snapshot!(term.backend());
        // Without the timer, nothing is drawn.
        s.empty_until = None;
        let term = draw(&s, (4, 4));
        assert!(!format!("{}", term.backend()).contains(tr(Msg::CompletionNoSuggestions)));
    }

    #[test]
    fn empty_list_shows_why() {
        let s = CompletionState {
            status: MetaStatus::NeedsLogin,
            empty_until: Some(Instant::now() + Duration::from_secs(1)),
            ..CompletionState::default()
        };
        let screen = format!("{}", draw(&s, (4, 4)).backend());
        assert!(
            screen.contains(tr(Msg::CompletionNoSuggestions)),
            "{screen}"
        );
        assert!(screen.contains(tr(Msg::CompletionNeedsLogin)), "{screen}");
        // While loading, it stays without a timer.
        let s = CompletionState {
            status: MetaStatus::Loading,
            ..CompletionState::default()
        };
        let screen = format!("{}", draw(&s, (4, 4)).backend());
        assert!(screen.contains(tr(Msg::CompletionLoading)), "{screen}");
    }

    fn render_at(state: &CompletionState, area: Rect) -> ratatui::buffer::Buffer {
        i18n::init(Locale::PtBr);
        let theme = Theme::default();
        let mut frame = ratatui::buffer::Buffer::empty(area);
        CompletionPopup {
            state,
            theme: &theme,
        }
        .render(area, &mut frame);
        frame
    }

    fn state_of(items: Vec<Item>) -> CompletionState {
        let mut s = CompletionState::default();
        s.replace_items(items, MetaStatus::Ready);
        s
    }

    #[test]
    fn item_rows_are_the_rows_drawn() {
        let theme = Theme::default();
        // A popup shorter than the list's window: the selected item at
        // its bottom row, as drawn.
        let mut s = sample(MetaStatus::Ready, 12);
        s.select(11);
        let area = Rect::new(2, 1, 40, 5);
        let popup = CompletionPopup {
            state: &s,
            theme: &theme,
        };
        let rows = popup.item_rows(area);
        assert_eq!(
            rows,
            vec![
                (Rect::new(3, 2, 38, 1), 9),
                (Rect::new(3, 3, 38, 1), 10),
                (Rect::new(3, 4, 38, 1), 11),
            ]
        );
        let frame = render_at(&s, area);
        for (r, idx) in rows {
            let line: String = (r.x..r.right())
                .map(|x| frame[(x, r.y)].symbol().to_string())
                .collect();
            assert!(line.contains(&s.items[idx].label), "{line:?}");
        }
        // Nothing drawn, no rows.
        let empty = CompletionState::default();
        let popup = CompletionPopup {
            state: &empty,
            theme: &theme,
        };
        assert!(popup.item_rows(area).is_empty());
    }

    #[test]
    fn combining_mark_is_kept() {
        let s = state_of(vec![item("e\u{301}x", ItemKind::Column, "", &[0])]);
        let frame = render_at(&s, Rect::new(0, 0, 40, 3));
        let found = frame.content().iter().any(|c| c.symbol() == "e\u{301}");
        assert!(found, "the decomposed grapheme must be rendered whole");
    }

    #[test]
    fn rect_stays_inside_area_for_outside_cursor() {
        let area = Rect::new(0, 0, 80, 24);
        for cursor in [(10, 100), (200, 5), (200, 100)] {
            let r = popup_rect(cursor, area, 5, 30);
            assert!(
                r.x >= area.x && r.right() <= area.right(),
                "{cursor:?} {r:?}"
            );
            assert!(
                r.y >= area.y && r.bottom() <= area.bottom(),
                "{cursor:?} {r:?}"
            );
        }
        let r = popup_rect((10, 100), area, 5, 30);
        assert_eq!(r.y, 17);
        // More rows than the area is tall.
        let small = Rect::new(2, 3, 40, 6);
        let r = popup_rect((5, 4), small, 20, 30);
        assert_eq!((r.y, r.height), (3, 6));
        assert!(r.bottom() <= small.bottom());
    }

    #[test]
    fn ellipsis_is_not_highlighted() {
        let label = "abcdefghijklmnopqrstuvwxyz";
        let pos: Vec<usize> = (0..label.len()).collect();
        let s = state_of(vec![item(label, ItemKind::Column, "", &pos)]);
        let frame = render_at(&s, Rect::new(0, 0, 14, 3));
        let theme = Theme::default();
        let cell = frame.content().iter().find(|c| c.symbol() == "…").unwrap();
        assert_ne!(cell.fg, theme.accent);
        assert!(!cell.modifier.contains(Modifier::BOLD));
        let a = frame.content().iter().find(|c| c.symbol() == "a").unwrap();
        assert!(a.modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn selected_row_drawn_in_tiny_area() {
        let mut s = sample(MetaStatus::Ready, 12);
        s.selected = 9;
        s.scroll = 0;
        let frame = render_at(&s, Rect::new(0, 0, 40, 8));
        let theme = Theme::default();
        let row = (0..8u16)
            .find(|&y| (0..40u16).any(|x| frame[(x, y)].bg == theme.selection_bg))
            .expect("the selected row must be drawn");
        let text: String = (0..40u16).map(|x| frame[(x, row)].symbol()).collect();
        assert!(text.contains("sales"), "{text}");
        assert_eq!(s.scroll, 0, "render must not touch the state");
    }
}
