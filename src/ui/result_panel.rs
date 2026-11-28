//! Result panel: draws a [`ResultSet`] as a scrollable grid.

use std::fmt::Display;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Block, BorderType, Borders, Widget};

use crate::db::types::Value;
use crate::i18n::{tr, trf, Msg};
use crate::result::{cell_text_prefix, fit, GridState, ResultSet};
use crate::ui::theme::Theme;

/// Separator drawn between columns.
const SEP: &str = " │ ";
const SEP_WIDTH: usize = 3;
/// Characters read from a cell when drawing; keeps huge cells cheap.
const CELL_READ_LIMIT: usize = 200;

/// Widget drawing the result grid.
pub struct ResultPanel<'a> {
    /// Result to show, if any statement has run.
    pub rs: Option<&'a ResultSet>,
    /// Cursor and scroll state; scroll offsets are adjusted while rendering.
    pub state: &'a mut GridState,
    /// Colors.
    pub theme: &'a Theme,
    /// Whether the panel has focus.
    pub focused: bool,
}

/// Number of data rows visible in a panel of `area` (borders and header excluded).
pub fn page_height(area: Rect) -> usize {
    (area.height as usize).saturating_sub(3)
}

fn title(rs: Option<&ResultSet>) -> String {
    let Some(rs) = rs else {
        return tr(Msg::ResultTitleEmpty).to_string();
    };
    if rs.error.is_some() {
        return tr(Msg::ResultTitleEmpty).to_string();
    }
    let base = if let Some(n) = rs.summary.as_ref().and_then(|s| s.rows_affected) {
        trf(Msg::ResultAffected, &[("n", &n)])
    } else if rs.columns.is_empty() {
        tr(Msg::ResultDone).to_string()
    } else {
        // `+` while more rows exist, fetched or not (also after a stop).
        let more = if rs.complete { "" } else { "+" };
        trf(Msg::ResultTitle, &[("n", &rs.rows.len()), ("more", &more)])
    };
    // The time is only shown once known (not while running or after a stop).
    match rs.elapsed {
        Some(d) => {
            let ms: &dyn Display = &d.as_millis();
            trf(Msg::ResultTimed, &[("title", &base), ("ms", ms)])
        }
        None => base,
    }
}

/// Adjusts `left_col` so the selected column is visible within `avail` columns.
fn fix_left(state: &mut GridState, widths: &[u16], avail: usize) {
    state.left_col = state.left_col.min(state.col);
    while state.left_col < state.col {
        let used: usize = widths[state.left_col..=state.col]
            .iter()
            .map(|&w| w as usize)
            .sum::<usize>()
            + SEP_WIDTH * (state.col - state.left_col);
        if used <= avail {
            break;
        }
        state.left_col += 1;
    }
}

impl Widget for ResultPanel<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let border = if self.focused {
            t.border_focused
        } else {
            t.border
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border))
            .title(Span::styled(
                format!(" {} ", title(self.rs)),
                Style::default().fg(t.accent),
            ));
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let msg = |buf: &mut Buffer, text: String, color| {
            buf.set_stringn(
                inner.x,
                inner.y,
                text,
                inner.width as usize,
                Style::default().fg(color),
            );
        };
        let Some(rs) = self.rs else {
            msg(buf, tr(Msg::ResultHint).to_string(), t.dim);
            return;
        };
        if let Some(err) = &rs.error {
            let first = err.lines().next().unwrap_or("");
            msg(
                buf,
                format!("{}{first}", tr(Msg::ResultErrorPrefix)),
                t.error,
            );
            return;
        }
        if rs.columns.is_empty() {
            return;
        }
        let widths = rs.widths();
        let st = self.state;
        st.row = st.row.min(rs.rows.len().saturating_sub(1));
        st.col = st.col.min(rs.columns.len() - 1);
        fix_left(st, &widths, inner.width as usize);
        let data_h = inner.height as usize - 1;
        st.top = st.top.min(rs.rows.len().saturating_sub(data_h));
        if st.row < st.top {
            st.top = st.row;
        } else if data_h > 0 && st.row >= st.top + data_h {
            st.top = st.row + 1 - data_h;
        }

        let right = inner.x + inner.width;
        let draw_row = |buf: &mut Buffer, y: u16, cell: &dyn Fn(usize) -> (String, Style)| {
            let mut x = inner.x;
            for (c, &cw) in widths.iter().enumerate().skip(st.left_col) {
                if x >= right {
                    break;
                }
                let w = cw.min(right - x);
                let (text, style) = cell(c);
                buf.set_string(x, y, fit(&text, w), style);
                x = x.saturating_add(cw);
                if c + 1 < widths.len() && x < right {
                    buf.set_stringn(x, y, SEP, (right - x) as usize, Style::default().fg(t.dim));
                    x = x.saturating_add(SEP_WIDTH as u16);
                }
            }
        };
        let head = Style::default().fg(t.text).add_modifier(Modifier::BOLD);
        draw_row(buf, inner.y, &|c| (rs.columns[c].name.clone(), head));
        for (i, row) in rs.rows.iter().enumerate().skip(st.top).take(data_h) {
            let y = inner.y + 1 + (i - st.top) as u16;
            let selected_row = i == st.row;
            draw_row(buf, y, &|c| {
                let v = row.get(c);
                let mut style = Style::default().fg(t.text);
                if matches!(v, Some(Value::Null)) {
                    style = Style::default().fg(t.null).add_modifier(Modifier::ITALIC);
                }
                if selected_row {
                    style = style.bg(t.cursor_line_bg);
                    if c == st.col {
                        style = style.bg(t.selection_bg);
                    }
                }
                (
                    v.map(|v| cell_text_prefix(v, CELL_READ_LIMIT))
                        .unwrap_or_default(),
                    style,
                )
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::{Column, ExecSummary, StatementKind};
    use crate::i18n::{init, Locale};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn col(n: &str) -> Column {
        Column {
            name: n.into(),
            type_name: String::new(),
        }
    }

    fn draw(rs: Option<&ResultSet>, st: &mut GridState, w: u16, h: u16) -> Terminal<TestBackend> {
        let theme = Theme::default();
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            f.render_widget(
                ResultPanel {
                    rs,
                    state: st,
                    theme: &theme,
                    focused: true,
                },
                f.area(),
            )
        })
        .unwrap();
        term
    }

    fn line(term: &Terminal<TestBackend>, y: u16) -> String {
        let buf = term.backend().buffer();
        (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect()
    }

    #[test]
    fn huge_value_renders_one_line() {
        init(Locale::PtBr);
        let mut rs = ResultSet::new(vec![col("doc")]);
        let big = format!("{{\n{}\n}}", "  \"k\": \"v\",\n".repeat(900));
        rs.push_rows(vec![vec![Value::Json(big)]], true);
        let term = draw(Some(&rs), &mut GridState::default(), 60, 8);
        assert!(line(&term, 2).contains('…'));
        assert!(!line(&term, 3).contains('k'));
    }

    #[test]
    fn panel_snapshot() {
        // The snapshot contains localized title text, so it pins pt-BR. The
        // locale is a process-wide OnceLock: every test in this lib binary
        // that calls `init` must use PtBr (the project convention).
        init(Locale::PtBr);
        let mut rs = ResultSet::new(vec![col("id"), col("nome"), col("nota")]);
        rs.push_rows(
            vec![
                vec![Value::Int(1), Value::Text("東京".into()), Value::Float(1.5)],
                vec![Value::Int(2), Value::Null, Value::Float(2.0)],
                vec![Value::Int(3), Value::Text("a\nb".into()), Value::Null],
            ],
            true,
        );
        rs.elapsed = Some(std::time::Duration::from_millis(12));
        let term = draw(Some(&rs), &mut GridState::default(), 60, 8);
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn titles() {
        init(Locale::PtBr);
        let timed =
            |title: String, ms: u128| trf(Msg::ResultTimed, &[("title", &title), ("ms", &ms)]);
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows(vec![vec![Value::Int(1)]], false);
        // Still running: no elapsed time is known, so none is shown.
        assert_eq!(
            title(Some(&rs)),
            trf(Msg::ResultTitle, &[("n", &1), ("more", &"+")])
        );
        assert!(!title(Some(&rs)).contains("ms"), "{}", title(Some(&rs)));
        rs.complete = true;
        rs.elapsed = Some(std::time::Duration::from_millis(7));
        assert_eq!(
            title(Some(&rs)),
            timed(trf(Msg::ResultTitle, &[("n", &1), ("more", &"")]), 7)
        );
        rs.summary = Some(ExecSummary {
            kind: StatementKind::Update,
            rows_affected: Some(3),
        });
        assert_eq!(
            title(Some(&rs)),
            timed(trf(Msg::ResultAffected, &[("n", &3)]), 7)
        );
        let mut done = ResultSet::new(Vec::new());
        done.complete = true;
        assert_eq!(title(Some(&done)), tr(Msg::ResultDone));
        done.elapsed = Some(std::time::Duration::from_millis(2));
        assert_eq!(
            title(Some(&done)),
            timed(tr(Msg::ResultDone).to_string(), 2)
        );
    }

    #[test]
    fn stopped_result_title_stays_partial() {
        init(Locale::PtBr);
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows(vec![vec![Value::Int(1)]; 500], false);
        rs.stopped = true;
        assert!(!rs.can_fetch_more());
        // Reads like the Output entry: "500+ rows".
        let t = title(Some(&rs));
        assert_eq!(t, trf(Msg::ResultTitle, &[("n", &500), ("more", &"+")]));
        assert!(t.contains(&trf(Msg::OutputRowsMore, &[("n", &500)])), "{t}");
    }

    #[test]
    fn never_panics_on_odd_sizes_and_shapes() {
        init(Locale::PtBr);
        let mut rs = ResultSet::new(vec![col("a"), col("b")]);
        rs.push_rows(vec![vec![Value::Int(1)]], false);
        let empty = ResultSet::default();
        let mut err = ResultSet::new(vec![]);
        err.error = Some("boom\nmore".into());
        for r in [None, Some(&rs), Some(&empty), Some(&err)] {
            for (w, h) in [(0, 0), (1, 1), (2, 2), (3, 3), (5, 2), (60, 1), (200, 50)] {
                let mut st = GridState {
                    row: 9,
                    col: 9,
                    ..Default::default()
                };
                draw(r, &mut st, w, h);
            }
        }
    }

    #[test]
    fn horizontal_scroll_keeps_selected_column_visible() {
        init(Locale::PtBr);
        let cols: Vec<_> = (0..6)
            .map(|i| col(&format!("column_{i}_xxxxxxxx")))
            .collect();
        let mut rs = ResultSet::new(cols);
        rs.push_rows(vec![(0..6).map(Value::Int).collect()], true);
        let mut st = GridState {
            col: 5,
            ..Default::default()
        };
        let term = draw(Some(&rs), &mut st, 50, 6);
        assert!(st.left_col > 0);
        assert!(line(&term, 1).contains("column_5"));
    }

    #[test]
    fn error_is_shown() {
        init(Locale::PtBr);
        let mut rs = ResultSet::new(vec![]);
        rs.error = Some("syntax error".into());
        let term = draw(Some(&rs), &mut GridState::default(), 40, 5);
        assert!(line(&term, 1).contains(&format!("{}syntax error", tr(Msg::ResultErrorPrefix))));
    }
}
