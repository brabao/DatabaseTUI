//! Editor tabs bar rendered as `[conn] title●`.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Widget;
use unicode_width::UnicodeWidthStr;

use crate::ui::theme::Theme;

/// Marker appended to the title of a tab with unsaved changes.
const DIRTY: &str = "●";
/// Marker prepended to the title of a tab whose query is running.
const RUNNING: &str = "▶ ";
/// Separator between tabs.
const SEP: &str = "│";

/// What the tabs bar needs to know about one tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabTitle {
    /// Label of the tab's connection, if it has one.
    pub conn_label: Option<String>,
    /// File or console title.
    pub title: String,
    /// Unsaved changes.
    pub dirty: bool,
    /// Connection is a production one (label shown in the production color).
    pub production: bool,
    /// A statement is running.
    pub running: bool,
}

impl TabTitle {
    fn conn_text(&self) -> String {
        self.conn_label
            .as_ref()
            .map(|c| format!("[{c}] "))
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
        1 + self.conn_text().width() + self.title_text().width() + 1
    }
}

/// The tabs bar widget.
pub struct TabsBar<'a> {
    /// Tab titles in order.
    pub titles: &'a [TabTitle],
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
        let widths: Vec<usize> = self.titles.iter().map(TabTitle::width).collect();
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
            put(buf, &mut x, &t.conn_text(), conn_style);
            put(buf, &mut x, &t.title_text(), base);
            put(buf, &mut x, " ", base);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(conn: Option<&str>, title: &str) -> TabTitle {
        TabTitle {
            conn_label: conn.map(String::from),
            title: title.into(),
            dirty: false,
            production: false,
            running: false,
        }
    }

    fn render(titles: &[TabTitle], active: usize, w: u16) -> (Buffer, String) {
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
        let titles: Vec<TabTitle> = (0..10)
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
