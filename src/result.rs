//! Paged query results (fetched in pages of [`crate::db::worker::PAGE_SIZE`]
//! rows) and the cursor state of the result grid.

use std::collections::HashSet;
use std::time::Duration;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::aggregate::{AggregateCache, Aggregates};
use crate::app::nav::{half, Nav, NavInput};
use crate::db::types::{Column, ExecSummary, Value};
use crate::fuzzy::fold_into;
use crate::plan::{Plan, PlanNode};
use crate::result_text::TextView;
use crate::ui::input_line::LineInput;

/// Characters read from a cell when drawing and when searching, so what is
/// highlighted is exactly what can be found, and huge cells cost a bounded
/// amount of work.
pub const CELL_READ_LIMIT: usize = 200;
/// Narrowest a grid column is drawn.
pub const MIN_COL_WIDTH: u16 = 4;
/// Widest a grid column is drawn.
pub const MAX_COL_WIDTH: u16 = 40;

/// Rows loaded so far for one statement, plus how it went.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResultSet {
    /// Result columns.
    columns: Vec<Column>,
    /// Rows loaded so far (only ever appended, or widened with `Missing`
    /// cells, so the cached widths stay valid).
    rows: Vec<Vec<Value>>,
    /// Whether the server has no more rows to give.
    pub complete: bool,
    /// Whether fetching stopped before the result ended (the user stopped
    /// it, or later statements of the run went on): the rows are partial
    /// and no more will be fetched.
    pub stopped: bool,
    /// Summary for statements that do not return rows.
    pub summary: Option<ExecSummary>,
    /// Time the statement took.
    pub elapsed: Option<Duration>,
    /// Error message when the statement failed.
    pub error: Option<String>,
    /// What the statement printed, in order (MongoDB); empty for SQL.
    pub log: Vec<String>,
    /// How many of the last lines of `log` are about the rows, and not what the statement
    /// printed ([`ResultSet::notes`]).
    notes: usize,
    /// Cached display widths, kept up to date by `new`, `push_rows` and
    /// `extend_columns`.
    widths: Vec<u16>,
}

impl ResultSet {
    /// Creates an empty, incomplete result with the given columns.
    pub fn new(columns: Vec<Column>) -> Self {
        let widths = header_widths(&columns);
        ResultSet {
            columns,
            widths,
            ..Default::default()
        }
    }

    /// A finished result holding an error; never asks for more rows.
    pub fn failed(error: String, elapsed: Option<Duration>) -> Self {
        ResultSet {
            error: Some(error),
            elapsed,
            complete: true,
            ..Default::default()
        }
    }

    /// Replaces this result with `next`, keeping the text this result had
    /// printed (`log`); the `log` of `next` is dropped.
    pub fn replace_keeping_log(&mut self, next: ResultSet) {
        let log = std::mem::take(&mut self.log);
        *self = next;
        self.log = log;
    }

    /// Adds `line` to the log. One that comes after the columns is a note about the rows.
    pub fn push_log(&mut self, line: String) {
        self.log.push(line);
        self.notes += usize::from(!self.columns.is_empty());
    }

    /// The lines of the log about the rows, which show with them: why a `SELECT` on MongoDB
    /// may have found nothing.
    pub fn notes(&self) -> &[String] {
        &self.log[self.log.len().saturating_sub(self.notes)..]
    }

    /// Result columns.
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// Rows loaded so far.
    pub fn rows(&self) -> &[Vec<Value>] {
        &self.rows
    }

    /// Number of rows loaded so far.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Appends a page of rows and records whether more remain.
    pub fn push_rows(&mut self, rows: Vec<Vec<Value>>, complete: bool) {
        if self.widths.len() != self.columns.len() {
            // Built via struct update syntax: rebuild from scratch once.
            self.widths = column_widths(self);
        }
        grow_widths(&mut self.widths, &rows);
        self.rows.extend(rows);
        self.complete = complete;
    }

    /// Adds columns that appeared after rows were loaded (document
    /// databases): they go after the existing ones, every loaded row gets
    /// [`Value::Missing`] for them, and the cached widths take them in.
    pub fn extend_columns(&mut self, more: Vec<Column>) {
        if self.widths.len() != self.columns.len() {
            // Built via struct update syntax: rebuild from scratch once.
            self.widths = column_widths(self);
        }
        self.widths.extend(header_widths(&more));
        let total = self.columns.len() + more.len();
        for row in &mut self.rows {
            row.resize(total, Value::Missing);
        }
        self.columns.extend(more);
    }

    /// Whether more rows may still be fetched for this result.
    pub fn can_fetch_more(&self) -> bool {
        !self.complete && !self.stopped
    }

    /// Column widths, from the cache when it is in sync with the columns.
    pub fn widths(&self) -> std::borrow::Cow<'_, [u16]> {
        if self.widths.len() == self.columns.len() {
            std::borrow::Cow::Borrowed(&self.widths)
        } else {
            std::borrow::Cow::Owned(column_widths(self))
        }
    }
}

/// The result of one statement of a run, shown as a result tab.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResultTab {
    /// Position of the statement in its run.
    pub index: usize,
    /// Statement text.
    pub sql: String,
    /// Id of the connection the statement ran on (exporting every row runs
    /// it there again, whatever the editor tab uses now).
    pub connection_id: Option<String>,
    /// Database the statement ran in (`None`: the connection's default);
    /// exporting every row uses it too.
    pub database: Option<String>,
    /// Rows loaded so far, plus how the statement went.
    pub rs: ResultSet,
    /// Cursor of the tab's grid.
    pub grid: GridState,
    /// The grid search (`/`): the text typed, kept while the matches stay
    /// highlighted.
    pub search: Option<LineInput>,
    /// Where a search press that ran out of budget stopped; the next press
    /// in the same direction, with the cursor where it was, goes on from it.
    pub search_resume: Option<SearchResume>,
    /// The plan of an explained statement, shown in place of the grid.
    pub plan: Option<Box<PlanTab>>,
    /// The result as text, shown in place of the grid (`None`: the grid).
    pub text: Option<TextView>,
    /// The last aggregates of the grid's selection (status bar).
    pub aggregates: AggregateCache,
}

impl ResultTab {
    /// Sum, average, minimum, maximum and count of the grid's selection,
    /// when it covers several loaded cells of a grid (not a plan or an
    /// error).
    pub fn selection_aggregates(&self) -> Option<Aggregates> {
        if self.plan.is_some() || self.rs.error.is_some() {
            return None;
        }
        self.aggregates.get(&self.rs, &self.grid.selection())
    }
}

/// A plan shown in a result tab, with where the user is in it. The tree
/// opens fully expanded, on its first node.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanTab {
    /// The plan.
    pub plan: Plan,
    /// Index of the selected row among the visible nodes.
    pub cursor: usize,
    /// The paths (child indices from the roots) of the collapsed nodes.
    pub collapsed: HashSet<Vec<usize>>,
    /// Whether the raw text is shown instead of the tree.
    pub raw: bool,
    /// First visible row of the tree.
    pub scroll: usize,
    /// First visible line of the raw text.
    pub raw_scroll: usize,
    /// Columns of the raw text scrolled out to the left.
    pub raw_hscroll: usize,
    /// Whether the explained statement writes (anything but a query, a
    /// data-modifying CTE included): an ANALYZE of it was undone, which
    /// the title says. Decided by the app, with the rule of the ANALYZE
    /// confirmation.
    pub writes: bool,
    /// Width of the panel the raw text was last drawn in (1 before the
    /// first frame), so its sideways scroll stops where the end of the
    /// longest line meets the right edge.
    raw_width: usize,
    /// The raw text, computed once (the plan never changes).
    raw_cache: String,
}

/// One visible row of a plan tree: a node whose ancestors are all expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRow {
    /// Child indices from [`Plan::roots`] down to the node.
    pub path: Vec<usize>,
    /// Nesting level; roots are 0.
    pub depth: usize,
    /// Whether the node has children (so it can be collapsed).
    pub has_children: bool,
    /// Whether its children are hidden.
    pub collapsed: bool,
}

impl PlanTab {
    /// `plan`, fully expanded, on its first node. A plan without a tree
    /// opens on its raw text.
    pub fn new(plan: Plan) -> Self {
        PlanTab {
            raw: plan.roots.is_empty(),
            raw_cache: raw_text_of(&plan),
            plan,
            cursor: 0,
            collapsed: HashSet::new(),
            scroll: 0,
            raw_scroll: 0,
            raw_hscroll: 0,
            writes: false,
            raw_width: 1,
        }
    }

    /// The visible nodes in tree order, with their paths and depths.
    pub fn rows(&self) -> Vec<PlanRow> {
        fn walk(
            nodes: &[PlanNode],
            collapsed: &HashSet<Vec<usize>>,
            path: &mut Vec<usize>,
            out: &mut Vec<PlanRow>,
        ) {
            for (i, node) in nodes.iter().enumerate() {
                path.push(i);
                let is_collapsed = !node.children.is_empty() && collapsed.contains(path.as_slice());
                out.push(PlanRow {
                    path: path.clone(),
                    depth: path.len() - 1,
                    has_children: !node.children.is_empty(),
                    collapsed: is_collapsed,
                });
                if !is_collapsed {
                    walk(&node.children, collapsed, path, out);
                }
                path.pop();
            }
        }
        let mut out = Vec::new();
        walk(&self.plan.roots, &self.collapsed, &mut Vec::new(), &mut out);
        out
    }

    /// The node under the cursor.
    pub fn selected(&self) -> Option<&PlanNode> {
        let rows = self.rows();
        let row = rows.get(self.cursor.min(rows.len().saturating_sub(1)))?;
        self.plan.node(&row.path)
    }

    /// Number of lines of the raw text.
    fn raw_lines(&self) -> usize {
        self.raw_cache.lines().count().max(1)
    }

    /// Moves the cursor (or, in the raw text, the scroll) by `d` rows,
    /// staying inside the list.
    pub fn move_by(&mut self, d: isize) {
        let last = if self.raw {
            self.raw_lines() - 1
        } else {
            self.rows().len().saturating_sub(1)
        };
        let at = if self.raw {
            &mut self.raw_scroll
        } else {
            &mut self.cursor
        };
        *at = at.saturating_add_signed(d).min(last);
    }

    /// Moves `pages` pages of `height` rows (negative: up).
    pub fn page(&mut self, pages: isize, height: usize) {
        let rows = isize::try_from(height.max(1)).unwrap_or(isize::MAX);
        self.move_by(pages.saturating_mul(rows));
    }

    /// Goes to the first row (or line of the raw text).
    pub fn home(&mut self) {
        self.move_by(isize::MIN);
    }

    /// Goes to the last row (or line of the raw text).
    pub fn end(&mut self) {
        self.move_by(isize::MAX);
    }

    /// Goes to row `n` (from 0), or the last one.
    pub fn go_to(&mut self, n: usize) {
        self.home();
        self.move_by(isize::try_from(n).unwrap_or(isize::MAX));
    }

    /// Collapses the node under the cursor; on a node that has nothing to
    /// collapse (a leaf, or already collapsed) goes to its parent instead.
    /// In the raw text, scrolls it one step to the left instead.
    pub fn collapse(&mut self) {
        if self.raw {
            self.scroll_raw(-RAW_HSTEP);
            return;
        }
        let rows = self.rows();
        let Some(row) = rows.get(self.cursor) else {
            return;
        };
        if row.has_children && !row.collapsed {
            self.collapsed.insert(row.path.clone());
        } else if row.path.len() > 1 {
            let parent = &row.path[..row.path.len() - 1];
            if let Some(i) = rows.iter().position(|r| r.path == parent) {
                self.cursor = i;
            }
        }
    }

    /// Expands the node under the cursor.
    /// In the raw text, scrolls it one step to the right instead.
    pub fn expand(&mut self) {
        if self.raw {
            self.scroll_raw(RAW_HSTEP);
            return;
        }
        let rows = self.rows();
        if let Some(row) = rows.get(self.cursor) {
            self.collapsed.remove(&row.path);
        }
    }

    /// Scrolls the raw text sideways by `d` columns, stopping where the
    /// end of its longest line meets the right edge of the panel it was
    /// last drawn in (before the first frame, at the line's last column).
    fn scroll_raw(&mut self, d: isize) {
        let longest = self.raw_cache.lines().map(text_width).max().unwrap_or(0);
        self.raw_hscroll = self
            .raw_hscroll
            .saturating_add_signed(d)
            .min(longest.saturating_sub(self.raw_width));
    }

    /// Records the width of the panel the raw text is drawn in, which
    /// bounds its sideways scroll.
    pub fn set_raw_width(&mut self, width: usize) {
        self.raw_width = width.max(1);
    }

    /// Collapses the node under the cursor, or expands it when collapsed.
    pub fn toggle(&mut self) {
        if self.raw {
            return;
        }
        let rows = self.rows();
        if let Some(row) = rows.get(self.cursor) {
            if row.collapsed {
                self.collapsed.remove(&row.path);
            } else if row.has_children {
                self.collapsed.insert(row.path.clone());
            }
        }
    }

    /// Switches between the tree and the raw text, keeping the cursor. A
    /// plan without a tree stays on its raw text.
    pub fn toggle_raw(&mut self) {
        self.raw = !self.raw || self.plan.roots.is_empty();
        self.raw_hscroll = 0;
    }

    /// What the database returned, for reading and copying: the JSON
    /// formats indented (keys in the server's order), MySQL's tree text as
    /// it is and SQLite's rows as the `sqlite3` shell draws them.
    pub fn raw_text(&self) -> &str {
        &self.raw_cache
    }
}

/// Columns the raw text moves per press of `←`/`→`.
const RAW_HSTEP: isize = 4;

/// See [`PlanTab::raw_text`].
fn raw_text_of(plan: &Plan) -> String {
    use crate::plan::PlanFormat;
    let raw = &plan.raw;
    match raw.format {
        PlanFormat::PostgresJson
        | PlanFormat::MysqlJson
        | PlanFormat::MariadbJson
        | PlanFormat::MongoJson => pretty_json(&raw.text).unwrap_or_else(|| raw.text.clone()),
        PlanFormat::MysqlTree => raw.text.clone(),
        PlanFormat::SqliteRows => crate::plan::sqlite_tree_text(&raw.text),
    }
}

/// Where an unfinished grid search goes on (see [`ResultTab::search_resume`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchResume {
    /// The cursor when the search started (it must not have moved); the
    /// scan goes on from there, past the cells already covered.
    pub cursor: (usize, usize),
    /// Direction of the search.
    pub forward: bool,
    /// Cells already looked at since `cursor`.
    pub covered: usize,
}

/// The result tabs of an editor tab: one per statement of the last run that
/// returned rows or failed (see [`ResultTabs::finish_without_rows`]). The
/// last tab belongs to the statement that started last (the *current* one);
/// the *active* tab is the one shown.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResultTabs {
    tabs: Vec<ResultTab>,
    active: usize,
}

impl ResultTabs {
    /// Removes every tab (a new run starts).
    pub fn clear(&mut self) {
        self.tabs.clear();
        self.active = 0;
    }

    /// Adds an empty, incomplete tab for statement `index` and activates it.
    pub fn start(&mut self, index: usize, sql: String) {
        self.tabs.push(ResultTab {
            index,
            sql,
            ..Default::default()
        });
        self.active = self.tabs.len() - 1;
    }

    /// The current statement's tab (the last one).
    pub fn current(&self) -> Option<&ResultTab> {
        self.tabs.last()
    }

    /// The current statement's tab (the last one), mutably.
    pub fn current_mut(&mut self) -> Option<&mut ResultTab> {
        self.tabs.last_mut()
    }

    /// Statement `index` ended without a result set. Its tab (holding the
    /// summary) stays only when it is the run's last statement and no other
    /// tab remains, or when it has log text to show; otherwise it is removed
    /// and the last remaining tab becomes active.
    pub fn finish_without_rows(&mut self, index: usize, is_last: bool) {
        let Some(i) = self.tabs.iter().rposition(|t| t.index == index) else {
            return;
        };
        if (is_last && self.tabs.len() == 1) || !self.tabs[i].rs.log.is_empty() {
            return;
        }
        self.tabs.remove(i);
        self.active = self.tabs.len().saturating_sub(1);
    }

    /// Statement `index` failed: its tab (the current one, added when it has
    /// none yet) shows `error`, not a plan, and becomes active.
    pub fn fail(&mut self, index: usize, sql: &str, error: String, elapsed: Option<Duration>) {
        if self.current().is_none_or(|t| t.index != index) {
            self.start(index, sql.to_string());
        }
        if let Some(t) = self.tabs.last_mut() {
            // What the statement printed before it failed stays.
            t.rs.replace_keeping_log(ResultSet::failed(error, elapsed));
            t.grid = GridState::default();
            t.plan = None;
        }
        self.active = self.tabs.len().saturating_sub(1);
    }

    /// Statement `index` was explained: its tab (the current one, added
    /// and activated when it has none yet) shows `plan`; `writes` says the
    /// statement writes (see [`PlanTab::writes`]).
    pub fn show_plan(&mut self, index: usize, sql: &str, plan: Plan, writes: bool) {
        if self.current().is_none_or(|t| t.index != index) {
            self.start(index, sql.to_string());
        }
        if let Some(t) = self.tabs.last_mut() {
            let mut tab = PlanTab::new(plan);
            tab.writes = writes;
            t.plan = Some(Box::new(tab));
        }
    }

    /// The tab shown.
    pub fn active(&self) -> Option<&ResultTab> {
        self.tabs.get(self.active)
    }

    /// The tab shown, mutably.
    pub fn active_mut(&mut self) -> Option<&mut ResultTab> {
        self.tabs.get_mut(self.active)
    }

    /// Position of the tab shown.
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// Whether the tab shown is the current statement's (the last one).
    pub fn active_is_current(&self) -> bool {
        self.active + 1 == self.tabs.len()
    }

    /// Ends the editing of every tab's search input, keeping its text.
    pub fn stop_search(&mut self) {
        for s in self.tabs.iter_mut().filter_map(|t| t.search.as_mut()) {
            s.editing = false;
        }
    }

    /// Takes every result tab's grid out of visual mode (the keymap went
    /// back to standard).
    pub fn leave_visual(&mut self) {
        for t in &mut self.tabs {
            t.grid.leave_visual();
        }
    }

    /// Shows tab `i` (a click); nothing happens when there is no such tab.
    pub fn set_active(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.active = i;
        }
    }

    /// Shows the next tab (wrapping).
    pub fn next(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + 1) % self.tabs.len();
        }
    }

    /// Shows the previous tab (wrapping).
    pub fn prev(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
        }
    }

    /// Number of tabs.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Whether there is no tab.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// The tabs, in order.
    pub fn iter(&self) -> impl Iterator<Item = &ResultTab> {
        self.tabs.iter()
    }
}

/// What the caller must do after a cursor movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridOutcome {
    /// The cursor moved (or stayed); nothing else to do.
    Moved,
    /// The cursor hit the last loaded row and more rows exist: fetch a page.
    NeedMore,
}

/// A visual mode of the grid (vim keymap): what the anchor and the cursor
/// select.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridVisual {
    /// `v`: the rectangle between them.
    Cells,
    /// `V`: their rows, every column.
    Rows,
    /// `Ctrl+v`: their columns, every row.
    Columns,
}

/// Cursor and scroll position of the grid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GridState {
    /// Selected row.
    pub row: usize,
    /// Selected column.
    pub col: usize,
    /// First visible row.
    pub top: usize,
    /// First visible column.
    pub left_col: usize,
    /// Other corner of the selected rectangle (`(row, col)`), when a range
    /// is being selected; the cursor is the corner that moves.
    pub anchor: Option<(usize, usize)>,
    /// The visual mode on, if any; it always has an anchor.
    pub visual: Option<GridVisual>,
}

/// Whether the first [`CELL_READ_LIMIT`] characters of `v`, as the grid draws
/// them, contain `needle_folded` (already folded). `buf` is scratch space,
/// reused between calls.
pub fn cell_matches(v: &Value, needle_folded: &str, buf: &mut String) -> bool {
    buf.clear();
    fold_into(
        v.display()
            .chars()
            .take(CELL_READ_LIMIT)
            .filter_map(flat_char),
        buf,
    );
    buf.contains(needle_folded)
}

/// Cells one search press looks at before giving up for now, which keeps a
/// press on a huge result well under 100 ms (§4: the UI never stalls).
pub const SEARCH_BUDGET: usize = 250_000;

/// What [`find_cell_within`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindOutcome {
    /// A matching cell, and whether the search wrapped to reach it.
    Found((usize, usize), bool),
    /// Every cell was looked at: no match.
    NotFound,
    /// The budget ran out; the count is the cells looked at so far since
    /// the start, to pass back as `covered` to go on.
    Budget(usize),
}

/// The next cell after `from` (before it when not `forward`) whose text
/// contains `needle_folded` (already folded), row by row over the loaded
/// rows, wrapping around. The flag is `true` when the search wrapped (a
/// lone match finds itself, wrapped). An empty needle finds nothing. Only
/// the first [`CELL_READ_LIMIT`] characters of a cell count, which is what
/// the grid draws.
pub fn find_cell(
    rs: &ResultSet,
    from: (usize, usize),
    needle_folded: &str,
    forward: bool,
) -> Option<((usize, usize), bool)> {
    match find_cell_within(rs, from, needle_folded, forward, 0, usize::MAX) {
        FindOutcome::Found(p, w) => Some((p, w)),
        _ => None,
    }
}

/// [`find_cell`] looking at no more than `budget` cells, after the `covered`
/// ones a paused search already did (`0` for a new search; `from` stays the
/// original start, so the scan ends there).
pub fn find_cell_within(
    rs: &ResultSet,
    from: (usize, usize),
    needle_folded: &str,
    forward: bool,
    covered: usize,
    budget: usize,
) -> FindOutcome {
    let (nr, nc) = (rs.rows.len(), rs.columns.len());
    if needle_folded.is_empty() || nr == 0 || nc == 0 {
        return FindOutcome::NotFound;
    }
    let total = nr * nc;
    let start = from.0.min(nr - 1) * nc + from.1.min(nc - 1);
    let mut buf = String::new();
    for k in covered + 1..=total {
        let (idx, wrapped) = if forward {
            let i = start + k;
            (i % total, i >= total)
        } else if k <= start {
            (start - k, false)
        } else {
            (start + total - k, true)
        };
        let (r, c) = (idx / nc, idx % nc);
        if let Some(v) = rs.rows[r].get(c) {
            if cell_matches(v, needle_folded, &mut buf) {
                return FindOutcome::Found((r, c), wrapped);
            }
        }
        if k - covered == budget && k < total {
            return FindOutcome::Budget(k);
        }
    }
    FindOutcome::NotFound
}

/// A rectangle of cells, both ranges inclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellRange {
    /// Rows covered.
    pub rows: std::ops::RangeInclusive<usize>,
    /// Columns covered.
    pub cols: std::ops::RangeInclusive<usize>,
}

/// The part of `r` that exists in `rs`: `(rows, columns)` as half-open index
/// ranges, or `None` when nothing of it exists.
pub fn clamp_range(
    rs: &ResultSet,
    r: &CellRange,
) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    let limit = |range: &std::ops::RangeInclusive<usize>, len: usize| {
        let end = (*range.end()).min(len.checked_sub(1)?);
        (*range.start() <= end).then(|| *range.start()..end + 1)
    };
    Some((
        limit(&r.rows, rs.rows.len())?,
        limit(&r.cols, rs.columns.len())?,
    ))
}

/// Clones the cells of `r` out of `rs`, limited to what exists: the columns
/// and the rows (both possibly empty when the range lies outside the data).
pub fn selected_data(rs: &ResultSet, r: &CellRange) -> (Vec<Column>, Vec<Vec<Value>>) {
    let Some((rows, cols)) = clamp_range(rs, r) else {
        let cols = clamp_range(
            rs,
            &CellRange {
                rows: 0..=0,
                cols: r.cols.clone(),
            },
        )
        .map_or(0..0, |(_, c)| c);
        return (rs.columns[cols].to_vec(), Vec::new());
    };
    let data = rs.rows[rows]
        .iter()
        .map(|row| {
            cols.clone()
                .map(|c| row.get(c).cloned().unwrap_or(Value::Null))
                .collect()
        })
        .collect();
    (rs.columns[cols].to_vec(), data)
}

impl GridState {
    /// The selected rectangle: anchor to cursor, or just the current cell
    /// when there is no anchor.
    /// In the rows and columns visual modes the other dimension is open
    /// ended (up to `usize::MAX`): [`clamp_range`] limits it to what is
    /// loaded, so whole columns grow as more rows arrive.
    pub fn selection(&self) -> CellRange {
        let (ar, ac) = self.anchor.unwrap_or((self.row, self.col));
        let rows = ar.min(self.row)..=ar.max(self.row);
        let cols = ac.min(self.col)..=ac.max(self.col);
        match self.visual {
            Some(GridVisual::Rows) => CellRange {
                rows,
                cols: 0..=usize::MAX,
            },
            Some(GridVisual::Columns) => CellRange {
                rows: 0..=usize::MAX,
                cols,
            },
            Some(GridVisual::Cells) | None => CellRange { rows, cols },
        }
    }

    /// `v`, `V` or `Ctrl+v`: starts visual mode `kind` at the cursor
    /// (dropping any other selection), switches to it from another visual
    /// mode keeping the anchor, or leaves it when it is the one on.
    pub fn toggle_visual(&mut self, kind: GridVisual) {
        match self.visual {
            Some(on) if on == kind => self.leave_visual(),
            Some(_) => self.visual = Some(kind),
            None => {
                self.anchor = Some((self.row, self.col));
                self.visual = Some(kind);
            }
        }
    }

    /// Leaves visual mode and drops its selection (`Esc`, a copy, the
    /// standard keymap). Nothing happens outside visual mode.
    pub fn leave_visual(&mut self) {
        if self.visual.take().is_some() {
            self.anchor = None;
        }
    }

    /// `o` in visual mode: the cursor goes to the anchor's corner and the
    /// anchor to the cursor's, keeping the selection.
    pub fn other_corner(&mut self) {
        if self.visual.is_none() {
            return;
        }
        if let Some(a) = self.anchor.replace((self.row, self.col)) {
            (self.row, self.col) = a;
        }
    }

    /// Puts the cursor on `(row, col)` (a click on a cell). With `extend`
    /// the selection's anchor stays (or starts at the old cursor), in its
    /// visual mode if any; without it the selection (and visual mode) is
    /// dropped.
    pub fn select(&mut self, row: usize, col: usize, extend: bool) {
        if extend {
            self.anchor.get_or_insert((self.row, self.col));
        } else {
            self.anchor = None;
            self.visual = None;
        }
        self.row = row;
        self.col = col;
    }

    /// Moves the cursor by the given deltas, clamped to the loaded data.
    /// Moving down from the last loaded row of an incomplete result asks for more.
    pub fn move_by(&mut self, rs: &ResultSet, d_row: isize, d_col: isize) -> GridOutcome {
        self.col = step(self.col, d_col, rs.columns.len());
        self.move_rows(rs, d_row)
    }

    fn move_rows(&mut self, rs: &ResultSet, d_row: isize) -> GridOutcome {
        let len = rs.rows.len();
        let last = len.saturating_sub(1);
        let target = self.row as isize + d_row;
        if d_row > 0 && rs.can_fetch_more() && (len == 0 || target > last as isize) {
            self.row = last;
            return GridOutcome::NeedMore;
        }
        self.row = step(self.row, d_row, len);
        GridOutcome::Moved
    }

    /// Moves one page up or down; `height` is the number of visible rows.
    pub fn page(&mut self, rs: &ResultSet, down: bool, height: usize) -> GridOutcome {
        let h = isize::try_from(height.max(1)).unwrap_or(isize::MAX);
        self.move_rows(rs, if down { h } else { -h })
    }

    /// Jumps to the first column, or to the first cell when `ctrl` is set.
    pub fn home(&mut self, _rs: &ResultSet, ctrl: bool) -> GridOutcome {
        self.col = 0;
        if ctrl {
            self.row = 0;
        }
        GridOutcome::Moved
    }

    /// Jumps to the last column, or to the last loaded row when `ctrl` is set
    /// (asking for more rows if the result is incomplete).
    pub fn end(&mut self, rs: &ResultSet, ctrl: bool) -> GridOutcome {
        self.col = rs.columns.len().saturating_sub(1);
        if ctrl {
            self.row = rs.rows.len().saturating_sub(1);
            if rs.can_fetch_more() {
                return GridOutcome::NeedMore;
            }
        }
        GridOutcome::Moved
    }

    /// Selects every loaded cell (`Ctrl+A`): the anchor goes to the first
    /// cell and the cursor to the last, out of visual mode. Nothing happens
    /// without rows.
    pub fn select_all(&mut self, rs: &ResultSet) {
        if !rs.rows.is_empty() && !rs.columns.is_empty() {
            self.visual = None;
            self.anchor = Some((0, 0));
            self.row = rs.rows.len() - 1;
            self.col = rs.columns.len() - 1;
        }
    }

    /// Selects whole columns over every loaded row (a click on a header,
    /// `Ctrl+Space`): the columns from `from` to `to`, with the cursor on
    /// the first row of `to` and the anchor on the last row of `from`, out
    /// of visual mode. Nothing happens without rows.
    pub fn select_columns(&mut self, rs: &ResultSet, from: usize, to: usize) {
        let (rows, cols) = (rs.rows.len(), rs.columns.len());
        if rows == 0 || cols == 0 {
            return;
        }
        self.visual = None;
        self.anchor = Some((rows - 1, from.min(cols - 1)));
        self.row = 0;
        self.col = to.min(cols - 1);
    }

    /// The columns the selection covers, as `select_columns` wants them:
    /// the anchor's column (or the cursor's) and the cursor's; every column
    /// in the rows visual mode, which selects them all (`select_columns`
    /// clamps the open end).
    pub fn selected_columns(&self) -> (usize, usize) {
        if self.visual == Some(GridVisual::Rows) {
            return (0, usize::MAX);
        }
        (self.anchor.map_or(self.col, |a| a.1), self.col)
    }

    /// Applies a navigation move; `page` is the number of visible rows.
    /// `Home`/`End` go to the first/last column, `Top` to the first cell and
    /// `Bottom` to the last loaded cell (asking for more rows when the
    /// result is incomplete), `Row(n)` to row `n` in the same column. With
    /// `extend`, or in visual mode, the move keeps (or sets) the
    /// selection's anchor; without them the anchor is dropped.
    pub fn nav(&mut self, rs: &ResultSet, n: NavInput, page: usize) -> GridOutcome {
        if rs.columns.is_empty() || rs.error.is_some() {
            return GridOutcome::Moved;
        }
        if n.extend || self.visual.is_some() {
            self.anchor.get_or_insert((self.row, self.col));
        } else {
            self.anchor = None;
        }
        let count = isize::try_from(n.count.max(1)).unwrap_or(isize::MAX);
        let rows = |k: usize| {
            isize::try_from(k)
                .unwrap_or(isize::MAX)
                .saturating_mul(count)
        };
        match n.nav {
            Nav::Up => self.move_by(rs, -rows(1), 0),
            Nav::Down => self.move_by(rs, rows(1), 0),
            Nav::Left => self.move_by(rs, 0, -rows(1)),
            Nav::Right => self.move_by(rs, 0, rows(1)),
            Nav::PageUp => self.page(rs, false, page.max(1).saturating_mul(n.count.max(1))),
            Nav::PageDown => self.page(rs, true, page.max(1).saturating_mul(n.count.max(1))),
            Nav::HalfPageUp => self.move_rows(rs, -rows(half(page))),
            Nav::HalfPageDown => self.move_rows(rs, rows(half(page))),
            Nav::Home => self.home(rs, false),
            Nav::End => self.end(rs, false),
            Nav::Top => self.home(rs, true),
            Nav::Bottom => self.end(rs, true),
            Nav::FirstRow => {
                self.row = 0;
                GridOutcome::Moved
            }
            Nav::LastRow => {
                self.row = rs.rows.len().saturating_sub(1);
                if rs.can_fetch_more() {
                    GridOutcome::NeedMore
                } else {
                    GridOutcome::Moved
                }
            }
            Nav::Row(r) => {
                let target = r.saturating_sub(1);
                let len = rs.rows.len();
                if target >= len && rs.can_fetch_more() {
                    self.row = len.saturating_sub(1);
                    return GridOutcome::NeedMore;
                }
                self.row = target.min(len.saturating_sub(1));
                GridOutcome::Moved
            }
        }
    }
}

fn step(pos: usize, delta: isize, len: usize) -> usize {
    let max = len.saturating_sub(1) as isize;
    (pos as isize).saturating_add(delta).clamp(0, max) as usize
}

/// Maps one character of a cell to what the grid draws: `\r` is dropped,
/// newlines become `↵`, other control characters become spaces.
pub(crate) fn flat_char(c: char) -> Option<char> {
    match c {
        '\r' => None,
        '\n' => Some('↵'),
        c if c.is_control() => Some(' '),
        c => Some(c),
    }
}

/// One-line text of a cell: newlines become `↵`, `\r` is dropped, tabs and
/// other control characters become spaces.
pub fn cell_text(v: &Value) -> String {
    v.display().chars().filter_map(flat_char).collect()
}

/// Like [`cell_text`] but reads at most `max_chars` characters, so huge cells
/// cost a bounded amount of work when drawn.
pub fn cell_text_prefix(v: &Value, max_chars: usize) -> String {
    v.display()
        .chars()
        .take(max_chars)
        .filter_map(flat_char)
        .collect()
}

/// Display width of `s` in terminal columns.
pub fn text_width(s: &str) -> usize {
    s.width()
}

/// Width of a cell as drawn, without allocating; stops once `MAX_COL_WIDTH`
/// is reached because wider cells are clamped anyway.
fn cell_width(v: &Value) -> usize {
    let mut w = 0;
    for c in v.display().chars().filter_map(flat_char) {
        w += c.width().unwrap_or(0);
        if w >= MAX_COL_WIDTH as usize {
            break;
        }
    }
    w
}

fn clamp_width(n: usize) -> u16 {
    n.clamp(MIN_COL_WIDTH as usize, MAX_COL_WIDTH as usize) as u16
}

fn header_widths(columns: &[Column]) -> Vec<u16> {
    columns
        .iter()
        .map(|c| clamp_width(c.name.width()))
        .collect()
}

fn grow_widths(widths: &mut [u16], rows: &[Vec<Value>]) {
    for row in rows {
        for (w, v) in widths.iter_mut().zip(row) {
            if *w < MAX_COL_WIDTH {
                *w = (*w).max(clamp_width(cell_width(v)));
            }
        }
    }
}

/// Column widths computed from scratch: the widest of header and loaded
/// cells, within [`MIN_COL_WIDTH`]..=[`MAX_COL_WIDTH`]. Prefer
/// [`ResultSet::widths`], which is cached.
pub fn column_widths(rs: &ResultSet) -> Vec<u16> {
    let mut w = header_widths(&rs.columns);
    grow_widths(&mut w, &rs.rows);
    w
}

/// Cuts `s` to exactly `width` columns: truncated with a trailing `…`, or
/// padded with spaces. A wide character is never split.
pub fn fit(s: &str, width: u16) -> String {
    let width = width as usize;
    if width == 0 {
        return String::new();
    }
    let total = s.width();
    if total <= width {
        return format!("{s}{}", " ".repeat(width - total));
    }
    let budget = width - 1;
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > budget {
            break;
        }
        out.push(c);
        used += cw;
    }
    out.push('…');
    used += 1;
    out.push_str(&" ".repeat(width - used));
    out
}

/// The full value of a cell laid out for reading: JSON (a `Json` value, or
/// `Text` that looks like a JSON object or array) pretty-printed, bytes as
/// hex in lines of 32 bytes, anything else as its full text.
pub fn pretty_value(v: &Value) -> String {
    match v {
        Value::Json(s) => pretty_json(s).unwrap_or_else(|| s.clone()),
        Value::Text(s) if s.trim_start().starts_with(['{', '[']) => {
            pretty_json(s).unwrap_or_else(|| s.clone())
        }
        Value::Bytes(b) if !b.is_empty() => {
            let lines: Vec<String> = b
                .chunks(32)
                .map(|c| c.iter().map(|x| format!("{x:02x}")).collect())
                .collect();
            format!("0x{}", lines.join("\n"))
        }
        other => other.full_text().into_owned(),
    }
}

fn pretty_json(s: &str) -> Option<String> {
    // serde_json only validates: the original text is re-indented so key
    // order, duplicate keys and number text stay as stored.
    serde_json::from_str::<serde::de::IgnoredAny>(s).ok()?;
    Some(crate::export::pretty_json(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzzy::fold;

    #[test]
    fn replace_keeping_log_keeps_only_the_log() {
        let mut rs = ResultSet::failed("boom".into(), None);
        rs.log = vec!["a".into(), "b".into()];
        let mut next = ResultSet::new(vec![Column {
            name: "x".into(),
            type_name: "int".into(),
        }]);
        next.log = vec!["ignored".into()];
        rs.replace_keeping_log(next);
        assert_eq!(rs.log, ["a", "b"]);
        assert_eq!(rs.error, None);
        assert_eq!(rs.columns().len(), 1);
    }

    /// What was printed before the columns is not about the rows.
    #[test]
    fn the_notes_are_the_log_after_the_columns() {
        let mut rs = ResultSet::default();
        rs.push_log("printed".into());
        assert!(rs.notes().is_empty());
        rs.replace_keeping_log(ResultSet::new(vec![col("a")]));
        assert!(rs.notes().is_empty());
        rs.push_rows(Vec::new(), true);
        rs.push_log("note".into());
        assert_eq!(rs.notes(), ["note"]);
        assert_eq!(rs.log, ["printed", "note"]);
        rs.replace_keeping_log(ResultSet::failed("e".into(), None));
        assert!(rs.notes().is_empty());
    }

    #[test]
    fn a_tab_with_log_survives_and_keeps_it() {
        let mut tabs = ResultTabs::default();
        tabs.start(0, "print(1)".into());
        tabs.current_mut().unwrap().rs.log.push("1".into());
        tabs.start(1, "x".into());
        tabs.finish_without_rows(0, false);
        assert_eq!(tabs.len(), 2);
        tabs.current_mut().unwrap().rs.log.push("before".into());
        tabs.fail(1, "x", "boom".into(), None);
        let t = tabs.current().unwrap();
        assert_eq!(
            (t.rs.error.as_deref(), t.rs.log.clone()),
            (Some("boom"), vec!["before".to_string()])
        );
    }

    #[test]
    fn pretty_value_json_and_bytes() {
        let p = pretty_value(&Value::Json("{\"a\":[1,2]}".into()));
        assert!(p.contains("\n  \"a\": [\n"), "{p}");
        assert_eq!(
            pretty_value(&Value::Text("{\"a\":1}".into())),
            "{\n  \"a\": 1\n}"
        );
        assert_eq!(pretty_value(&Value::Text("not json".into())), "not json");
        let keep = |s: &str| pretty_value(&Value::Json(s.into()));
        assert_eq!(keep(r#"{"b":1,"a":2}"#), "{\n  \"b\": 1,\n  \"a\": 2\n}");
        assert_eq!(keep(r#"{"a":1,"a":2}"#), "{\n  \"a\": 1,\n  \"a\": 2\n}");
        assert_eq!(
            keep("[123456789012345678901234567890,1.50]"),
            "[\n  123456789012345678901234567890,\n  1.50\n]"
        );
        assert_eq!(
            keep(r#"{"a":{},"b":[]}"#),
            "{\n  \"a\": {},\n  \"b\": []\n}"
        );
        assert_eq!(
            keep(r#"[[1],{"x":[{}]}]"#),
            "[\n  [\n    1\n  ],\n  {\n    \"x\": [\n      {}\n    ]\n  }\n]"
        );
        let tricky = r#"{"k": "a{,}\"  b"}"#;
        assert_eq!(keep(tricky), "{\n  \"k\": \"a{,}\\\"  b\"\n}");
        assert_eq!(pretty_value(&Value::Text("{broken".into())), "{broken");
        assert_eq!(
            pretty_value(&Value::Bytes(vec![0xab; 40])).lines().count(),
            2
        );
        assert_eq!(pretty_value(&Value::Int(5)), "5");
    }

    fn col(n: &str) -> Column {
        Column {
            name: n.into(),
            type_name: String::new(),
        }
    }

    #[test]
    fn need_more_at_last_loaded_row() {
        let mut rs = ResultSet::new(vec![col("id")]);
        rs.push_rows((0..500).map(|i| vec![Value::Int(i)]).collect(), false);
        let mut st = GridState {
            row: 499,
            ..Default::default()
        };
        assert_eq!(st.move_by(&rs, 1, 0), GridOutcome::NeedMore);
        rs.stopped = true;
        assert_eq!(st.move_by(&rs, 1, 0), GridOutcome::Moved);
        assert_eq!(st.end(&rs, true), GridOutcome::Moved);
        rs.stopped = false;
        rs.complete = true;
        assert_eq!(st.move_by(&rs, 1, 0), GridOutcome::Moved);
        assert_eq!(st.row, 499);
    }

    #[test]
    fn paging_and_ends() {
        let mut rs = ResultSet::new(vec![col("a"), col("b")]);
        rs.push_rows(
            (0..30).map(|i| vec![Value::Int(i), Value::Null]).collect(),
            false,
        );
        let mut st = GridState::default();
        assert_eq!(st.page(&rs, true, 10), GridOutcome::Moved);
        assert_eq!(st.row, 10);
        assert_eq!(st.page(&rs, false, 50), GridOutcome::Moved);
        assert_eq!(st.row, 0);
        assert_eq!(st.end(&rs, true), GridOutcome::NeedMore);
        assert_eq!((st.row, st.col), (29, 1));
        assert_eq!(st.home(&rs, true), GridOutcome::Moved);
        assert_eq!((st.row, st.col), (0, 0));
        assert_eq!(st.page(&rs, true, 100), GridOutcome::NeedMore);
        let empty = ResultSet::default();
        let mut st = GridState::default();
        st.move_by(&empty, 1, 1);
        st.end(&empty, false);
        assert_eq!((st.row, st.col), (0, 0));
    }

    #[test]
    fn widths_clamped_and_unicode() {
        let mut rs = ResultSet::new(vec![col("name"), col("long"), col("id")]);
        rs.push_rows(
            vec![vec![
                Value::Text("東京東京".into()),
                Value::Text("x".repeat(200)),
                Value::Int(1),
            ]],
            true,
        );
        assert_eq!(column_widths(&rs), vec![8, 40, 4]);
    }

    #[test]
    fn cached_widths_match_from_scratch() {
        let mut rs = ResultSet::new(vec![col("a"), col("bb")]);
        rs.push_rows(
            vec![vec![Value::Text("hello".into()), Value::Int(1)]],
            false,
        );
        rs.push_rows(
            vec![vec![
                Value::Text("東京".into()),
                Value::Text("x".repeat(99)),
            ]],
            true,
        );
        assert_eq!(rs.widths().to_vec(), column_widths(&rs));
        assert_eq!(rs.widths().to_vec(), vec![5, 40]);
        // Struct-update construction falls back to a correct computation.
        let mut raw = ResultSet {
            columns: vec![col("a")],
            ..Default::default()
        };
        raw.push_rows(vec![vec![Value::Text("abcdefg".into())]], true);
        assert_eq!(raw.widths().to_vec(), vec![7]);
    }

    #[test]
    fn extend_columns_keeps_cursor_and_widths() {
        let mut rs = ResultSet::new(vec![col("a")]);
        rs.push_rows(vec![vec![Value::Int(1)], vec![Value::Int(2)]], false);
        rs.extend_columns(vec![col("endereco_completo")]);
        assert_eq!(rs.columns().len(), 2);
        assert_eq!(rs.columns()[1].name, "endereco_completo");
        assert_eq!(
            rs.rows(),
            [
                vec![Value::Int(1), Value::Missing],
                vec![Value::Int(2), Value::Missing]
            ]
        );
        assert!(rs.widths()[1] >= "endereco_completo".len() as u16);
        // The cache stays in sync (not recomputed on each draw).
        assert!(matches!(rs.widths(), std::borrow::Cow::Borrowed(_)));
        assert_eq!(rs.widths().to_vec(), column_widths(&rs));
        assert!(!rs.complete);
        // Later rows carry every column and widen the new one.
        rs.push_rows(vec![vec![Value::Int(3), Value::Text("x".repeat(30))]], true);
        assert_eq!(rs.widths().to_vec(), vec![MIN_COL_WIDTH, 30]);
        assert_eq!(rs.widths().to_vec(), column_widths(&rs));
        // A result built by struct update gets correct widths too.
        let mut raw = ResultSet {
            columns: vec![col("a")],
            rows: vec![vec![Value::Text("abcdefg".into())]],
            ..Default::default()
        };
        raw.extend_columns(vec![col("bb")]);
        assert_eq!(raw.widths().to_vec(), vec![7, MIN_COL_WIDTH]);
        assert!(matches!(raw.widths(), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn extend_columns_pads_a_short_row_to_the_full_width() {
        let mut rs = ResultSet::new(vec![col("a"), col("b")]);
        rs.push_rows(vec![vec![Value::Int(1)]], false);
        rs.extend_columns(vec![col("c")]);
        assert_eq!(
            rs.rows(),
            [vec![Value::Int(1), Value::Missing, Value::Missing]]
        );
    }

    #[test]
    fn huge_cell_width_is_clamped() {
        let mut rs = ResultSet::new(vec![col("x")]);
        rs.push_rows(vec![vec![Value::Text("y".repeat(5 * 1024 * 1024))]], true);
        assert_eq!(rs.widths().to_vec(), vec![40]);
        assert_eq!(cell_text_prefix(&rs.rows[0][0], 100).len(), 100);
    }

    fn go(st: &mut GridState, rs: &ResultSet, nav: Nav, page: usize) -> GridOutcome {
        st.nav(rs, NavInput::once(nav), page)
    }

    fn shift(nav: Nav) -> NavInput {
        NavInput {
            nav,
            count: 1,
            extend: true,
        }
    }

    #[test]
    fn find_cell_cases() {
        let mut rs = ResultSet::new(vec![col("a"), col("b")]);
        rs.push_rows(
            vec![
                vec![Value::Text("Ana".into()), Value::Int(1)],
                vec![Value::Text("Bia".into()), Value::Int(2)],
                vec![Value::Text("ação".into()), Value::Int(3)],
            ],
            true,
        );
        let n = fold("acao");
        assert_eq!(find_cell(&rs, (0, 0), &n, true), Some(((2, 0), false)));
        // The only match finds itself, wrapped, in both directions.
        assert_eq!(find_cell(&rs, (2, 0), &n, true), Some(((2, 0), true)));
        assert_eq!(find_cell(&rs, (2, 0), &n, false), Some(((2, 0), true)));
        assert_eq!(find_cell(&rs, (2, 1), &n, false), Some(((2, 0), false)));
        // Several matches: row by row, then wrapping.
        let a = fold("a");
        assert_eq!(find_cell(&rs, (0, 0), &a, true), Some(((1, 0), false)));
        assert_eq!(find_cell(&rs, (2, 0), &a, true), Some(((0, 0), true)));
        assert_eq!(find_cell(&rs, (0, 0), &a, false), Some(((2, 0), true)));
        assert_eq!(find_cell(&rs, (2, 0), &a, false), Some(((1, 0), false)));
        // Numbers match by their text; the second column is reached.
        assert_eq!(find_cell(&rs, (0, 0), "2", true), Some(((1, 1), false)));
        assert_eq!(find_cell(&rs, (0, 0), "", true), None);
        assert_eq!(find_cell(&rs, (0, 0), "zzz", true), None);
        assert_eq!(find_cell(&ResultSet::default(), (0, 0), "a", true), None);
    }

    #[test]
    fn find_cell_reads_only_the_drawn_prefix() {
        let mut rs = ResultSet::new(vec![col("a")]);
        let late = format!("{}needle", "x".repeat(CELL_READ_LIMIT));
        let early = format!("{}needle", "x".repeat(CELL_READ_LIMIT - 6));
        rs.push_rows(
            vec![vec![Value::Text(late)], vec![Value::Text(early)]],
            true,
        );
        let n = fold("needle");
        // Past the limit is not found: the match is row 1, not row 0.
        assert_eq!(find_cell(&rs, (1, 0), &n, true), Some(((1, 0), true)));
        assert_eq!(find_cell(&rs, (0, 0), &n, true), Some(((1, 0), false)));
    }

    #[test]
    fn find_cell_terminates_on_a_large_result() {
        let mut rs = ResultSet::new((0..20).map(|i| col(&format!("c{i}"))).collect());
        let rows: Vec<Vec<Value>> = (0..5_000)
            .map(|r| (0..20).map(|c| Value::Text(format!("v{r}-{c}"))).collect())
            .collect();
        rs.push_rows(rows, true);
        assert_eq!(find_cell(&rs, (0, 0), "zzz", true), None);
        assert_eq!(find_cell(&rs, (0, 0), "zzz", false), None);
    }

    /// Runs a budgeted search to its end; returns the outcome and the calls.
    fn run_budgeted(
        rs: &ResultSet,
        from: (usize, usize),
        needle: &str,
        forward: bool,
        budget: usize,
    ) -> (FindOutcome, usize) {
        let (mut covered, mut calls) = (0, 0);
        loop {
            calls += 1;
            match find_cell_within(rs, from, needle, forward, covered, budget) {
                FindOutcome::Budget(c) => covered = c,
                done => return (done, calls),
            }
            assert!(calls < 1000, "never terminates");
        }
    }

    #[test]
    fn find_cell_budget_pauses_and_resumes() {
        let mut rs = ResultSet::new(vec![col("a"), col("b")]);
        let rows: Vec<Vec<Value>> = (0..10)
            .map(|r| {
                vec![
                    Value::Int(r),
                    Value::Text(if r == 8 { "hit" } else { "-" }.into()),
                ]
            })
            .collect();
        rs.push_rows(rows, true);
        // 20 cells, budget 6: a no-match search ends after ceil(20/6) calls.
        assert_eq!(
            run_budgeted(&rs, (0, 0), "nope", true, 6),
            (FindOutcome::NotFound, 4)
        );
        assert_eq!(
            run_budgeted(&rs, (5, 1), "nope", false, 6),
            (FindOutcome::NotFound, 4)
        );
        // A match 17 cells ahead is found on the third call.
        assert_eq!(
            run_budgeted(&rs, (0, 0), "hit", true, 6),
            (FindOutcome::Found((8, 1), false), 3)
        );
        // Wrapping is still reported after resumes: from (9,0) forward.
        assert_eq!(
            run_budgeted(&rs, (9, 0), "hit", true, 6),
            (FindOutcome::Found((8, 1), true), 4)
        );
        // A budget covering the whole grid is never a pause.
        assert_eq!(
            find_cell_within(&rs, (0, 0), "nope", true, 0, 20),
            FindOutcome::NotFound
        );
    }

    /// Release-build timing: `cargo test --release -- --ignored find_cell_timing --nocapture`.
    #[test]
    #[ignore]
    fn find_cell_timing() {
        let mut rs = ResultSet::new((0..20).map(|i| col(&format!("c{i}"))).collect());
        let rows: Vec<Vec<Value>> = (0..100_000)
            .map(|r| {
                (0..20)
                    .map(|c| Value::Text(format!("value {r} col {c}")))
                    .collect()
            })
            .collect();
        rs.push_rows(rows, true);
        let t = std::time::Instant::now();
        let r = find_cell(&rs, (0, 0), "zzz", true);
        println!(
            "100k x 20, no match, unbudgeted: {:?} -> {r:?}",
            t.elapsed()
        );
        let t = std::time::Instant::now();
        let r = find_cell_within(&rs, (0, 0), "zzz", true, 0, SEARCH_BUDGET);
        println!("100k x 20, one budgeted press: {:?} -> {r:?}", t.elapsed());
    }

    #[test]
    fn nav_page_and_ends() {
        let mut rs = ResultSet::new(vec![col("a"), col("b")]);
        rs.push_rows(
            (0..30)
                .map(|i| vec![Value::Int(i), Value::Int(i)])
                .collect(),
            false,
        );
        let mut st = GridState::default();
        assert_eq!(go(&mut st, &rs, Nav::PageDown, 7), GridOutcome::Moved);
        assert_eq!(st.row, 7);
        assert_eq!(go(&mut st, &rs, Nav::Bottom, 7), GridOutcome::NeedMore);
        assert_eq!((st.row, st.col), (29, 1));
        go(&mut st, &rs, Nav::Top, 7);
        assert_eq!((st.row, st.col), (0, 0));
        // Vim's `G` and `gg` keep the column.
        st.col = 1;
        assert_eq!(go(&mut st, &rs, Nav::LastRow, 7), GridOutcome::NeedMore);
        assert_eq!((st.row, st.col), (29, 1));
        go(&mut st, &rs, Nav::FirstRow, 7);
        assert_eq!((st.row, st.col), (0, 1));
        // No columns or an error: never ask for more.
        for bad in [
            ResultSet::default(),
            ResultSet {
                columns: vec![col("a")],
                error: Some("e".into()),
                ..Default::default()
            },
        ] {
            let mut st = GridState::default();
            for nav in [Nav::Down, Nav::PageDown, Nav::Bottom, Nav::Row(9)] {
                assert_eq!(go(&mut st, &bad, nav, 5), GridOutcome::Moved);
            }
        }
    }

    #[test]
    fn nav_cases() {
        let mut rs = ResultSet::new(vec![col("a"), col("b"), col("c")]);
        rs.push_rows(
            (0..10)
                .map(|i| vec![Value::Int(i), Value::Int(i), Value::Int(i)])
                .collect(),
            true,
        );
        let mut st = GridState {
            row: 4,
            col: 1,
            ..Default::default()
        };
        go(&mut st, &rs, Nav::Home, 5);
        assert_eq!((st.row, st.col), (4, 0));
        go(&mut st, &rs, Nav::End, 5);
        assert_eq!((st.row, st.col), (4, 2));
        go(&mut st, &rs, Nav::Top, 5);
        assert_eq!((st.row, st.col), (0, 0));
        assert_eq!(go(&mut st, &rs, Nav::Bottom, 5), GridOutcome::Moved);
        assert_eq!((st.row, st.col), (9, 2));
        go(&mut st, &rs, Nav::Row(3), 5);
        assert_eq!((st.row, st.col), (2, 2));
        go(&mut st, &rs, Nav::Row(0), 5);
        assert_eq!(st.row, 0);
        go(&mut st, &rs, Nav::Row(99), 5);
        assert_eq!(st.row, 9);
        go(&mut st, &rs, Nav::HalfPageUp, 5);
        assert_eq!(st.row, 7);
        // Counts repeat relative moves.
        st.nav(
            &rs,
            NavInput {
                nav: Nav::Up,
                count: 3,
                extend: false,
            },
            5,
        );
        assert_eq!(st.row, 4);
        // `extend` sets the anchor where the cursor was and keeps it.
        st.nav(&rs, shift(Nav::Down), 5);
        assert_eq!(st.anchor, Some((4, 2)));
        st.nav(&rs, shift(Nav::Left), 5);
        assert_eq!(st.anchor, Some((4, 2)));
        assert_eq!((st.row, st.col), (5, 1));
        // A move without it drops the anchor.
        go(&mut st, &rs, Nav::Right, 5);
        assert_eq!(st.anchor, None);
        // An incomplete result asks for more when the end is reached.
        let mut more = ResultSet::new(vec![col("a")]);
        more.push_rows((0..5).map(|i| vec![Value::Int(i)]).collect(), false);
        let mut st = GridState::default();
        assert_eq!(go(&mut st, &more, Nav::Bottom, 5), GridOutcome::NeedMore);
        assert_eq!(st.row, 4);
        let mut st = GridState::default();
        assert_eq!(go(&mut st, &more, Nav::Row(50), 5), GridOutcome::NeedMore);
        assert_eq!(st.row, 4);
        assert_eq!(go(&mut st, &more, Nav::Row(2), 5), GridOutcome::Moved);
        assert_eq!(st.row, 1);
    }

    fn grid_3x3() -> ResultSet {
        let mut rs = ResultSet::new(vec![col("a"), col("b"), col("c")]);
        rs.push_rows(
            (0..3)
                .map(|r| (0..3).map(|c| Value::Int(r * 3 + c)).collect())
                .collect(),
            true,
        );
        rs
    }

    #[test]
    fn shift_moves_extend_rectangle() {
        let rs = grid_3x3();
        let mut st = GridState::default();
        st.nav(&rs, shift(Nav::Down), 5);
        st.nav(&rs, shift(Nav::Right), 5);
        assert_eq!(
            st.selection(),
            CellRange {
                rows: 0..=1,
                cols: 0..=1
            }
        );
        // Extending back past the anchor flips the rectangle.
        st.nav(&rs, shift(Nav::Left), 5);
        assert_eq!(st.selection().cols, 0..=0);
        go(&mut st, &rs, Nav::Down, 5);
        assert_eq!(st.anchor, None);
        assert_eq!(
            st.selection(),
            CellRange {
                rows: 2..=2,
                cols: 0..=0
            }
        );
    }

    #[test]
    fn ctrl_a_selects_all_loaded() {
        let rs = grid_3x3();
        let mut st = GridState::default();
        st.select_all(&rs);
        assert_eq!(
            st.selection(),
            CellRange {
                rows: 0..=2,
                cols: 0..=2
            }
        );
        // No rows loaded: nothing to select.
        let empty = ResultSet::new(vec![col("a")]);
        let mut st = GridState::default();
        st.select_all(&empty);
        assert_eq!(st.anchor, None);
    }

    #[test]
    fn select_columns_covers_every_loaded_row() {
        let rs = grid_3x3();
        let mut st = GridState {
            row: 1,
            col: 1,
            ..Default::default()
        };
        let (from, to) = st.selected_columns();
        st.select_columns(&rs, from, to);
        assert_eq!(
            st.selection(),
            CellRange {
                rows: 0..=2,
                cols: 1..=1
            }
        );
        assert_eq!((st.row, st.col), (0, 1));
        // Extending to another column keeps the first one.
        let (from, _) = st.selected_columns();
        st.select_columns(&rs, from, 2);
        assert_eq!(
            st.selection(),
            CellRange {
                rows: 0..=2,
                cols: 1..=2
            }
        );
        // Out of range columns are clamped; no rows, nothing happens.
        st.select_columns(&rs, 9, 9);
        assert_eq!(st.selection().cols, 2..=2);
        let empty = ResultSet::new(vec![col("a")]);
        let mut st = GridState::default();
        st.select_columns(&empty, 0, 0);
        assert_eq!(st.anchor, None);
    }

    #[test]
    fn visual_modes_select_cells_rows_and_columns() {
        let rs = grid_3x3();
        let mut st = GridState {
            row: 1,
            col: 1,
            ..Default::default()
        };
        let cells = |st: &GridState| clamp_range(&rs, &st.selection());
        // `v` starts at the cursor; plain moves extend.
        st.toggle_visual(GridVisual::Cells);
        assert_eq!(st.visual, Some(GridVisual::Cells));
        assert_eq!(cells(&st), Some((1..2, 1..2)));
        go(&mut st, &rs, Nav::Down, 5);
        go(&mut st, &rs, Nav::Right, 5);
        assert_eq!(cells(&st), Some((1..3, 1..3)));
        // `o` goes to the other corner: the same rectangle.
        st.other_corner();
        assert_eq!((st.row, st.col), (1, 1));
        assert_eq!(st.anchor, Some((2, 2)));
        assert_eq!(cells(&st), Some((1..3, 1..3)));
        // `V`: the rows, every column; `Ctrl+v`: the columns, every row.
        st.toggle_visual(GridVisual::Rows);
        assert_eq!(st.visual, Some(GridVisual::Rows));
        assert_eq!(cells(&st), Some((1..3, 0..3)));
        st.toggle_visual(GridVisual::Columns);
        assert_eq!(cells(&st), Some((0..3, 1..3)));
        // The same key again leaves it, and the selection with it.
        st.toggle_visual(GridVisual::Columns);
        assert_eq!(st.visual, None);
        assert_eq!(st.anchor, None);
        // A new visual mode starts at the cursor, not at an old anchor.
        st.nav(&rs, shift(Nav::Up), 5);
        assert!(st.anchor.is_some());
        st.toggle_visual(GridVisual::Cells);
        assert_eq!(st.anchor, Some((st.row, st.col)));
        st.leave_visual();
        assert_eq!((st.visual, st.anchor), (None, None));
        // `o` outside visual mode does nothing.
        st.other_corner();
        assert_eq!(st.anchor, None);
    }

    #[test]
    fn whole_columns_of_a_rows_selection_are_every_column() {
        let rs = grid_3x3();
        let mut st = GridState {
            row: 1,
            col: 1,
            ..Default::default()
        };
        // `V` highlights every column, so `Ctrl+Space` takes them all.
        st.toggle_visual(GridVisual::Rows);
        let (from, to) = st.selected_columns();
        st.select_columns(&rs, from, to);
        assert_eq!(clamp_range(&rs, &st.selection()), Some((0..3, 0..3)));
        // The other modes keep the anchor's and the cursor's columns.
        let mut st = GridState {
            col: 2,
            ..Default::default()
        };
        st.toggle_visual(GridVisual::Cells);
        st.col = 1;
        assert_eq!(st.selected_columns(), (2, 1));
    }

    #[test]
    fn other_selections_leave_visual_mode() {
        let rs = grid_3x3();
        let mut st = GridState::default();
        // A click without Shift drops it; with Shift it extends it.
        st.toggle_visual(GridVisual::Rows);
        st.select(2, 2, true);
        assert_eq!(st.visual, Some(GridVisual::Rows));
        assert_eq!(st.anchor, Some((0, 0)));
        st.select(1, 1, false);
        assert_eq!((st.visual, st.anchor), (None, None));
        // Select all and whole columns are selections of their own.
        st.toggle_visual(GridVisual::Rows);
        st.select_all(&rs);
        assert_eq!(st.visual, None);
        assert_eq!(clamp_range(&rs, &st.selection()), Some((0..3, 0..3)));
        st.toggle_visual(GridVisual::Cells);
        let (from, to) = st.selected_columns();
        st.select_columns(&rs, from, to);
        assert_eq!(st.visual, None);
        // Whole columns reach the last loaded row (the totals' "partial").
        let mut st = GridState::default();
        st.toggle_visual(GridVisual::Columns);
        assert_eq!(*st.selection().rows.end(), usize::MAX);
    }

    #[test]
    fn selected_data_submatrix() {
        let rs = grid_3x3();
        let (cols, rows) = selected_data(
            &rs,
            &CellRange {
                rows: 1..=2,
                cols: 1..=2,
            },
        );
        assert_eq!(
            cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["b", "c"]
        );
        assert_eq!(
            rows,
            vec![
                vec![Value::Int(4), Value::Int(5)],
                vec![Value::Int(7), Value::Int(8)]
            ]
        );
        // Out-of-range ends are limited to what exists.
        let (cols, rows) = selected_data(
            &rs,
            &CellRange {
                rows: 2..=9,
                cols: 2..=9,
            },
        );
        assert_eq!((cols.len(), rows), (1, vec![vec![Value::Int(8)]]));
        let (cols, rows) = selected_data(
            &rs,
            &CellRange {
                rows: 5..=9,
                cols: 0..=0,
            },
        );
        assert_eq!((cols.len(), rows.len()), (1, 0));
    }

    fn tab_with_rows(tabs: &mut ResultTabs, index: usize, sql: &str, n: i64) {
        tabs.start(index, sql.into());
        let t = tabs.current_mut().unwrap();
        t.rs = ResultSet::new(vec![col("x")]);
        t.rs.push_rows((0..n).map(|i| vec![Value::Int(i)]).collect(), true);
    }

    #[test]
    fn tabs_select_then_update_keeps_only_select() {
        let mut tabs = ResultTabs::default();
        tab_with_rows(&mut tabs, 0, "select x", 2);
        tabs.start(1, "update t set x = 1".into());
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs.active_index(), 1);
        tabs.finish_without_rows(1, true);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs.active().unwrap().index, 0);
        assert_eq!(tabs.active().unwrap().rs.row_count(), 2);
    }

    #[test]
    fn tabs_two_selects_last_active() {
        let mut tabs = ResultTabs::default();
        assert!(tabs.is_empty() && tabs.active().is_none() && tabs.current().is_none());
        tab_with_rows(&mut tabs, 0, "select a", 1);
        tab_with_rows(&mut tabs, 1, "select b", 3);
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs.active_index(), 1);
        assert_eq!(tabs.active().unwrap().sql, "select b");
        assert_eq!(tabs.current().unwrap().index, 1);
        let indexes: Vec<usize> = tabs.iter().map(|t| t.index).collect();
        assert_eq!(indexes, [0, 1]);
        tabs.clear();
        assert!(tabs.is_empty());
        assert_eq!(tabs.active_index(), 0);
    }

    #[test]
    fn tabs_only_dml_keeps_last_summary() {
        let mut tabs = ResultTabs::default();
        tabs.start(0, "insert into t values (1)".into());
        tabs.finish_without_rows(0, false);
        assert!(tabs.is_empty());
        tabs.start(1, "delete from t".into());
        tabs.finish_without_rows(1, true);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs.active().unwrap().index, 1);
    }

    #[test]
    fn tabs_failure_keeps_error_tab() {
        let mut tabs = ResultTabs::default();
        tab_with_rows(&mut tabs, 0, "select x", 2);
        tabs.prev();
        assert_eq!(tabs.active_index(), 0);
        tabs.start(1, "selec 1".into());
        tabs.fail(1, "selec 1", "syntax error".into(), None);
        assert_eq!(tabs.len(), 2);
        let active = tabs.active().unwrap();
        assert_eq!(active.index, 1);
        assert_eq!(active.rs.error.as_deref(), Some("syntax error"));
        assert!(active.rs.complete && !active.rs.can_fetch_more());
        // A failure without a tab of its own (e.g. never started) gets one.
        tabs.fail(2, "select 2", "boom".into(), None);
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs.active().unwrap().index, 2);
        assert_eq!(tabs.active().unwrap().sql, "select 2");
    }

    #[test]
    fn tabs_show_plan_fills_or_adds_the_tab() {
        use crate::plan::{parse, PlanFormat, RawPlan};
        let plan = parse(RawPlan {
            format: PlanFormat::SqliteRows,
            text: "2|0|SCAN t".into(),
            analyzed: false,
            notes: Vec::new(),
        });
        let mut tabs = ResultTabs::default();
        tabs.start(0, "select 1".into());
        tabs.show_plan(0, "select 1", plan.clone(), false);
        assert_eq!(tabs.len(), 1);
        let shown = tabs.active().unwrap().plan.as_deref().unwrap();
        assert_eq!(shown, &PlanTab::new(plan.clone()));
        assert_eq!((shown.cursor, shown.raw), (0, false));
        assert!(shown.collapsed.is_empty());
        // Without a tab of its own: one is added and shown.
        tabs.prev();
        tabs.show_plan(1, "select 2", plan.clone(), true);
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs.active_index(), 1);
        assert_eq!(tabs.active().unwrap().sql, "select 2");
        assert!(tabs.active().unwrap().plan.as_ref().unwrap().writes);
        // A failure replaces the plan.
        tabs.fail(1, "select 2", "boom".into(), None);
        assert!(tabs.active().unwrap().plan.is_none());
    }

    /// A plan of the given tree shape, as `(operation, children)`.
    fn plan_of(roots: Vec<crate::plan::PlanNode>) -> Plan {
        use crate::plan::{PlanFormat, RawPlan};
        Plan {
            roots,
            analyzed: false,
            planning_ms: None,
            execution_ms: None,
            raw: RawPlan {
                format: PlanFormat::MysqlTree,
                text: "-> raw".into(),
                analyzed: false,
                notes: Vec::new(),
            },
            notes: Vec::new(),
        }
    }

    fn pnode(op: &str, children: Vec<crate::plan::PlanNode>) -> crate::plan::PlanNode {
        crate::plan::PlanNode {
            operation: op.into(),
            object: None,
            cost: None,
            est_rows: None,
            actual: None,
            props: Vec::new(),
            children,
        }
    }

    /// a( b( c, d ), e )
    fn sample_tab() -> PlanTab {
        PlanTab::new(plan_of(vec![pnode(
            "a",
            vec![
                pnode("b", vec![pnode("c", vec![]), pnode("d", vec![])]),
                pnode("e", vec![]),
            ],
        )]))
    }

    fn ops(t: &PlanTab) -> Vec<String> {
        t.rows()
            .iter()
            .map(|r| t.plan.node(&r.path).unwrap().operation.clone())
            .collect()
    }

    #[test]
    fn plan_tab_navigation() {
        let mut t = sample_tab();
        assert_eq!(ops(&t), ["a", "b", "c", "d", "e"]);
        let depths: Vec<usize> = t.rows().iter().map(|r| r.depth).collect();
        assert_eq!(depths, [0, 1, 2, 2, 1]);
        // Collapsing hides the children.
        t.move_by(1);
        assert_eq!(t.cursor, 1);
        t.collapse();
        assert_eq!(ops(&t), ["a", "b", "e"]);
        assert!(t.rows()[1].collapsed && t.rows()[1].has_children);
        // On an already collapsed node, `collapse` goes to the parent.
        t.collapse();
        assert_eq!(t.cursor, 0);
        // On a root with children that is open, it collapses; the cursor
        // stays on it, and a root without a parent stays put when collapsed.
        t.collapse();
        assert_eq!(ops(&t), ["a"]);
        t.collapse();
        assert_eq!(t.cursor, 0);
        t.expand();
        assert_eq!(ops(&t), ["a", "b", "e"], "b stays collapsed");
        t.move_by(1);
        t.expand();
        assert_eq!(ops(&t), ["a", "b", "c", "d", "e"]);
        // A leaf: `collapse` goes to the parent, `expand` does nothing.
        t.move_by(1);
        t.expand();
        assert_eq!((t.cursor, t.rows().len()), (2, 5));
        t.collapse();
        assert_eq!(t.cursor, 1);
        // toggle
        t.toggle();
        assert_eq!(ops(&t), ["a", "b", "e"]);
        t.toggle();
        assert_eq!(t.rows().len(), 5);
        // The cursor never leaves the list.
        t.move_by(100);
        assert_eq!(t.cursor, 4);
        t.move_by(-100);
        assert_eq!(t.cursor, 0);
        t.end();
        assert_eq!(t.cursor, 4);
        t.home();
        assert_eq!(t.cursor, 0);
        t.page(1, 3);
        assert_eq!(t.cursor, 3);
        t.page(-1, 2);
        assert_eq!(t.cursor, 1);
        // Collapsing an ancestor of the cursor's row cannot strand it.
        t.end();
        t.cursor = 3;
        t.collapsed.insert(vec![0]);
        t.move_by(0);
        assert_eq!(t.cursor, 0);
        // The raw text keeps the cursor and scrolls on its own.
        t.collapsed.clear();
        t.cursor = 2;
        t.toggle_raw();
        assert!(t.raw);
        assert_eq!(t.cursor, 2);
        t.move_by(3);
        assert_eq!((t.cursor, t.raw_scroll), (2, 0), "one line of raw text");
        t.toggle_raw();
        assert!(!t.raw);
        assert_eq!(t.cursor, 2);
    }

    #[test]
    fn plan_tab_raw_scrolls_and_unreadable_opens_raw() {
        let mut plan = plan_of(vec![pnode("a", vec![])]);
        plan.raw.text = "1\n2\n3\n4".into();
        let mut t = PlanTab::new(plan);
        t.toggle_raw();
        t.move_by(2);
        assert_eq!(t.raw_scroll, 2);
        t.move_by(100);
        assert_eq!(t.raw_scroll, 3);
        t.move_by(-100);
        assert_eq!(t.raw_scroll, 0);
        t.end();
        assert_eq!(t.raw_scroll, 3);
        t.home();
        assert_eq!(t.raw_scroll, 0);
        // Without nodes there is nothing but the raw text.
        let t = PlanTab::new(plan_of(Vec::new()));
        assert!(t.raw);
        let mut t = t;
        t.toggle_raw();
        assert!(t.raw, "no tree to go back to");
        assert!(t.rows().is_empty());
        t.move_by(1);
        assert_eq!(t.cursor, 0);
    }

    #[test]
    fn plan_tab_raw_scrolls_sideways_within_the_longest_line() {
        let mut plan = plan_of(vec![pnode("a", vec![])]);
        plan.raw.text = format!("short\n-> {}\nx", "y".repeat(17));
        let mut t = PlanTab::new(plan);
        // The tree's keys do not touch the raw offset.
        t.expand();
        assert_eq!(t.raw_hscroll, 0);
        t.toggle_raw();
        // Left of the start stays at the start.
        t.collapse();
        assert_eq!(t.raw_hscroll, 0);
        t.expand();
        assert_eq!(t.raw_hscroll, 4);
        t.collapse();
        assert_eq!(t.raw_hscroll, 0);
        // Right stops inside the longest line (20 columns).
        for _ in 0..20 {
            t.expand();
        }
        assert_eq!(t.raw_hscroll, 19);
        // The vertical keys leave it alone, and the toggles reset it.
        t.end();
        assert_eq!(t.raw_hscroll, 19);
        t.toggle_raw();
        assert_eq!(t.raw_hscroll, 0);
        // The text is computed once.
        assert!(std::ptr::eq(t.raw_text(), t.raw_text()));
    }

    #[test]
    fn raw_text_per_format() {
        use crate::plan::PlanFormat::*;
        let with = |format, text: &str| {
            let mut plan = plan_of(vec![pnode("a", vec![])]);
            plan.raw.format = format;
            plan.raw.text = text.into();
            PlanTab::new(plan).raw_text().to_string()
        };
        // PostgreSQL: indented JSON, in the server's key order.
        assert_eq!(
            with(PostgresJson, r#"[{"Plan":{"Node Type":"Seq Scan","Alias":"t"}}]"#),
            "[\n  {\n    \"Plan\": {\n      \"Node Type\": \"Seq Scan\",\n      \"Alias\": \"t\"\n    }\n  }\n]"
        );
        assert!(
            with(MariadbJson, r#"{"query_block":{"select_id":1}}"#).contains("\n  \"query_block\"")
        );
        assert!(with(MysqlJson, r#"{"a":1}"#).contains("\n  \"a\": 1"));
        assert!(with(MongoJson, r#"{"ok":1.0}"#).contains("\n  \"ok\": 1.0"));
        // Text that is not JSON comes back as it is.
        assert_eq!(with(PostgresJson, "not json"), "not json");
        // MySQL TREE: as it is.
        assert_eq!(
            with(MysqlTree, "-> Table scan on t\n"),
            "-> Table scan on t\n"
        );
        // SQLite: the CLI's tree.
        assert_eq!(
            with(SqliteRows, "2|0|SCAN t\n3|0|SCAN u"),
            "QUERY PLAN\n|--SCAN t\n`--SCAN u"
        );
    }

    #[test]
    fn tabs_next_prev_wrap() {
        let mut tabs = ResultTabs::default();
        // No tabs: nothing to move, no panic.
        tabs.next();
        tabs.prev();
        for i in 0..3 {
            tab_with_rows(&mut tabs, i, "select 1", 1);
        }
        assert_eq!(tabs.active_index(), 2);
        tabs.next();
        assert_eq!(tabs.active_index(), 0);
        tabs.prev();
        assert_eq!(tabs.active_index(), 2);
        tabs.prev();
        assert_eq!(tabs.active().unwrap().index, 1);
        tabs.active_mut().unwrap().grid.row = 5;
        assert_eq!(tabs.iter().nth(1).unwrap().grid.row, 5);
    }

    #[test]
    fn cell_text_flattens_newlines() {
        assert_eq!(cell_text(&Value::Text("a\nb\tc".into())), "a↵b c");
        assert_eq!(cell_text(&Value::Text("a\r\nb".into())), "a↵b");
    }

    #[test]
    fn fit_truncates_by_display_width() {
        let f = fit("東京東京", 5);
        assert_eq!(f, "東京…");
        assert_eq!(f.width(), 5);
        assert_eq!(fit("ab", 4), "ab  ");
        // A wide char that does not fit is replaced by padding, not split.
        let g = fit("a東京", 3);
        assert_eq!(g.width(), 3);
        assert_eq!(g, "a… ");
        assert_eq!(fit("abc", 0), "");
    }
}
