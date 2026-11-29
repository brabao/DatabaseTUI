//! Text objects (`iw`, `i'`, `a(`, `ip`, …): the range an operator acts on
//! around the cursor, whatever its position inside it.

use super::motion::{is_blank, MotionKind};
use crate::editor::buffer::{Buffer, Pos};

/// A text object, typed after `i` (inner) or `a` (around).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextObject {
    /// `w` / `W`: a word, a run of punctuation or a run of blanks.
    Word {
        /// `W`: words are runs of non-blanks.
        big: bool,
    },
    /// `"`, `'` or `` ` ``: the text between a pair of quotes on the line.
    /// A doubled quote inside the pair is an escape (SQL), a backslash is not.
    Quote(char),
    /// `(`, `[` or `{` (the opening char; `)`, `b`, `B`... map to it): the
    /// innermost enclosing pair, across lines.
    Bracket(char),
    /// `p`: a block of non-blank lines, or of blank ones.
    Paragraph,
}

/// The range of `obj` around `cur`: its first and last positions (both
/// inclusive for [`MotionKind::Inclusive`]; an empty object is an
/// [`MotionKind::Exclusive`] range with equal ends) and how it is taken.
/// `None` when there is no such object at the cursor.
pub fn select(
    buf: &Buffer,
    cur: Pos,
    obj: TextObject,
    around: bool,
) -> Option<(Pos, Pos, MotionKind)> {
    let cur = Pos {
        line: cur.line.min(buf.line_count() - 1),
        col: cur.col,
    };
    match obj {
        TextObject::Word { big } => word(buf, cur, big, around),
        TextObject::Quote(q) => quote(buf, cur, q, around),
        TextObject::Bracket(open) => bracket(buf, cur, open, around),
        TextObject::Paragraph => paragraph(buf, cur.line, around),
    }
}

/// `iw`/`aw` (and `iW`/`aW`): `iw` is the run of word chars, punctuation or
/// blanks under the cursor, kept within the line; `aw` adds the blanks after
/// it (or, without any, those before it unless they are the indentation). On
/// blanks (or an empty line, which is a word of its own) `aw` takes the next
/// word, on the following lines if the blanks reach the end of the line; no
/// word to take, no object.
fn word(buf: &Buffer, cur: Pos, big: bool, around: bool) -> Option<(Pos, Pos, MotionKind)> {
    let line = cur.line;
    let chars: Vec<char> = buf.line(line).chars().collect();
    let len = chars.len();
    let at = |line, col| Pos { line, col };
    if len == 0 {
        return if around {
            word_on_later_lines(buf, line, big).map(|e| (at(line, 0), e, MotionKind::Inclusive))
        } else {
            Some((at(line, 0), at(line, 0), MotionKind::Inclusive))
        };
    }
    let class = |i: usize| match chars[i] {
        c if is_blank(c) => 0u8,
        _ if big => 1,
        c if c.is_alphanumeric() || c == '_' => 2,
        _ => 1,
    };
    let run_start = |mut i: usize| {
        let k = class(i);
        while i > 0 && class(i - 1) == k {
            i -= 1;
        }
        i
    };
    let run_end = |mut i: usize| {
        let k = class(i);
        while i + 1 < len && class(i + 1) == k {
            i += 1;
        }
        i
    };
    let col = cur.col.min(len - 1);
    let (s, mut e) = (run_start(col), run_end(col));
    let mut s = s;
    if around {
        if class(col) == 0 && e + 1 == len {
            // Blanks up to the end of the line: the next word is below.
            let end = word_on_later_lines(buf, line, big)?;
            return Some((at(line, s), end, MotionKind::Inclusive));
        } else if e + 1 < len && (class(col) == 0 || class(e + 1) == 0) {
            // The blanks after the word, or the word after the blanks.
            e = run_end(e + 1);
        } else if class(col) != 0 && s > 0 && class(s - 1) == 0 {
            // No blanks after: take those before, but not the indentation.
            let ws = run_start(s - 1);
            if ws > 0 {
                s = ws;
            }
        }
    }
    Some((at(line, s), at(line, e), MotionKind::Inclusive))
}

/// The end of the first word on the lines after `line` (an empty line counts
/// as one, blank-only lines are skipped).
fn word_on_later_lines(buf: &Buffer, line: usize, big: bool) -> Option<Pos> {
    for l in line + 1..buf.line_count() {
        let chars: Vec<char> = buf.line(l).chars().collect();
        if chars.is_empty() {
            return Some(Pos { line: l, col: 0 });
        }
        let Some(first) = chars.iter().position(|&c| !is_blank(c)) else {
            continue;
        };
        let class = |c: char| {
            if big || !(c.is_alphanumeric() || c == '_') {
                1
            } else {
                2
            }
        };
        let k = class(chars[first]);
        let mut e = first;
        while e + 1 < chars.len() && !is_blank(chars[e + 1]) && class(chars[e + 1]) == k {
            e += 1;
        }
        return Some(Pos { line: l, col: e });
    }
    None
}

/// `i'`/`a'` (and the other quotes): the first pair on the line that ends at
/// or after the cursor, pairing the quotes from the start of the line. Between
/// two pairs, the text between them is the pair, as in vim. Inside
/// a pair, a doubled quote is an escape. `a` adds the blanks after the
/// closing quote, or before the opening one when there are none after.
fn quote(buf: &Buffer, cur: Pos, q: char, around: bool) -> Option<(Pos, Pos, MotionKind)> {
    let line = cur.line;
    let chars: Vec<char> = buf.line(line).chars().collect();
    let mut i = 0;
    let mut prev_close = None;
    let (open, close) = loop {
        let open = i + chars[i..].iter().position(|&c| c == q)?;
        if open > cur.col {
            // The cursor is before this quote, and past the previous pair:
            // as in vim, the text between the two is the object.
            if let Some(p) = prev_close {
                break (p, open);
            }
        }
        let mut j = open + 1;
        let close = loop {
            match chars.get(j) {
                None => return None,
                Some(&c) if c == q => {
                    if chars.get(j + 1) == Some(&q) {
                        j += 2;
                    } else {
                        break j;
                    }
                }
                Some(_) => j += 1,
            }
        };
        if close >= cur.col {
            break (open, close);
        }
        prev_close = Some(close);
        i = close + 1;
    };
    let at = |col| Pos { line, col };
    if !around {
        return Some(if close == open + 1 {
            (at(close), at(close), MotionKind::Exclusive)
        } else {
            (at(open + 1), at(close - 1), MotionKind::Inclusive)
        });
    }
    let after = chars[close + 1..]
        .iter()
        .take_while(|&&c| is_blank(c))
        .count();
    let (mut s, mut e) = (open, close);
    if after > 0 {
        e += after;
    } else {
        s -= chars[..open]
            .iter()
            .rev()
            .take_while(|&&c| is_blank(c))
            .count();
    }
    Some((at(s), at(e), MotionKind::Inclusive))
}

/// `i(`/`a(` and friends: the innermost pair around the cursor (the cursor
/// on a bracket picks that pair), across lines. Inner skips the line break
/// after the opening bracket and the indentation before the closing one;
/// when that leaves whole lines (`(` ends its line, `)` starts its own) the
/// object is those lines.
fn bracket(buf: &Buffer, cur: Pos, open: char, around: bool) -> Option<(Pos, Pos, MotionKind)> {
    let close = match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        _ => return None,
    };
    let total = buf.len_chars();
    let c = buf.char_index(cur);
    let s = match buf.char_at(c) {
        Some(ch) if ch == open => c,
        _ => {
            let mut depth = 0usize;
            let mut i = c;
            loop {
                if i == 0 {
                    return None;
                }
                i -= 1;
                match buf.char_at(i) {
                    Some(ch) if ch == close => depth += 1,
                    Some(ch) if ch == open => {
                        if depth == 0 {
                            break i;
                        }
                        depth -= 1;
                    }
                    _ => {}
                }
            }
        }
    };
    let mut depth = 0usize;
    let mut e = s + 1;
    let e = loop {
        if e >= total {
            return None;
        }
        match buf.char_at(e) {
            Some(ch) if ch == open => depth += 1,
            Some(ch) if ch == close => {
                if depth == 0 {
                    break e;
                }
                depth -= 1;
            }
            _ => {}
        }
        e += 1;
    };
    let (po, pc) = (buf.pos_at_char(s), buf.pos_at_char(e));
    if around {
        return Some((po, pc, MotionKind::Inclusive));
    }
    let open_ends_line = po.col + 1 >= buf.line_len(po.line);
    let close_in_indent = buf.line(pc.line).chars().take(pc.col).all(is_blank);
    let start = if open_ends_line && pc.line > po.line {
        Pos {
            line: po.line + 1,
            col: 0,
        }
    } else {
        Pos {
            line: po.line,
            col: po.col + 1,
        }
    };
    if open_ends_line && close_in_indent && pc.line > po.line {
        return Some(if pc.line == po.line + 1 {
            (start, start, MotionKind::Exclusive)
        } else {
            let last = Pos {
                line: pc.line - 1,
                col: 0,
            };
            (start, last, MotionKind::Linewise)
        });
    }
    // The end: the char before `)`, further back over the indentation of its
    // line (to the end of the line above).
    let mut end = pc;
    let back = |p: &mut Pos| -> bool {
        if p.col > 0 {
            p.col -= 1;
            false
        } else if p.line > po.line {
            p.line -= 1;
            p.col = buf.line_len(p.line).saturating_sub(1);
            true
        } else {
            true
        }
    };
    if !back(&mut end) {
        while end.col < buf.line_len(end.line)
            && buf.line(end.line).chars().take(end.col + 1).all(is_blank)
        {
            if back(&mut end) {
                break;
            }
        }
    }
    if buf.char_index(end) < buf.char_index(start) || start.col > buf.line_len(start.line) {
        return Some((start, start, MotionKind::Exclusive));
    }
    Some((start, end, MotionKind::Inclusive))
}

/// `ip`/`ap`: the lines around `line` that are all blank or all not (a
/// whitespace-only line is blank). `ap` adds the blank lines after a
/// paragraph (before it when none follow), or on blank lines the paragraph
/// after them.
fn paragraph(buf: &Buffer, line: usize, around: bool) -> Option<(Pos, Pos, MotionKind)> {
    let last = buf.line_count() - 1;
    let blank = |l: usize| buf.line(l).chars().all(is_blank);
    let kind = blank(line);
    let (mut s, mut e) = (line, line);
    while s > 0 && blank(s - 1) == kind {
        s -= 1;
    }
    while e < last && blank(e + 1) == kind {
        e += 1;
    }
    if around {
        if kind {
            // Blank lines, then the paragraph below them.
            if e == last {
                return None;
            }
            let k = e + 1;
            e = k;
            while e < last && !blank(e + 1) {
                e += 1;
            }
        } else if e < last {
            // The blank lines after the paragraph.
            e += 1;
            while e < last && blank(e + 1) {
                e += 1;
            }
        } else if s > 0 {
            // None after: those before it.
            s -= 1;
            while s > 0 && blank(s - 1) {
                s -= 1;
            }
        }
    }
    let at = |line| Pos { line, col: 0 };
    Some((at(s), at(e), MotionKind::Linewise))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sel(text: &str, col: usize, big: bool, around: bool) -> Option<(usize, usize)> {
        let buf = Buffer::from_text(text);
        select(&buf, Pos { line: 0, col }, TextObject::Word { big }, around)
            .map(|(a, b, _)| (a.col, b.col))
    }

    #[test]
    fn words() {
        assert_eq!(sel("foo bar", 1, false, false), Some((0, 2)));
        assert_eq!(sel("foo bar", 1, false, true), Some((0, 3)));
        assert_eq!(sel("foo bar", 5, false, true), Some((3, 6)));
        assert_eq!(sel("  foo", 3, false, true), Some((2, 4)));
        assert_eq!(sel("a  b", 1, false, false), Some((1, 2)));
        assert_eq!(sel("a  b", 1, false, true), Some((1, 3)));
        assert_eq!(sel("a.b c", 0, false, false), Some((0, 0)));
        assert_eq!(sel("a.b c", 0, true, false), Some((0, 2)));
        // An empty line is a word of its own, with nothing in it.
        assert_eq!(sel("", 0, false, false), Some((0, 0)));
        assert_eq!(sel("", 0, false, true), None);
        // Tabs are blanks, other whitespace is not.
        assert_eq!(sel("a\tb", 1, false, false), Some((1, 1)));
        assert_eq!(sel("a\u{a0}b", 1, false, false), Some((1, 1)));
        assert_eq!(sel("a\u{a0}b", 1, false, true), Some((1, 1)));
    }
}
