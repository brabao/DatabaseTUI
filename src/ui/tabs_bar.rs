//! Editor tabs bar rendered as `●[conn/db] title● TX`: a production
//! marker, the tab's connection and database, its title with the unsaved
//! marker, and its transaction indicator. When the active tab's label is
//! wider than the bar, its connection and database names are shortened
//! first.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Widget;
use unicode_width::UnicodeWidthStr;

use crate::db::types::{TxMode, TxState};
use crate::ui::theme::Theme;

/// Marker appended to the title of a tab with unsaved changes.
const DIRTY: &str = "●";
/// Marker prepended to the title of a tab whose query is running.
const RUNNING: &str = "▶ ";
/// Separator between tabs.
const SEP: &str = "│";
/// Marker before the connection label of a production connection.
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
    /// Label of the tab's connection, if it has one.
    pub conn_label: Option<String>,
    /// The tab's database, when one is chosen (shown as `[conn/db]`).
    pub database: Option<String>,
    /// File or console title.
    pub title: String,
    /// Unsaved changes.
    pub dirty: bool,
    /// Connection is a production one (label shown in the production
    /// color, after a [`PRODUCTION`] marker).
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
        if self.production && self.conn_label.is_some() {
            PRODUCTION
        } else {
            ""
        }
    }

    fn conn_text(&self) -> String {
        self.conn_label
            .as_ref()
            .map(|c| format!("[{}] ", conn_db_text(c, self.database.as_deref())))
            .unwrap_or_default()
    }

    fn tx_text(&self) -> String {
        tx_indicator(self.tx, self.tx_mode)
            .map(|t| format!(" {t}"))
            .unwrap_or_default()
    }

    fn title_text(&self) -> String {
        format!(
            "{}{}{}",
            if self.running { RUNNING } else { "" },
            self.title,
            if self.dirty { DIRTY } else { "" }
        )
    }

    fn width(&self) -> usize {
        1 + self.marker_text().width()
            + self.conn_text().width()
            + self.title_text().width()
            + self.tx_text().width()
            + 1
    }

    /// The label within `avail` columns when it can be: the connection and
    /// database names are shortened (ending in `…`, the longer one first)
    /// before anything else, so the title and the transaction indicator
    /// stay whole.
    fn fit(&self, avail: usize) -> TabLabel {
        let mut t = self.clone();
        let (Some(mut conn), mut db) = (t.conn_label.take(), t.database.take()) else {
            return t;
        };
        loop {
            t.conn_label = Some(conn.clone());
            t.database.clone_from(&db);
            if t.width() <= avail {
                return t;
            }
            let db_longer = db.as_ref().is_some_and(|d| d.width() > conn.width());
            let mut names = [Some(&mut conn), db.as_mut()];
            if db_longer {
                names.reverse();
            }
            if !names.into_iter().flatten().any(shorten) {
                return t;
            }
        }
    }
}

/// Drops the last character of `s` (before its `…`) and ends it with
/// `…`; false when nothing is left to drop.
fn shorten(s: &mut String) -> bool {
    let mut base: String = s.strip_suffix(ELLIPSIS).unwrap_or(s).to_string();
    if base.pop().is_none() {
        return false;
    }
    base.push_str(ELLIPSIS);
    *s = base;
    true
}

/// Ends a shortened connection or database name.
const ELLIPSIS: &str = "…";

/// The tabs bar widget.
pub struct TabsBar<'a> {
    /// Tab labels in order.
    pub titles: &'a [TabLabel],
    /// Index of the active tab.
    pub active: usize,
    /// Colors.
    pub theme: &'a Theme,
    /// Draw a `×` on every tab and a `+` after the last one.
    pub buttons: bool,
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
}

/// The tabs bar's geometry before drawing.
struct Plan {
    layout: TabsLayout,
    active: usize,
    fitted: TabLabel,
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
            fitted: self.titles.first().cloned().unwrap_or_else(|| TabLabel {
                conn_label: None,
                database: None,
                title: String::new(),
                dirty: false,
                production: false,
                running: false,
                tx: TxState::Idle,
                tx_mode: TxMode::Auto,
            }),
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
        let widths_for = |fitted: &TabLabel| -> Vec<usize> {
            (0..self.titles.len())
                .map(|i| {
                    extra
                        + if i == active {
                            fitted.width()
                        } else {
                            self.titles[i].width()
                        }
                })
                .collect()
        };
        let reserved = if self.buttons { NEW_TAB_W } else { 0 };
        let mut avail = (area.width as usize).saturating_sub(reserved);
        let mut fitted = self.titles[active].fit(avail.saturating_sub(extra));
        let mut widths = widths_for(&fitted);
        let (mut lo, mut hi) = visible_range(&widths, active, avail);
        let overflow = lo > 0 || hi + 1 < self.titles.len();
        if overflow {
            // One cell at each end for the markers.
            avail = avail.saturating_sub(2);
            plan.start = area.x.saturating_add(1);
            plan.end = plan.end.saturating_sub(1).max(plan.start);
            fitted = self.titles[active].fit(avail.saturating_sub(extra));
            widths = widths_for(&fitted);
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
        plan.fitted = fitted;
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
        let fitted = &plan.fitted;
        let label = |i: usize| {
            if i == active {
                fitted
            } else {
                &self.titles[i]
            }
        };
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
            let t = label(i);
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
            let conn_style = if t.production {
                base.fg(self.theme.production).add_modifier(Modifier::BOLD)
            } else {
                base
            };
            put(buf, &mut x, t.marker_text(), conn_style);
            put(buf, &mut x, &t.conn_text(), conn_style);
            put(buf, &mut x, &t.title_text(), base);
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

    fn tab(conn: Option<&str>, title: &str) -> TabLabel {
        TabLabel {
            conn_label: conn.map(String::from),
            database: None,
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

    #[test]
    fn label_shows_database_and_tx() {
        let theme = Theme::default();
        let mut t = tab(Some("pg"), "q.sql");
        t.database = Some("app".into());
        t.tx = TxState::Open;
        let (buf, s) = render(std::slice::from_ref(&t), 0, 40);
        assert!(s.contains("[pg/app] q.sql TX "), "{s}");
        assert!(!s.contains('●'), "{s}");
        assert_eq!(buf[(col_of(&buf, "TX"), 0)].fg, theme.accent);

        // Production: a marker before the bracket, in the production color.
        t.production = true;
        let (buf, s) = render(std::slice::from_ref(&t), 0, 40);
        assert!(s.contains("●[pg/app] q.sql TX"), "{s}");
        assert_eq!(buf[(col_of(&buf, "●"), 0)].fg, theme.production);
        assert_eq!(buf[(col_of(&buf, "[pg"), 0)].fg, theme.production);

        // Failed and unknown transactions.
        t.tx = TxState::Failed;
        let (buf, s) = render(std::slice::from_ref(&t), 0, 40);
        assert!(s.contains("q.sql TX! "), "{s}");
        assert_eq!(buf[(col_of(&buf, "TX!"), 0)].fg, theme.error);
        t.tx = TxState::Unknown;
        let (buf, s) = render(std::slice::from_ref(&t), 0, 40);
        assert!(s.contains("q.sql TX? "), "{s}");
        assert_eq!(buf[(col_of(&buf, "TX?"), 0)].fg, theme.warning);

        // Manual mode without a transaction; autocommit shows nothing.
        t.tx = TxState::Idle;
        t.tx_mode = TxMode::Manual;
        let (buf, s) = render(std::slice::from_ref(&t), 0, 40);
        assert!(s.contains("q.sql MANUAL "), "{s}");
        assert_eq!(buf[(col_of(&buf, "MANUAL"), 0)].fg, theme.dim);
        t.tx = TxState::Open;
        let (_, s) = render(std::slice::from_ref(&t), 0, 40);
        assert!(s.contains("q.sql TX ") && !s.contains("MANUAL"), "{s}");
        t.tx = TxState::Idle;
        t.tx_mode = TxMode::Auto;
        let (_, s) = render(std::slice::from_ref(&t), 0, 40);
        assert!(s.contains("[pg/app] q.sql "), "{s}");
        assert!(!s.contains("TX") && !s.contains("MANUAL"), "{s}");

        // No database chosen: the connection alone.
        t.database = None;
        let (_, s) = render(&[t], 0, 40);
        assert!(s.contains("●[pg] q.sql"), "{s}");
    }

    fn render(titles: &[TabLabel], active: usize, w: u16) -> (Buffer, String) {
        render_with(titles, active, w, false)
    }

    fn render_with(titles: &[TabLabel], active: usize, w: u16, buttons: bool) -> (Buffer, String) {
        let theme = Theme::default();
        let area = Rect::new(0, 0, w, 1);
        let mut buf = Buffer::empty(area);
        TabsBar {
            titles,
            active,
            theme: &theme,
            buttons,
        }
        .render(area, &mut buf);
        let s = buf.content().iter().map(|c| c.symbol()).collect();
        (buf, s)
    }

    #[test]
    fn renders_conn_title_and_dirty_marker() {
        let mut t = tab(Some("dev"), "a.sql");
        t.dirty = true;
        let (_, s) = render(&[t, tab(None, "console")], 0, 40);
        assert!(s.contains("[dev] a.sql●"));
        assert!(s.contains("console"));
    }

    #[test]
    fn production_label_uses_production_color_and_running_marker() {
        let mut t = tab(Some("prod"), "q");
        t.production = true;
        t.running = true;
        let (buf, s) = render(&[t], 0, 30);
        assert!(s.contains("[prod] ▶ q"));
        assert_eq!(buf[(2, 0)].fg, Theme::default().production);
    }

    #[test]
    fn active_tab_stays_visible_when_overflowing() {
        let titles: Vec<TabLabel> = (0..10)
            .map(|i| tab(Some("db"), &format!("file{i}.sql")))
            .collect();
        for active in [0, 5, 9] {
            let (_, s) = render(&titles, active, 40);
            assert!(s.contains(&format!("file{active}.sql")), "{active}: {s}");
        }
    }

    #[test]
    fn overflow_markers() {
        let titles: Vec<TabLabel> = (0..10)
            .map(|i| tab(Some("db"), &format!("file{i}.sql")))
            .collect();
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
        let titles: Vec<TabLabel> = (0..10)
            .map(|i| tab(Some("db"), &format!("file{i}.sql")))
            .collect();
        let area = Rect::new(3, 0, 40, 1);
        let bar = TabsBar {
            titles: &titles,
            active: 5,
            theme: &theme,
            buttons: false,
        };
        let l = bar.layout(area);
        assert_eq!(l.prev, Some(Rect::new(3, 0, 1, 1)));
        assert_eq!(l.next, Some(Rect::new(42, 0, 1, 1)));
        assert!(l.tabs.iter().any(|(i, _)| *i == 5));
        let mut buf = Buffer::empty(Rect::new(0, 0, 50, 1));
        bar.render(area, &mut buf);
        for (i, r) in &l.tabs {
            assert!(r.x > 3 && r.right() <= 42, "{r:?}");
            let text: String = (r.x..r.right()).map(|x| buf[(x, 0)].symbol()).collect();
            assert!(text.contains(&format!("file{i}.sql")), "{i}: {text:?}");
        }
        assert_eq!(buf[(3, 0)].symbol(), "‹");
        assert_eq!(buf[(42, 0)].symbol(), "›");
        // No overflow: no markers, tabs start at the area.
        let l = TabsBar {
            titles: &titles[..2],
            active: 0,
            theme: &theme,
            buttons: false,
        }
        .layout(area);
        assert!(l.prev.is_none() && l.next.is_none());
        assert_eq!(l.tabs[0].1.x, 3);
    }

    #[test]
    fn long_names_shorten_before_the_title_and_tx() {
        let mut t = tab(
            Some(&format!("production-{}", "c".repeat(30))),
            "report.sql",
        );
        t.database = Some(format!("warehouse_{}", "d".repeat(40)));
        t.tx = TxState::Open;
        t.dirty = true;
        assert!(t.width() > 80);
        let (_, s) = render(std::slice::from_ref(&t), 0, 80);
        assert!(s.contains("report.sql● TX "), "{s}");
        assert!(s.contains("[production-") && s.contains('…'), "{s}");
        assert!(s.contains("/warehouse_"), "{s}");
        // A label that fits is left alone.
        let (_, s) = render(&[tab(Some("pg"), "q.sql")], 0, 80);
        assert!(s.contains("[pg] q.sql") && !s.contains('…'), "{s}");
        // Shortening as far as it goes is safe.
        let (_, s) = render(std::slice::from_ref(&t), 0, 20);
        assert!(s.contains('…'), "{s}");
        let mut a = "ab".to_string();
        assert!(shorten(&mut a) && a == "a…");
        assert!(shorten(&mut a) && a == "…");
        assert!(!shorten(&mut a));
    }

    #[test]
    fn oversized_active_title_is_clipped_and_tiny_areas_are_safe() {
        let long = tab(Some("db"), &"x".repeat(100));
        let _ = render(&[long], 0, 20);
        let _ = render(&[tab(None, "a")], 5, 0);
        let _ = render(&[], 0, 10);
    }

    #[test]
    fn buttons_end_each_tab_and_follow_the_last() {
        let titles = [tab(None, "a.sql"), tab(None, "b.sql")];
        let (buf, s) = render_with(&titles, 0, 40, true);
        assert!(s.contains("a.sql  ×"), "{s}");
        let area = Rect::new(0, 0, 40, 1);
        let theme = Theme::default();
        let l = TabsBar {
            titles: &titles,
            active: 0,
            theme: &theme,
            buttons: true,
        }
        .layout(area);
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
        let off = TabsBar {
            titles: &titles,
            active: 0,
            theme: &theme,
            buttons: false,
        }
        .layout(area);
        assert!(off.close.is_empty() && off.new_tab.is_none());
    }

    #[test]
    fn overflow_with_buttons_keeps_the_active_tab_whole() {
        let titles: Vec<TabLabel> = (0..10)
            .map(|i| tab(Some("db"), &format!("file{i}.sql")))
            .collect();
        for active in [0, 5, 9] {
            let (_, s) = render_with(&titles, active, 40, true);
            assert!(s.contains(&format!("file{active}.sql  ×")), "{active}: {s}");
            assert!(s.contains('+'), "{s}");
        }
    }
}
