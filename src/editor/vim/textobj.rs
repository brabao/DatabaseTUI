//! Text objects (`iw`, `aw`, …): the range an operator acts on around the
//! cursor, whatever its position inside it.
//!
//! Only the word objects exist so far; quotes, brackets and paragraphs come
//! with the rest of the text objects.

use super::motion::MotionKind;
use crate::editor::buffer::{Buffer, Pos};

/// A text object, typed after `i` (inner) or `a` (around).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextObject {
    /// `w` / `W`: a word, a run of punctuation or a run of blanks.
    Word {
        /// `W`: words are runs of non-blanks.
        big: bool,
    },
}

/// The range of `obj` around `cur`: its first and last positions (both
/// inclusive for [`MotionKind::Inclusive`]) and how it is taken. `None`
/// when there is no such object at the cursor.
pub fn select(
    buf: &Buffer,
    cur: Pos,
    obj: TextObject,
    around: bool,
) -> Option<(Pos, Pos, MotionKind)> {
    match obj {
        TextObject::Word { big } => word(buf, cur, big, around),
    }
}

/// `iw`/`aw` (and `iW`/`aW`), kept within the cursor's line: `iw` is the
/// run of word chars, punctuation or blanks under the cursor; `aw` adds the
/// blanks after it (or, without any, those before it unless they are the
/// indentation), and on blanks takes the word after them.
fn word(buf: &Buffer, cur: Pos, big: bool, around: bool) -> Option<(Pos, Pos, MotionKind)> {
    let line = cur.line.min(buf.line_count() - 1);
    let chars: Vec<char> = buf.line(line).chars().collect();
    let len = chars.len();
    if len == 0 {
        return None;
    }
    let class = |i: usize| match chars[i] {
        c if c.is_whitespace() => 0u8,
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
    let (mut s, mut e) = (run_start(col), run_end(col));
    if around {
        if e + 1 < len && (class(col) == 0 || class(e + 1) == 0) {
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
    let at = |col| Pos { line, col };
    Some((at(s), at(e), MotionKind::Inclusive))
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
        assert_eq!(sel("", 0, false, false), None);
    }
}
