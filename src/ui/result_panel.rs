//! Result panel: draws the active [`ResultTabs`] tab as a scrollable grid
//! (or as text), below a strip of tab labels when the run produced several
//! results.

use std::fmt::Display;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, StatefulWidget, Widget};
use unicode_width::UnicodeWidthChar;

use super::ai_panel::wrap;
use crate::app::keys::{Action, Bindings};
use crate::db::types::Value;
use crate::fuzzy::fold;
use crate::i18n::{tr, trf, Msg};
use crate::mongo::tokenize;
use crate::output::without_js_prefix;
use crate::result::{
    cell_matches, cell_text_prefix, fit, flat_char, text_width, GridState, ResultSet, ResultTab,
    ResultTabs, CELL_READ_LIMIT,
};
use crate::result_text::TextView;
use crate::ui::hit::{HitMap, Target};
use crate::ui::icons::{glyph, Icon, IconSet};
use crate::ui::plan_view::{self, PlanView};
use crate::ui::tabs_bar::visible_range;
use crate::ui::theme::Theme;

/// Separator drawn between columns.
const SEP: &str = " │ ";
const SEP_WIDTH: usize = 3;
/// Columns of SQL shown in a result tab label.
const LABEL_SQL_WIDTH: u16 = 20;
/// Characters of SQL read for a label; keeps huge statements cheap.
const LABEL_READ_LIMIT: usize = 200;

/// Widget drawing the result tabs.
pub struct ResultPanel<'a> {
    /// The editor tab's result tabs; the active one's grid scroll offsets
    /// are adjusted while rendering.
    pub results: &'a mut ResultTabs,
    /// Colors.
    pub theme: &'a Theme,
    /// Whether the panel has focus.
    pub focused: bool,
    /// The key bindings (the hint and the plan's footer name keys).
    pub bindings: &'a Bindings,
    /// Where the strip, the grid and the plan register their mouse
    /// targets, when asked to.
    pub hits: Option<&'a mut HitMap>,
}

/// Number of data rows (or lines of the text view) visible in a panel of
/// `area` showing `results` (borders, the grid's header and search input,
/// and the tab strip excluded).
pub fn page_height(area: Rect, results: &ResultTabs) -> usize {
    let grid = if results.active().is_some_and(|t| t.text.is_some()) {
        0
    } else {
        1 + search_rows(results)
    };
    (area.height as usize).saturating_sub(2 + strip_rows(results) + grid)
}

/// Lines taken by the search input: one while the active tab's is edited.
fn search_rows(results: &ResultTabs) -> usize {
    usize::from(
        results
            .active()
            .and_then(|t| t.search.as_ref())
            .is_some_and(|s| s.editing),
    )
}

/// Lines taken by the tab strip: one when there are several results.
fn strip_rows(results: &ResultTabs) -> usize {
    usize::from(results.len() > 1)
}

/// Label of result tab `n` (1-based): `#n ` plus its SQL on one line, cut
/// to [`LABEL_SQL_WIDTH`] columns.
fn tab_label(n: usize, sql: &str) -> String {
    let one_line = sql
        .chars()
        .take(LABEL_READ_LIMIT)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let sql = if text_width(&one_line) > LABEL_SQL_WIDTH as usize {
        fit(&one_line, LABEL_SQL_WIDTH).trim_end().to_string()
    } else {
        one_line
    };
    format!("#{n} {sql}")
}

/// Draws the tab strip on the line at `area`, keeping the active tab visible.
fn draw_strip(
    results: &ResultTabs,
    area: Rect,
    buf: &mut Buffer,
    t: &Theme,
    mut hits: Option<&mut HitMap>,
) {
    // Each label is drawn with a space on both sides; `visible_range`
    // accounts for one more column between labels.
    let labels: Vec<String> = results
        .iter()
        .enumerate()
        .map(|(i, tab)| format!(" {} ", tab_label(i + 1, &tab.sql)))
        .collect();
    let widths: Vec<usize> = labels.iter().map(|l| text_width(l)).collect();
    let active = results.active_index().min(labels.len().saturating_sub(1));
    let (lo, hi) = visible_range(&widths, active, area.width as usize);
    let end = area.x.saturating_add(area.width);
    let mut x = area.x;
    for (i, label) in labels.iter().enumerate().take(hi + 1).skip(lo) {
        if i > lo {
            x = x.saturating_add(1);
        }
        if x >= end {
            break;
        }
        let style = if i == active {
            Style::default()
                .fg(t.accent)
                .bg(t.selection_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.dim)
        };
        let (nx, _) = buf.set_stringn(x, area.y, label, (end - x) as usize, style);
        if let Some(hits) = hits.as_deref_mut() {
            hits.push(Rect::new(x, area.y, nx - x, 1), Target::ResultTab(i));
        }
        x = nx;
    }
}

/// How the status bar colors a result's summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryTone {
    /// The statement ended well.
    Ok,
    /// The run was stopped before the end.
    Stopped,
    /// The statement failed.
    Error,
    /// A query plan.
    Plan,
}

/// The status bar's summary of a result tab: `✓ 7 rows · 14 ms`, `■ 120+
/// rows · stopped`, `✗ Error · 1 ms`, or the plan's title. `None` while a
/// statement runs and has sent no columns yet.
pub fn summary(tab: &ResultTab, icons: IconSet) -> Option<(String, SummaryTone)> {
    let mark = |icon| glyph(icons, icon).unwrap_or_default();
    if let Some(plan) = &tab.plan {
        return Some((plan_view::title(plan), SummaryTone::Plan));
    }
    let rs = &tab.rs;
    // The time, once known (not while running or after a stop).
    let timed = |text: String| match rs.elapsed {
        Some(d) => {
            let ms: &dyn Display = &d.as_millis();
            trf(Msg::ResultTimed, &[("title", &text), ("ms", ms)])
        }
        None => text,
    };
    // `+` while more rows exist, fetched or not (also after a stop).
    let rows = || {
        let more = if rs.complete { "" } else { "+" };
        trf(Msg::ResultTitle, &[("n", &rs.row_count()), ("more", &more)])
    };
    if rs.error.is_some() {
        let text = timed(tr(Msg::ResultError).to_string());
        return Some((format!("{} {text}", mark(Icon::Failed)), SummaryTone::Error));
    }
    if rs.stopped {
        let text = format!("{} · {}", rows(), tr(Msg::ResultStopped));
        return Some((format!("{} {text}", mark(Icon::Stop)), SummaryTone::Stopped));
    }
    let text = if let Some(n) = rs.summary.as_ref().and_then(|s| s.rows_affected) {
        trf(Msg::ResultAffected, &[("n", &n)])
    } else if rs.columns().is_empty() && !rs.complete {
        // Running and no columns yet: not "Done".
        return None;
    } else if rs.columns().is_empty() {
        tr(Msg::ResultDone).to_string()
    } else {
        rows()
    };
    Some((
        format!("{} {}", mark(Icon::Succeeded), timed(text)),
        SummaryTone::Ok,
    ))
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
            .border_style(Style::default().fg(border));
        let mut inner = block.inner(area);
        block.render(area, buf);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        if self.results.is_empty() {
            buf.set_stringn(
                inner.x,
                inner.y,
                trf(
                    Msg::ResultHint,
                    &[("key", &self.bindings.key_hint(Action::Run))],
                ),
                inner.width as usize,
                Style::default().fg(t.dim),
            );
            return;
        }
        let mut hits = self.hits;
        if strip_rows(self.results) > 0 {
            draw_strip(
                self.results,
                Rect { height: 1, ..inner },
                buf,
                t,
                hits.as_deref_mut(),
            );
            inner.y += 1;
            inner.height -= 1;
            if inner.height == 0 {
                return;
            }
        }
        if let Some(tab) = self.results.active_mut() {
            if let Some(plan) = tab.plan.as_deref_mut() {
                // The plan takes the grid's place.
                PlanView {
                    theme: t,
                    bindings: self.bindings,
                    hits,
                }
                .render(inner, buf, plan);
                return;
            }
            if let Some(text) = tab.text.as_mut() {
                // The text takes the grid's place.
                draw_text(&tab.rs, text, inner, buf, t);
                return;
            }
            let search = tab.search.as_ref().filter(|s| !s.text.is_empty());
            let needle = search.map(|s| fold(&s.text));
            // While editing, the last line is the search input.
            if tab.search.as_ref().is_some_and(|s| s.editing) {
                let text = search.map_or("", |s| s.text.as_str());
                let line = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
                Line::styled(
                    format!("/{}▏", text.replace(['\n', '\r'], " ")),
                    Style::default().fg(t.accent),
                )
                .render(line, buf);
                inner.height -= 1;
                if inner.height == 0 {
                    return;
                }
            }
            draw_result(
                &tab.rs,
                &mut tab.grid,
                needle.as_deref(),
                inner,
                buf,
                t,
                hits,
            );
            let key = self.bindings.key_hint(Action::ResultText);
            draw_notes(&tab.rs, &tab.grid, inner, buf, t, &key);
        }
    }
}

/// Draws the text view of `rs` in `inner`, which is not empty: the visible
/// lines only, the rows highlighted by the MongoDB shell's lexer (JSON is
/// JavaScript) and the error in the error color. The scroll offsets are
/// kept inside the text.
fn draw_text(rs: &ResultSet, view: &mut TextView, inner: Rect, buf: &mut Buffer, t: &Theme) {
    view.sync(rs);
    let (height, width) = (usize::from(inner.height), usize::from(inner.width));
    view.scroll = view.scroll.min(view.line_count().saturating_sub(height));
    let lines = view.lines(rs, view.scroll..view.scroll + height);
    // The end of the longest line shown can come to the right edge; lines
    // are measured only as far as that edge can go.
    let reach = view.hscroll.saturating_add(width);
    let longest = lines
        .iter()
        .map(|l| width_up_to(l, reach))
        .max()
        .unwrap_or(0);
    view.hscroll = view.hscroll.min(longest.saturating_sub(width));
    for (i, line) in lines.iter().enumerate() {
        let n = view.scroll + i;
        let look = if n < view.log_lines() {
            LineLook::Plain(t.text)
        } else if n < view.error_start() {
            LineLook::Highlighted
        } else {
            LineLook::Plain(t.error)
        };
        let styled = text_line(line, look, view.hscroll, width, t);
        buf.set_line(inner.x, inner.y + i as u16, &styled, inner.width);
    }
}

/// How a line of the text view is colored.
#[derive(Clone, Copy)]
enum LineLook {
    /// By token (a row).
    Highlighted,
    /// All in one color (the log, the error).
    Plain(Color),
}

/// Bytes read past the right edge when a line is highlighted, so a word
/// cut by the edge (a keyword, a number) is lexed whole.
const LEX_LOOKAHEAD: usize = 64;

/// Display width of `s`, counted no further than `cap` columns.
fn width_up_to(s: &str, cap: usize) -> usize {
    let mut w = 0;
    for c in s.chars().filter_map(flat_char) {
        if w >= cap {
            break;
        }
        w += c.width().unwrap_or(0);
    }
    w
}

/// The `width` columns of `line` shown after its first `skip` display
/// columns (a wide character cut by the edge leaves a blank), colored as
/// `look` says. Only the part up to the right edge is read (lexed with
/// [`LEX_LOOKAHEAD`] bytes more), however long the line is.
fn text_line(line: &str, look: LineLook, skip: usize, width: usize, t: &Theme) -> Line<'static> {
    let right = skip.saturating_add(width);
    // The byte where the column `right` starts (the line's end if sooner).
    let mut at = 0;
    let cut = line
        .char_indices()
        .find(|&(_, c)| {
            let past = at >= right;
            at += flat_char(c).and_then(|c| c.width()).unwrap_or(0);
            past
        })
        .map_or(line.len(), |(i, _)| i);
    let shown = &line[..cut];
    let mut colors = Vec::new();
    let color_at = |colors: &[Color], i: usize| match look {
        LineLook::Plain(c) => c,
        LineLook::Highlighted => colors.get(i).copied().unwrap_or(t.text),
    };
    if let LineLook::Highlighted = look {
        let mut end = (cut + LEX_LOOKAHEAD).min(line.len());
        while !line.is_char_boundary(end) {
            end += 1;
        }
        let lexed = &line[..end];
        colors = vec![t.text; lexed.len()];
        for tok in tokenize(lexed) {
            colors[tok.start..tok.end].fill(t.token_color(tok.kind));
        }
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut run = String::new();
    let mut run_color = t.text;
    let mut at = 0;
    for (i, c) in shown.char_indices() {
        let Some(c) = flat_char(c) else {
            continue;
        };
        let w = c.width().unwrap_or(0);
        let text = if at >= skip {
            Some(c.to_string())
        } else if at + w > skip {
            Some(" ".repeat(at + w - skip))
        } else {
            None
        };
        at += w;
        let Some(text) = text else {
            continue;
        };
        let color = color_at(&colors, i);
        if color != run_color && !run.is_empty() {
            spans.push(Span::styled(
                std::mem::take(&mut run),
                Style::default().fg(run_color),
            ));
        }
        run_color = color;
        run.push_str(&text);
    }
    if !run.is_empty() {
        spans.push(Span::styled(run, Style::default().fg(run_color)));
    }
    Line::from(spans)
}

/// Draws one result (its error, or its grid) in `inner`, which is not empty.
fn draw_result(
    rs: &ResultSet,
    st: &mut GridState,
    needle: Option<&str>,
    inner: Rect,
    buf: &mut Buffer,
    t: &Theme,
    mut hits: Option<&mut HitMap>,
) {
    if let Some(err) = &rs.error {
        let first = without_js_prefix(err.lines().next().unwrap_or(""));
        buf.set_stringn(
            inner.x,
            inner.y,
            format!("{}{first}", tr(Msg::ResultErrorPrefix)),
            inner.width as usize,
            Style::default().fg(t.error),
        );
        return;
    }
    let (columns, rows) = (rs.columns(), rs.rows());
    if columns.is_empty() {
        return;
    }
    let widths = rs.widths();
    st.row = st.row.min(rows.len().saturating_sub(1));
    st.col = st.col.min(columns.len() - 1);
    fix_left(st, &widths, inner.width as usize);
    let data_h = inner.height as usize - 1;
    st.top = st.top.min(rows.len().saturating_sub(data_h));
    if st.row < st.top {
        st.top = st.row;
    } else if data_h > 0 && st.row >= st.top + data_h {
        st.top = st.row + 1 - data_h;
    }
    let st = &*st;
    let sel = st.selection();

    let right = inner.x + inner.width;
    // Where each cell lies: `None` for the header, else the row index.
    let mut draw_row =
        |buf: &mut Buffer, y: u16, row: Option<usize>, cell: &dyn Fn(usize) -> (String, Style)| {
            let mut x = inner.x;
            for (c, &cw) in widths.iter().enumerate().skip(st.left_col) {
                if x >= right {
                    break;
                }
                let w = cw.min(right - x);
                let (text, style) = cell(c);
                buf.set_string(x, y, fit(&text, w), style);
                if let Some(hits) = hits.as_deref_mut() {
                    // The separator after the cell belongs to it, so a click
                    // on it still lands somewhere.
                    let cell_w = (w + SEP_WIDTH as u16).min(right - x);
                    let target = row.map_or(Target::GridHeader(c), |r| Target::GridCell(r, c));
                    hits.push(Rect::new(x, y, cell_w, 1), target);
                }
                x = x.saturating_add(cw);
                if c + 1 < widths.len() && x < right {
                    buf.set_stringn(x, y, SEP, (right - x) as usize, Style::default().fg(t.dim));
                    x = x.saturating_add(SEP_WIDTH as u16);
                }
            }
        };
    let scratch = std::cell::RefCell::new(String::new());
    let head = Style::default().fg(t.text).add_modifier(Modifier::BOLD);
    draw_row(buf, inner.y, None, &|c| (columns[c].name.clone(), head));
    for (i, row) in rows.iter().enumerate().skip(st.top).take(data_h) {
        let y = inner.y + 1 + (i - st.top) as u16;
        let selected_row = i == st.row;
        draw_row(buf, y, Some(i), &|c| {
            let v = row.get(c);
            let mut style = Style::default().fg(t.text);
            if matches!(v, Some(Value::Null | Value::Missing)) {
                style = Style::default().fg(t.null).add_modifier(Modifier::ITALIC);
            }
            if selected_row {
                style = style.bg(t.cursor_line_bg);
            }
            if let (Some(n), Some(v)) = (needle, v) {
                if cell_matches(v, n, &mut scratch.borrow_mut()) {
                    style = style.bg(t.search_bg);
                }
            }
            if sel.rows.contains(&i) && sel.cols.contains(&c) {
                style = style.bg(t.selection_bg);
            }
            if selected_row && c == st.col {
                style = style.bg(t.selection_bg).add_modifier(Modifier::REVERSED);
            }
            (
                v.map(|v| cell_text_prefix(v, CELL_READ_LIMIT))
                    .unwrap_or_default(),
                style,
            )
        });
    }
}

/// Draws the notes of `rs` in the lines that its grid, drawn in `inner` with the state `st`,
/// leaves below its rows. When they do not fit, the last line says that there are more, and that
/// `key` shows them.
fn draw_notes(rs: &ResultSet, st: &GridState, inner: Rect, buf: &mut Buffer, t: &Theme, key: &str) {
    if rs.error.is_some() || rs.columns().is_empty() {
        return;
    }
    let used = 1 + rs.rows().len().saturating_sub(st.top);
    let room = (inner.height as usize).saturating_sub(used);
    let notes = rs.notes().iter();
    let mut lines = notes
        .flat_map(|note| wrap(note, inner.width as usize))
        .take(room + 1)
        .collect::<Vec<_>>();
    if lines.len() > room {
        lines.truncate(room);
        if let Some(last) = lines.last_mut() {
            *last = with_more(last, inner.width, key);
        }
    }
    for (i, line) in lines.iter().enumerate() {
        let y = inner.y + (used + i) as u16;
        buf.set_string(inner.x, y, line, Style::default().fg(t.warning));
    }
}

/// `line`, of up to `width` columns, with a sign at its end that there is more to read, and that
/// `key` shows it where that leaves half of the width to the line.
fn with_more(line: &str, width: u16, key: &str) -> String {
    let more = format!(" {}", trf(Msg::ResultNotesMore, &[("key", &key)]));
    let more = match text_width(&more) * 2 <= width as usize {
        true => more.as_str(),
        false => "…",
    };
    let room = (width as usize).saturating_sub(text_width(more));
    let mut used = 0;
    let fits = line.chars().take_while(|c| {
        used += c.width().unwrap_or(0);
        used <= room
    });
    let cut = fits.collect::<String>();
    format!("{}{more}", cut.trim_end())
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

    fn draw_tabs(results: &mut ResultTabs, w: u16, h: u16) -> Terminal<TestBackend> {
        let theme = Theme::default();
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            f.render_widget(
                ResultPanel {
                    results,
                    theme: &theme,
                    focused: true,
                    bindings: &Bindings::defaults(),
                    hits: None,
                },
                f.area(),
            )
        })
        .unwrap();
        term
    }

    #[test]
    fn the_last_note_that_fits_says_that_there_are_more() {
        let hint = trf(Msg::ResultNotesMore, &[("key", &"t")]);
        for line in [
            "",
            "a b",
            "`cão` foi comparado com um texto",
            "日本語日本語日本語日本語",
        ] {
            for width in 1..60 {
                let line = wrap(line, width.into()).remove(0);
                let out = with_more(&line, width, "t");
                assert!(text_width(&out) <= width.into(), "{width}: {out:?}");
                let has_room = 2 * (text_width(&hint) + 1) <= width.into();
                let end = if has_room { hint.as_str() } else { "…" };
                assert!(out.ends_with(end), "{width}: {out:?}");
            }
        }
        assert_eq!(with_more("a b", 40, "t"), format!("a b {hint}"));
    }

    /// Draws `rs` (if any) as the only result tab, with the grid state `st`
    /// (written back after rendering).
    fn draw(rs: Option<&ResultSet>, st: &mut GridState, w: u16, h: u16) -> Terminal<TestBackend> {
        let mut tabs = ResultTabs::default();
        if let Some(rs) = rs {
            tabs.start(0, String::new());
            let t = tabs.current_mut().unwrap();
            t.rs = rs.clone();
            t.grid = *st;
        }
        let term = draw_tabs(&mut tabs, w, h);
        if let Some(t) = tabs.current() {
            *st = t.grid;
        }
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
    fn search_highlights_matches() {
        init(Locale::PtBr);
        let mut rs = ResultSet::new(vec![col("nome")]);
        rs.push_rows(
            vec![
                vec![Value::Text("Ana".into())],
                vec![Value::Text("Bia".into())],
                vec![Value::Text("Joao".into())],
            ],
            true,
        );
        let mut tabs = ResultTabs::default();
        tabs.start(0, String::new());
        let t = tabs.current_mut().unwrap();
        t.rs = rs;
        t.grid.row = 2;
        t.search = Some(crate::ui::input_line::LineInput {
            text: "AN".into(),
            editing: false,
        });
        let term = draw_tabs(&mut tabs, 40, 8);
        let theme = Theme::default();
        let buf = term.backend().buffer();
        // Data rows start at y = 2; the column starts at x = 1.
        assert_eq!(buf[(1, 2)].bg, theme.search_bg);
        assert_ne!(buf[(1, 3)].bg, theme.search_bg);
        // While editing, the last inner line shows the input.
        let t = tabs.current_mut().unwrap();
        if let Some(s) = t.search.as_mut() {
            s.editing = true;
        }
        let term = draw_tabs(&mut tabs, 40, 8);
        assert!(line(&term, 6).starts_with("│/AN"), "{}", line(&term, 6));
    }

    #[test]
    fn range_is_highlighted() {
        init(Locale::PtBr);
        let mut rs = ResultSet::new(vec![col("a"), col("b"), col("c")]);
        rs.push_rows(
            (0..3)
                .map(|r| (0..3).map(|c| Value::Int(r * 3 + c)).collect())
                .collect(),
            true,
        );
        let mut st = GridState {
            row: 1,
            col: 1,
            anchor: Some((0, 0)),
            ..Default::default()
        };
        let term = draw(Some(&rs), &mut st, 40, 8);
        let theme = Theme::default();
        let buf = term.backend().buffer();
        // Header on row 1 of the inner area; data rows start at y = 2.
        // Columns are 4 wide with a 3-wide separator: x = 1, 8, 15.
        for (x, y) in [(1, 2), (8, 2), (1, 3), (8, 3)] {
            assert_eq!(buf[(x, y)].bg, theme.selection_bg, "({x},{y})");
        }
        assert!(buf[(8, 3)].modifier.contains(Modifier::REVERSED));
        assert!(!buf[(1, 2)].modifier.contains(Modifier::REVERSED));
        assert_ne!(buf[(15, 2)].bg, theme.selection_bg);
        assert_ne!(buf[(1, 4)].bg, theme.selection_bg);
    }

    /// `rs` as the only result tab.
    fn one_tab(rs: ResultSet) -> ResultTabs {
        let mut tabs = ResultTabs::default();
        tabs.start(0, String::new());
        tabs.current_mut().unwrap().rs = rs;
        tabs
    }

    fn summary_of(rs: ResultSet) -> Option<(String, SummaryTone)> {
        summary(one_tab(rs).active().unwrap(), IconSet::Emoji)
    }

    #[test]
    fn summary_marks_come_from_the_icon_set() {
        init(Locale::PtBr);
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows(vec![vec![Value::Int(1)]], true);
        let tabs = one_tab(rs);
        let (text, _) = summary(tabs.active().unwrap(), IconSet::Nerd).unwrap();
        assert!(text.starts_with("\u{f012c} "), "{text:?}");
        let mut rs = ResultSet::new(Vec::new());
        rs.error = Some("boom".into());
        let tabs = one_tab(rs);
        let (text, _) = summary(tabs.active().unwrap(), IconSet::Nerd).unwrap();
        assert!(text.starts_with("\u{f0159} "), "{text:?}");
    }

    #[test]
    fn summary_texts() {
        init(Locale::PtBr);
        let ms = |n| Some(std::time::Duration::from_millis(n));
        // Rows, complete.
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows(vec![vec![Value::Int(1)]; 7], true);
        rs.elapsed = ms(14);
        assert_eq!(
            summary_of(rs),
            Some(("✓ 7 linhas · 14 ms".to_string(), SummaryTone::Ok))
        );
        // More rows exist.
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows(vec![vec![Value::Int(1)]; 500], false);
        rs.elapsed = ms(14);
        assert_eq!(
            summary_of(rs),
            Some(("✓ 500+ linhas · 14 ms".to_string(), SummaryTone::Ok))
        );
        // Rows affected.
        let mut rs = ResultSet::new(Vec::new());
        rs.complete = true;
        rs.elapsed = ms(2);
        rs.summary = Some(ExecSummary {
            kind: StatementKind::Update,
            rows_affected: Some(3),
            extra_results: 0,
        });
        assert_eq!(
            summary_of(rs),
            Some(("✓ 3 linhas afetadas · 2 ms".to_string(), SummaryTone::Ok))
        );
        // No columns.
        let mut rs = ResultSet::new(Vec::new());
        rs.complete = true;
        rs.elapsed = ms(1);
        assert_eq!(
            summary_of(rs),
            Some(("✓ Concluído · 1 ms".to_string(), SummaryTone::Ok))
        );
        // Stopped: what came, and no time.
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows(vec![vec![Value::Int(1)]; 120], false);
        rs.stopped = true;
        assert_eq!(
            summary_of(rs),
            Some(("■ 120+ linhas · parado".to_string(), SummaryTone::Stopped))
        );
        // Error.
        let mut rs = ResultSet::new(Vec::new());
        rs.error = Some("boom".into());
        rs.elapsed = ms(1);
        assert_eq!(
            summary_of(rs),
            Some(("✗ Erro · 1 ms".to_string(), SummaryTone::Error))
        );
    }

    #[test]
    fn summary_has_no_time_until_known() {
        init(Locale::PtBr);
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows(vec![vec![Value::Int(1)]], true);
        assert_eq!(
            summary_of(rs),
            Some(("✓ 1 linhas".to_string(), SummaryTone::Ok))
        );
    }

    #[test]
    fn no_summary_while_running_without_columns_or_without_a_result() {
        init(Locale::PtBr);
        assert_eq!(summary_of(ResultSet::new(Vec::new())), None);
        assert!(ResultTabs::default().active().is_none());
    }

    #[test]
    fn plan_summary_is_the_plan_title() {
        init(Locale::PtBr);
        let plan = crate::plan::parse(crate::plan::RawPlan {
            format: crate::plan::PlanFormat::SqliteRows,
            text: "2|0|SCAN t".into(),
            analyzed: false,
            notes: Vec::new(),
        });
        let mut results = ResultTabs::default();
        results.start(0, "select 1".into());
        results.show_plan(0, "select 1", plan, false);
        let tab = results.active().unwrap();
        assert_eq!(
            summary(tab, IconSet::Emoji),
            Some((
                format!("{} · {}", tr(Msg::PlanTitle), tr(Msg::PlanEstimated)),
                SummaryTone::Plan
            ))
        );
        // The border carries no title: the summary is the status bar's.
        let term = draw_tabs(&mut results, 40, 6);
        let top: String = (0..40)
            .map(|x| term.backend().buffer()[(x, 0)].symbol().to_string())
            .collect();
        assert!(!top.contains(tr(Msg::PlanTitle)), "{top}");
    }

    #[test]
    fn stopped_summary_reads_like_the_output_entry() {
        init(Locale::PtBr);
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows(vec![vec![Value::Int(1)]; 500], false);
        rs.stopped = true;
        assert!(!rs.can_fetch_more());
        let (t, _) = summary_of(rs).unwrap();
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

    fn screen(term: &Terminal<TestBackend>) -> String {
        let h = term.backend().buffer().area.height;
        (0..h).map(|y| line(term, y)).collect::<Vec<_>>().join("\n")
    }

    fn select_tab(tabs: &mut ResultTabs, index: usize, sql: &str, v: &str) {
        tabs.start(index, sql.into());
        let t = tabs.current_mut().unwrap();
        t.rs = ResultSet::new(vec![col("v")]);
        t.rs.push_rows(vec![vec![Value::Text(v.into())]], true);
    }

    #[test]
    fn strip_only_with_several_results() {
        init(Locale::PtBr);
        let mut tabs = ResultTabs::default();
        select_tab(&mut tabs, 0, "select name\nfrom customers", "Ana");
        let s = screen(&draw_tabs(&mut tabs, 60, 8));
        assert!(!s.contains("#1"), "{s}");
        assert!(s.contains("Ana"), "{s}");
        select_tab(&mut tabs, 1, "select count(*) from n", "1200");
        let term = draw_tabs(&mut tabs, 60, 8);
        let s = screen(&term);
        assert!(s.contains("#1") && s.contains("#2"), "{s}");
        // One line per label, the SQL cut to 20 columns.
        assert!(line(&term, 1).contains("#1 select name from cu…"), "{s}");
        // The grid of the active (last) tab comes below the strip.
        assert!(s.contains("1200") && !s.contains("Ana"), "{s}");
        tabs.prev();
        let s = screen(&draw_tabs(&mut tabs, 60, 8));
        assert!(s.contains("Ana") && !s.contains("1200"), "{s}");
    }

    #[test]
    fn strip_keeps_active_tab_visible() {
        init(Locale::PtBr);
        let mut tabs = ResultTabs::default();
        for i in 0..12 {
            select_tab(&mut tabs, i, &format!("select {i} as long_name"), "v");
        }
        let s = screen(&draw_tabs(&mut tabs, 40, 8));
        assert!(s.contains("#12"), "{s}");
        tabs.next();
        let s = screen(&draw_tabs(&mut tabs, 40, 8));
        assert!(s.contains("#1 ") && !s.contains("#12"), "{s}");
    }

    /// The text and colors of `l`, one entry per character.
    fn cells(l: &Line<'_>) -> Vec<(char, Option<Color>)> {
        l.spans
            .iter()
            .flat_map(|s| s.content.chars().map(move |c| (c, s.style.fg)))
            .collect()
    }

    #[test]
    fn text_line_reads_only_up_to_the_edge_with_the_same_colors() {
        let t = Theme::default();
        let line = r#"  "k": "v", "n": 12.5, "t": true, "z": null"#;
        let whole = cells(&text_line(line, LineLook::Highlighted, 0, usize::MAX, &t));
        assert_eq!(whole.len(), line.len());
        // Any window shows the whole line's characters and colors, a word
        // cut by the right edge (`tr|ue`) included.
        for skip in 0..line.len() {
            for width in 1..line.len() - skip {
                let got = cells(&text_line(line, LineLook::Highlighted, skip, width, &t));
                assert_eq!(got, whole[skip..skip + width], "{skip} {width}");
            }
        }
        // A line of megabytes: only the window comes out.
        let huge = format!(r#"  "s": "{}", "t": true"#, "x".repeat(4 << 20));
        let got = cells(&text_line(&huge, LineLook::Highlighted, 2, 10, &t));
        let text: String = got.iter().map(|c| c.0).collect();
        assert_eq!(text, r#""s": "xxxx"#);
        assert_eq!(got[0].1, Some(t.string));
        let plain = cells(&text_line(&huge, LineLook::Plain(t.error), 0, 5, &t));
        assert_eq!(
            plain,
            [
                (' ', Some(t.error)),
                (' ', Some(t.error)),
                ('"', Some(t.error)),
                ('s', Some(t.error)),
                ('"', Some(t.error))
            ]
        );
        assert_eq!(width_up_to(&huge, 30), 30);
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
