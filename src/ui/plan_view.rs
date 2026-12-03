//! The Plan tab (design §6.5): the plan as a collapsible tree with its
//! numbers in columns, the most expensive node highlighted, or the raw text
//! of the plan. [`PlanView`] draws a [`PlanTab`] in the body of the result
//! panel.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::StatefulWidget;

use crate::i18n::{tr, trf, Msg};
use crate::plan::{PlanNode, PlanNote};
use crate::result::{fit, text_width, PlanTab};
use crate::ui::modal::TextViewState;
use crate::ui::theme::Theme;

/// Blank columns between two table columns.
const GAP: usize = 2;
/// Widest the object column is drawn.
const OBJECT_MAX: usize = 24;
/// Columns the operation always gets before another column is dropped.
const OPERATION_MIN: usize = 24;

/// Widget drawing a [`PlanTab`]. The scroll offsets of the tab are adjusted
/// while rendering so the cursor stays visible.
pub struct PlanView<'a> {
    /// Colors.
    pub theme: &'a Theme,
}

/// A number as shown in the plan: at most 2 decimals, `k` or `M` above
/// 10 thousand.
pub fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "-".into();
    }
    let (x, suffix) = if v.abs() >= 1e6 {
        (v / 1e6, "M")
    } else if v.abs() >= 1e4 {
        (v / 1e3, "k")
    } else {
        (v, "")
    };
    let mut s = format!("{x:.2}");
    if s.contains('.') {
        s.truncate(s.trim_end_matches('0').trim_end_matches('.').len());
    }
    if s == "-0" {
        s = "0".into();
    }
    s + suffix
}

/// The result panel's title for a plan tab: the mode and the database's
/// totals, e.g. `Plan · ANALYZE desfeito · plan 0.4 ms · exec 12.4 ms`.
pub fn title(tab: &PlanTab) -> String {
    let mode = if tab.plan.analyzed {
        Msg::PlanAnalyzed
    } else {
        Msg::PlanEstimated
    };
    let mut out = format!("{} · {}", tr(Msg::PlanTitle), tr(mode));
    for (ms, msg) in [
        (tab.plan.planning_ms, Msg::PlanPlanningMs),
        (tab.plan.execution_ms, Msg::PlanExecMs),
    ] {
        if let Some(ms) = ms {
            out.push_str(" · ");
            out.push_str(&trf(msg, &[("ms", &fmt_num(ms))]));
        }
    }
    out
}

/// The note lines of the plan, translated.
fn notes(tab: &PlanTab) -> String {
    tab.plan
        .notes
        .iter()
        .map(|n| {
            tr(match n {
                PlanNote::NoAnalyze => Msg::PlanNoteNoAnalyze,
                PlanNote::NoTree => Msg::PlanNoteNoTree,
                PlanNote::Unreadable => Msg::PlanNoteUnreadable,
            })
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Lines of the tree (or raw text) visible in a body `height` lines tall:
/// the note, the column header and the footer take theirs.
pub fn body_rows(height: usize, tab: &PlanTab) -> usize {
    let fixed = usize::from(!tab.plan.notes.is_empty()) + 1 + usize::from(!tab.raw);
    height.saturating_sub(fixed)
}

/// The text of the details of `node`: every attribute as `key: value`.
pub fn details_text(node: &PlanNode) -> String {
    if node.props.is_empty() {
        return tr(Msg::PlanNoProps).to_string();
    }
    node.props
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The details viewer of `node`: its operation (and object) as the title.
pub fn details_view(node: &PlanNode) -> TextViewState {
    let title = match &node.object {
        Some(o) => format!("{} · {o}", node.operation),
        None => node.operation.clone(),
    };
    TextViewState::new(title, details_text(node))
}

/// One column of the table: its header, a cell per visible row and its width.
struct Column {
    header: String,
    cells: Vec<String>,
    right: bool,
    width: usize,
}

impl Column {
    fn new(header: &str, cells: Vec<String>, right: bool, cap: usize) -> Self {
        let width = cells
            .iter()
            .map(|c| text_width(c))
            .chain([text_width(header)])
            .max()
            .unwrap_or(0)
            .min(cap);
        Column {
            header: header.to_string(),
            cells,
            right,
            width,
        }
    }
}

/// What the table shows for a visible node.
struct Cells {
    operation: String,
    object: String,
    cost: String,
    rows: String,
    loops: String,
    time: String,
    share: String,
    misestimated: bool,
}

fn cells_of(
    tab: &PlanTab,
    node: &PlanNode,
    depth: usize,
    has_children: bool,
    collapsed: bool,
) -> Cells {
    let marker = match (has_children, collapsed) {
        (false, _) => ' ',
        (true, false) => '▾',
        (true, true) => '▸',
    };
    let rows = match (node.est_rows, node.actual) {
        (est, Some(a)) => format!(
            "{} / {}",
            est.map_or_else(|| "-".to_string(), fmt_num),
            fmt_num(a.rows)
        ),
        (Some(est), None) => fmt_num(est),
        (None, None) => String::new(),
    };
    Cells {
        operation: format!("{}{marker} {}", "  ".repeat(depth), node.operation),
        object: node.object.clone().unwrap_or_default(),
        cost: node.cost.map(|c| fmt_num(c.total)).unwrap_or_default(),
        rows,
        loops: node.actual.map(|a| a.loops.to_string()).unwrap_or_default(),
        time: node
            .actual
            .and_then(|a| a.total_ms)
            .map(|ms| format!("{} ms", fmt_num(ms)))
            .unwrap_or_default(),
        share: tab
            .plan
            .share(node)
            .map(|s| format!("{:.0}%", s * 100.0))
            .unwrap_or_default(),
        misestimated: node.misestimated(),
    }
}

/// The columns drawn in `width` columns for `cells`, and the width of the
/// operation (the rest). When they do not fit, columns go in this order:
/// loops, object, cost; the operation always stays.
fn columns(tab: &PlanTab, cells: &[Cells], width: usize) -> (Vec<Column>, usize) {
    let any = |f: &dyn Fn(&Cells) -> bool| cells.iter().any(f);
    let col = |header: Msg, f: &dyn Fn(&Cells) -> &String, right: bool, cap: usize| {
        Column::new(
            tr(header),
            cells.iter().map(|c| f(c).clone()).collect(),
            right,
            cap,
        )
    };
    let analyzed = tab.plan.roots.iter().any(has_actual);
    let rows_header = if analyzed {
        Msg::PlanColRowsActual
    } else {
        Msg::PlanColRows
    };
    // Display order; a column without any value is not there at all.
    let mut shown: Vec<(&str, Option<Column>)> = vec![
        (
            "object",
            any(&|c| !c.object.is_empty())
                .then(|| col(Msg::PlanColObject, &|c| &c.object, false, OBJECT_MAX)),
        ),
        (
            "cost",
            any(&|c| !c.cost.is_empty())
                .then(|| col(Msg::PlanColCost, &|c| &c.cost, true, usize::MAX)),
        ),
        (
            "rows",
            any(&|c| !c.rows.is_empty()).then(|| col(rows_header, &|c| &c.rows, true, usize::MAX)),
        ),
        (
            "loops",
            any(&|c| c.loops.parse::<u64>().is_ok_and(|n| n > 1))
                .then(|| col(Msg::PlanColLoops, &|c| &c.loops, true, usize::MAX)),
        ),
        (
            "time",
            any(&|c| !c.time.is_empty())
                .then(|| col(Msg::PlanColTime, &|c| &c.time, true, usize::MAX)),
        ),
        (
            "share",
            any(&|c| !c.share.is_empty())
                .then(|| col(Msg::PlanColShare, &|c| &c.share, true, usize::MAX)),
        ),
    ];
    let operation_width = cells
        .iter()
        .map(|c| text_width(&c.operation))
        .chain([text_width(tr(Msg::PlanColOperation))])
        .max()
        .unwrap_or(0);
    let need = operation_width.clamp(1, OPERATION_MIN);
    let used = |shown: &[(&str, Option<Column>)]| -> usize {
        shown
            .iter()
            .filter_map(|(_, c)| c.as_ref())
            .map(|c| GAP + c.width)
            .sum()
    };
    for name in ["loops", "object", "cost"] {
        if need + used(&shown) <= width {
            break;
        }
        if let Some(slot) = shown.iter_mut().find(|(n, _)| *n == name) {
            slot.1 = None;
        }
    }
    let used = used(&shown);
    let columns: Vec<Column> = shown.into_iter().filter_map(|(_, c)| c).collect();
    (columns, width.saturating_sub(used).max(1))
}

/// Whether `node` or a descendant has measured numbers.
fn has_actual(node: &PlanNode) -> bool {
    node.actual.is_some() || node.children.iter().any(has_actual)
}

/// Draws `text` at `(x, y)` in `width` columns: cut with `…` when too long,
/// padded to the left when `right`.
fn put(buf: &mut Buffer, x: u16, y: u16, text: &str, width: usize, right: bool, style: Style) {
    if width == 0 {
        return;
    }
    let shown = if right {
        let w = text_width(text);
        if w >= width {
            fit(text, width as u16)
        } else {
            format!("{}{text}", " ".repeat(width - w))
        }
    } else {
        fit(text, width as u16)
    };
    buf.set_stringn(x, y, shown, width, style);
}

impl StatefulWidget for PlanView<'_> {
    type State = PlanTab;

    fn render(self, area: Rect, buf: &mut Buffer, tab: &mut PlanTab) {
        let t = self.theme;
        if area.width == 0 || area.height == 0 {
            return;
        }
        let width = usize::from(area.width);
        let mut top = area.y;
        let end = area.y + area.height;
        let note = notes(tab);
        if !note.is_empty() {
            buf.set_stringn(area.x, top, note, width, Style::default().fg(t.warning));
            top += 1;
        }
        // The footer takes the last line when there is room for it.
        let footer = end > top + 1;
        if footer {
            buf.set_stringn(
                area.x,
                end - 1,
                tr(Msg::PlanFooter),
                width,
                Style::default().fg(t.dim),
            );
        }
        let body_end = if footer { end - 1 } else { end };
        if top >= body_end {
            return;
        }
        let body = Rect::new(area.x, top, area.width, body_end - top);
        if tab.raw {
            draw_raw(tab, body, buf, t);
        } else {
            draw_tree(tab, body, buf, t);
        }
    }
}

/// The raw text, from `raw_scroll`.
fn draw_raw(tab: &mut PlanTab, body: Rect, buf: &mut Buffer, t: &Theme) {
    let text = tab.raw_text();
    if tab.plan.raw.text.trim().is_empty() {
        buf.set_stringn(
            body.x,
            body.y,
            tr(Msg::PlanEmpty),
            usize::from(body.width),
            Style::default().fg(t.dim),
        );
        return;
    }
    let lines: Vec<&str> = text.lines().collect();
    let height = usize::from(body.height);
    tab.raw_scroll = tab.raw_scroll.min(lines.len().saturating_sub(height));
    for (i, line) in lines.iter().skip(tab.raw_scroll).take(height).enumerate() {
        buf.set_stringn(
            body.x,
            body.y + i as u16,
            line.replace('\t', "  "),
            usize::from(body.width),
            Style::default().fg(t.text),
        );
    }
}

/// The header and the visible rows of the tree.
fn draw_tree(tab: &mut PlanTab, body: Rect, buf: &mut Buffer, t: &Theme) {
    let rows = tab.rows();
    tab.cursor = tab.cursor.min(rows.len().saturating_sub(1));
    // The header takes the first line; the rest shows nodes.
    let height = usize::from(body.height).saturating_sub(1);
    if height == 0 {
        return;
    }
    if tab.cursor < tab.scroll {
        tab.scroll = tab.cursor;
    } else if tab.cursor >= tab.scroll + height {
        tab.scroll = tab.cursor + 1 - height;
    }
    tab.scroll = tab.scroll.min(rows.len().saturating_sub(height));
    let hottest = tab.plan.hottest();
    let visible: Vec<_> = rows
        .iter()
        .enumerate()
        .skip(tab.scroll)
        .take(height)
        .collect();
    let cells: Vec<Cells> = visible
        .iter()
        .filter_map(|(_, r)| {
            let node = tab.plan.node(&r.path)?;
            Some(cells_of(tab, node, r.depth, r.has_children, r.collapsed))
        })
        .collect();
    // Widths from the visible rows only: the table never changes width
    // while scrolling much, and a long plan costs nothing extra.
    let (columns, operation_width) = columns(tab, &cells, usize::from(body.width));
    let draw_line = |buf: &mut Buffer,
                     y: u16,
                     style: Style,
                     op: &str,
                     cell: &dyn Fn(usize) -> (String, Style)| {
        buf.set_style(Rect::new(body.x, y, body.width, 1), style);
        put(buf, body.x, y, op, operation_width, false, style);
        let mut x = usize::from(body.x) + operation_width;
        for (i, c) in columns.iter().enumerate() {
            x += GAP;
            let (text, cell_style) = cell(i);
            put(buf, x as u16, y, &text, c.width, c.right, cell_style);
            x += c.width;
        }
    };
    let head = Style::default().fg(t.text).add_modifier(Modifier::BOLD);
    draw_line(buf, body.y, head, tr(Msg::PlanColOperation), &|i| {
        (columns[i].header.clone(), head)
    });
    for (n, ((index, row), cell)) in visible.iter().zip(&cells).enumerate() {
        let y = body.y + 1 + n as u16;
        let is_hottest = hottest.as_deref() == Some(row.path.as_slice());
        let mut style = Style::default().fg(t.text);
        if is_hottest {
            style = style.bg(t.selection_bg);
        }
        if *index == tab.cursor {
            style = if is_hottest {
                style.add_modifier(Modifier::BOLD | Modifier::REVERSED)
            } else {
                style.bg(t.cursor_line_bg).add_modifier(Modifier::BOLD)
            };
        }
        let rows_column = columns
            .iter()
            .position(|c| c.header.starts_with(tr(Msg::PlanColRows)));
        draw_line(buf, y, style, &cell.operation, &|i| {
            let text = columns[i].cells.get(n).cloned().unwrap_or_default();
            // A misestimated node: its row counts are the warning.
            if cell.misestimated && Some(i) == rows_column {
                (text, style.fg(t.warning))
            } else {
                (text, style)
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{init, Locale};
    use crate::plan::{Actual, Cost, Plan, PlanFormat, RawPlan};
    use crate::ui::modal::{Modal, ModalView};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn node(op: &str, object: Option<&str>) -> PlanNode {
        PlanNode {
            operation: op.into(),
            object: object.map(str::to_string),
            cost: None,
            est_rows: None,
            actual: None,
            props: Vec::new(),
            children: Vec::new(),
        }
    }

    fn est(mut n: PlanNode, cost: f64, rows: f64) -> PlanNode {
        n.cost = Some(Cost {
            startup: None,
            total: cost,
        });
        n.est_rows = Some(rows);
        n
    }

    fn measured(mut n: PlanNode, rows: f64, loops: u64, ms: f64) -> PlanNode {
        n.actual = Some(Actual {
            rows,
            loops,
            total_ms: Some(ms),
        });
        n
    }

    fn with(mut n: PlanNode, children: Vec<PlanNode>) -> PlanNode {
        n.children = children;
        n
    }

    fn plan(roots: Vec<PlanNode>, analyzed: bool) -> Plan {
        Plan {
            roots,
            analyzed,
            planning_ms: analyzed.then_some(0.4),
            execution_ms: analyzed.then_some(12.4),
            raw: RawPlan {
                format: PlanFormat::MysqlTree,
                text: "-> Sort  (cost=45.2 rows=120)\n    -> Seq Scan on orders".into(),
                analyzed,
                notes: Vec::new(),
            },
            notes: Vec::new(),
        }
    }

    /// The plan of the design's drawing (§6.5), PostgreSQL with ANALYZE.
    fn analyzed_plan() -> Plan {
        let scan = measured(
            est(node("Seq Scan", Some("orders o")), 20.0, 800.0),
            9871.0,
            1,
            9.1,
        );
        let hash = measured(est(node("Hash", None), 12.0, 50.0), 50.0, 1, 0.1);
        let join = measured(
            est(node("Hash Join (Inner)", None), 40.1, 120.0),
            118.0,
            1,
            12.0,
        );
        let sort = measured(est(node("Sort", None), 45.2, 120.0), 118.0, 1, 12.4);
        plan(vec![with(sort, vec![with(join, vec![scan, hash])])], true)
    }

    /// An estimated plan, with wide numbers.
    fn estimated_plan() -> Plan {
        let scan = est(node("Index Scan", Some("customers c")), 8.27, 15234.0);
        let seq = est(node("Seq Scan", Some("orders o")), 1520.5, 2_400_000.0);
        let join = est(node("Nested Loop", None), 1535.25, 120.0);
        plan(vec![with(join, vec![seq, scan])], false)
    }

    fn draw(tab: &mut PlanTab, w: u16, h: u16) -> Terminal<TestBackend> {
        let theme = Theme::default();
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            use ratatui::widgets::{Block, Borders, Widget};
            let block = Block::default()
                .borders(Borders::ALL)
                .title(format!(" {} ", title(tab)));
            let inner = block.inner(f.area());
            block.render(f.area(), f.buffer_mut());
            PlanView { theme: &theme }.render(inner, f.buffer_mut(), tab);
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
    fn numbers_have_two_decimals_and_k_m_above_ten_thousand() {
        let cases = [
            (0.0, "0"),
            (45.2, "45.2"),
            (20.0, "20"),
            (0.456, "0.46"),
            (9871.0, "9871"),
            (9999.99, "9999.99"),
            (10_000.0, "10k"),
            (15_234.0, "15.23k"),
            (2_400_000.0, "2.4M"),
            (-3.5, "-3.5"),
            (f64::NAN, "-"),
        ];
        for (v, want) in cases {
            assert_eq!(fmt_num(v), want, "{v}");
        }
    }

    #[test]
    fn title_shows_mode_and_totals() {
        init(Locale::PtBr);
        let tab = PlanTab::new(analyzed_plan());
        assert_eq!(
            title(&tab),
            "Plan · ANALYZE desfeito · plan 0.4 ms · exec 12.4 ms"
        );
        let tab = PlanTab::new(estimated_plan());
        assert_eq!(title(&tab), "Plan · estimado");
    }

    #[test]
    fn analyzed_80() {
        init(Locale::PtBr);
        let mut tab = PlanTab::new(analyzed_plan());
        let term = draw(&mut tab, 80, 9);
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn analyzed_120() {
        init(Locale::PtBr);
        let mut plan = analyzed_plan();
        // A node that ran three times shows the loops column.
        let join = &mut plan.roots[0].children[0];
        join.children[1].actual.as_mut().unwrap().loops = 3;
        let mut tab = PlanTab::new(plan);
        tab.cursor = 2;
        let term = draw(&mut tab, 120, 9);
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn estimated_80() {
        init(Locale::PtBr);
        let mut tab = PlanTab::new(estimated_plan());
        let term = draw(&mut tab, 80, 8);
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn unreadable_raw() {
        init(Locale::PtBr);
        let mut plan = plan(Vec::new(), false);
        plan.raw.format = PlanFormat::PostgresJson;
        plan.raw.text = r#"{"weird":[1,2]}"#.into();
        plan.notes = vec![PlanNote::Unreadable];
        let mut tab = PlanTab::new(plan);
        assert!(tab.raw);
        let term = draw(&mut tab, 80, 9);
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn details_modal() {
        init(Locale::PtBr);
        let mut n = est(node("Seq Scan", Some("orders o")), 20.0, 1000.0);
        n.props = vec![
            (
                "Filter".into(),
                "((status = 'paid'::text) AND (created_at > (now() - '7 days'::interval)))".into(),
            ),
            ("Rows Removed by Filter".into(), "5120".into()),
            ("Parallel Aware".into(), "false".into()),
        ];
        let modal = Modal::TextView(details_view(&n));
        let theme = Theme::default();
        let mut term = Terminal::new(TestBackend::new(60, 14)).unwrap();
        term.draw(|f| {
            f.render_widget(
                ModalView {
                    modal: &modal,
                    connections: &[],
                    theme: &theme,
                },
                f.area(),
            )
        })
        .unwrap();
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn empty_plan_says_so_and_a_node_without_props_says_so() {
        init(Locale::PtBr);
        let mut p = plan(Vec::new(), false);
        p.raw.format = PlanFormat::SqliteRows;
        p.raw.text = String::new();
        let mut tab = PlanTab::new(p);
        let term = draw(&mut tab, 60, 5);
        assert!(
            line(&term, 1).contains(tr(Msg::PlanEmpty)),
            "{}",
            line(&term, 1)
        );
        assert_eq!(details_text(&node("x", None)), tr(Msg::PlanNoProps));
    }

    #[test]
    fn columns_drop_loops_then_object_then_cost() {
        init(Locale::PtBr);
        let mut plan = analyzed_plan();
        plan.roots[0].children[0].children[1]
            .actual
            .as_mut()
            .unwrap()
            .loops = 3;
        let tab = PlanTab::new(plan);
        let cells: Vec<Cells> = tab
            .rows()
            .iter()
            .map(|r| {
                cells_of(
                    &tab,
                    tab.plan.node(&r.path).unwrap(),
                    r.depth,
                    r.has_children,
                    r.collapsed,
                )
            })
            .collect();
        let names = |w: usize| -> Vec<String> {
            columns(&tab, &cells, w)
                .0
                .iter()
                .map(|c| c.header.clone())
                .collect()
        };
        let has = |w: usize, m: Msg| names(w).iter().any(|h| h == tr(m));
        assert!(
            has(120, Msg::PlanColLoops)
                && has(120, Msg::PlanColObject)
                && has(120, Msg::PlanColCost)
        );
        let narrowest = |m: Msg| (1..=120).find(|&w| has(w, m)).unwrap();
        let (l, o, c) = (
            narrowest(Msg::PlanColLoops),
            narrowest(Msg::PlanColObject),
            narrowest(Msg::PlanColCost),
        );
        assert!(
            l > o && o > c,
            "widths that keep loops {l}, object {o}, cost {c}"
        );
        // The rest stays down to the narrowest panel.
        for w in [1, 10, 30] {
            let (cols, op) = columns(&tab, &cells, w);
            assert!(op >= 1);
            assert!(cols.iter().all(|c| c.header != tr(Msg::PlanColLoops)));
        }
    }

    #[test]
    fn hottest_row_is_highlighted_across_and_misestimate_is_a_warning() {
        init(Locale::PtBr);
        let theme = Theme::default();
        let mut tab = PlanTab::new(analyzed_plan());
        let term = draw(&mut tab, 80, 9);
        let buf = term.backend().buffer();
        // Rows: header at y=1, Sort 2, Hash Join 3, Seq Scan 4 (hottest), Hash 5.
        let seq = 4;
        assert!(line(&term, seq).contains("Seq Scan"));
        for x in 1..79 {
            assert_eq!(buf[(x, seq)].bg, theme.selection_bg, "x={x}");
        }
        for y in [3, 5] {
            assert_ne!(buf[(10, y)].bg, theme.selection_bg);
        }
        // The cursor (on Sort) has its own background.
        assert_eq!(buf[(10, 2)].bg, theme.cursor_line_bg);
        // The rows cell of the hottest node is a warning (800 vs 9871).
        let text = line(&term, seq);
        let at = text.find("800 / 9871").expect("est / actual");
        let col = unicode_width::UnicodeWidthStr::width(&text[..at]) as u16;
        assert_eq!(buf[(col, seq)].fg, theme.warning);
        assert_eq!(buf[(col, 3)].fg, theme.text);
    }

    #[test]
    fn wrapper_without_share_has_no_percentage_and_never_panics_on_odd_sizes() {
        init(Locale::PtBr);
        // A node without time or cost: no bar, no 0%.
        let wrapper = node("union", None);
        let child = measured(est(node("Table scan", Some("t")), 1.0, 5.0), 5.0, 1, 2.0);
        let mut p = plan(vec![with(wrapper, vec![child])], true);
        p.roots[0].actual = None;
        let mut tab = PlanTab::new(p);
        let term = draw(&mut tab, 80, 8);
        let union = (0..8)
            .map(|y| line(&term, y))
            .find(|l| l.contains("union"))
            .unwrap();
        assert!(!union.contains('%'), "{union}");
        for (w, h) in [(0, 0), (1, 1), (4, 3), (10, 2), (30, 4), (200, 1)] {
            let mut tab = PlanTab::new(analyzed_plan());
            let _ = draw(&mut tab, w, h);
            tab.toggle_raw();
            let _ = draw(&mut tab, w, h);
        }
    }

    #[test]
    fn scroll_follows_the_cursor_and_raw_scrolls() {
        init(Locale::PtBr);
        let mut tab = PlanTab::new(analyzed_plan());
        tab.cursor = 3;
        let term = draw(&mut tab, 80, 6);
        // Body: header + 2 rows.
        assert_eq!(body_rows(3, &tab), 1);
        assert!(line(&term, 3).contains("Hash"), "{}", line(&term, 3));
        assert_eq!(tab.scroll, 2);
        tab.toggle_raw();
        tab.raw_scroll = 1;
        let term = draw(&mut tab, 80, 4);
        assert!(
            line(&term, 1).contains("Seq Scan on orders"),
            "{}",
            line(&term, 1)
        );
    }
}
