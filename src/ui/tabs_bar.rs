//! Editor tabs bar rendered as `●[conn/db] title● TX`: a production
//! marker, the tab's connection and database, its title with the unsaved
//! marker, and its transaction indicator.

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
}

/// The tabs bar widget.
pub struct TabsBar<'a> {
    /// Tab labels in order.
    pub titles: &'a [TabLabel],
    /// Index of the active tab.
    pub active: usize,
    /// Colors.
    pub theme: &'a Theme,
}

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

impl Widget for TabsBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 || self.titles.is_empty() {
            return;
        }
        let active = self.active.min(self.titles.len() - 1);
        let widths: Vec<usize> = self.titles.iter().map(TabLabel::width).collect();
        let (lo, hi) = visible_range(&widths, active, area.width as usize);
        let end = area.x.saturating_add(area.width);
        let mut x = area.x;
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
        let theme = Theme::default();
        let area = Rect::new(0, 0, w, 1);
        let mut buf = Buffer::empty(area);
        TabsBar {
            titles,
            active,
            theme: &theme,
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
    fn oversized_active_title_is_clipped_and_tiny_areas_are_safe() {
        let long = tab(Some("db"), &"x".repeat(100));
        let _ = render(&[long], 0, 20);
        let _ = render(&[tab(None, "a")], 5, 0);
        let _ = render(&[], 0, 10);
    }
}
