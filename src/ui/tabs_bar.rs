//! Editor tabs bar rendered as `● 📄 title● TX`: a production marker, the
//! file's icon, the title with the unsaved marker (with the buttons on, the
//! active tab's marker saves), and the transaction indicator. The
//! connection is the editor header's.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Widget;
use unicode_width::UnicodeWidthStr;

use crate::db::types::{TxMode, TxState};
use crate::ui::theme::Theme;

/// Marker appended to the title of a tab with unsaved changes.
const DIRTY: &str = "●";
/// The frames of the spinner before the title of a tab that runs a
/// statement (the app picks one every 250 ms).
pub const SPINNER: [&str; 4] = ["⠋", "⠙", "⠹", "⠸"];
/// Separator between tabs.
const SEP: &str = "│";
/// Marker before a production connection's label and its tabs.
pub const PRODUCTION: &str = "●";

/// The transaction indicator of a tab (plan decision 2): `TX` (open),
/// `TX!` (failed), `TX?` (unknown), `MANUAL` (manual mode, no transaction),
/// nothing in autocommit mode without a transaction.
pub fn tx_indicator(tx: TxState, mode: TxMode) -> Option<&'static str> {
    match (tx, mode) {
        (TxState::Open, _) => Some("TX"),
        (TxState::Failed, _) => Some("TX!"),
        (TxState::Unknown, _) => Some("TX?"),
        (TxState::Idle, TxMode::Manual) => Some("MANUAL"),
        (TxState::Idle, TxMode::Auto) => None,
    }
}

/// The color of [`tx_indicator`]'s text.
pub fn tx_indicator_style(tx: TxState, theme: &Theme) -> Style {
    let fg = match tx {
        TxState::Open => theme.accent,
        TxState::Failed => theme.error,
        TxState::Unknown => theme.warning,
        TxState::Idle => theme.dim,
    };
    Style::default().fg(fg).add_modifier(Modifier::BOLD)
}

/// `conn/db` (or `conn` without a database), as shown between brackets.
pub fn conn_db_text(conn: &str, database: Option<&str>) -> String {
    match database {
        Some(db) => format!("{conn}/{db}"),
        None => conn.to_string(),
    }
}

/// What the tabs bar needs to know about one tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabLabel {
    /// The file's icon (none in the `none` set).
    pub icon: Option<&'static str>,
    /// File or console title.
    pub title: String,
    /// Unsaved changes.
    pub dirty: bool,
    /// The tab's connection is a production one: a [`PRODUCTION`] marker
    /// first, the title in the production color.
    pub production: bool,
    /// A statement is running.
    pub running: bool,
    /// Transaction state of the tab's session.
    pub tx: TxState,
    /// Transaction mode of the tab's session.
    pub tx_mode: TxMode,
}

impl TabLabel {
    fn marker_text(&self) -> &'static str {
        if self.production {
            "● "
        } else {
            ""
        }
    }

    fn icon_text(&self) -> String {
        self.icon.map(|i| format!("{i} ")).unwrap_or_default()
    }

    fn tx_text(&self) -> String {
        tx_indicator(self.tx, self.tx_mode)
            .map(|t| format!(" {t}"))
            .unwrap_or_default()
    }

    /// The spinner frame and a space while running.
    fn running_text(&self, spinner: &str) -> String {
        if self.running {
            format!("{spinner} ")
        } else {
            String::new()
        }
    }

    /// Columns before the unsaved marker, the leading space included.
    fn before_dot(&self, spinner: &str) -> usize {
        1 + self.marker_text().width()
            + self.icon_text().width()
            + self.running_text(spinner).width()
            + self.title.width()
    }

    fn width(&self, spinner: &str) -> usize {
        self.before_dot(spinner)
            + if self.dirty { DIRTY.width() } else { 0 }
            + self.tx_text().width()
            + 1
    }
}

/// The tabs bar widget.
pub struct TabsBar<'a> {
    /// Tab labels in order.
    pub titles: &'a [TabLabel],
    /// Index of the active tab.
    pub active: usize,
    /// Colors.
    pub theme: &'a Theme,
    /// Draw a `×` on every tab and a `+` after the last one; the active
    /// tab's unsaved marker saves.
    pub buttons: bool,
    /// The spinner's frame for running tabs (one of [`SPINNER`]).
    pub spinner: &'static str,
}

/// Cells the `×` button adds to a tab (a space and the glyph).
const CLOSE_W: usize = 2;
/// Cells the `+` button reserves at the end of the bar (a gap and the glyph).
const NEW_TAB_W: usize = 2;
/// The close-tab button.
pub const CLOSE_GLYPH: &str = "×";
/// The new-tab button.
pub const NEW_TAB_GLYPH: &str = "+";

/// Picks the contiguous range of tabs to show: always includes `active`,
/// grows to the left first (recent context), then right, while it fits.
pub(crate) fn visible_range(widths: &[usize], active: usize, avail: usize) -> (usize, usize) {
    let mut lo = active;
    let mut hi = active;
    let mut used = widths[active].min(avail);
    loop {
        let mut grew = false;
        if lo > 0 && used + 1 + widths[lo - 1] <= avail {
            used += 1 + widths[lo - 1];
            lo -= 1;
            grew = true;
        }
        if hi + 1 < widths.len() && used + 1 + widths[hi + 1] <= avail {
            used += 1 + widths[hi + 1];
            hi += 1;
            grew = true;
        }
        if !grew {
            return (lo, hi);
        }
    }
}

/// Marker at the left end of a bar with tabs hidden on that side.
pub const MORE_LEFT: &str = "‹";
/// Marker at the right end of a bar with tabs hidden on that side.
pub const MORE_RIGHT: &str = "›";

/// Where the tabs bar puts things (the same geometry the drawing uses), for
/// hit-testing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TabsLayout {
    /// `(tab index, area)` of each visible tab, the separators excluded.
    pub tabs: Vec<(usize, Rect)>,
    /// The `‹` cell, when tabs are hidden on the left.
    pub prev: Option<Rect>,
    /// The `›` cell, when tabs are hidden on the right.
    pub next: Option<Rect>,
    /// `(tab index, cell)` of the `×` of each visible tab (empty without
    /// buttons).
    pub close: Vec<(usize, Rect)>,
    /// The `+` cell, one cell after the last visible tab.
    pub new_tab: Option<Rect>,
    /// The active tab's unsaved marker, a Save button (with buttons, while
    /// the tab has unsaved changes).
    pub save: Option<Rect>,
}

/// The tabs bar's geometry before drawing.
struct Plan {
    layout: TabsLayout,
    active: usize,
    lo: usize,
    hi: usize,
    /// First column of the tabs (after the `‹` cell when there is overflow).
    start: u16,
    /// Column after the last one the tabs may use.
    end: u16,
}

impl TabsBar<'_> {
    /// Where each visible tab and the `‹`/`›` markers lie in `area`. The
    /// markers take one cell at each end, only when the tabs do not all
    /// fit; `prev`/`next` are set only on the side that hides tabs.
    pub fn layout(&self, area: Rect) -> TabsLayout {
        self.plan(area).layout
    }

    fn plan(&self, area: Rect) -> Plan {
        let mut plan = Plan {
            layout: TabsLayout::default(),
            active: 0,
            lo: 0,
            hi: 0,
            start: area.x,
            end: area.x.saturating_add(area.width),
        };
        if area.width == 0 || area.height == 0 || self.titles.is_empty() {
            return plan;
        }
        let active = self.active.min(self.titles.len() - 1);
        plan.active = active;
        let extra = if self.buttons { CLOSE_W } else { 0 };
        let widths: Vec<usize> = self
            .titles
            .iter()
            .map(|t| extra + t.width(self.spinner))
            .collect();
        let reserved = if self.buttons { NEW_TAB_W } else { 0 };
        let mut avail = (area.width as usize).saturating_sub(reserved);
        let (mut lo, mut hi) = visible_range(&widths, active, avail);
        let overflow = lo > 0 || hi + 1 < self.titles.len();
        if overflow {
            // One cell at each end for the markers.
            avail = avail.saturating_sub(2);
            plan.start = area.x.saturating_add(1);
            plan.end = plan.end.saturating_sub(1).max(plan.start);
            (lo, hi) = visible_range(&widths, active, avail);
            if lo > 0 {
                plan.layout.prev = Some(Rect::new(area.x, area.y, 1, 1));
            }
            if hi + 1 < self.titles.len() {
                plan.layout.next = Some(Rect::new(plan.end, area.y, 1, 1));
            }
        }
        let mut x = plan.start;
        for (i, w) in widths.iter().enumerate().take(hi + 1).skip(lo) {
            if i > lo {
                x = x.saturating_add(1);
            }
            if x >= plan.end {
                break;
            }
            let w = u16::try_from(*w).unwrap_or(u16::MAX).min(plan.end - x);
            plan.layout.tabs.push((i, Rect::new(x, area.y, w, 1)));
            let t = &self.titles[i];
            if self.buttons && i == active && t.dirty {
                let dot = u16::try_from(t.before_dot(self.spinner)).unwrap_or(u16::MAX);
                if dot < w {
                    plan.layout.save = Some(Rect::new(x + dot, area.y, 1, 1));
                }
            }
            if self.buttons && usize::from(w) == widths[i] {
                plan.layout
                    .close
                    .push((i, Rect::new(x + w - 1, area.y, 1, 1)));
            }
            x = x.saturating_add(w);
        }
        if self.buttons {
            let at = x.saturating_add(1);
            if at < plan.end {
                plan.layout.new_tab = Some(Rect::new(at, area.y, 1, 1));
            }
        }
        plan.lo = lo;
        plan.hi = hi;
        plan
    }
}

impl Widget for TabsBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 || self.titles.is_empty() {
            return;
        }
        let plan = self.plan(area);
        let (active, lo, hi) = (plan.active, plan.lo, plan.hi);
        let end = plan.end;
        let mut x = plan.start;
        let marker = Style::default()
            .fg(self.theme.accent)
            .add_modifier(Modifier::BOLD);
        if plan.layout.prev.is_some() {
            buf.set_string(area.x, area.y, MORE_LEFT, marker);
        }
        if let Some(n) = plan.layout.next {
            buf.set_string(n.x, n.y, MORE_RIGHT, marker);
        }
        let put = |buf: &mut Buffer, x: &mut u16, text: &str, style: Style| {
            if *x >= end {
                return;
            }
            let (nx, _) = buf.set_stringn(*x, area.y, text, (end - *x) as usize, style);
            *x = nx;
        };
        for i in lo..=hi {
            let t = &self.titles[i];
            let is_active = i == active;
            let base = if is_active {
                Style::default()
                    .fg(self.theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(self.theme.dim)
            };
            if i > lo {
                put(buf, &mut x, SEP, Style::default().fg(self.theme.border));
            }
            put(buf, &mut x, " ", base);
            let title_style = if t.production {
                base.fg(self.theme.production).add_modifier(Modifier::BOLD)
            } else {
                base
            };
            put(buf, &mut x, t.marker_text(), title_style);
            put(buf, &mut x, &t.icon_text(), base);
            put(buf, &mut x, &t.running_text(self.spinner), base);
            put(buf, &mut x, &t.title, title_style);
            if t.dirty {
                put(buf, &mut x, DIRTY, base);
            }
            let tx = t.tx_text();
            if !tx.is_empty() {
                put(buf, &mut x, &tx, tx_indicator_style(t.tx, self.theme));
            }
            put(buf, &mut x, " ", base);
            if self.buttons {
                // A button that can act: the usual button color.
                put(buf, &mut x, " ", base);
                put(
                    buf,
                    &mut x,
                    CLOSE_GLYPH,
                    Style::default().fg(self.theme.text),
                );
            }
        }
        if let Some(n) = plan.layout.new_tab {
            buf.set_string(
                n.x,
                n.y,
                NEW_TAB_GLYPH,
                Style::default().fg(self.theme.text),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(title: &str) -> TabLabel {
        TabLabel {
            icon: None,
            title: title.into(),
            dirty: false,
            production: false,
            running: false,
            tx: TxState::Idle,
            tx_mode: TxMode::Auto,
        }
    }

    /// Column where `needle` starts on the (one-line) buffer.
    fn col_of(buf: &Buffer, needle: &str) -> u16 {
        let symbols: Vec<&str> = buf.content().iter().map(|c| c.symbol()).collect();
        let n: Vec<String> = needle.chars().map(String::from).collect();
        let i = symbols
            .windows(n.len())
            .position(|w| w.iter().zip(&n).all(|(a, b)| a == b))
            .unwrap_or_else(|| panic!("{needle:?} not on {symbols:?}"));
        i as u16
    }

    fn render(titles: &[TabLabel], active: usize, w: u16) -> (Buffer, String) {
        render_with(titles, active, w, false)
    }

    fn bar<'a>(
        titles: &'a [TabLabel],
        active: usize,
        theme: &'a Theme,
        buttons: bool,
    ) -> TabsBar<'a> {
        TabsBar {
            titles,
            active,
            theme,
            buttons,
            spinner: SPINNER[0],
        }
    }

    fn render_with(titles: &[TabLabel], active: usize, w: u16, buttons: bool) -> (Buffer, String) {
        let theme = Theme::default();
        let area = Rect::new(0, 0, w, 1);
        let mut buf = Buffer::empty(area);
        bar(titles, active, &theme, buttons).render(area, &mut buf);
        let s = buf.content().iter().map(|c| c.symbol()).collect();
        (buf, s)
    }

    #[test]
    fn tab_shows_only_icon_title_dirty_and_tx() {
        let theme = Theme::default();
        let mut t = tab("revenue.sql");
        t.icon = Some("📄");
        t.dirty = true;
        t.tx = TxState::Open;
        let (buf, s) = render(std::slice::from_ref(&t), 0, 40);
        assert!(s.starts_with(" 📄"), "{s}");
        assert!(s.contains(" revenue.sql● TX "), "{s}");
        assert!(!s.contains('['), "{s}");
        assert_eq!(buf[(col_of(&buf, "TX"), 0)].fg, theme.accent);
        // Failed, unknown, manual; autocommit shows nothing.
        for (tx, mode, want, fg) in [
            (TxState::Failed, TxMode::Auto, "TX!", theme.error),
            (TxState::Unknown, TxMode::Auto, "TX?", theme.warning),
            (TxState::Idle, TxMode::Manual, "MANUAL", theme.dim),
        ] {
            t.tx = tx;
            t.tx_mode = mode;
            let (buf, s) = render(std::slice::from_ref(&t), 0, 40);
            assert!(s.contains(&format!("revenue.sql● {want} ")), "{s}");
            assert_eq!(buf[(col_of(&buf, want), 0)].fg, fg);
        }
        t.tx = TxState::Idle;
        t.tx_mode = TxMode::Auto;
        let (_, s) = render(&[t], 0, 40);
        assert!(!s.contains("TX") && !s.contains("MANUAL"), "{s}");
    }

    #[test]
    fn production_tab_has_red_marker_and_name() {
        let theme = Theme::default();
        let mut t = tab("q.sql");
        t.production = true;
        let (buf, s) = render(&[t], 0, 30);
        assert!(s.starts_with(" ● q.sql"), "{s}");
        assert_eq!(buf[(1, 0)].fg, theme.production);
        assert_eq!(buf[(col_of(&buf, "q.sql"), 0)].fg, theme.production);
    }

    #[test]
    fn running_tab_shows_spinner_not_play() {
        let mut t = tab("q");
        t.running = true;
        let (_, s) = render(&[t], 0, 30);
        assert!(s.contains("⠋ q"), "{s}");
        assert!(!s.contains('▶'), "{s}");
    }

    #[test]
    fn none_set_tab_has_no_icon() {
        let (_, s) = render(&[tab("q.sql")], 0, 30);
        assert!(s.starts_with(" q.sql "), "{s}");
    }

    #[test]
    fn active_dirty_dot_is_a_target_with_buttons() {
        let theme = Theme::default();
        let mut a = tab("a.sql");
        a.icon = Some("📄");
        a.dirty = true;
        let mut b = tab("b.sql");
        b.dirty = true;
        let titles = [a, b];
        let area = Rect::new(0, 0, 60, 1);
        let mut buf = Buffer::empty(area);
        let bar_on = bar(&titles, 0, &theme, true);
        let l = bar_on.layout(area);
        bar_on.render(area, &mut buf);
        let dot = l.save.expect("the dirty dot");
        assert_eq!(buf[(dot.x, 0)].symbol(), "●");
        assert_eq!(dot.x, col_of(&buf, "a.sql") + 5);
        // A background tab's dot is not one, nor any without buttons.
        let l = bar(&titles, 1, &theme, true).layout(area);
        assert!(l.save.is_some_and(|r| r.x > l.tabs[1].1.x));
        assert!(bar(&titles, 0, &theme, false).layout(area).save.is_none());
        let clean = [tab("c.sql")];
        assert!(bar(&clean, 0, &theme, true).layout(area).save.is_none());
    }

    #[test]
    fn active_tab_stays_visible_when_overflowing() {
        let titles: Vec<TabLabel> = (0..10).map(|i| tab(&format!("file{i}.sql"))).collect();
        for active in [0, 5, 9] {
            let (_, s) = render(&titles, active, 40);
            assert!(s.contains(&format!("file{active}.sql")), "{active}: {s}");
        }
    }

    #[test]
    fn overflow_markers() {
        let titles: Vec<TabLabel> = (0..10).map(|i| tab(&format!("file{i}.sql"))).collect();
        // Everything fits: no markers.
        let (_, s) = render(&titles[..2], 0, 60);
        assert!(!s.contains('‹') && !s.contains('›'), "{s}");
        // First tab active: only hidden tabs on the right.
        let (_, s) = render(&titles, 0, 40);
        assert!(!s.contains('‹') && s.ends_with('›'), "{s}");
        // Last: only on the left.
        let (_, s) = render(&titles, 9, 40);
        assert!(s.starts_with('‹') && !s.contains('›'), "{s}");
        // Middle: both, and the active tab is visible.
        let (_, s) = render(&titles, 5, 40);
        assert!(s.starts_with('‹') && s.ends_with('›'), "{s}");
        assert!(s.contains("file5.sql"), "{s}");
    }

    #[test]
    fn layout_matches_the_drawing() {
        let theme = Theme::default();
        let titles: Vec<TabLabel> = (0..10).map(|i| tab(&format!("file{i}.sql"))).collect();
        let area = Rect::new(3, 0, 40, 1);
        let b = bar(&titles, 5, &theme, false);
        let l = b.layout(area);
        assert_eq!(l.prev, Some(Rect::new(3, 0, 1, 1)));
        assert_eq!(l.next, Some(Rect::new(42, 0, 1, 1)));
        assert!(l.tabs.iter().any(|(i, _)| *i == 5));
        let mut buf = Buffer::empty(Rect::new(0, 0, 50, 1));
        b.render(area, &mut buf);
        for (i, r) in &l.tabs {
            assert!(r.x > 3 && r.right() <= 42, "{r:?}");
            let text: String = (r.x..r.right()).map(|x| buf[(x, 0)].symbol()).collect();
            assert!(text.contains(&format!("file{i}.sql")), "{i}: {text:?}");
        }
        assert_eq!(buf[(3, 0)].symbol(), "‹");
        assert_eq!(buf[(42, 0)].symbol(), "›");
        // No overflow: no markers, tabs start at the area.
        let l = bar(&titles[..2], 0, &theme, false).layout(area);
        assert!(l.prev.is_none() && l.next.is_none());
        assert_eq!(l.tabs[0].1.x, 3);
    }

    #[test]
    fn oversized_active_title_is_clipped_and_tiny_areas_are_safe() {
        let long = tab(&"x".repeat(100));
        let _ = render(&[long], 0, 20);
        let _ = render(&[tab("a")], 5, 0);
        let _ = render(&[], 0, 10);
    }

    #[test]
    fn buttons_end_each_tab_and_follow_the_last() {
        let titles = [tab("a.sql"), tab("b.sql")];
        let (buf, s) = render_with(&titles, 0, 40, true);
        assert!(s.contains("a.sql  ×"), "{s}");
        let area = Rect::new(0, 0, 40, 1);
        let theme = Theme::default();
        let l = bar(&titles, 0, &theme, true).layout(area);
        assert_eq!(l.close.len(), 2);
        for (i, r) in &l.close {
            assert_eq!(buf[(r.x, 0)].symbol(), "×", "{i}");
            assert_eq!(buf[(r.x, 0)].fg, theme.text);
            assert_eq!(r.right(), l.tabs[*i].1.right());
        }
        let n = l.new_tab.expect("new tab button");
        assert_eq!(n.x, l.tabs[1].1.right() + 1);
        assert_eq!(buf[(n.x, 0)].symbol(), "+");
        assert_eq!(buf[(n.x, 0)].fg, theme.text);
        let off = bar(&titles, 0, &theme, false).layout(area);
        assert!(off.close.is_empty() && off.new_tab.is_none());
    }

    #[test]
    fn overflow_with_buttons_keeps_the_active_tab_whole() {
        let titles: Vec<TabLabel> = (0..10).map(|i| tab(&format!("file{i}.sql"))).collect();
        for active in [0, 5, 9] {
            let (_, s) = render_with(&titles, active, 40, true);
            assert!(s.contains(&format!("file{active}.sql  ×")), "{active}: {s}");
            assert!(s.contains('+'), "{s}");
        }
    }
}
