//! Output panel: key handling and the widget listing executed queries.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Widget};

use jiff::fmt::strtime;
use jiff::tz::TimeZone;
use jiff::Timestamp;

use crate::i18n::{tr, Msg};
use crate::output::{summary_text, HistoryEntry, OutputFilter, OutputPanelState, RunStatus};
use crate::result::fit;
use crate::ui::theme::Theme;

/// What the user asked the app to do from the Output panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputAction {
    /// Nothing to do.
    None,
    /// Open this SQL in a new console tab.
    Reopen(String),
    /// The filter changed; the app may want to refresh its status line.
    FilterToggled,
}

impl OutputPanelState {
    /// Handles a key press. `current_conn` is the active tab's connection id,
    /// used when `f` switches the filter on.
    pub fn handle_key(&mut self, key: KeyEvent, current_conn: Option<&str>) -> OutputAction {
        if key.kind == KeyEventKind::Release {
            return OutputAction::None;
        }
        let plain = (key.modifiers - KeyModifiers::SHIFT).is_empty();
        let max = self.visible().len().saturating_sub(1);
        match key.code {
            KeyCode::Char(_) if !plain => {}
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(max),
            KeyCode::Char('f') => {
                self.toggle_filter(current_conn);
                return OutputAction::FilterToggled;
            }
            KeyCode::Enter => {
                if let Some(e) = self.visible().get(self.selected) {
                    return OutputAction::Reopen(e.sql.clone());
                }
            }
            _ => {}
        }
        OutputAction::None
    }
}

/// Collapses whitespace runs and control characters into single spaces.
fn one_line(sql: &str) -> String {
    let mut out = String::new();
    for word in sql
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Single-line cell text safe to print: control characters become spaces.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// When an entry ran, in `tz`: `HH:MM:SS` for today, `YYYY-MM-DD HH:MM`
/// for older entries.
fn time_label(at: Timestamp, now: Timestamp, tz: &TimeZone) -> String {
    let local = at.to_zoned_datetime(tz.clone());
    let today = now.to_zoned_datetime(tz.clone()).date();
    let fmt = if local.date() == today {
        "%H:%M:%S"
    } else {
        "%Y-%m-%d %H:%M"
    };
    strtime::format(fmt, &local).unwrap_or_default()
}

fn row_text(e: &HistoryEntry, width: u16, now: Timestamp, tz: &TimeZone) -> String {
    let time = time_label(e.at, now, tz);
    let conn = clean(&e.connection_name);
    let tail = format!("{} ms  {}", e.duration_ms, clean(&summary_text(e)));
    let tail_w = crate::result::text_width(&tail);
    let fixed = time.len() + 2 + crate::result::text_width(&conn) + 2 + 2 + tail_w;
    let sql_w = (width as usize).saturating_sub(fixed).max(1);
    let sql = fit(&one_line(&e.sql), sql_w.min(u16::MAX as usize) as u16);
    format!("{time}  {conn}  {sql}  {tail}")
}

/// Widget drawing the Output panel.
pub struct OutputPanel<'a> {
    /// State to render.
    pub state: &'a OutputPanelState,
    /// Whether the panel has focus.
    pub focused: bool,
    /// Color theme.
    pub theme: &'a Theme,
}

impl Widget for OutputPanel<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let s = self.state;
        let border = if self.focused {
            t.border_focused
        } else {
            t.border
        };
        let mut title = format!(" {}", tr(Msg::OutputTitle));
        if matches!(s.filter, OutputFilter::Connection(_)) {
            title.push_str(&format!(" · {}", tr(Msg::OutputFilterConnection)));
        }
        title.push(' ');
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border))
            .title(Span::styled(title, Style::default().fg(t.accent)));
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.height == 0 || inner.width == 0 {
            return;
        }
        let rows = s.visible();
        if rows.is_empty() {
            Line::styled(tr(Msg::OutputEmpty), Style::default().fg(t.dim)).render(inner, buf);
            return;
        }
        let h = inner.height as usize;
        let tz = TimeZone::system();
        let now = Timestamp::now();
        let selected = s.selected.min(rows.len() - 1);
        let offset = (selected + 1).saturating_sub(h);
        for (row, (i, e)) in rows.iter().enumerate().skip(offset).take(h).enumerate() {
            let fg = match e.status {
                RunStatus::Error => t.error,
                RunStatus::Cancelled => t.warning,
                RunStatus::Ok => t.text,
            };
            let mut style = Style::default().fg(fg);
            let rect = Rect::new(inner.x, inner.y + row as u16, inner.width, 1);
            if i == selected && self.focused {
                buf.set_style(rect, Style::default().bg(t.selection_bg));
                style = style.bg(t.selection_bg);
            }
            Line::styled(row_text(e, inner.width, now, &tz), style).render(rect, buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::StatementKind;
    use crate::i18n::{init, Locale};

    fn entry(conn: &str, sql: &str) -> HistoryEntry {
        HistoryEntry {
            id: 1,
            at: jiff::Timestamp::now(),
            connection_id: conn.into(),
            connection_name: conn.into(),
            sql: sql.into(),
            kind: StatementKind::Select,
            status: RunStatus::Ok,
            rows: Some(2),
            partial: false,
            duration_ms: 7,
            error: None,
        }
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn keys_navigate_filter_and_reopen() {
        let mut st = OutputPanelState::new(10);
        st.push_front(entry("c1", "select 1"));
        st.push_front(entry("c2", "select 2"));
        assert_eq!(st.handle_key(key(KeyCode::Down), None), OutputAction::None);
        assert_eq!(st.selected, 1);
        assert_eq!(
            st.handle_key(key(KeyCode::Enter), None),
            OutputAction::Reopen("select 1".into())
        );
        st.handle_key(key(KeyCode::Char('f')), Some("c2"));
        assert_eq!(st.visible().len(), 1);
        assert_eq!(st.selected, 0);
        let ctrl = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL);
        st.handle_key(ctrl, None);
        assert_eq!(st.visible().len(), 1);
    }

    #[test]
    fn time_label_shows_the_date_for_older_entries() {
        let tz = TimeZone::fixed(jiff::tz::offset(-3));
        let at: Timestamp = "2026-11-28T12:34:56Z".parse().unwrap();
        // Same local day: time only, with seconds.
        let now: Timestamp = "2026-11-28T20:00:00Z".parse().unwrap();
        assert_eq!(time_label(at, now, &tz), "09:34:56");
        // Another local day (here: just after local midnight): date and time.
        let now: Timestamp = "2026-11-29T03:00:01Z".parse().unwrap();
        assert_eq!(time_label(at, now, &tz), "2026-11-28 09:34");
        let old: Timestamp = "2025-01-02T03:04:05Z".parse().unwrap();
        assert_eq!(time_label(old, now, &tz), "2025-01-02 00:04");
    }

    #[test]
    fn render_row_is_one_line_and_colored() {
        init(Locale::PtBr);
        let mut st = OutputPanelState::new(10);
        let mut e = entry("db", "select\n  *\n\tfrom t\u{1b}[31m");
        e.status = RunStatus::Error;
        e.error = Some("bad\nthing".into());
        st.push_front(e);
        let theme = Theme::default();
        let area = Rect::new(0, 0, 80, 4);
        let mut buf = Buffer::empty(area);
        OutputPanel {
            state: &st,
            focused: true,
            theme: &theme,
        }
        .render(area, &mut buf);
        let line: String = (1..79).map(|x| buf[(x, 1)].symbol().to_string()).collect();
        assert!(line.contains("select * from t"), "{line}");
        assert!(!line.contains('\u{1b}'));
        assert!(line.contains("7 ms"));
        assert!(line.contains(&crate::output::summary_text(&st.entries[0])));
        assert_eq!(buf[(1, 1)].fg, Theme::default().error);
    }
}
