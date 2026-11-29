//! Visual block (`Ctrl+v`): the rectangle of chars a block selection
//! covers and the edits made on it — taking it (`y`, `d`), changing its
//! chars (`r`, `~`, `u`, `U`), putting a block of rows (`p`, `P`) and
//! repeating the text typed by `I`, `A` or `c` on the block's other lines.
//!
//! Pure over a [`Buffer`]. Columns are chars, not screen cells
//! (Decision 5): with tabs or wide chars a block takes exactly the chars
//! it highlights, which may look ragged on screen.

use std::ops::RangeInclusive;

use super::VisualSpan;
use crate::editor::buffer::{Buffer, Pos};

/// A rectangle of chars: lines `first..=last`, columns `left..=right`
/// (`right` `None`: to the end of every line, after `$`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    /// First line.
    pub first: usize,
    /// Last line.
    pub last: usize,
    /// First column.
    pub left: usize,
    /// Last column; `None` runs to the end of each line.
    pub right: Option<usize>,
}

impl From<VisualSpan> for Block {
    /// The block a selection spans: a block as it is, a charwise one as
    /// the rectangle between its ends, lines as whole lines.
    fn from(span: VisualSpan) -> Block {
        match span {
            VisualSpan::Block {
                first,
                last,
                left,
                right,
            } => Block {
                first,
                last,
                left,
                right,
            },
            VisualSpan::Chars { start, end } => Block {
                first: start.line,
                last: end.line,
                left: start.col.min(end.col),
                right: Some(start.col.max(end.col)),
            },
            VisualSpan::Lines { first, last } => Block {
                first,
                last,
                left: 0,
                right: None,
            },
        }
    }
}

impl Block {
    /// The block's lines that exist in `buf`.
    fn lines(&self, buf: &Buffer) -> RangeInclusive<usize> {
        self.first..=self.last.min(buf.line_count() - 1)
    }

    /// The columns `[s, e)` the block takes on a line of `len` chars
    /// (empty when the line ends before the block).
    fn cols(&self, len: usize) -> (usize, usize) {
        let s = self.left.min(len);
        let e = self
            .right
            .map_or(len, |r| r.saturating_add(1).min(len))
            .max(s);
        (s, e)
    }
}

/// `n` spaces.
fn spaces(n: usize) -> String {
    " ".repeat(n)
}

/// The text of each line of the block, as `y` takes it: the part of the
/// line inside the block (a line that ends inside it gives what it has).
/// A line that ends before the block gives spaces as wide as the block, as
/// vim does — with `$`, as wide as the longest line's part plus one.
pub fn yank(buf: &Buffer, b: &Block) -> Vec<String> {
    let lines = b.lines(buf);
    let width = match b.right {
        Some(r) => r.saturating_sub(b.left) + 1,
        None => {
            let longest = lines.clone().map(|l| buf.line_len(l)).max().unwrap_or(0);
            (longest + 1).saturating_sub(b.left)
        }
    };
    lines
        .map(|l| {
            let len = buf.line_len(l);
            if len < b.left {
                return spaces(width);
            }
            let (s, e) = b.cols(len);
            buf.line(l).chars().skip(s).take(e - s).collect()
        })
        .collect()
}

/// `d`: deletes the block from every line (what each line has of it) and
/// returns its text as [`yank`] takes it. The cursor goes to the block's
/// top-left corner (first, where the undo step starts, then within the
/// line).
pub fn delete(buf: &mut Buffer, b: &Block) -> Vec<String> {
    let rows = yank(buf, b);
    let corner = Pos {
        line: b.first,
        col: b.left,
    };
    buf.set_cursor(corner);
    for l in b.lines(buf) {
        let (s, e) = b.cols(buf.line_len(l));
        if s < e {
            let a = buf.char_index(Pos { line: l, col: s });
            buf.replace_chars(a, a + (e - s), "", a);
        }
    }
    buf.set_cursor(corner);
    rows
}

/// `r`, `~`, `u`, `U`: maps every char of the block through `f` (one edit
/// per line that changes). The cursor goes to the block's top-left corner.
pub fn map_chars(buf: &mut Buffer, b: &Block, f: impl Fn(char) -> char) {
    let corner = Pos {
        line: b.first,
        col: b.left,
    };
    buf.set_cursor(corner);
    for l in b.lines(buf) {
        let (s, e) = b.cols(buf.line_len(l));
        if s == e {
            continue;
        }
        let a = buf.char_index(Pos { line: l, col: s });
        let old = buf.slice_chars(a, a + (e - s));
        let new: String = old.chars().map(&f).collect();
        if new != old {
            buf.replace_chars(a, a + (e - s), &new, a);
        }
    }
    buf.set_cursor(corner);
}

/// The rows of a block register's `text` (its lines) put `count` times
/// side by side: every copy but the last padded with spaces to the block's
/// width, as vim does.
pub fn rows(text: &str, count: usize) -> Vec<String> {
    let rows: Vec<&str> = text.split('\n').collect();
    let width = width_of(&rows);
    let count = count.max(1);
    rows.iter()
        .map(|row| {
            let mut padded = row.to_string();
            padded.push_str(&spaces(width - row.chars().count()));
            let mut out = padded.repeat(count - 1);
            out.push_str(row);
            out
        })
        .collect()
}

/// How many chars putting block `text` `count` times may take: its width
/// (padded) times its rows times the count.
pub fn put_size(text: &str, count: usize) -> usize {
    let rows: Vec<&str> = text.split('\n').collect();
    width_of(&rows)
        .saturating_mul(rows.len())
        .saturating_mul(count.max(1))
}

/// The width of a block: its longest row, in chars.
fn width_of<S: AsRef<str>>(rows: &[S]) -> usize {
    rows.iter()
        .map(|r| r.as_ref().chars().count())
        .max()
        .unwrap_or(0)
}

/// `p`/`P` of a block: puts row `i` of `lines` at column `at.col` of line
/// `at.line + i`. A line shorter than the column is padded with spaces up
/// to it; past the end of the text new lines are made (padded the same
/// way). A row with text after it on its line is padded with spaces to the
/// block's width (its longest row), so the text after stays aligned. The
/// cursor ends at `at`.
pub fn paste(buf: &mut Buffer, at: Pos, lines: &[String]) {
    let width = width_of(lines);
    for (i, row) in lines.iter().enumerate() {
        let l = at.line + i;
        if l >= buf.line_count() {
            let end = buf.len_chars();
            let s = format!("\n{}{row}", spaces(at.col));
            buf.replace_chars(end, end, &s, end);
            continue;
        }
        let len = buf.line_len(l);
        let mut s = spaces(at.col.saturating_sub(len));
        s.push_str(row);
        if len > at.col {
            s.push_str(&spaces(width - row.chars().count()));
        }
        let a = buf.char_index(Pos {
            line: l,
            col: at.col.min(len),
        });
        buf.replace_chars(a, a, &s, a);
    }
    buf.set_cursor(at);
}

/// The end of a block insert: puts `text` on every line of the block but
/// the first, at the column `col_of_line` gives for the line's length in
/// chars (`None` skips the line); a line shorter than its column is
/// padded with spaces up to it. The cursor stays where it is.
pub fn replicate(
    buf: &mut Buffer,
    b: &Block,
    col_of_line: impl Fn(usize) -> Option<usize>,
    text: &str,
) {
    let cursor = buf.cursor();
    for l in b.first + 1..=b.last.min(buf.line_count() - 1) {
        let len = buf.line_len(l);
        let Some(col) = col_of_line(len) else {
            continue;
        };
        let mut s = spaces(col.saturating_sub(len));
        s.push_str(text);
        let a = buf.char_index(Pos {
            line: l,
            col: col.min(len),
        });
        buf.replace_chars(a, a, &s, a);
    }
    buf.set_cursor(cursor);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(first: usize, last: usize, left: usize, right: Option<usize>) -> Block {
        Block {
            first,
            last,
            left,
            right,
        }
    }

    fn p(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }

    fn strings(rows: &[&str]) -> Vec<String> {
        rows.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn from_spans() {
        assert_eq!(
            Block::from(VisualSpan::Chars {
                start: p(0, 3),
                end: p(2, 1)
            }),
            block(0, 2, 1, Some(3))
        );
        assert_eq!(
            Block::from(VisualSpan::Lines { first: 1, last: 2 }),
            block(1, 2, 0, None)
        );
        let b = block(0, 1, 2, None);
        assert_eq!(
            Block::from(VisualSpan::Block {
                first: 0,
                last: 1,
                left: 2,
                right: None
            }),
            b
        );
    }

    #[test]
    fn yank_and_delete() {
        let mut buf = Buffer::from_text("abcd\nx\nab\nabcd");
        let b = block(0, 3, 1, Some(2));
        // A line ending before the block: spaces; inside it: what it has.
        assert_eq!(yank(&buf, &b), strings(&["bc", "", "b", "bc"]));
        let b2 = block(0, 3, 2, Some(2));
        assert_eq!(yank(&buf, &b2), strings(&["c", " ", "", "c"]));
        // `$`: to each line's end; short lines as wide as the longest part
        // plus one.
        let b3 = block(0, 3, 2, None);
        assert_eq!(yank(&buf, &b3), strings(&["cd", "   ", "", "cd"]));
        assert_eq!(delete(&mut buf, &b), strings(&["bc", "", "b", "bc"]));
        assert_eq!(buf.text(), "ad\nx\na\nad");
        assert_eq!(buf.cursor(), p(0, 1));
        // A block past the end of the text takes the lines there are.
        let mut buf = Buffer::from_text("ab");
        assert_eq!(delete(&mut buf, &block(0, 5, 0, None)), strings(&["ab"]));
        assert_eq!(buf.text(), "");
    }

    #[test]
    fn map_chars_on_what_each_line_has() {
        let mut buf = Buffer::from_text("abc\nx\nabc");
        map_chars(&mut buf, &block(0, 2, 1, Some(5)), |c| {
            c.to_ascii_uppercase()
        });
        assert_eq!(buf.text(), "aBC\nx\naBC");
        assert_eq!(buf.cursor(), p(0, 1));
        let mut buf = Buffer::from_text("ação\n東京");
        map_chars(&mut buf, &block(0, 1, 1, Some(1)), |_| '-');
        assert_eq!(buf.text(), "a-ão\n東-");
    }

    #[test]
    fn paste_pads_and_makes_lines() {
        let mut buf = Buffer::from_text("abcd\nab");
        paste(&mut buf, p(0, 3), &strings(&["X", "YY", "Z"]));
        assert_eq!(buf.text(), "abcX d\nab YY\n   Z");
        assert_eq!(buf.cursor(), p(0, 3));
        let mut buf = Buffer::from_text("");
        paste(&mut buf, p(0, 0), &strings(&["1", "2"]));
        assert_eq!(buf.text(), "1\n2");
        // Rows side by side for a count.
        assert_eq!(rows("X\nYY", 3), strings(&["X X X", "YYYYYY"]));
        assert_eq!(rows("ab", 1), strings(&["ab"]));
        assert_eq!(put_size("X\nYY", 3), 12);
    }

    #[test]
    fn replicate_where_the_column_says() {
        let mut buf = Buffer::from_text("abc\nx\nabc\n");
        buf.set_cursor(p(0, 1));
        let b = block(0, 3, 2, Some(2));
        replicate(&mut buf, &b, |len| (len >= 2).then_some(2), "--");
        assert_eq!(buf.text(), "abc\nx\nab--c\n");
        assert_eq!(buf.cursor(), p(0, 1));
        let mut buf = Buffer::from_text("a\nx\nabcd");
        replicate(&mut buf, &block(0, 2, 0, Some(2)), |_| Some(3), ";");
        assert_eq!(buf.text(), "a\nx  ;\nabc;d");
    }
}
