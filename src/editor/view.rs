//! Highlighted editor widget: line-number gutter, token colors, selection
//! (the editor's or vim's visual one), cursor-line background and
//! cursor-following scroll.

use std::ops::Range;

use ratatui::{
    buffer::Buffer as Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    widgets::StatefulWidget,
};

pub use super::buffer::is_invisible_format;
use super::buffer::{cell_width_at, cursor_cell, Buffer, Pos};
use super::tokens::TokenCache;
use super::vim::VisualSpan;
use crate::sql::{Token, TokenKind};
use crate::ui::Theme;

/// Scroll position of an [`EditorView`].
#[derive(Debug, Clone, Default)]
pub struct EditorViewState {
    /// First visible line.
    pub top_line: usize,
    /// First visible display column (not char column).
    pub left_col: usize,
}

/// The editor widget: draws a [`Buffer`] with SQL highlighting.
pub struct EditorView<'a> {
    /// Buffer to draw.
    pub buf: &'a Buffer,
    /// The buffer's tokens, synced with it (in the dialect to highlight)
    /// before drawing: the view only reads the lines it shows.
    pub tokens: &'a TokenCache,
    /// Colors.
    pub theme: &'a Theme,
    /// Whether the editor has focus.
    pub focused: bool,
    /// Find matches to highlight (sorted, non-overlapping byte ranges) and
    /// the index of the current one.
    pub search: Option<(&'a [Range<usize>], Option<usize>)>,
    /// Vim's visual selection, drawn as the selection (in place of the
    /// buffer's own).
    pub visual: Option<VisualSpan>,
    /// Snippet placeholder ranges in buffer chars, each with whether it is
    /// the active one (see [`SnippetSession::ranges`](crate::editor::SnippetSession::ranges)):
    /// drawn with a subtle background, the active one underlined.
    pub snippet_ranges: &'a [(Range<usize>, bool)],
    /// How the statements of the tab's last run went, by the line each
    /// starts on (sorted by line, one per line): drawn right after the
    /// line's number.
    pub run_marks: &'a [(usize, RunMark)],
    /// The spinner's frame, for a statement that runs now.
    pub spinner: &'a str,
}

/// How a statement of the last run went, shown next to the number of the
/// line it starts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RunMark {
    /// Ran without error (`✓`).
    Ok,
    /// Runs now (the spinner).
    Running,
    /// Stopped before it ended (`⊘`).
    Cancelled,
    /// Failed (`✗`).
    Error,
}

impl RunMark {
    /// The mark a line shows when statements of both marks start on it: the
    /// one that needs attention most (an error, then a cancel, then a run).
    pub fn worst(self, other: RunMark) -> RunMark {
        self.max(other)
    }

    /// The glyph and its color; `spinner` for a statement that runs.
    fn glyph<'a>(self, theme: &Theme, spinner: &'a str) -> (&'a str, Color) {
        match self {
            RunMark::Ok => ("✓", theme.ok),
            RunMark::Running => (spinner, theme.accent),
            RunMark::Cancelled => ("⊘", theme.warning),
            RunMark::Error => ("✗", theme.error),
        }
    }
}

/// Width of the gutter: line-number digits, the column of the run marks
/// ([`RunMark`]) and one space.
fn gutter_width(buf: &Buffer) -> usize {
    buf.line_count().to_string().len() + 2
}

/// Where a frame drew the editor's text: its area (the line-number
/// gutter included) and the scroll it was drawn with, to turn a screen
/// cell back into a position of the buffer (the mouse).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EditorGeometry {
    /// The area the view was drawn in.
    pub area: Rect,
    /// Width of the line-number gutter, in cells.
    pub gutter: u16,
    /// First line shown.
    pub top_line: usize,
    /// First display column shown.
    pub left_col: usize,
}

impl EditorGeometry {
    /// The geometry of a view of `buf` drawn in `area` scrolled as `state`.
    pub fn new(buf: &Buffer, area: Rect, state: &EditorViewState) -> EditorGeometry {
        EditorGeometry {
            area,
            gutter: u16::try_from(gutter_width(buf)).unwrap_or(u16::MAX),
            top_line: state.top_line,
            left_col: state.left_col,
        }
    }

    /// The position of `buf` drawn at screen cell `(x, y)`: the char whose
    /// cells hold it (the whole of a tab or a wide char), the end of the
    /// line past its last char, column 0 on the line numbers. A row above
    /// or below the area counts as its first or last row, and a row past
    /// the end of the text as the last line.
    pub fn pos_at(&self, x: u16, y: u16, buf: &Buffer) -> Pos {
        let last_row = self.area.height.saturating_sub(1);
        let row = y.saturating_sub(self.area.y).min(last_row);
        let line = (self.top_line + usize::from(row)).min(buf.line_count() - 1);
        let text_x = self.area.x.saturating_add(self.gutter);
        if x < text_x {
            return Pos { line, col: 0 };
        }
        let want = self.left_col + usize::from(x - text_x);
        let tab = buf.tab_width();
        let mut at = 0;
        for (col, c) in buf.line(line).chars().enumerate() {
            let w = cell_width_at(c, at, tab);
            if w > 0 && want < at + w {
                return Pos { line, col };
            }
            at += w;
        }
        Pos {
            line,
            col: buf.line_len(line),
        }
    }
}

impl EditorView<'_> {
    /// The screen column where the text starts in `area`, after the
    /// line-number gutter (at most `area`'s right edge).
    pub fn text_left(&self, area: Rect) -> u16 {
        let gutter = u16::try_from(gutter_width(self.buf)).unwrap_or(u16::MAX);
        area.x.saturating_add(gutter).min(area.right())
    }

    /// Screen position of the cursor within `area`, or `None` when it is
    /// outside the visible region. Uses display width, so wide chars count
    /// for two columns.
    pub fn cursor_screen_pos(&self, area: Rect, state: &EditorViewState) -> Option<(u16, u16)> {
        let cur = self.buf.cursor();
        let gutter = gutter_width(self.buf);
        let text_w = (area.width as usize)
            .checked_sub(gutter)
            .filter(|w| *w > 0)?;
        let row = cur.line.checked_sub(state.top_line)?;
        if row >= area.height as usize {
            return None;
        }
        let dcol = cursor_cell(&self.buf.line(cur.line), cur.col, self.buf.tab_width());
        let rel = dcol.checked_sub(state.left_col)?;
        if rel >= text_w {
            return None;
        }
        // Both fit in u16: bounded by `area` dimensions checked above.
        Some((area.x + (gutter + rel) as u16, area.y + row as u16))
    }

    fn color_for(&self, kind: TokenKind) -> Color {
        let t = self.theme;
        match kind {
            TokenKind::Keyword => t.keyword,
            TokenKind::Identifier | TokenKind::QuotedIdentifier => t.identifier,
            TokenKind::String => t.string,
            TokenKind::Number => t.number,
            TokenKind::Comment => t.comment,
            TokenKind::Parameter => t.accent,
            _ => t.text,
        }
    }

    /// Adjusts `state` so the cursor is inside the `rows` x `text_w` viewport.
    fn scroll_to_cursor(&self, state: &mut EditorViewState, rows: usize, text_w: usize) {
        let cur = self.buf.cursor();
        state.top_line = scrolled_top(self.buf, state.top_line, rows);
        if text_w == 0 {
            return;
        }
        let line = self.buf.line(cur.line);
        let dcol = cursor_cell(&line, cur.col, self.buf.tab_width());
        let tab = self.buf.tab_width();
        let cw = match line.chars().nth(cur.col) {
            None => 1,
            Some(c) => match cell_width_at(c, dcol, tab) {
                // A combining mark sits in the cell of its base: use the
                // base's width (2 after a wide char).
                0 => line
                    .chars()
                    .take(cur.col)
                    .fold((0, 0), |(at, last), b| {
                        let w = cell_width_at(b, at, tab);
                        (at + w, if w > 0 { w } else { last })
                    })
                    .1
                    .max(1),
                w => w,
            },
        };
        if dcol < state.left_col {
            state.left_col = dcol;
        } else if dcol + cw > state.left_col + text_w {
            state.left_col = dcol + cw - text_w;
        }
    }

    /// The selected char columns `[s, e)` of line `ln` (`line_chars` long):
    /// vim's visual selection when there is one, else the buffer's. Column
    /// `line_chars` is the line-break cell: a charwise or linewise selection
    /// that goes past it takes it, a block never does.
    fn selected_cols(&self, ln: usize, line_chars: usize) -> Option<(usize, usize)> {
        let past = line_chars + 1;
        let Some(span) = self.visual else {
            return self.buf.selection().and_then(|(a, b)| {
                if ln < a.line || ln > b.line {
                    return None;
                }
                let s = if ln == a.line { a.col } else { 0 };
                let e = if ln == b.line { b.col } else { past };
                Some((s, e))
            });
        };
        match span {
            VisualSpan::Chars { start, end } if (start.line..=end.line).contains(&ln) => {
                let s = if ln == start.line { start.col } else { 0 };
                let e = if ln == end.line {
                    (end.col + 1).min(past)
                } else {
                    past
                };
                Some((s, e))
            }
            VisualSpan::Lines { first, last } if (first..=last).contains(&ln) => Some((0, past)),
            VisualSpan::Block {
                first,
                last,
                left,
                right,
            } if (first..=last).contains(&ln) => {
                let e = right.map_or(line_chars, |r| r.saturating_add(1).min(line_chars));
                (left < e).then_some((left, e))
            }
            _ => None,
        }
    }

    /// Draws the display columns `cols` of line `ln` from screen cell
    /// `(x0, y)`; `tokens` (sorted, in byte offsets of the text) cover at
    /// least that line.
    ///
    /// A zero-width mark is appended to the first cell of the char drawn just
    /// before it. When no base was drawn (line start, after a tab, control
    /// char or `·`, or a base clipped by horizontal scroll) the mark is not
    /// drawn. Invisible format characters are drawn as `·`, so only genuine
    /// combining marks can be left without a base, which is harmless.
    fn draw_line(
        &self,
        frame: &mut Frame,
        tokens: &[Token],
        ln: usize,
        (x0, y): (u16, u16),
        cols: Range<usize>,
        line_bg: Option<Color>,
    ) {
        let line = self.buf.line(ln);
        let line_start = self.buf.byte_offset(Pos { line: ln, col: 0 });
        let line_chars = line.chars().count();
        let line_char0 = self.buf.char_index(Pos { line: ln, col: 0 });
        let sel = self.selected_cols(ln, line_chars);
        let (left, right) = (cols.start, cols.end);
        let mut tix = tokens.partition_point(|t| t.end <= line_start);
        let (matches, current) = self.search.unwrap_or((&[], None));
        let mut mix = matches.partition_point(|m| m.end <= line_start);
        let mut byte = line_start;
        let mut dcol = 0usize;
        // Screen x of the last char drawn whole, for combining marks.
        let mut last_x: Option<u16> = None;
        // Precedence: current match, selection, other matches, line.
        let style_at = |col: usize, fg: Color, hit: Option<usize>| {
            let selected = sel.is_some_and(|(s, e)| col >= s && col < e);
            let bg = match hit {
                Some(i) if Some(i) == current => Some(self.theme.search_current_bg),
                _ if selected => Some(self.theme.selection_bg),
                Some(_) => Some(self.theme.search_bg),
                None => line_bg,
            };
            let placeholder = self
                .snippet_ranges
                .iter()
                .find(|(r, _)| r.contains(&(line_char0 + col)));
            let bg = match (bg, placeholder) {
                (Some(bg), _) if hit.is_some() || selected => Some(bg),
                (_, Some(_)) => Some(self.theme.placeholder_bg),
                (bg, None) => bg,
            };
            let mut st = Style::default().fg(fg);
            if let Some(bg) = bg {
                st = st.bg(bg);
            }
            if placeholder.is_some_and(|(_, active)| *active) {
                st = st.add_modifier(Modifier::UNDERLINED);
            }
            st
        };
        for (col, ch) in line.chars().enumerate() {
            let len = ch.len_utf8();
            let w = cell_width_at(ch, dcol, self.buf.tab_width());
            while tix < tokens.len() && tokens[tix].end <= byte {
                tix += 1;
            }
            let fg = tokens
                .get(tix)
                .filter(|t| t.start <= byte)
                .map_or(self.theme.text, |t| self.color_for(t.kind));
            while mix < matches.len() && matches[mix].end <= byte {
                mix += 1;
            }
            let hit = matches.get(mix).filter(|m| m.start <= byte).map(|_| mix);
            byte += len;
            if w == 0 {
                // A combining mark joins the cell of the char before it.
                if let Some(x) = last_x {
                    let mut sym = frame[(x, y)].symbol().to_owned();
                    sym.push(ch);
                    frame[(x, y)].set_symbol(&sym);
                }
                continue;
            }
            last_x = None;
            if dcol >= right {
                return;
            }
            let end = dcol + w;
            if end > left {
                let style = style_at(col, fg, hit);
                if dcol >= left && end <= right && is_invisible_format(ch) {
                    let x = x0 + (dcol - left) as u16;
                    frame.set_string(x, y, "·", style.fg(self.theme.dim));
                } else if dcol >= left && end <= right && !ch.is_control() {
                    let mut tmp = [0u8; 4];
                    let x = x0 + (dcol - left) as u16;
                    frame.set_string(x, y, ch.encode_utf8(&mut tmp), style);
                    last_x = Some(x);
                    if w == 2 {
                        // `set_string` resets the trailing cell; keep its bg.
                        if let Some(bg) = style.bg {
                            frame[(x + 1, y)].set_bg(bg);
                        }
                    }
                } else {
                    // Control char, or a wide char cut by an edge: blanks.
                    for c in dcol.max(left)..end.min(right) {
                        frame.set_string(x0 + (c - left) as u16, y, " ", style);
                    }
                }
            }
            dcol = end;
        }
        // Selected newline cell.
        if sel.is_some_and(|(s, e)| line_chars >= s && line_chars < e)
            && dcol >= left
            && dcol < right
        {
            frame.set_string(
                x0 + (dcol - left) as u16,
                y,
                " ",
                Style::default().bg(self.theme.selection_bg),
            );
        }
    }
}

impl StatefulWidget for EditorView<'_> {
    type State = EditorViewState;

    fn render(self, area: Rect, frame: &mut Frame, state: &mut EditorViewState) {
        let area = area.intersection(frame.area);
        if area.width == 0 || area.height == 0 {
            return;
        }
        let gutter = gutter_width(self.buf);
        let text_w = (area.width as usize).saturating_sub(gutter);
        let rows = area.height as usize;
        self.scroll_to_cursor(state, rows, text_w);
        let tokens = self
            .tokens
            .tokens_in_lines(self.buf, state.top_line..state.top_line + rows);

        let base = Style::default().fg(self.theme.text);
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                frame[(x, y)].reset();
                frame[(x, y)].set_style(base);
            }
        }

        let cursor_line = self.buf.cursor().line;
        let digits = gutter - 2;
        for row in 0..rows {
            let ln = state.top_line + row;
            if ln >= self.buf.line_count() {
                break;
            }
            let y = area.y + row as u16;
            let is_cursor_line = ln == cursor_line;
            let line_bg = is_cursor_line.then_some(self.theme.cursor_line_bg);
            if let Some(bg) = line_bg {
                for x in area.left()..area.right() {
                    frame[(x, y)].set_bg(bg);
                }
            }
            let num = format!("{:>digits$}  ", ln + 1);
            let fg = if is_cursor_line && self.focused {
                self.theme.text
            } else {
                self.theme.dim
            };
            let mut gstyle = Style::default().fg(fg);
            if let Some(bg) = line_bg {
                gstyle = gstyle.bg(bg);
            }
            frame.set_stringn(area.x, y, &num, gutter.min(area.width as usize), gstyle);
            if let Ok(i) = self.run_marks.binary_search_by_key(&ln, |(l, _)| *l) {
                if digits < area.width as usize {
                    let (glyph, color) = self.run_marks[i].1.glyph(self.theme, self.spinner);
                    let x = area.x + digits as u16;
                    frame.set_stringn(x, y, glyph, 1, gstyle.fg(color));
                }
            }
            if text_w > 0 {
                let x0 = area.x + gutter as u16;
                let cols = state.left_col..state.left_col + text_w;
                self.draw_line(frame, &tokens, ln, (x0, y), cols, line_bg);
            }
        }
    }
}

/// The first line a view of `rows` text rows shows when it last started
/// at `top`: moved just enough to show the cursor's line (what drawing
/// does, so callers can tell the lines on screen beforehand).
pub fn scrolled_top(buf: &Buffer, top: usize, rows: usize) -> usize {
    let cur = buf.cursor().line;
    let top = top.min(buf.line_count() - 1);
    if cur < top {
        cur
    } else if cur >= top + rows {
        cur + 1 - rows
    } else {
        top
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Pos;
    use crate::sql::Dialect;
    use ratatui::{backend::TestBackend, Terminal};

    const SRC: &str = "select id -- c\nfrom t where n = 'x';";

    /// A token cache synced with `buf`.
    fn synced(buf: &Buffer, d: Dialect) -> TokenCache {
        let mut c = TokenCache::new();
        c.sync(buf, d);
        c
    }

    fn render(buf: &Buffer, w: u16, h: u16, state: &mut EditorViewState) -> Terminal<TestBackend> {
        render_with(buf, w, h, state, None)
    }

    fn render_with(
        buf: &Buffer,
        w: u16,
        h: u16,
        state: &mut EditorViewState,
        search: Option<(&[Range<usize>], Option<usize>)>,
    ) -> Terminal<TestBackend> {
        let theme = Theme::default();
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            let view = EditorView {
                buf,
                tokens: &synced(buf, Dialect::Generic),
                theme: &theme,
                focused: true,
                search,
                visual: None,
                snippet_ranges: &[],
                run_marks: &[],
                spinner: "",
            };
            f.render_stateful_widget(view, f.area(), state);
        })
        .unwrap();
        term
    }

    #[test]
    fn snippet_placeholders_highlighted() {
        let b = Buffer::from_text("select a, b\nfrom t");
        let theme = Theme::default();
        let ranges = [(7..8, true), (10..11, false)];
        let mut frame = Frame::empty(Rect::new(0, 0, 24, 2));
        let view = EditorView {
            buf: &b,
            tokens: &synced(&b, Dialect::Generic),
            theme: &theme,
            focused: true,
            search: None,
            visual: None,
            snippet_ranges: &ranges,
            run_marks: &[],
            spinner: "",
        };
        view.render(frame.area, &mut frame, &mut EditorViewState::default());
        // Gutter is "1  " (3 cells): char 7 is `a` at x = 10, char 10 is `b`.
        let active = &frame[(10, 0)];
        assert_eq!(active.symbol(), "a");
        assert_eq!(active.bg, theme.placeholder_bg);
        assert!(active.modifier.contains(Modifier::UNDERLINED));
        let other = &frame[(13, 0)];
        assert_eq!(other.symbol(), "b");
        assert_eq!(other.bg, theme.placeholder_bg);
        assert!(!other.modifier.contains(Modifier::UNDERLINED));
        assert_ne!(frame[(11, 0)].bg, theme.placeholder_bg);
        let mut term = Terminal::new(TestBackend::new(24, 2)).unwrap();
        term.draw(|f| {
            let view = EditorView {
                buf: &b,
                tokens: &synced(&b, Dialect::Generic),
                theme: &theme,
                focused: true,
                search: None,
                visual: None,
                snippet_ranges: &ranges,
                run_marks: &[],
                spinner: "",
            };
            f.render_stateful_widget(view, f.area(), &mut EditorViewState::default());
        })
        .unwrap();
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn view_snapshot() {
        let mut b = Buffer::from_text(SRC);
        b.set_cursor(Pos { line: 1, col: 5 });
        let mut st = EditorViewState::default();
        let term = render(&b, 50, 6, &mut st);
        insta::assert_snapshot!(term.backend());
    }

    #[test]
    fn view_keyword_colored() {
        let mut b = Buffer::from_text(SRC);
        b.set_cursor(Pos { line: 1, col: 5 });
        let mut st = EditorViewState::default();
        let term = render(&b, 50, 6, &mut st);
        let theme = Theme::default();
        let buf = term.backend().buffer();
        // Gutter is "1  " (one digit, the run mark column, a space).
        assert_eq!(buf[(3, 0)].symbol(), "s");
        assert_eq!(buf[(3, 0)].fg, theme.keyword);
        // `'x'` on line 2: "from t where n = 'x';" -> `'` at col 17.
        assert_eq!(buf[(3 + 17, 1)].symbol(), "'");
        assert_eq!(buf[(3 + 17, 1)].fg, theme.string);
        assert_eq!(buf[(3 + 19, 1)].fg, theme.string);
        // Comment on line 1.
        assert_eq!(buf[(3 + 10, 0)].fg, theme.comment);
        // Cursor line background applies only to the cursor line.
        assert_eq!(buf[(3, 1)].bg, theme.cursor_line_bg);
        assert_ne!(buf[(3, 0)].bg, theme.cursor_line_bg);
    }

    #[test]
    fn view_selection_background() {
        let mut b = Buffer::from_text("abcdef");
        b.set_cursor(Pos { line: 0, col: 1 });
        b.extend_selection_to(Pos { line: 0, col: 3 });
        let mut st = EditorViewState::default();
        let term = render(&b, 20, 3, &mut st);
        let theme = Theme::default();
        let buf = term.backend().buffer();
        assert_ne!(buf[(3, 0)].bg, theme.selection_bg);
        assert_eq!(buf[(4, 0)].bg, theme.selection_bg);
        assert_eq!(buf[(5, 0)].bg, theme.selection_bg);
        assert_ne!(buf[(6, 0)].bg, theme.selection_bg);
    }

    #[test]
    fn search_highlights() {
        let b = Buffer::from_text("ab ab ab\nxab");
        let matches = [0..2, 3..5, 6..8, 10..12];
        let mut st = EditorViewState::default();
        let term = render_with(&b, 20, 3, &mut st, Some((&matches, Some(1))));
        let theme = Theme::default();
        let buf = term.backend().buffer();
        // Gutter "1  ": text starts at x = 3. Line 0 is the cursor line.
        assert_eq!(buf[(3, 0)].bg, theme.search_bg);
        assert_eq!(buf[(4, 0)].bg, theme.search_bg);
        assert_eq!(buf[(5, 0)].bg, theme.cursor_line_bg);
        assert_eq!(buf[(6, 0)].bg, theme.search_current_bg);
        assert_eq!(buf[(7, 0)].bg, theme.search_current_bg);
        assert_eq!(buf[(9, 0)].bg, theme.search_bg);
        // Highlighting keeps the token colors.
        assert_eq!(buf[(6, 0)].fg, theme.identifier);
        // Second line: "xab" with the match on "ab".
        assert_ne!(buf[(3, 1)].bg, theme.search_bg);
        assert_eq!(buf[(4, 1)].bg, theme.search_bg);
        assert_eq!(buf[(5, 1)].bg, theme.search_bg);
        assert_ne!(buf[(6, 1)].bg, theme.search_bg);
    }

    #[test]
    fn current_match_wins_over_selection() {
        let mut b = Buffer::from_text("ab ab");
        b.set_cursor(Pos { line: 0, col: 0 });
        b.extend_selection_to(Pos { line: 0, col: 4 });
        let matches = [0..2, 3..5];
        let mut st = EditorViewState::default();
        let term = render_with(&b, 20, 2, &mut st, Some((&matches, Some(0))));
        let theme = Theme::default();
        let buf = term.backend().buffer();
        assert_eq!(buf[(3, 0)].bg, theme.search_current_bg);
        // A plain match under the selection shows the selection.
        assert_eq!(buf[(5, 0)].bg, theme.selection_bg);
        assert_eq!(buf[(6, 0)].bg, theme.selection_bg);
        assert_eq!(buf[(7, 0)].bg, theme.search_bg);
    }

    #[test]
    fn view_scrolls_to_cursor() {
        let text = (0..100)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut b = Buffer::from_text(&text);
        b.set_cursor(Pos { line: 80, col: 0 });
        let mut st = EditorViewState::default();
        render(&b, 30, 10, &mut st);
        assert!((71..=80).contains(&st.top_line), "top {}", st.top_line);
        // And back up.
        b.set_cursor(Pos { line: 3, col: 0 });
        render(&b, 30, 10, &mut st);
        assert!(st.top_line <= 3);
    }

    #[test]
    fn view_scrolls_horizontally_and_keeps_cursor_visible() {
        let mut b = Buffer::from_text(&"x".repeat(100));
        b.set_cursor(Pos { line: 0, col: 100 });
        let mut st = EditorViewState::default();
        let term = render(&b, 20, 3, &mut st);
        assert!(st.left_col > 0);
        let view = EditorView {
            buf: &b,
            tokens: &synced(&b, Dialect::Generic),
            theme: &Theme::default(),
            focused: true,
            search: None,
            visual: None,
            snippet_ranges: &[],
            run_marks: &[],
            spinner: "",
        };
        let (x, y) = view
            .cursor_screen_pos(Rect::new(0, 0, 20, 3), &st)
            .expect("visible");
        assert!(x < 20 && y == 0);
        drop(term);
    }

    /// Each row of `frame` as its symbols, then a line with the class of
    /// each cell's color: `K`eyword, `I`dentifier, `S`tring, `N`umber,
    /// `C`omment, `.` plain text, `g` dim (the gutter), `?` anything else.
    fn colors(frame: &Frame, theme: &Theme) -> String {
        let area = frame.area;
        let mut out = String::new();
        for y in area.top()..area.bottom() {
            let mut syms = String::new();
            let mut classes = String::new();
            for x in area.left()..area.right() {
                let cell = &frame[(x, y)];
                syms.push_str(cell.symbol());
                let class = match cell.fg {
                    c if c == theme.keyword => 'K',
                    c if c == theme.identifier => 'I',
                    c if c == theme.string => 'S',
                    c if c == theme.number => 'N',
                    c if c == theme.comment => 'C',
                    c if c == theme.text => '.',
                    c if c == theme.dim => 'g',
                    c if c == theme.accent => 'P',
                    _ => '?',
                };
                classes.push(class);
            }
            out.push_str(&format!("{syms}\n{classes}\n"));
        }
        out
    }

    #[test]
    fn uses_cache_tokens() {
        // Tabs, wide chars, tokens across lines (a string, a comment, a
        // whitespace run) and a view scrolled sideways, all together.
        let text = "\tselect '東京', \"名前\" -- 東 c\n\
                    from t\twhere x = 'multi\n\
                    line東' and y = 1.5; /* a\n\
                    \t b */ select 2\n\
                    \n\
                    \t\tsel東ect $1";
        let mut b = Buffer::from_text(text);
        b.set_tab_width(4);
        b.set_cursor(Pos { line: 1, col: 22 });
        let theme = Theme::default();
        let mut frame = Frame::empty(Rect::new(0, 0, 14, 6));
        let mut st = EditorViewState {
            left_col: 9,
            ..EditorViewState::default()
        };
        let view = EditorView {
            buf: &b,
            tokens: &synced(&b, Dialect::Postgres),
            theme: &theme,
            focused: true,
            search: None,
            visual: None,
            snippet_ranges: &[],
            run_marks: &[],
            spinner: "",
        };
        view.render(frame.area, &mut frame, &mut st);
        assert_eq!(st.left_col, 13, "scrolled to the cursor");
        insta::assert_snapshot!(colors(&frame, &theme));
    }

    #[test]
    fn pos_at() {
        let mut b = Buffer::from_text("abc\n東京x\n\tz\nlast");
        b.set_tab_width(4);
        // Text area at (10, 5), 20x4; gutter "1  " = 3 cells, so the text
        // starts at x = 13.
        let area = Rect::new(10, 5, 20, 4);
        let st = EditorViewState::default();
        let g = EditorGeometry::new(&b, area, &st);
        let at = |g: &EditorGeometry, x, y| g.pos_at(x, y, &b);
        assert_eq!(at(&g, 13, 5), Pos { line: 0, col: 0 });
        assert_eq!(at(&g, 15, 5), Pos { line: 0, col: 2 });
        // After the end of the line: the end.
        assert_eq!(at(&g, 26, 5), Pos { line: 0, col: 3 });
        // A wide char: both halves are that char.
        assert_eq!(at(&g, 13, 6), Pos { line: 1, col: 0 });
        assert_eq!(at(&g, 14, 6), Pos { line: 1, col: 0 });
        assert_eq!(at(&g, 16, 6), Pos { line: 1, col: 1 });
        assert_eq!(at(&g, 17, 6), Pos { line: 1, col: 2 });
        // Inside a tab: the tab.
        assert_eq!(at(&g, 13, 7), Pos { line: 2, col: 0 });
        assert_eq!(at(&g, 16, 7), Pos { line: 2, col: 0 });
        assert_eq!(at(&g, 17, 7), Pos { line: 2, col: 1 });
        // On the line numbers: column 0.
        assert_eq!(at(&g, 10, 6), Pos { line: 1, col: 0 });
        assert_eq!(at(&g, 11, 8), Pos { line: 3, col: 0 });
        // Below the last line: the last line.
        let small = EditorGeometry::new(&b, Rect::new(10, 5, 20, 10), &st);
        assert_eq!(at(&small, 14, 14), Pos { line: 3, col: 1 });
        // Scrolled down one line and right two columns.
        let st = EditorViewState {
            top_line: 1,
            left_col: 2,
        };
        let g = EditorGeometry::new(&b, area, &st);
        assert_eq!(at(&g, 13, 5), Pos { line: 1, col: 1 });
        assert_eq!(at(&g, 15, 5), Pos { line: 1, col: 2 });
        assert_eq!(at(&g, 13, 6), Pos { line: 2, col: 0 });
        assert_eq!(at(&g, 15, 6), Pos { line: 2, col: 1 });
        // The gutter is still column 0, scrolled or not.
        assert_eq!(at(&g, 10, 7), Pos { line: 3, col: 0 });
        // A buffer of 10+ lines has a 4-cell gutter.
        let long = Buffer::from_text(&"x\n".repeat(12));
        let g = EditorGeometry::new(&long, area, &EditorViewState::default());
        assert_eq!(g.gutter, 4);
        assert_eq!(g.pos_at(13, 5, &long), Pos { line: 0, col: 0 });
        assert_eq!(g.pos_at(14, 5, &long), Pos { line: 0, col: 0 });
        assert_eq!(g.pos_at(15, 5, &long), Pos { line: 0, col: 1 });
    }

    fn view_of(b: &Buffer) -> EditorView<'_> {
        // Leaked theme/tokens keep the helper short; tests only.
        EditorView {
            buf: b,
            tokens: Box::leak(Box::new(synced(b, Dialect::Generic))),
            theme: Box::leak(Box::new(Theme::default())),
            focused: true,
            search: None,
            visual: None,
            snippet_ranges: &[],
            run_marks: &[],
            spinner: "",
        }
    }

    #[test]
    fn combining_marks_share_the_letter_cell() {
        let mut b = Buffer::from_text("e\u{301}xa\u{308}");
        let mut st = EditorViewState::default();
        let term = render(&b, 12, 2, &mut st);
        let buf = term.backend().buffer();
        // Gutter "1  " = 3 cells.
        assert_eq!(buf[(3, 0)].symbol(), "e\u{301}");
        assert_eq!(buf[(4, 0)].symbol(), "x");
        assert_eq!(buf[(5, 0)].symbol(), "a\u{308}");
        // The cursor on the accent, and after it.
        let area = Rect::new(0, 0, 12, 2);
        b.set_cursor(Pos { line: 0, col: 1 });
        assert_eq!(view_of(&b).cursor_screen_pos(area, &st), Some((3, 0)));
        b.set_cursor(Pos { line: 0, col: 2 });
        assert_eq!(view_of(&b).cursor_screen_pos(area, &st), Some((4, 0)));
        // Search highlight and selection cover the accented cell.
        let matches = [0..2, 5..6];
        b.set_cursor(Pos { line: 0, col: 3 });
        let term = render_with(&b, 12, 2, &mut st, Some((&matches, None)));
        assert_eq!(
            term.backend().buffer()[(3, 0)].bg,
            Theme::default().search_bg
        );
        b.set_cursor(Pos { line: 0, col: 0 });
        b.extend_selection_to(Pos { line: 0, col: 2 });
        let term = render(&b, 12, 2, &mut st);
        let buf = term.backend().buffer();
        assert_eq!(buf[(3, 0)].bg, Theme::default().selection_bg);
        assert_ne!(buf[(4, 0)].bg, Theme::default().selection_bg);
    }

    #[test]
    fn combining_mark_after_wide_char_joins_its_first_cell() {
        let b = Buffer::from_text("東\u{301}x");
        let mut st = EditorViewState::default();
        let term = render(&b, 12, 2, &mut st);
        let buf = term.backend().buffer();
        assert_eq!(buf[(3, 0)].symbol(), "東\u{301}");
        assert_eq!(buf[(5, 0)].symbol(), "x");
    }

    #[test]
    fn scroll_uses_the_wide_base_width_for_an_accent() {
        let mut b = Buffer::from_text("ab東\u{301}");
        b.set_cursor(Pos { line: 0, col: 3 });
        let mut st = EditorViewState::default();
        // Gutter 3, text width 3: 東 is cells 2..4, so the right edge of the
        // accent's cell (4) needs left_col 1 (it would be 0 with width 1).
        render(&b, 6, 2, &mut st);
        assert_eq!(st.left_col, 1);
    }

    #[test]
    fn more_invisible_chars_draw_a_dim_mark() {
        for c in ['\u{61C}', '\u{E0041}', '\u{AD}', '\u{2028}', '\u{FFA0}'] {
            let b = Buffer::from_text(&format!("a{c}b"));
            let mut st = EditorViewState::default();
            let term = render(&b, 12, 2, &mut st);
            let buf = term.backend().buffer();
            assert_eq!(buf[(4, 0)].symbol(), "\u{b7}", "{c:?}");
            assert_eq!(buf[(5, 0)].symbol(), "b", "{c:?}");
        }
        // Variation selectors are combining marks and stay attached.
        let b = Buffer::from_text("a\u{FE0F}b");
        let mut st = EditorViewState::default();
        let term = render(&b, 12, 2, &mut st);
        let buf = term.backend().buffer();
        assert_eq!(buf[(3, 0)].symbol(), "a\u{FE0F}");
        assert_eq!(buf[(4, 0)].symbol(), "b");
    }

    #[test]
    fn invisible_format_chars_draw_a_dim_mark() {
        let b = Buffer::from_text("a\u{202E}b\u{200B}c");
        let mut st = EditorViewState::default();
        let term = render(&b, 12, 2, &mut st);
        let buf = term.backend().buffer();
        let theme = Theme::default();
        let syms: String = (3..8).map(|x| buf[(x, 0)].symbol().to_owned()).collect();
        assert_eq!(syms, "a\u{b7}b\u{b7}c");
        assert_eq!(buf[(4, 0)].fg, theme.dim);
        assert_eq!(buf[(6, 0)].fg, theme.dim);
        assert!(is_invisible_format('\u{FEFF}') && !is_invisible_format('\u{301}'));
    }

    #[test]
    fn pos_at_with_combining_marks_and_invisible_chars() {
        // "e" + accent, then an invisible char, then "x".
        let b = Buffer::from_text("e\u{301}\u{202E}x");
        let st = EditorViewState::default();
        let g = EditorGeometry::new(&b, Rect::new(0, 0, 20, 3), &st);
        // Cells from x = 3: "e\u{301}", "\u{b7}", "x".
        assert_eq!(g.pos_at(3, 0, &b), Pos { line: 0, col: 0 });
        assert_eq!(g.pos_at(4, 0, &b), Pos { line: 0, col: 2 });
        assert_eq!(g.pos_at(5, 0, &b), Pos { line: 0, col: 3 });
        assert_eq!(g.pos_at(6, 0, &b), Pos { line: 0, col: 4 });
    }

    #[test]
    fn tab_wide_char_and_horizontal_scroll_together() {
        let mut b = Buffer::from_text("\t東京e\u{301}x");
        b.set_tab_width(4);
        b.set_cursor(Pos { line: 0, col: 3 });
        let mut st = EditorViewState {
            top_line: 0,
            left_col: 5,
        };
        // Tab 0..4, 東 4..6, 京 6..8, e 8, x 9. Left edge cuts 東.
        let term = render(&b, 10, 2, &mut st);
        let buf = term.backend().buffer();
        assert_eq!(buf[(3, 0)].symbol(), " ");
        assert_eq!(buf[(4, 0)].symbol(), "京");
        assert_eq!(buf[(6, 0)].symbol(), "e\u{301}");
        assert_eq!(buf[(7, 0)].symbol(), "x");
        let g = EditorGeometry::new(&b, Rect::new(0, 0, 10, 2), &st);
        assert_eq!(g.pos_at(3, 0, &b), Pos { line: 0, col: 1 });
        assert_eq!(g.pos_at(5, 0, &b), Pos { line: 0, col: 2 });
        assert_eq!(g.pos_at(6, 0, &b), Pos { line: 0, col: 3 });
        assert_eq!(g.pos_at(7, 0, &b), Pos { line: 0, col: 5 });
    }

    #[test]
    fn cursor_pos_wide_chars() {
        let mut b = Buffer::from_text("東京x");
        b.set_cursor(Pos { line: 0, col: 2 });
        let theme = Theme::default();
        let view = EditorView {
            buf: &b,
            tokens: &synced(&b, Dialect::Generic),
            theme: &theme,
            focused: true,
            search: None,
            visual: None,
            snippet_ranges: &[],
            run_marks: &[],
            spinner: "",
        };
        let st = EditorViewState::default();
        let area = Rect::new(3, 2, 30, 5);
        // Gutter: 1 digit, the run mark column, a space = 3.
        assert_eq!(view.cursor_screen_pos(area, &st), Some((3 + 3 + 4, 2)));
    }

    #[test]
    fn tab_expands_to_tab_stop() {
        let mut b = Buffer::from_text("\tx");
        b.set_tab_width(4);
        b.set_cursor(Pos { line: 0, col: 1 });
        let mut st = EditorViewState::default();
        let term = render(&b, 20, 3, &mut st);
        // Gutter: 1 digit, the run mark column, a space = 3.
        assert_eq!(term.backend().buffer()[(3 + 4, 0)].symbol(), "x");
        assert_eq!(term.backend().buffer()[(3 + 1, 0)].symbol(), " ");
        let view = EditorView {
            buf: &b,
            tokens: &synced(&b, Dialect::Generic),
            theme: &Theme::default(),
            focused: true,
            search: None,
            visual: None,
            snippet_ranges: &[],
            run_marks: &[],
            spinner: "",
        };
        assert_eq!(
            view.cursor_screen_pos(Rect::new(0, 0, 20, 3), &st),
            Some((3 + 4, 0))
        );
        // A tab after text only reaches the next stop.
        let mut b = Buffer::from_text("ab\tx");
        b.set_tab_width(4);
        b.set_cursor(Pos { line: 0, col: 3 });
        let term = render(&b, 20, 3, &mut st);
        assert_eq!(term.backend().buffer()[(3 + 4, 0)].symbol(), "x");
    }

    #[test]
    fn never_panics_on_tiny_or_zero_areas() {
        let mut b = Buffer::from_text("東京東京x\n日本");
        b.set_cursor(Pos { line: 1, col: 2 });
        for (w, h) in [
            (0, 0),
            (0, 5),
            (5, 0),
            (1, 1),
            (2, 1),
            (3, 2),
            (4, 3),
            (7, 3),
        ] {
            let mut st = EditorViewState::default();
            render(&b, w, h, &mut st);
            render(&b, w, h, &mut st);
        }
    }

    #[test]
    fn draw_line_never_panics_for_any_clip_window() {
        let b = Buffer::from_text("東京東京x\n日本");
        let theme = Theme::default();
        let view = EditorView {
            buf: &b,
            tokens: &synced(&b, Dialect::Generic),
            theme: &theme,
            focused: true,
            search: None,
            visual: None,
            snippet_ranges: &[],
            run_marks: &[],
            spinner: "",
        };
        for left in 0..12 {
            for text_w in 1..8 {
                let mut frame = Frame::empty(Rect::new(0, 0, 20, 3));
                let toks = view.tokens.tokens_in_lines(&b, 0..1);
                view.draw_line(&mut frame, &toks, 0, (2, 0), left..left + text_w, None);
            }
        }
    }

    #[test]
    fn wide_char_cut_by_left_edge_renders_space() {
        // Cursor on line 1 col 3 keeps left_col = 1 valid (no re-scroll).
        let mut b = Buffer::from_text("東京x\nabcdef");
        b.set_cursor(Pos { line: 1, col: 3 });
        let mut st = EditorViewState {
            left_col: 1,
            ..EditorViewState::default()
        };
        let term = render(&b, 8, 2, &mut st);
        assert_eq!(st.left_col, 1, "scroll must not have moved");
        let buf = term.backend().buffer();
        // Text starts at x = 3. Column 0 is the right half of 東: blank.
        assert_eq!(buf[(3, 0)].symbol(), " ");
        // 京 occupies display columns 2..4 -> screen cells 4..6.
        assert_eq!(buf[(4, 0)].symbol(), "京");
        assert_eq!(buf[(6, 0)].symbol(), "x");
    }

    #[test]
    fn wide_char_cut_by_right_edge_renders_space() {
        let mut b = Buffer::from_text("東京x\nabc");
        b.set_cursor(Pos { line: 1, col: 0 });
        let mut st = EditorViewState::default();
        // Width 6 = gutter 3 + 3 text cells: 東 fits, 京 is cut.
        let term = render(&b, 6, 2, &mut st);
        assert_eq!(st.left_col, 0);
        let buf = term.backend().buffer();
        assert_eq!(buf[(3, 0)].symbol(), "東");
        assert_eq!(buf[(5, 0)].symbol(), " ");
    }

    #[test]
    fn wide_glyph_background_covers_both_cells() {
        let mut b = Buffer::from_text("東京");
        b.set_cursor(Pos { line: 0, col: 0 });
        b.extend_selection_to(Pos { line: 0, col: 1 });
        let mut st = EditorViewState::default();
        let theme = Theme::default();
        // Render straight into a ratatui buffer: the terminal backend's diff
        // skips the trailing cell of wide glyphs.
        let mut buf = Frame::empty(Rect::new(0, 0, 10, 1));
        let view = EditorView {
            buf: &b,
            tokens: &synced(&b, Dialect::Generic),
            theme: &theme,
            focused: true,
            search: None,
            visual: None,
            snippet_ranges: &[],
            run_marks: &[],
            spinner: "",
        };
        view.render(buf.area, &mut buf, &mut st);
        assert_eq!(buf[(3, 0)].symbol(), "東");
        assert_eq!(buf[(3, 0)].bg, theme.selection_bg);
        assert_eq!(buf[(4, 0)].bg, theme.selection_bg);
        // 京 is unselected on the cursor line: both cells use the line bg.
        assert_eq!(buf[(5, 0)].bg, theme.cursor_line_bg);
        assert_eq!(buf[(6, 0)].bg, theme.cursor_line_bg);
    }

    #[test]
    fn visual_char_line_block_render() {
        use crate::editor::vim::VisualSpan;
        let theme = Theme::default();
        // The cells of rows 0..3 (gutter "1  " of three cells) whose background
        // is the selection's.
        let painted = |text: &str, span: VisualSpan| -> Vec<Vec<usize>> {
            let mut b = Buffer::from_text(text);
            // Keep the cursor line (with its own background) out of the way.
            b.set_cursor(Pos { line: 3, col: 0 });
            let mut frame = Frame::empty(Rect::new(0, 0, 13, 4));
            let view = EditorView {
                buf: &b,
                tokens: &synced(&b, Dialect::Generic),
                theme: &theme,
                focused: true,
                search: None,
                visual: Some(span),
                snippet_ranges: &[],
                run_marks: &[],
                spinner: "",
            };
            view.render(frame.area, &mut frame, &mut EditorViewState::default());
            (0..3)
                .map(|y| {
                    (3..13)
                        .filter(|&x| frame[(x, y)].bg == theme.selection_bg)
                        .map(|x| usize::from(x - 3))
                        .collect()
                })
                .collect()
        };
        // Chars from (0,1) to (1,0): `bc`, line 0's line break, `d`.
        let span = VisualSpan::Chars {
            start: Pos { line: 0, col: 1 },
            end: Pos { line: 1, col: 0 },
        };
        assert_eq!(
            painted("abc\nde\nf\nz", span),
            vec![vec![1, 2, 3], vec![0], vec![]]
        );
        // Whole lines, with their line breaks.
        let span = VisualSpan::Lines { first: 0, last: 1 };
        assert_eq!(
            painted("abc\nde\nf\nz", span),
            vec![vec![0, 1, 2, 3], vec![0, 1, 2], vec![]]
        );
        // A block: its columns on every line that reaches them.
        let span = VisualSpan::Block {
            first: 0,
            last: 2,
            left: 1,
            right: Some(2),
        };
        assert_eq!(
            painted("abcd\nx\nabcd\nz", span),
            vec![vec![1, 2], vec![], vec![1, 2]]
        );
        // A block to the end of the lines stops at their last char.
        let span = VisualSpan::Block {
            first: 0,
            last: 1,
            left: 1,
            right: None,
        };
        assert_eq!(
            painted("abcd\nab\nx\nz", span),
            vec![vec![1, 2, 3], vec![1], vec![]]
        );
    }

    fn placeholder_frame(
        text: &str,
        ranges: &[(Range<usize>, bool)],
        st: &mut EditorViewState,
        w: u16,
        h: u16,
    ) -> Frame {
        let b = Buffer::from_text(text);
        let theme = Theme::default();
        let mut frame = Frame::empty(Rect::new(0, 0, w, h));
        let view = EditorView {
            buf: &b,
            tokens: &synced(&b, Dialect::Generic),
            theme: &theme,
            focused: true,
            search: None,
            visual: None,
            snippet_ranges: ranges,
            run_marks: &[],
            spinner: "",
        };
        view.render(frame.area, &mut frame, st);
        frame
    }

    #[test]
    fn placeholder_on_second_line() {
        // "select a\nfrom t": line 1 starts at char 9; `t` is char 14.
        let theme = Theme::default();
        let mut st = EditorViewState::default();
        let frame = placeholder_frame("select a\nfrom t", &[(14..15, true)], &mut st, 24, 2);
        // Gutter "2  " is 3 cells; `t` is column 5 -> x = 8.
        let t = &frame[(8, 1)];
        assert_eq!(t.symbol(), "t");
        assert_eq!(t.bg, theme.placeholder_bg);
        assert!(t.modifier.contains(Modifier::UNDERLINED));
        // Nothing on line 0 is highlighted, nor the rest of line 1.
        assert!((0..24u16).all(|x| frame[(x, 0)].bg != theme.placeholder_bg));
        assert_ne!(frame[(7, 1)].bg, theme.placeholder_bg);
    }

    #[test]
    fn placeholder_in_horizontally_scrolled_view() {
        let theme = Theme::default();
        // Placeholder on chars 5..8 ("fgh") of "abcdefghij".
        let mut st = EditorViewState {
            left_col: 4,
            ..EditorViewState::default()
        };
        let mut b = Buffer::from_text("abcdefghij");
        b.set_cursor(Pos { line: 0, col: 5 });
        let ranges = [(5..8, false)];
        let mut frame = Frame::empty(Rect::new(0, 0, 9, 1));
        let view = EditorView {
            buf: &b,
            tokens: &synced(&b, Dialect::Generic),
            theme: &theme,
            focused: true,
            search: None,
            visual: None,
            snippet_ranges: &ranges,
            run_marks: &[],
            spinner: "",
        };
        view.render(frame.area, &mut frame, &mut st);
        assert_eq!(st.left_col, 4, "scroll must not have moved");
        // Gutter is 3 cells; column 4 (`e`) at x = 3, so `f` at 4.
        assert_eq!(frame[(3, 0)].symbol(), "e");
        assert_ne!(frame[(3, 0)].bg, theme.placeholder_bg);
        for (x, s) in [(4, "f"), (5, "g"), (6, "h")] {
            assert_eq!(frame[(x, 0)].symbol(), s);
            assert_eq!(frame[(x, 0)].bg, theme.placeholder_bg, "x={x}");
        }
        assert_ne!(frame[(7, 0)].bg, theme.placeholder_bg);
    }
}
