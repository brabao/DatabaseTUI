//! Paged query results and the cursor state of the result grid.

use std::time::Duration;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::db::types::{Column, ExecSummary, Value};

/// Rows fetched per page.
pub const PAGE_SIZE: usize = 500;
/// Narrowest a grid column is drawn.
pub const MIN_COL_WIDTH: u16 = 4;
/// Widest a grid column is drawn.
pub const MAX_COL_WIDTH: u16 = 40;

/// Rows loaded so far for one statement, plus how it went.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResultSet {
    /// Result columns.
    pub columns: Vec<Column>,
    /// Rows loaded so far.
    pub rows: Vec<Vec<Value>>,
    /// Whether the server has no more rows to give.
    pub complete: bool,
    /// Summary for statements that do not return rows.
    pub summary: Option<ExecSummary>,
    /// Time the statement took.
    pub elapsed: Option<Duration>,
    /// Error message when the statement failed.
    pub error: Option<String>,
}

impl ResultSet {
    /// Creates an empty, incomplete result with the given columns.
    pub fn new(columns: Vec<Column>) -> Self {
        ResultSet {
            columns,
            ..Default::default()
        }
    }

    /// Appends a page of rows and records whether more remain.
    pub fn push_rows(&mut self, rows: Vec<Vec<Value>>, complete: bool) {
        self.rows.extend(rows);
        self.complete = complete;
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
}

impl GridState {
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
        if d_row > 0 && !rs.complete && (len == 0 || target > last as isize) {
            self.row = last;
            return GridOutcome::NeedMore;
        }
        self.row = step(self.row, d_row, len);
        GridOutcome::Moved
    }

    /// Moves one page up or down; `height` is the number of visible rows.
    pub fn page(&mut self, rs: &ResultSet, down: bool, height: usize) -> GridOutcome {
        let h = height.max(1) as isize;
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
            if !rs.complete {
                return GridOutcome::NeedMore;
            }
        }
        GridOutcome::Moved
    }

    /// Handles a key press; `page_height` is the number of visible rows.
    pub fn handle_key(
        &mut self,
        rs: &ResultSet,
        key: crossterm::event::KeyEvent,
        page_height: usize,
    ) -> GridOutcome {
        use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
        if key.kind == KeyEventKind::Release {
            return GridOutcome::Moved;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Up => self.move_by(rs, -1, 0),
            KeyCode::Down => self.move_by(rs, 1, 0),
            KeyCode::Left => self.move_by(rs, 0, -1),
            KeyCode::Right => self.move_by(rs, 0, 1),
            KeyCode::PageUp => self.page(rs, false, page_height),
            KeyCode::PageDown => self.page(rs, true, page_height),
            KeyCode::Home => self.home(rs, ctrl),
            KeyCode::End => self.end(rs, ctrl),
            _ => GridOutcome::Moved,
        }
    }
}

fn step(pos: usize, delta: isize, len: usize) -> usize {
    let max = len.saturating_sub(1) as isize;
    (pos as isize).saturating_add(delta).clamp(0, max) as usize
}

/// One-line text of a cell: newlines become `↵`, `\r` is dropped, tabs and
/// other control characters become spaces.
pub fn cell_text(v: &Value) -> String {
    v.display()
        .chars()
        .filter(|&c| c != '\r')
        .map(|c| match c {
            '\n' => '↵',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

/// Display width of `s` in terminal columns.
pub fn text_width(s: &str) -> usize {
    s.width()
}

/// Column widths: the widest of header and loaded cells, within
/// [`MIN_COL_WIDTH`]..=[`MAX_COL_WIDTH`].
pub fn column_widths(rs: &ResultSet) -> Vec<u16> {
    let mut w: Vec<usize> = rs.columns.iter().map(|c| c.name.width()).collect();
    for row in &rs.rows {
        for (i, v) in row.iter().enumerate().take(w.len()) {
            w[i] = w[i].max(text_width(&cell_text(v)));
        }
    }
    w.into_iter()
        .map(|n| n.clamp(MIN_COL_WIDTH as usize, MAX_COL_WIDTH as usize) as u16)
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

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
