//! Operators over char and line ranges, the register they fill, and the
//! other editing commands of normal mode (`J`, `r`, `~`); also their visual
//! forms, over a [`VisualSpan`] (a block's through [`super::block`]). The
//! format operator (`=`) only names its lines ([`operator_lines`],
//! [`span_lines`]): the app formats them.

use std::ops::Range;

use super::block::{self, Block};
use super::motion::{first_non_blank, is_blank, MotionKind, Target};
use super::VisualSpan;
use crate::editor::buffer::{Buffer, Pos};

/// What kind of text a [`Register`] holds, which decides how it is pasted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RegisterKind {
    /// Part of a line (or a run across lines): pasted at the cursor.
    #[default]
    Char,
    /// Whole lines, ending in `\n`: pasted above or below the line.
    Line,
    /// A visual block, its lines joined by `\n`: pasted as a block.
    Block,
}

/// The single (unnamed) register: the text of the last yank, delete or
/// change.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Register {
    /// The text.
    pub text: String,
    /// How it was taken.
    pub kind: RegisterKind,
}

/// An operator, applied to the range of a motion or text object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    /// `d`: delete the range.
    Delete,
    /// `c`: delete the range and start inserting there.
    Change,
    /// `y`: copy the range.
    Yank,
    /// `=`: format the lines of the range (always whole lines, as vim's
    /// `=`). The engine edits nothing: it asks the app to format them.
    Format,
}

impl Operator {
    /// The key that types the operator (doubled, it acts on lines).
    pub fn key(self) -> char {
        match self {
            Operator::Delete => 'd',
            Operator::Change => 'c',
            Operator::Yank => 'y',
            Operator::Format => '=',
        }
    }
}

/// Applies `op` to the range from `from` to the motion target `t`, with
/// vim's rules:
///
/// - an exclusive range ending in column 0 of a later line ends at the end
///   of the line before instead, and covers whole lines when it starts at
///   or before its line's first non-blank (`:h exclusive`);
/// - an inclusive end on an empty line takes no char (nothing joins);
/// - a charwise delete over several lines that starts in the indentation
///   and ends at (or among blanks before) a line's end deletes whole lines;
/// - a linewise change keeps the first line's indentation.
///
/// Returns the text taken, for the register; `None` when the range is
/// empty (the buffer then only moves the cursor to the range start), or
/// when a delete or change finds the buffer empty. [`Operator::Format`]
/// takes and changes nothing (`None`): its lines come from
/// [`operator_lines`]. A delete or change
/// first puts the cursor at the start of the range (for whole lines: the
/// first non-blank of a single line, else the earlier end of the motion),
/// so the undo step starts where vim's does. The cursor
/// ends at the start of the range (a delete: on the first non-blank for
/// whole lines; a change: where the insert goes).
pub fn apply_operator(buf: &mut Buffer, op: Operator, from: Pos, t: &Target) -> Option<Register> {
    if op == Operator::Format {
        return None;
    }
    let last = buf.line_count() - 1;
    let clamp = |p: Pos| Pos {
        line: p.line.min(last),
        col: p.col,
    };
    let (from, to) = (clamp(from), clamp(t.pos));
    let (start, mut end) = (from.min(to), from.max(to));
    let mut kind = t.kind;
    if kind == MotionKind::Exclusive && end.col == 0 && end.line > start.line {
        end.line -= 1;
        if in_indent(buf, start) {
            kind = MotionKind::Linewise;
        } else {
            end.col = buf.line_len(end.line);
        }
    }
    if kind == MotionKind::Linewise {
        return lines_of_motion(buf, op, from, to, start.line, end.line);
    }
    let a = buf.char_index(start);
    let line_end = buf.char_index(Pos {
        line: end.line,
        col: buf.line_len(end.line),
    });
    let b = match kind {
        MotionKind::Inclusive => (buf.char_index(end) + 1).min(line_end),
        _ => buf.char_index(end),
    }
    .max(a);
    if op == Operator::Delete
        && end.line > start.line
        && in_indent(buf, start)
        && buf.slice_chars(b, line_end).chars().all(is_blank)
    {
        return lines_of_motion(buf, op, from, to, start.line, end.line);
    }
    if a == b {
        buf.set_cursor(start);
        return None;
    }
    let text = buf.slice_chars(a, b);
    match op {
        // `Format` returned above.
        Operator::Yank | Operator::Format => buf.set_cursor(buf.pos_at_char(a)),
        Operator::Delete | Operator::Change => {
            buf.set_cursor(start);
            buf.replace_chars(a, b, "", a);
        }
    }
    Some(Register {
        text,
        kind: RegisterKind::Char,
    })
}

/// `op` over lines `l0..=l1` for a motion from `from` to `to`: a yank
/// leaves the cursor on the earlier end's line; vim's undo step starts at
/// the first non-blank of a single line, else at the earlier end.
fn lines_of_motion(
    buf: &mut Buffer,
    op: Operator,
    from: Pos,
    to: Pos,
    l0: usize,
    l1: usize,
) -> Option<Register> {
    let yank_at = if to.line < from.line { to } else { from };
    let undo_at = if l0 == l1 {
        Pos {
            line: l0,
            col: first_non_blank(buf, l0),
        }
    } else {
        from.min(to)
    };
    lines(buf, op, l0, l1, yank_at, undo_at)
}

/// `op` over lines `l0..=l1`: a yank puts the cursor at `yank_at`; a delete
/// or change first puts it at `undo_at`, where its undo step starts. A
/// delete or change of an empty buffer takes nothing (`None`, the register
/// stays as it is).
fn lines(
    buf: &mut Buffer,
    op: Operator,
    l0: usize,
    l1: usize,
    yank_at: Pos,
    undo_at: Pos,
) -> Option<Register> {
    let last = buf.line_count() - 1;
    let start = buf.char_index(Pos { line: l0, col: 0 });
    let end = line_end(buf, l1);
    let mut text = buf.slice_chars(start, end);
    text.push('\n');
    if matches!(op, Operator::Delete | Operator::Change) {
        buf.set_cursor(undo_at);
        if buf.len_chars() == 0 {
            return None;
        }
    }
    match op {
        // `Format` never gets here (see `apply_operator`, `apply_visual`).
        Operator::Yank | Operator::Format => buf.set_cursor(yank_at),
        Operator::Delete => {
            // Take the line break after the lines, or before them at the
            // end of the text.
            let (a, b) = if l1 < last {
                (
                    start,
                    buf.char_index(Pos {
                        line: l1 + 1,
                        col: 0,
                    }),
                )
            } else if l0 > 0 {
                (line_end(buf, l0 - 1), end)
            } else {
                (0, buf.len_chars())
            };
            buf.replace_chars(a, b, "", a);
            let line = l0.min(buf.line_count() - 1);
            buf.set_cursor(Pos {
                line,
                col: first_non_blank(buf, line),
            });
        }
        Operator::Change => {
            let indent = indent_of(buf, l0);
            let n = indent.chars().count();
            if buf.slice_chars(start, end) != indent {
                buf.replace_chars(start, end, &indent, start + n);
            }
            buf.set_cursor(Pos { line: l0, col: n });
        }
    }
    Some(Register {
        text,
        kind: RegisterKind::Line,
    })
}

/// The lines (end exclusive) `=` formats for a motion from `from` to the
/// target `t`: every line the range touches, whole, with vim's rule for an
/// exclusive motion that ends in column 0 of a later line (it stops on the
/// line before, as `=}` and `=/pattern` do; `:h exclusive`).
pub fn operator_lines(buf: &Buffer, from: Pos, t: &Target) -> Range<usize> {
    let (start, end) = (from.min(t.pos), from.max(t.pos));
    let mut last = end.line;
    if t.kind == MotionKind::Exclusive && end.col == 0 && last > start.line {
        last -= 1;
    }
    let max = buf.line_count() - 1;
    start.line.min(max)..last.min(max) + 1
}

/// The lines (end exclusive) a visual selection touches: those of its
/// chars, its lines, or its block's rows (what `=` formats on it).
pub fn span_lines(span: VisualSpan) -> Range<usize> {
    match span {
        VisualSpan::Chars { start, end } => start.line..end.line + 1,
        VisualSpan::Lines { first, last } | VisualSpan::Block { first, last, .. } => {
            first..last + 1
        }
    }
}

/// The char range `[a, b)` of a charwise selection from `start` to `end`
/// (inclusive; an end on a line break takes it, as in vim's visual mode).
fn char_range(buf: &Buffer, start: Pos, end: Pos) -> (usize, usize) {
    let a = buf.char_index(start);
    let b = (buf.char_index(end) + 1).min(buf.len_chars());
    (a, b.max(a))
}

/// Where a visual selection starts: its first char, or column 0 of its
/// first line (vim's start for lines and the undo step of a visual change).
pub fn span_start(span: VisualSpan) -> Pos {
    match span {
        VisualSpan::Chars { start, .. } => start,
        VisualSpan::Lines { first, .. } => Pos {
            line: first,
            col: 0,
        },
        VisualSpan::Block { first, left, .. } => Pos {
            line: first,
            col: left,
        },
    }
}

/// The text of a visual selection, as `y` takes it: the chars (a selection
/// ending on a line break takes it), whole lines ending in `\n`, or a
/// block's rows joined by `\n` (as [`block::yank`] takes them).
pub fn visual_text(buf: &Buffer, span: VisualSpan) -> Register {
    match span {
        VisualSpan::Chars { start, end } => {
            let (a, b) = char_range(buf, start, end);
            Register {
                text: buf.slice_chars(a, b),
                kind: RegisterKind::Char,
            }
        }
        VisualSpan::Lines { first, last } => {
            let a = buf.char_index(Pos {
                line: first,
                col: 0,
            });
            let mut text = buf.slice_chars(a, line_end(buf, last));
            text.push('\n');
            Register {
                text,
                kind: RegisterKind::Line,
            }
        }
        VisualSpan::Block { .. } => Register {
            text: block::yank(buf, &Block::from(span)).join("\n"),
            kind: RegisterKind::Block,
        },
    }
}

/// Applies `op` to a visual selection, with none of the adjustments vim
/// makes for a motion (no linewise promotion; an end on a line break,
/// including an empty line, takes it). Chars: the cursor ends at the start
/// (a yank, delete or change); lines: as `dd`/`cc`, a yank at column 0 of
/// the first line, the undo step starting there; a block: the cursor at
/// its top-left corner ([`block::delete`]). Returns the text taken, or
/// `None` for an empty selection (an empty buffer). [`Operator::Format`]
/// takes and changes nothing (`None`): its lines come from [`span_lines`].
pub fn apply_visual(buf: &mut Buffer, op: Operator, span: VisualSpan) -> Option<Register> {
    if op == Operator::Format {
        return None;
    }
    let start = span_start(span);
    match span {
        VisualSpan::Chars { start, end } => {
            let (a, b) = char_range(buf, start, end);
            buf.set_cursor(start);
            if a == b {
                return None;
            }
            let text = buf.slice_chars(a, b);
            if op != Operator::Yank {
                buf.replace_chars(a, b, "", a);
            }
            Some(Register {
                text,
                kind: RegisterKind::Char,
            })
        }
        VisualSpan::Lines { first, last } => lines(buf, op, first, last, start, start),
        VisualSpan::Block { .. } => {
            buf.set_cursor(start);
            if buf.len_chars() == 0 {
                return None;
            }
            let b = Block::from(span);
            let rows = if op == Operator::Yank {
                block::yank(buf, &b)
            } else {
                block::delete(buf, &b)
            };
            Some(Register {
                text: rows.join("\n"),
                kind: RegisterKind::Block,
            })
        }
    }
}

/// `p`/`P` over a visual selection: replaces it with `text` (taken as
/// `kind`) `count` times, as vim does. Over chars, lines go on lines of
/// their own between the two halves of the line (the cursor on the first
/// non-blank of the first one put), chars where the selection was (the
/// cursor as [`put`] leaves it), a block as [`block::paste`] puts it from
/// the selection's start (the cursor there); over lines, the text (chars too) takes
/// their place as whole lines, the cursor on the first non-blank. Over a
/// block, as vim 9 does: a block takes its place (the cursor at its
/// corner); one line of chars replaces it on every line that reaches its
/// left column (the cursor on the last char put on the first line); lines
/// go below it (above it for `P`, `before`), the cursor on the first
/// non-blank; other chars go in at its corner, the cursor there. Returns
/// the text replaced. Its undo step starts at the selection's start.
pub fn put_over(
    buf: &mut Buffer,
    span: VisualSpan,
    text: &str,
    kind: RegisterKind,
    count: usize,
    before: bool,
) -> Option<Register> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let count = count.max(1);
    let body = |text: &str| {
        let body = if kind == RegisterKind::Line {
            text.strip_suffix('\n').unwrap_or(text)
        } else {
            text
        };
        vec![body; count].join("\n")
    };
    let start = span_start(span);
    let taken = visual_text(buf, span);
    match span {
        VisualSpan::Chars { start, end } => {
            let (a, b) = char_range(buf, start, end);
            buf.set_cursor(start);
            if kind == RegisterKind::Block {
                buf.replace_chars(a, b, "", a);
                block::paste(buf, start, &block::rows(&text, count));
            } else if kind == RegisterKind::Line {
                let s = format!("\n{}\n", body(&text));
                buf.replace_chars(a, b, &s, a + 1);
                let line = buf.cursor().line;
                buf.set_cursor(Pos {
                    line,
                    col: first_non_blank(buf, line),
                });
            } else {
                let s = text.repeat(count);
                let n = s.chars().count();
                let cursor = if s.contains('\n') || n == 0 {
                    a
                } else {
                    a + n - 1
                };
                buf.replace_chars(a, b, &s, cursor);
            }
            (a < b).then_some(taken)
        }
        VisualSpan::Lines { first, last } => {
            let a = buf.char_index(start);
            let b = line_end(buf, last);
            buf.set_cursor(start);
            buf.replace_chars(a, b, &body(&text), a);
            buf.set_cursor(Pos {
                line: first,
                col: first_non_blank(buf, first),
            });
            Some(taken)
        }
        VisualSpan::Block { .. } => {
            put_over_block(buf, Block::from(span), &text, kind, count, before);
            Some(taken)
        }
    }
}

/// [`put_over`] for a block (see there).
fn put_over_block(
    buf: &mut Buffer,
    b: Block,
    text: &str,
    kind: RegisterKind,
    count: usize,
    before: bool,
) {
    let corner = Pos {
        line: b.first,
        col: b.left,
    };
    block::delete(buf, &b);
    match kind {
        RegisterKind::Block => block::paste(buf, corner, &block::rows(text, count)),
        RegisterKind::Char if !text.contains('\n') => {
            // The first line always reaches the corner (the cursor was on
            // it); the others when they are long enough.
            let s = text.repeat(count);
            let a = buf.char_index(corner);
            buf.replace_chars(a, a, &s, a);
            let left = b.left;
            block::replicate(buf, &b, |len| (len >= left).then_some(left), &s);
            buf.set_cursor(Pos {
                line: b.first,
                col: left + s.chars().count().saturating_sub(1),
            });
        }
        RegisterKind::Line => {
            // Below the block (above it for `P`), as `p`/`P` from there.
            let line = if before { b.first } else { b.last };
            buf.set_cursor(Pos { line, col: 0 });
            put(buf, text, kind, before, count);
        }
        RegisterKind::Char => {
            buf.set_cursor(corner);
            put(buf, text, kind, true, count);
        }
    }
}

/// How `~`, `u` and `U` change the case of a visual selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    /// `~`: the other case.
    Toggle,
    /// `u`: lowercase.
    Lower,
    /// `U`: uppercase.
    Upper,
}

/// Maps every char of a charwise or linewise selection but its line breaks
/// through `f`, as one edit (none when nothing changes; a block: one per
/// line); the cursor ends at the selection's start, where the undo step
/// starts too.
fn map_span(buf: &mut Buffer, span: VisualSpan, f: impl Fn(char) -> char) {
    let start = span_start(span);
    let (a, b) = match span {
        VisualSpan::Chars { start, end } => char_range(buf, start, end),
        VisualSpan::Lines { last, .. } => (buf.char_index(start), line_end(buf, last)),
        VisualSpan::Block { .. } => return block::map_chars(buf, &Block::from(span), f),
    };
    buf.set_cursor(start);
    let old = buf.slice_chars(a, b);
    let new: String = old
        .chars()
        .map(|c| if c == '\n' { c } else { f(c) })
        .collect();
    if new != old {
        buf.replace_chars(a, b, &new, a);
        buf.set_cursor(start);
    }
}

/// Visual `~`, `u`, `U`: changes the case of the selection (a char whose
/// new case is not a single char stays).
pub fn change_case(buf: &mut Buffer, span: VisualSpan, case: Case) {
    map_span(buf, span, |c| match case {
        Case::Toggle => toggle(c),
        Case::Lower => single_char(c.to_lowercase(), c),
        Case::Upper => single_char(c.to_uppercase(), c),
    });
}

/// Visual `r{ch}`: every char of the selection but its line breaks becomes
/// `ch`.
pub fn replace_span(buf: &mut Buffer, span: VisualSpan, ch: char) {
    map_span(buf, span, |_| ch);
}

/// `p` / `P`: puts `text` (taken as `kind`) `count` times after (`before`
/// false) or before the cursor. Chars go after the cursor's char (at it for
/// `P`) with the cursor on the last char put, or on the first when the text
/// spans lines; lines go below (above) the cursor's line, also when it is
/// the last line without a line break, the cursor on the first non-blank of
/// the first line put; a block goes in as [`block::paste`] puts it, from
/// the column after the cursor (at it for `P`, or on an empty line), the
/// cursor at its corner. One edit (a block: one per line).
pub fn put(buf: &mut Buffer, text: &str, kind: RegisterKind, before: bool, count: usize) {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let count = count.max(1);
    let cur = buf.cursor();
    if kind == RegisterKind::Block {
        let col = if before || buf.line_len(cur.line) == 0 {
            cur.col
        } else {
            cur.col + 1
        };
        let at = Pos {
            line: cur.line,
            col,
        };
        block::paste(buf, at, &block::rows(&text, count));
    } else if kind == RegisterKind::Line {
        let body = text.strip_suffix('\n').unwrap_or(&text);
        let unit = vec![body; count].join("\n");
        let line = if before {
            let at = buf.char_index(Pos {
                line: cur.line,
                col: 0,
            });
            buf.replace_chars(at, at, &format!("{unit}\n"), at);
            cur.line
        } else {
            let at = line_end(buf, cur.line);
            buf.replace_chars(at, at, &format!("\n{unit}"), at + 1);
            cur.line + 1
        };
        buf.set_cursor(Pos {
            line,
            col: first_non_blank(buf, line),
        });
    } else {
        let mut at = buf.char_index(cur);
        if !before && buf.line_len(cur.line) > 0 {
            at += 1;
        }
        let s = text.repeat(count);
        let n = s.chars().count();
        let cursor = if s.contains('\n') { at } else { at + n - 1 };
        buf.replace_chars(at, at, &s, cursor);
    }
}

/// `J`: joins `count` lines (at least two) from `line`, as vim does: the
/// leading blanks of each joined line go, and one space separates the parts
/// unless the text so far is empty, the line before ends in a blank (its
/// own last char: an empty line ends in none), or the next part is empty or
/// starts with `)`. The cursor goes where the last part was
/// joined. `false` (nothing changes) on the last line.
pub fn join_lines(buf: &mut Buffer, line: usize, count: usize) -> bool {
    let last = buf.line_count() - 1;
    if line >= last {
        return false;
    }
    let n = count.max(2).min(last - line + 1);
    let mut joined = buf.line(line).into_owned();
    let mut len = joined.chars().count();
    let mut at = 0;
    let mut ends = joined.chars().last();
    for l in line + 1..line + n {
        let next = buf.line(l);
        let rest = next.trim_start_matches([' ', '\t']);
        let space = !rest.is_empty()
            && !rest.starts_with(')')
            && len > 0
            && !matches!(ends, Some(' ' | '\t'));
        ends = rest.chars().last();
        at = len;
        if space {
            joined.push(' ');
            len += 1;
        }
        joined.push_str(rest);
        len += rest.chars().count();
    }
    let start = buf.char_index(Pos { line, col: 0 });
    let end = line_end(buf, line + n - 1);
    buf.replace_chars(start, end, &joined, start + at);
    true
}

/// `r{ch}`: replaces `count` chars from `cur` with `ch` (all of them with
/// one line break for `\n`, keeping the line's indentation as `Enter` in
/// insert does), the cursor on the last one. `false` (nothing
/// changes) when the line has fewer chars left.
pub fn replace_with(buf: &mut Buffer, cur: Pos, ch: char, count: usize) -> bool {
    let count = count.max(1);
    if cur.col.saturating_add(count) > buf.line_len(cur.line) {
        return false;
    }
    let a = buf.char_index(cur);
    let b = a + count;
    if ch == '\n' {
        let indent = indent_of(buf, cur.line);
        let n = indent.chars().count().min(cur.col);
        let indent: String = indent.chars().take(n).collect();
        buf.replace_chars(a, b, &format!("\n{indent}"), a + 1 + n);
    } else {
        buf.replace_chars(a, b, &ch.to_string().repeat(count), b - 1);
    }
    true
}

/// `~`: toggles the case of `count` chars from `cur` (up to the end of the
/// line) and moves the cursor past them. A char whose other case is not a
/// single char stays. `false` on an empty line.
pub fn toggle_case(buf: &mut Buffer, cur: Pos, count: usize) -> bool {
    let len = buf.line_len(cur.line);
    if cur.col >= len {
        return false;
    }
    let n = count.max(1).min(len - cur.col);
    let a = buf.char_index(cur);
    let old = buf.slice_chars(a, a + n);
    let new: String = old.chars().map(toggle).collect();
    if new == old {
        buf.set_cursor(buf.pos_at_char(a + n));
    } else {
        buf.replace_chars(a, a + n, &new, a + n);
    }
    true
}

/// The only char of `it`, or `c` when it holds more (or none).
fn single_char(mut it: impl Iterator<Item = char>, c: char) -> char {
    match (it.next(), it.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// `c` in the other case, when that is a single char.
fn toggle(c: char) -> char {
    if c.is_lowercase() {
        single_char(c.to_uppercase(), c)
    } else if c.is_uppercase() {
        single_char(c.to_lowercase(), c)
    } else {
        c
    }
}

/// The leading blanks of `line`.
pub fn indent_of(buf: &Buffer, line: usize) -> String {
    buf.line(line)
        .chars()
        .take_while(|&c| is_blank(c))
        .collect()
}

/// Whether `p` is at or before the first non-blank of its line.
fn in_indent(buf: &Buffer, p: Pos) -> bool {
    buf.line(p.line)
        .chars()
        .take_while(|&c| is_blank(c))
        .count()
        >= p.col
}

/// Char index of the end of `line` (before its line break).
fn line_end(buf: &Buffer, line: usize) -> usize {
    buf.char_index(Pos {
        line,
        col: buf.line_len(line),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }

    fn t(pos: Pos, kind: MotionKind) -> Target {
        Target {
            pos,
            kind,
            curswant: None,
        }
    }

    /// Applies `op` over `text` from `from` to `to`: the new text, the
    /// cursor and the register.
    fn apply(
        text: &str,
        op: Operator,
        from: Pos,
        to: Pos,
        kind: MotionKind,
    ) -> (String, Pos, Option<Register>) {
        let mut buf = Buffer::from_text(text);
        buf.set_cursor(from);
        let reg = apply_operator(&mut buf, op, from, &t(to, kind));
        (buf.text(), buf.cursor(), reg)
    }

    fn reg(text: &str, kind: RegisterKind) -> Option<Register> {
        Some(Register {
            text: text.into(),
            kind,
        })
    }

    #[test]
    fn charwise_ranges() {
        use MotionKind::*;
        use Operator::*;
        // Exclusive stops before the target, inclusive takes it; the order
        // of the ends does not matter.
        assert_eq!(
            apply("abcd", Delete, p(0, 1), p(0, 3), Exclusive),
            ("ad".into(), p(0, 1), reg("bc", RegisterKind::Char))
        );
        assert_eq!(
            apply("abcd", Delete, p(0, 3), p(0, 1), Inclusive),
            ("a".into(), p(0, 1), reg("bcd", RegisterKind::Char))
        );
        // A yank leaves the text and puts the cursor at the start.
        assert_eq!(
            apply("abcd", Yank, p(0, 3), p(0, 1), Exclusive),
            ("abcd".into(), p(0, 1), reg("bc", RegisterKind::Char))
        );
        // An inclusive end on an empty line takes no line break.
        assert_eq!(
            apply("a\n\nb", Delete, p(1, 0), p(1, 0), Inclusive),
            ("a\n\nb".into(), p(1, 0), None)
        );
        assert_eq!(
            apply("ab\n\nc", Delete, p(0, 1), p(1, 0), Inclusive),
            ("a\nc".into(), p(0, 1), reg("b\n", RegisterKind::Char))
        );
    }

    #[test]
    fn exclusive_rules() {
        use MotionKind::*;
        use Operator::*;
        // Ending in column 0 of a later line: inclusive to the end of the
        // line before…
        assert_eq!(
            apply("x ab\ncd", Delete, p(0, 2), p(1, 0), Exclusive),
            ("x \ncd".into(), p(0, 2), reg("ab", RegisterKind::Char))
        );
        // …or whole lines when starting in the indentation.
        assert_eq!(
            apply("  ab\ncd\nef", Delete, p(0, 2), p(2, 0), Exclusive),
            ("ef".into(), p(0, 0), reg("  ab\ncd\n", RegisterKind::Line))
        );
        // A delete over lines that ends at a line's end, from the
        // indentation, takes whole lines; a yank does not.
        assert_eq!(
            apply("ab\ncd", Delete, p(0, 0), p(1, 1), Inclusive),
            ("".into(), p(0, 0), reg("ab\ncd\n", RegisterKind::Line))
        );
        assert_eq!(
            apply("ab\ncd", Yank, p(0, 0), p(1, 1), Inclusive),
            ("ab\ncd".into(), p(0, 0), reg("ab\ncd", RegisterKind::Char))
        );
    }

    #[test]
    fn linewise_ranges() {
        use MotionKind::*;
        use Operator::*;
        assert_eq!(
            apply("a\n  b\nc", Delete, p(0, 0), p(0, 0), Linewise),
            ("  b\nc".into(), p(0, 2), reg("a\n", RegisterKind::Line))
        );
        // The last lines take the line break before them.
        assert_eq!(
            apply("a\nb\nc", Delete, p(2, 0), p(1, 0), Linewise),
            ("a".into(), p(0, 0), reg("b\nc\n", RegisterKind::Line))
        );
        // A change keeps the first line's indentation.
        assert_eq!(
            apply("  a\nb\nc", Change, p(0, 2), p(1, 0), Linewise),
            ("  \nc".into(), p(0, 2), reg("  a\nb\n", RegisterKind::Line))
        );
        // A yank keeps the cursor unless the range starts above it.
        assert_eq!(apply("a\nbc", Yank, p(1, 1), p(1, 0), Linewise).1, p(1, 1));
        assert_eq!(apply("ab\nc", Yank, p(1, 0), p(0, 1), Linewise).1, p(0, 1));
    }

    #[test]
    fn editing_commands() {
        let mut buf = Buffer::from_text("a\n\t b \nc");
        assert!(join_lines(&mut buf, 0, 3));
        // No space after "b " (it ends in one): the cursor on the "c".
        assert_eq!((buf.text().as_str(), buf.cursor()), ("a b c", p(0, 4)));
        assert!(!join_lines(&mut buf, 0, 2));

        let mut buf = Buffer::from_text("abc");
        assert!(!replace_with(&mut buf, p(0, 1), 'x', 3));
        assert!(replace_with(&mut buf, p(0, 1), 'x', 2));
        assert_eq!((buf.text().as_str(), buf.cursor()), ("axx", p(0, 2)));
        assert!(replace_with(&mut buf, p(0, 0), '\n', 2));
        assert_eq!((buf.text().as_str(), buf.cursor()), ("\nx", p(1, 0)));

        let mut buf = Buffer::from_text("aß1Z");
        assert!(toggle_case(&mut buf, p(0, 0), 10));
        assert_eq!((buf.text().as_str(), buf.cursor()), ("Aß1z", p(0, 4)));
        let mut buf = Buffer::from_text("");
        assert!(!toggle_case(&mut buf, p(0, 0), 1));
    }
}
