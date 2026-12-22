//! The Plan tab (design §6.5): the plan as a collapsible tree with its
//! numbers in columns, the most expensive node highlighted, or the raw text
//! of the plan. [`PlanView`] draws a [`PlanTab`] in the body of the result
//! panel.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::StatefulWidget;
use unicode_width::UnicodeWidthChar;

use crate::app::keys::{Action, Bindings};
use crate::i18n::{tr, trf, Msg};
use crate::plan::{PlanNode, PlanNote, Shares};
use crate::result::{fit, text_width, PlanTab};
use crate::ui::hit::{HitMap, Target};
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
    /// The key bindings (the footer names the plan's keys).
    pub bindings: &'a Bindings,
    /// Where the node rows register their mouse targets, when asked to.
    pub hits: Option<&'a mut HitMap>,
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
/// The mode says whether the statement ran: an ANALYZE whose tree has no
/// measured numbers (MariaDB's `INSERT ... VALUES`) still ran. An ANALYZE
/// says it was undone only when the statement writes
/// ([`PlanTab::writes`]): a query has nothing to undo.
pub fn title(tab: &PlanTab) -> String {
    let mode = if !(tab.plan.analyzed || tab.plan.raw.analyzed) {
        Msg::PlanEstimated
    } else if tab.writes {
        Msg::PlanAnalyzed
    } else {
        Msg::PlanAnalyzedRead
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
                PlanNote::OutsideTx => Msg::MongoExplainOutsideTx,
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

/// Which value a table column shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Object,
    Cost,
    Rows,
    Loops,
    Time,
    Share,
}

/// One column of the table: what it shows, its header and its width.
struct Column {
    kind: Kind,
    header: String,
    right: bool,
    width: usize,
}

impl Column {
    /// A column of `kind`, as wide as the widest of its header and its
    /// cell in every one of `cells`, up to `cap`.
    fn new(header: &str, kind: Kind, cells: &[Cells], right: bool, cap: usize) -> Self {
        let width = cells
            .iter()
            .map(|c| text_width(c.text(kind)))
            .chain([text_width(header)])
            .max()
            .unwrap_or(0)
            .min(cap);
        Column {
            kind,
            header: header.to_string(),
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

impl Cells {
    /// The text of the cell of column `kind`.
    fn text(&self, kind: Kind) -> &str {
        match kind {
            Kind::Object => &self.object,
            Kind::Cost => &self.cost,
            Kind::Rows => &self.rows,
            Kind::Loops => &self.loops,
            Kind::Time => &self.time,
            Kind::Share => &self.share,
        }
    }
}

/// The cells of every node of the plan, collapsed or not, in tree order:
/// the columns and their widths come from all of them, so the table does not
/// reflow while the tree scrolls or folds.
fn all_cells(tab: &PlanTab, shares: Shares) -> Vec<Cells> {
    fn walk(shares: Shares, nodes: &[PlanNode], depth: usize, out: &mut Vec<Cells>) {
        for node in nodes {
            out.push(cells_of(
                shares,
                node,
                depth,
                !node.children.is_empty(),
                false,
            ));
            walk(shares, &node.children, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(shares, &tab.plan.roots, 0, &mut out);
    out
}

fn cells_of(
    shares: Shares,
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
        share: shares
            .of(node)
            .map(|s| format!("{:.0}%", s * 100.0))
            .unwrap_or_default(),
        misestimated: node.misestimated(),
    }
}

/// The columns drawn in `width` columns for `cells` (those of every node of
/// the plan, see [`all_cells`]), and the width of the operation (the rest).
/// When they do not fit, columns go in this order: loops, object, cost; the
/// operation always stays.
fn columns(tab: &PlanTab, cells: &[Cells], width: usize) -> (Vec<Column>, usize) {
    let analyzed = tab.plan.roots.iter().any(has_actual);
    let rows_header = if analyzed {
        Msg::PlanColRowsActual
    } else {
        Msg::PlanColRows
    };
    let wanted = |kind: Kind| match kind {
        // Only worth a column when some node ran more than once.
        Kind::Loops => cells
            .iter()
            .any(|c| c.loops.parse::<u64>().is_ok_and(|n| n > 1)),
        _ => cells.iter().any(|c| !c.text(kind).is_empty()),
    };
    // Display order; a column without any value is not there at all.
    let mut shown: Vec<Option<Column>> = [
        (Kind::Object, Msg::PlanColObject, false, OBJECT_MAX),
        (Kind::Cost, Msg::PlanColCost, true, usize::MAX),
        (Kind::Rows, rows_header, true, usize::MAX),
        (Kind::Loops, Msg::PlanColLoops, true, usize::MAX),
        (Kind::Time, Msg::PlanColTime, true, usize::MAX),
        (Kind::Share, Msg::PlanColShare, true, usize::MAX),
    ]
    .into_iter()
    .map(|(kind, header, right, cap)| {
        wanted(kind).then(|| Column::new(tr(header), kind, cells, right, cap))
    })
    .collect();
    let operation_width = cells
        .iter()
        .map(|c| text_width(&c.operation))
        .chain([text_width(tr(Msg::PlanColOperation))])
        .max()
        .unwrap_or(0);
    let need = operation_width.clamp(1, OPERATION_MIN);
    let used =
        |shown: &[Option<Column>]| -> usize { shown.iter().flatten().map(|c| GAP + c.width).sum() };
    for drop in [Kind::Loops, Kind::Object, Kind::Cost] {
        if need + used(&shown) <= width {
            break;
        }
        if let Some(slot) = shown
            .iter_mut()
            .find(|c| c.as_ref().is_some_and(|c| c.kind == drop))
        {
            *slot = None;
        }
    }
    let used = used(&shown);
    let columns: Vec<Column> = shown.into_iter().flatten().collect();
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

impl PlanView<'_> {
    /// The keys under the plan, with the effective bindings (`[r] text
    /// [v] details [y] copy` by default; only the copy for a plan without
    /// a tree).
    fn footer(&self, raw_only: bool) -> String {
        let key = |a: Action| match self.bindings.keys_label(a) {
            Some(_) => format!("[{}]", self.bindings.key_hint(a)),
            None => "[-]".to_string(),
        };
        let copy = key(Action::PlanCopyRaw);
        if raw_only {
            trf(Msg::PlanFooterRaw, &[("copy", &copy)])
        } else {
            trf(
                Msg::PlanFooter,
                &[
                    ("raw", &key(Action::PlanRaw)),
                    ("details", &key(Action::PlanDetails)),
                    ("copy", &copy),
                ],
            )
        }
    }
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
                self.footer(tab.plan.roots.is_empty()),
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
            draw_tree(tab, body, buf, t, self.hits);
        }
    }
}

/// The raw text, from `raw_scroll`.
fn draw_raw(tab: &mut PlanTab, body: Rect, buf: &mut Buffer, t: &Theme) {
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
    let height = usize::from(body.height);
    let width = usize::from(body.width);
    tab.set_raw_width(width);
    let lines: Vec<&str> = tab.raw_text().lines().collect();
    let scroll = tab.raw_scroll.min(lines.len().saturating_sub(height));
    // The last column of the longest line can be the last one shown.
    let longest = lines.iter().map(|l| text_width(l)).max().unwrap_or(0);
    let hscroll = tab.raw_hscroll.min(longest.saturating_sub(width));
    for (i, line) in lines.iter().skip(scroll).take(height).enumerate() {
        buf.set_stringn(
            body.x,
            body.y + i as u16,
            skip_columns(line, hscroll),
            width,
            Style::default().fg(t.text),
        );
    }
    tab.raw_scroll = scroll;
    tab.raw_hscroll = hscroll;
}

/// `line` without its first `skip` display columns (tabs as two spaces). A
/// wide character cut by the edge leaves a blank in its place.
fn skip_columns(line: &str, skip: usize) -> String {
    let mut out = String::new();
    let mut at = 0;
    for c in line.replace('\t', "  ").chars() {
        let w = c.width().unwrap_or(0);
        if at >= skip {
            out.push(c);
        } else if at + w > skip {
            out.extend(std::iter::repeat_n(' ', at + w - skip));
        }
        at += w;
    }
    out
}

/// The header and the visible rows of the tree.
fn draw_tree(
    tab: &mut PlanTab,
    body: Rect,
    buf: &mut Buffer,
    t: &Theme,
    mut hits: Option<&mut HitMap>,
) {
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
    let shares = tab.plan.shares();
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
            Some(cells_of(shares, node, r.depth, r.has_children, r.collapsed))
        })
        .collect();
    // Widths and columns from every node of the plan, not only those in
    // view: the table does not reflow while scrolling or folding.
    let (columns, operation_width) = columns(tab, &all_cells(tab, shares), usize::from(body.width));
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
        draw_line(buf, y, style, &cell.operation, &|i| {
            let kind = columns[i].kind;
            let text = cell.text(kind).to_string();
            // A misestimated node: its row counts are the warning.
            if cell.misestimated && kind == Kind::Rows {
                (text, style.fg(t.warning))
            } else {
                (text, style)
            }
        });
        if let Some(hits) = hits.as_deref_mut() {
            hits.push(Rect::new(body.x, y, body.width, 1), Target::PlanRow(*index));
            if row.has_children {
                let x = body
                    .x
                    .saturating_add(u16::try_from(row.depth * 2).unwrap_or(0));
                let marker = Rect::new(x, y, 2, 1).intersection(body);
                hits.push(marker, Target::PlanMarker(*index));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{init, Locale};
    use crate::plan::{Actual, Cost, Plan, PlanFormat, RawPlan};
    use crate::ui::modal::{Modal, ModalView};
    use crossterm::event::{KeyCode, KeyEvent};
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
            PlanView {
                theme: &theme,
                bindings: &Bindings::defaults(),
                hits: None,
            }
            .render(inner, f.buffer_mut(), tab);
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
        assert_eq!(title(&tab), "Plan · ANALYZE · plan 0.4 ms · exec 12.4 ms");
        let tab = PlanTab::new(estimated_plan());
        assert_eq!(title(&tab), "Plan · estimado");
        // The statement ran (ANALYZE) but the tree has no measured
        // numbers, as MariaDB's ANALYZE of `INSERT ... VALUES`: the title
        // still says it ran.
        let mut plan = estimated_plan();
        plan.raw.analyzed = true;
        let mut tab = PlanTab::new(plan);
        tab.writes = true;
        assert_eq!(title(&tab), "Plan · ANALYZE desfeito");
    }

    #[test]
    fn analyze_title_by_write() {
        init(Locale::PtBr);
        let mode = |plan: Plan, writes: bool| {
            let mut tab = PlanTab::new(plan);
            tab.writes = writes;
            title(&tab)
        };
        let totals = " · plan 0.4 ms · exec 12.4 ms";
        // A query ran and nothing was written: plainly ANALYZE.
        assert_eq!(
            mode(analyzed_plan(), false),
            format!("Plan · ANALYZE{totals}")
        );
        // A statement that writes ran and was undone.
        assert_eq!(
            mode(analyzed_plan(), true),
            format!("Plan · ANALYZE desfeito{totals}")
        );
        // An estimate ran nothing, whatever the statement.
        for writes in [false, true] {
            assert_eq!(mode(estimated_plan(), writes), "Plan · estimado");
        }
    }

    #[test]
    fn raw_hscroll_clamp() {
        init(Locale::PtBr);
        let mut p = plan(Vec::new(), false);
        p.raw.text = format!("head\n{}END", "z".repeat(57));
        let mut tab = PlanTab::new(p);
        let width = 30;
        let _ = draw(&mut tab, width + 2, 5);
        // Presses without a frame in between stop where the end of the
        // longest line meets the panel's right edge.
        for _ in 0..40 {
            tab.expand();
        }
        assert_eq!(tab.raw_hscroll, 60 - usize::from(width));
        // So one press back is a visible step.
        tab.collapse();
        assert_eq!(tab.raw_hscroll, 60 - usize::from(width) - 4);
        // A line narrower than the panel never scrolls.
        let mut p = plan(Vec::new(), false);
        p.raw.text = "short".into();
        let mut tab = PlanTab::new(p);
        let _ = draw(&mut tab, width + 2, 5);
        tab.expand();
        assert_eq!(tab.raw_hscroll, 0);
    }

    #[test]
    fn footer_names_the_effective_keys() {
        let keys: toml::Table = "[keys.plan]\nraw = \"t\"\ncopy_raw = []".parse().unwrap();
        let (bindings, w) = Bindings::build(
            &crate::config::keys::KeySettings::from_value(&keys["keys"]),
            crate::config::settings::Keymap::Standard,
        );
        assert!(w.is_empty(), "{w:?}");
        let theme = Theme::default();
        let view = PlanView {
            theme: &theme,
            bindings: &bindings,
            hits: None,
        };
        assert_eq!(
            view.footer(false),
            trf(
                Msg::PlanFooter,
                &[("raw", &"[t]"), ("details", &"[v]"), ("copy", &"[-]")]
            )
        );
        assert_eq!(
            view.footer(true),
            trf(Msg::PlanFooterRaw, &[("copy", &"[-]")])
        );
        let defaults = Bindings::defaults();
        let view = PlanView {
            theme: &theme,
            bindings: &defaults,
            hits: None,
        };
        assert_eq!(
            view.footer(true),
            trf(Msg::PlanFooterRaw, &[("copy", &"[y]")])
        );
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
                    bindings: &Bindings::defaults(),
                    buttons: false,
                    icons: crate::ui::icons::IconSet::default(),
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
        let cells = all_cells(&tab, tab.plan.shares());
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

    #[test]
    fn analyzed_60_drops_columns() {
        init(Locale::PtBr);
        let mut plan = analyzed_plan();
        plan.roots[0].children[0].children[1]
            .actual
            .as_mut()
            .unwrap()
            .loops = 3;
        let mut tab = PlanTab::new(plan);
        let term = draw(&mut tab, 60, 9);
        let header = line(&term, 1);
        assert!(!header.contains(tr(Msg::PlanColLoops)), "{header}");
        assert!(!header.contains(tr(Msg::PlanColObject)), "{header}");
        assert!(header.contains(tr(Msg::PlanColTime)), "{header}");
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn estimated_tree_with_a_no_analyze_note() {
        init(Locale::PtBr);
        let mut p = estimated_plan();
        p.notes = vec![PlanNote::NoAnalyze];
        let mut tab = PlanTab::new(p);
        let term = draw(&mut tab, 80, 8);
        assert!(line(&term, 1).contains(tr(Msg::PlanNoteNoAnalyze)));
        assert!(line(&term, 2).contains(tr(Msg::PlanColOperation)));
        assert!(line(&term, 3).contains("Nested Loop"));
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn columns_do_not_reflow_while_scrolling_or_folding() {
        init(Locale::PtBr);
        // Only the last node has loops and a wide object.
        let mut plan = analyzed_plan();
        let hash = &mut plan.roots[0].children[0].children[1];
        hash.actual.as_mut().unwrap().loops = 3;
        hash.object = Some("a_rather_long_table_name".into());
        let header = |tab: &mut PlanTab| {
            let term = draw(tab, 120, 5);
            line(&term, 1)
        };
        let mut tab = PlanTab::new(plan);
        let first = header(&mut tab);
        assert!(first.contains(tr(Msg::PlanColLoops)), "{first}");
        // Scrolled to the last node, or with its branch folded: same table.
        tab.cursor = 3;
        assert_eq!(header(&mut tab), first);
        tab.cursor = 1;
        tab.collapsed.insert(vec![0, 0]);
        assert_eq!(header(&mut tab), first);
    }

    #[test]
    fn a_long_raw_line_is_readable_by_scrolling_sideways() {
        init(Locale::PtBr);
        // 'é' is narrow, '界' takes two columns; the line is 60 columns.
        let text = format!("head\n{}界{}END", "é".repeat(30), "z".repeat(25));
        let mut p = plan(Vec::new(), false);
        p.raw.text = text;
        let mut tab = PlanTab::new(p);
        assert!(tab.raw);
        let width = 30;
        let row = |tab: &mut PlanTab| {
            let term = draw(tab, width + 2, 5);
            line(&term, 2).trim_matches('│').trim_end().to_string()
        };
        // Cut at the panel's edge at first.
        assert!(!row(&mut tab).contains("END"));
        let mut seen = vec![row(&mut tab)];
        for _ in 0..30 {
            tab.expand();
            seen.push(row(&mut tab));
        }
        // The end of the line is reached, and it is the clamp: more presses
        // change nothing.
        let last = seen.last().unwrap().clone();
        assert!(last.ends_with("END"), "{last}");
        assert_eq!(tab.raw_hscroll, 60 - usize::from(width));
        tab.expand();
        assert_eq!(row(&mut tab), last);
        // The wide character is never split: it shows whole or not at all,
        // and every column of the line is seen at some point.
        let all = seen.concat();
        assert!(all.contains('界'));
        assert!(!all.contains('\u{fffd}'));
        // Back to the left edge.
        for _ in 0..30 {
            tab.collapse();
            let _ = row(&mut tab);
        }
        assert_eq!(tab.raw_hscroll, 0);
        assert!(row(&mut tab).starts_with('é'));
    }

    #[test]
    fn skip_columns_blanks_a_cut_wide_character() {
        assert_eq!(skip_columns("ab界cd", 0), "ab界cd");
        assert_eq!(skip_columns("ab界cd", 2), "界cd");
        assert_eq!(skip_columns("ab界cd", 3), " cd");
        assert_eq!(skip_columns("ab界cd", 4), "cd");
        assert_eq!(skip_columns("ab", 9), "");
        assert_eq!(skip_columns("a\tb", 1), "  b");
    }

    /// As many levels as the longest pipeline of MongoDB: nothing here
    /// recurses too deep.
    #[test]
    fn a_very_deep_plan_is_drawn() {
        let stage = r#"{"$skip": 1, "nReturned": 1, "executionTimeMillisEstimate": 1}"#;
        let plan = crate::plan::parse(RawPlan {
            format: PlanFormat::MongoJson,
            text: format!("{{\"stages\": [{}]}}", vec![stage; 1000].join(",")),
            analyzed: true,
            notes: Vec::new(),
        });
        let mut tab = PlanTab::new(plan);
        let term = draw(&mut tab, 80, 10);
        assert!(term.backend().to_string().contains("$skip"));
        tab.end();
        draw(&mut tab, 80, 10);
        assert_eq!(tab.cursor, 999);
    }

    /// Drawing is linear in the nodes: with the square of them this takes
    /// minutes, not a fraction of a second.
    #[test]
    fn a_plan_with_many_nodes_is_drawn_in_time() {
        let scans = vec![measured(node("IXSCAN", None), 1.0, 1, 1.0); 30_000];
        let or = measured(node("OR", None), 1.0, 1, 60_000.0);
        let mut tab = PlanTab::new(plan(vec![with(or, scans)], true));
        let started = std::time::Instant::now();
        let term = draw(&mut tab, 80, 10);
        let took = started.elapsed();
        assert!(line(&term, 2).contains("50%"), "{}", line(&term, 2));
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    }

    /// What a stage of a pipeline does may be long: it wraps, and scrolls.
    #[test]
    fn a_long_stage_is_read_whole_in_the_details() {
        init(Locale::PtBr);
        let fields: Vec<_> = (0..200).map(|i| format!("\"field{i}\":1")).collect();
        let text = format!(r#"{{"stages":[{{"$project":{{{}}}}}]}}"#, fields.join(","));
        let plan = crate::plan::parse(RawPlan {
            format: PlanFormat::MongoJson,
            text,
            analyzed: false,
            notes: Vec::new(),
        });
        let mut modal = Modal::TextView(details_view(&plan.roots[0]));
        let mut seen = String::new();
        for _ in 0..200 {
            let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
            term.draw(|f| {
                f.render_widget(
                    ModalView {
                        modal: &modal,
                        connections: &[],
                        theme: &Theme::default(),
                        bindings: &Bindings::defaults(),
                        buttons: false,
                        icons: crate::ui::icons::IconSet::default(),
                    },
                    f.area(),
                )
            })
            .unwrap();
            // The text joined back, without the borders.
            for y in 0..24 {
                let line = line(&term, y);
                if let Some((_, rest)) = line.split_once('│') {
                    seen.push_str(rest.rsplit_once('│').map_or(rest, |(text, _)| text).trim());
                }
            }
            modal.handle_key(KeyEvent::from(KeyCode::PageDown), 0);
        }
        assert!(seen.starts_with("$project: {"), "{seen}");
        for i in [0, 100, 199] {
            assert!(seen.contains(&format!("\"field{i}\":1")), "{i}: {seen}");
        }
    }
}
