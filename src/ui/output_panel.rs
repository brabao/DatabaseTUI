//! Output panel: the widget listing executed queries (moves are
//! [`OutputPanelState::nav`], the other keys app actions).

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Borders, Widget};

use jiff::fmt::strtime;
use jiff::tz::TimeZone;
use jiff::Timestamp;

use crate::i18n::{tr, Msg};
use crate::output::{
    summary_text, HistoryEntry, OutputFilter, OutputPanelState, RunSource, RunStatus,
};
use crate::result::fit;
use crate::ui::hit::{follow, HitMap, Target};
use crate::ui::theme::Theme;
use unicode_width::UnicodeWidthStr;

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
pub(crate) fn time_label(at: Timestamp, now: Timestamp, tz: &TimeZone) -> String {
    let local = at.to_zoned_datetime(tz.clone());
    let today = now.to_zoned_datetime(tz.clone()).date();
    let fmt = if local.date() == today {
        "%H:%M:%S"
    } else {
        "%Y-%m-%d %H:%M"
    };
    strtime::format(fmt, &local).unwrap_or_default()
}

/// Minimum columns the SQL text keeps in an Output row.
const MIN_SQL_WIDTH: usize = 20;

/// Marker that starts the text of a notice entry.
const WARNING_MARK: char = '⚠';

fn row_text(e: &HistoryEntry, width: u16, now: Timestamp, tz: &TimeZone) -> String {
    let time = time_label(e.at, now, tz);
    let conn = clean(&e.connection_name);
    if e.status == RunStatus::Warning {
        // A notice: the marker and its text, no duration or row count.
        let head = time.len() + 2 + crate::result::text_width(&conn) + 2;
        let text_w = (width as usize).saturating_sub(head).max(1);
        let text = fit(
            &format!("{WARNING_MARK} {}", one_line(&e.sql)),
            text_w.min(u16::MAX as usize) as u16,
        );
        return format!("{time}  {conn}  {}", text.trim_end());
    }
    let tail = format!("{} ms  {}", e.duration_ms, clean(&summary_text(e)));
    let tail_w = crate::result::text_width(&tail);
    let width = width as usize;
    let head = time.len() + 2 + crate::result::text_width(&conn) + 2;
    // The SQL keeps at least `MIN_SQL_WIDTH` columns (or whatever is left);
    // a long summary (an error) is truncated to fit the rest.
    let sql_w = width
        .saturating_sub(head + 2 + tail_w)
        .max(MIN_SQL_WIDTH.min(width.saturating_sub(head)))
        .max(1);
    let sql_text = match e.source {
        RunSource::User => one_line(&e.sql),
        RunSource::Agent => format!("[{}] {}", tr(Msg::OutputAgentMark), one_line(&e.sql)),
        RunSource::Cli => format!("[{}] {}", tr(Msg::OutputCliMark), one_line(&e.sql)),
        RunSource::Mcp => format!("[{}] {}", tr(Msg::OutputMcpMark), one_line(&e.sql)),
    };
    let sql = fit(&sql_text, sql_w.min(u16::MAX as usize) as u16);
    let tail_budget = width.saturating_sub(head + sql_w + 2);
    let tail = if tail_w <= tail_budget {
        tail
    } else {
        fit(&tail, tail_budget.min(u16::MAX as usize) as u16)
            .trim_end()
            .to_string()
    };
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
    /// Where the rows register their mouse targets, when asked to.
    pub hits: Option<&'a mut HitMap>,
    /// Name the active filter and search on the top border: with the
    /// buttons off no icon says they are on.
    pub show_state: bool,
}

impl OutputPanel<'_> {
    /// The top border's ` filter · /search ` title, if either is active.
    fn state_title(&self) -> Option<String> {
        let s = self.state;
        let mut parts = Vec::new();
        match s.filter {
            OutputFilter::All => {}
            OutputFilter::Tab(_) => parts.push(tr(Msg::OutputFilterTab).to_string()),
            OutputFilter::Connection(_) => {
                parts.push(tr(Msg::OutputFilterConnection).to_string());
            }
        }
        if let Some(q) = s.search.as_ref().filter(|q| !q.text.is_empty()) {
            parts.push(format!("/{}", clean(&q.text)));
        }
        (!parts.is_empty()).then(|| format!(" {} ", parts.join(" · ")))
    }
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
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border));
        if let Some(title) = self.show_state.then(|| self.state_title()).flatten() {
            // A third of the border at most: the dock's tab names keep the
            // right of it, however long the search.
            let max = area.width / 3;
            let title = if title.width() > usize::from(max) {
                fit(&title, max)
            } else {
                title
            };
            block = block.title(Line::styled(title, Style::default().fg(t.accent)));
        }
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.height == 0 || inner.width == 0 {
            return;
        }
        // While editing, the last line is the search input.
        let mut inner = inner;
        if s.searching() {
            let text = s.search.as_ref().map_or("", |q| q.text.as_str());
            let line = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
            Line::styled(format!("/{}▏", clean(text)), Style::default().fg(t.accent))
                .render(line, buf);
            inner.height -= 1;
            if inner.height == 0 {
                return;
            }
        }
        let rows = s.visible();
        if rows.is_empty() {
            // Entries hidden by the filter or the search are not "nothing
            // executed yet".
            let msg = if s.entries.is_empty() {
                Msg::OutputEmpty
            } else {
                Msg::OutputNoMatch
            };
            Line::styled(tr(msg), Style::default().fg(t.dim)).render(inner, buf);
            return;
        }
        let h = inner.height as usize;
        let tz = TimeZone::system();
        let now = Timestamp::now();
        let selected = s.selected.min(rows.len() - 1);
        let mut hits = self.hits;
        let offset = follow(s.top.get(), selected, h, rows.len());
        s.top.set(offset);
        for (row, (i, e)) in rows.iter().enumerate().skip(offset).take(h).enumerate() {
            let fg = match e.status {
                RunStatus::Error => t.error,
                RunStatus::Cancelled | RunStatus::Warning => t.warning,
                RunStatus::Ok => t.text,
            };
            let mut style = Style::default().fg(fg);
            let rect = Rect::new(inner.x, inner.y + row as u16, inner.width, 1);
            if i == selected && self.focused {
                buf.set_style(rect, Style::default().bg(t.selection_bg));
                style = style.bg(t.selection_bg);
            }
            Line::styled(row_text(e, inner.width, now, &tz), style).render(rect, buf);
            if let Some(hits) = hits.as_deref_mut() {
                hits.push(rect, Target::OutputRow(i));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::StatementKind;
    use crate::i18n::{init, Locale};
    use crate::output::OutputFilter;
    use crossterm::event::{KeyCode, KeyEvent};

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
            tab_key: None,
            stmt_offset: None,
            error_pos: None,
            database: None,
            source: RunSource::User,
        }
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, crossterm::event::KeyModifiers::NONE)
    }

    #[test]
    fn search_keys_capture_input() {
        let mut st = OutputPanelState::new(10);
        st.push_front(entry("c1", "select 1"));
        st.begin_search();
        assert!(st.search_key(&key(KeyCode::Char('f'))));
        assert_eq!(st.filter, OutputFilter::All);
        assert!(st.search_key(&key(KeyCode::Enter)));
        let s = st.search.as_ref().unwrap();
        assert_eq!((s.text.as_str(), s.editing), ("f", false));
        // Not editing any more: keys are not consumed.
        assert!(!st.search_key(&key(KeyCode::Char('x'))));
        st.begin_search();
        assert!(st.search_key(&key(KeyCode::Backspace)));
        assert!(!st.search_key(&key(KeyCode::F(5))));
        assert!(st.search_key(&key(KeyCode::Char('q'))));
        assert!(st.search_key(&key(KeyCode::Esc)));
        assert!(st.search.is_none());
        // Leaving the panel stops editing and keeps the text.
        st.begin_search();
        st.search_key(&key(KeyCode::Char('s')));
        st.stop_search();
        let s = st.search.as_ref().unwrap();
        assert_eq!((s.text.as_str(), s.editing), ("s", false));
        st.search = None;
        st.begin_search();
        st.stop_search();
        assert!(st.search.is_none());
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
    fn long_error_keeps_sql_visible() {
        init(Locale::PtBr);
        let mut e = entry("db", "select * from pedidos");
        e.status = RunStatus::Error;
        e.error = Some("x".repeat(300));
        let tz = TimeZone::UTC;
        let line = row_text(&e, 80, Timestamp::now(), &tz);
        assert!(line.contains("select * from"), "{line}");
        assert!(line.ends_with('…'), "{line}");
        assert!(crate::result::text_width(&line) <= 80, "{line}");
    }

    #[test]
    fn agent_entry_is_marked() {
        init(Locale::PtBr);
        let mut st = OutputPanelState::new(10);
        st.push_front(entry("db", "select 1"));
        let mut e = entry("db", "select count(*) from pedidos");
        e.source = RunSource::Agent;
        st.push_front(e);
        let theme = Theme::default();
        let area = Rect::new(0, 0, 80, 5);
        let mut buf = Buffer::empty(area);
        OutputPanel {
            state: &st,
            focused: false,
            theme: &theme,
            hits: None,
            show_state: false,
        }
        .render(area, &mut buf);
        let screen: String = (0..area.height)
            .map(|y| {
                let row: String = (0..area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect();
                // The clock changes between runs.
                let row = row.trim_end().to_string();
                match row.split_once("  db  ") {
                    Some((_, rest)) => format!("<time>  db  {rest}\n"),
                    None => format!("{row}\n"),
                }
            })
            .collect();
        insta::assert_snapshot!(screen);
    }

    #[test]
    fn cli_entry_is_marked() {
        init(Locale::PtBr);
        let mut e = entry("db", "select 1");
        e.source = RunSource::Cli;
        let mut st = OutputPanelState::new(10);
        st.push_front(e);
        let theme = Theme::default();
        let area = Rect::new(0, 0, 80, 3);
        let mut buf = Buffer::empty(area);
        OutputPanel {
            state: &st,
            focused: false,
            theme: &theme,
            hits: None,
            show_state: false,
        }
        .render(area, &mut buf);
        let screen: String = (0..area.height)
            .flat_map(|y| (0..area.width).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol().to_string())
            .collect();
        assert!(screen.contains("[CLI] select 1"), "{screen}");
    }

    #[test]
    fn mcp_entry_is_marked() {
        init(Locale::PtBr);
        let mut e = entry("db", "select 1");
        e.source = RunSource::Mcp;
        let mut st = OutputPanelState::new(10);
        st.push_front(e);
        let theme = Theme::default();
        let area = Rect::new(0, 0, 80, 3);
        let mut buf = Buffer::empty(area);
        OutputPanel {
            state: &st,
            focused: false,
            theme: &theme,
            hits: None,
            show_state: false,
        }
        .render(area, &mut buf);
        let screen: String = (0..area.height)
            .flat_map(|y| (0..area.width).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol().to_string())
            .collect();
        assert!(screen.contains("[MCP] select 1"), "{screen}");
    }

    #[test]
    fn warning_entry() {
        init(Locale::PtBr);
        let mut st = OutputPanelState::new(10);
        let mut e = entry("db", "ssh bastion: known_hosts is read-only");
        e.kind = StatementKind::Other;
        e.status = RunStatus::Warning;
        e.rows = None;
        e.duration_ms = 0;
        st.push_front(e);
        let theme = Theme::default();
        let area = Rect::new(0, 0, 80, 4);
        let mut buf = Buffer::empty(area);
        OutputPanel {
            state: &st,
            focused: false,
            theme: &theme,
            hits: None,
            show_state: false,
        }
        .render(area, &mut buf);
        let line: String = (1..79).map(|x| buf[(x, 1)].symbol().to_string()).collect();
        assert!(line.contains("⚠ ssh bastion: known_hosts"), "{line}");
        assert!(!line.contains(" ms"), "{line}");
        assert!(!line.contains("ok"), "{line}");
        assert_eq!(buf[(1, 1)].fg, theme.warning);
        let mark = line.find('⚠').unwrap();
        let col = 1 + line[..mark].chars().count() as u16;
        assert_eq!(buf[(col, 1)].fg, theme.warning);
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
            hits: None,
            show_state: false,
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
