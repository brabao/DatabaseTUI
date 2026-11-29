//! Cursor motions as pure functions over a [`Buffer`].
//!
//! [`target`] says where a motion lands without touching the buffer, so the
//! normal-mode engine, operators (`d`/`c`/`y` + motion) and visual mode all
//! share one implementation. The word, paragraph and `%` algorithms follow
//! vim's own (`fwd_word`, `bck_word`, `end_word`, `startPS`), including the
//! rule that an end-of-line counts as a blank and an empty line as a word.
//!
//! A [`Target`] position may lie one past the last char of a line (the "NUL"
//! of vim) when that is what an exclusive range needs; the normal-mode
//! cursor clamps it.

use super::VimContext;
use crate::editor::buffer::{Buffer, Pos};

/// How a motion's range treats the char it lands on, and whether it spans
/// whole lines (what an operator needs to know).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionKind {
    /// The range stops before the target char.
    Exclusive,
    /// The range includes the target char.
    Inclusive,
    /// The range covers whole lines.
    Linewise,
}

/// The `f`/`F`/`t`/`T` search last used, repeated by `;` and `,`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindSpec {
    /// The char looked for.
    pub ch: char,
    /// Searching towards the end of the line.
    pub forward: bool,
    /// `t`/`T`: stop next to the char instead of on it.
    pub till: bool,
}

/// A cursor motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// `h`.
    Left,
    /// `l`.
    Right,
    /// `k`.
    Up,
    /// `j`.
    Down,
    /// `w` / `W`.
    WordFwd {
        /// `W`: words are runs of non-blanks.
        big: bool,
    },
    /// `b` / `B`.
    WordBack {
        /// `B`: words are runs of non-blanks.
        big: bool,
    },
    /// `e` / `E`.
    WordEnd {
        /// `E`: words are runs of non-blanks.
        big: bool,
    },
    /// `0`.
    LineStart,
    /// `^`.
    FirstNonBlank,
    /// `$`.
    LineEnd,
    /// `gg`, with an optional line number (1-based).
    GotoLine(Option<usize>),
    /// `G`, with an optional line number (1-based).
    LastLine(Option<usize>),
    /// `f`, `F`, `t`, `T`.
    Find {
        /// The char looked for.
        ch: char,
        /// Searching towards the end of the line.
        forward: bool,
        /// `t`/`T`: stop next to the char.
        till: bool,
    },
    /// `;` (or `,` when `reverse`).
    RepeatFind {
        /// `,`: the opposite direction.
        reverse: bool,
    },
    /// `%`.
    MatchPair,
    /// `}`.
    ParagraphFwd,
    /// `{`.
    ParagraphBack,
    /// `Ctrl+d`.
    HalfPageDown,
    /// `Ctrl+u`.
    HalfPageUp,
    /// `n` (or `N` when `reverse`): the next match of the last search
    /// (also how a `/` or `?` typed on the command line moves). Exclusive.
    SearchNext {
        /// `N`: the other way from the last search.
        reverse: bool,
    },
    /// `*`: the next match of the word under the cursor. Exclusive.
    Star,
    /// `#`: the previous match of the word under the cursor. Exclusive.
    Hash,
}

/// Where a motion lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    /// The landing position (may be one past the end of its line).
    pub pos: Pos,
    /// How a range ending here is taken.
    pub kind: MotionKind,
    /// The column `j`/`k` should aim for afterwards: `None` follows the
    /// cursor, `Some(usize::MAX)` is the end of the line.
    pub curswant: Option<usize>,
}

/// Where `m` takes the cursor from `cur`, `count` times (at least 1).
/// `curswant` is the column `j`/`k` aim for. `None` means the motion is
/// impossible and the whole command is cancelled, as in vim.
pub fn target(
    buf: &Buffer,
    cur: Pos,
    curswant: usize,
    m: Motion,
    count: usize,
    last_find: Option<FindSpec>,
    cx: &VimContext,
) -> Option<Target> {
    let count = count.max(1);
    let line = cur.line.min(buf.line_count() - 1);
    let cur = Pos {
        line,
        col: cur.col.min(buf.line_len(line)),
    };
    let last = buf.line_count() - 1;
    let at = |pos, kind| {
        Some(Target {
            pos,
            kind,
            curswant: None,
        })
    };
    use MotionKind::*;
    match m {
        Motion::Left => {
            if cur.col == 0 {
                return None;
            }
            at(
                Pos {
                    line,
                    col: cur.col.saturating_sub(count),
                },
                Exclusive,
            )
        }
        Motion::Right => {
            let len = buf.line_len(line);
            if len == 0 || cur.col >= len {
                return None;
            }
            // One past the end is allowed: `dl` takes the last char.
            at(
                Pos {
                    line,
                    col: (cur.col + count).min(len),
                },
                Exclusive,
            )
        }
        Motion::Up | Motion::Down => {
            let down = m == Motion::Down;
            let to = if down {
                if line == last {
                    return None;
                }
                (line + count).min(last)
            } else {
                if line == 0 {
                    return None;
                }
                line.saturating_sub(count)
            };
            let max = buf.line_len(to).saturating_sub(1);
            Some(Target {
                pos: Pos {
                    line: to,
                    col: curswant.min(max),
                },
                kind: Linewise,
                curswant: Some(curswant),
            })
        }
        Motion::WordFwd { big } => {
            let p = fwd_word(buf, cur, big, count);
            (p != cur).then_some(())?;
            at(p, Exclusive)
        }
        Motion::WordBack { big } => {
            let p = bck_word(buf, cur, big, count);
            (p != cur).then_some(())?;
            at(p, Exclusive)
        }
        Motion::WordEnd { big } => {
            let mut p = end_word(buf, cur, big, count, false);
            // A failed `e` may rest on the end-of-line blank: step back.
            let len = buf.line_len(p.line);
            if p.col >= len && len > 0 {
                p.col = len - 1;
            }
            (p != cur).then_some(())?;
            at(p, Inclusive)
        }
        Motion::LineStart => at(Pos { line, col: 0 }, Exclusive),
        Motion::FirstNonBlank => at(
            Pos {
                line,
                col: first_non_blank(buf, line),
            },
            Exclusive,
        ),
        Motion::LineEnd => {
            let to = line.checked_add(count - 1).filter(|&l| l <= last)?;
            Some(Target {
                pos: Pos {
                    line: to,
                    col: buf.line_len(to).saturating_sub(1),
                },
                kind: Inclusive,
                curswant: Some(usize::MAX),
            })
        }
        Motion::GotoLine(n) | Motion::LastLine(n) => {
            let to = match n {
                Some(n) => n.saturating_sub(1).min(last),
                None if matches!(m, Motion::GotoLine(_)) => 0,
                None => last,
            };
            at(
                Pos {
                    line: to,
                    col: first_non_blank(buf, to),
                },
                Linewise,
            )
        }
        Motion::Find { ch, forward, till } => find(buf, cur, count, ch, forward, till, false),
        Motion::RepeatFind { reverse } => {
            let f = last_find?;
            find(buf, cur, count, f.ch, f.forward != reverse, f.till, true)
        }
        Motion::MatchPair => at(match_pair(buf, cur)?, Inclusive),
        Motion::ParagraphFwd => paragraph(buf, cur, count, true),
        Motion::ParagraphBack => paragraph(buf, cur, count, false),
        Motion::HalfPageDown | Motion::HalfPageUp => {
            let half = (cx.page / 2).max(1);
            let to = if m == Motion::HalfPageDown {
                if line == last {
                    return None;
                }
                (line + half).min(last)
            } else {
                if line == 0 {
                    return None;
                }
                line.saturating_sub(half)
            };
            at(
                Pos {
                    line: to,
                    col: first_non_blank(buf, to),
                },
                Linewise,
            )
        }
        // Searches need the last search and report wraps and failures:
        // the engine resolves them (`Vim::search_motion`).
        Motion::SearchNext { .. } | Motion::Star | Motion::Hash => None,
    }
}

/// The column of the first non-blank char of `line` (the last char when the
/// line is all blanks, 0 when empty).
pub(super) fn first_non_blank(buf: &Buffer, line: usize) -> usize {
    let len = buf.line_len(line);
    let start = buf.char_index(Pos { line, col: 0 });
    (0..len)
        .find(|&i| !matches!(buf.char_at(start + i), Some(' ' | '\t')))
        .unwrap_or(len.saturating_sub(1))
}

/// `f`/`F`/`t`/`T` (and `;`/`,` when `repeat`): the `count`-th match on the
/// cursor's line.
fn find(
    buf: &Buffer,
    cur: Pos,
    count: usize,
    ch: char,
    forward: bool,
    till: bool,
    repeat: bool,
) -> Option<Target> {
    let len = buf.line_len(cur.line);
    let start = buf.char_index(Pos {
        line: cur.line,
        col: 0,
    });
    let is = |col: usize| buf.char_at(start + col) == Some(ch);
    let mut col = cur.col;
    // `;` after `t`/`T` with the char right next to the cursor would stay
    // in place forever: look past it (vim without `cpo-;`).
    let mut skip_adjacent = repeat && till && count == 1;
    for _ in 0..count {
        loop {
            col = if forward {
                if col + 1 >= len {
                    return None;
                }
                col + 1
            } else {
                col.checked_sub(1)?
            };
            if is(col) {
                if skip_adjacent && col.abs_diff(cur.col) == 1 {
                    skip_adjacent = false;
                    continue;
                }
                break;
            }
        }
    }
    let (col, kind) = match (forward, till) {
        (true, false) => (col, MotionKind::Inclusive),
        (true, true) => (col - 1, MotionKind::Inclusive),
        (false, false) => (col, MotionKind::Exclusive),
        (false, true) => (col + 1, MotionKind::Exclusive),
    };
    Some(Target {
        pos: Pos {
            line: cur.line,
            col,
        },
        kind,
        curswant: None,
    })
}

// --- word motions (ports of vim's search.c) ---------------------------------

/// vim's `inc`: one char on, stepping onto the end-of-line "NUL" and then
/// to the next line. Returns -1 at the end of the text, 1 when it changed
/// line, 2 when it landed on the NUL, 0 otherwise.
fn inc(buf: &Buffer, p: &mut Pos) -> i8 {
    let len = buf.line_len(p.line);
    if p.col < len {
        p.col += 1;
        return if p.col < len { 0 } else { 2 };
    }
    if p.line + 1 < buf.line_count() {
        *p = Pos {
            line: p.line + 1,
            col: 0,
        };
        return 1;
    }
    -1
}

/// vim's `dec`: one char back; from column 0 onto the NUL of the previous
/// line. Returns -1 at the start of the text.
fn dec(buf: &Buffer, p: &mut Pos) -> i8 {
    if p.col > 0 {
        p.col -= 1;
        return 0;
    }
    if p.line > 0 {
        p.line -= 1;
        p.col = buf.line_len(p.line);
        return 1;
    }
    -1
}

/// The class of the char at `p`: 0 blank (or end of line), 1 punctuation,
/// 2 word char; with `big` every non-blank is 1.
fn cls(buf: &Buffer, p: Pos, big: bool) -> u8 {
    let c = if p.col < buf.line_len(p.line) {
        buf.char_at(buf.char_index(p))
    } else {
        None
    };
    c.map_or(0, |c| char_class(c, big))
}

/// The class of `c`: 0 blank, 1 punctuation, 2 word char; with `big` every
/// non-blank is 1.
pub(super) fn char_class(c: char, big: bool) -> u8 {
    if is_blank(c) {
        0
    } else if big || !(c.is_alphanumeric() || c == '_') {
        1
    } else {
        2
    }
}

/// A space or a tab (vim's "white"): the only chars that count as blanks for
/// words, indentation and text objects.
pub(super) fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Moves along the run of class `class`; true when the text ended.
fn skip_chars(buf: &Buffer, p: &mut Pos, class: u8, forward: bool, big: bool) -> bool {
    while cls(buf, *p, big) == class {
        let r = if forward { inc(buf, p) } else { dec(buf, p) };
        if r == -1 {
            return true;
        }
    }
    false
}

fn empty_line_start(buf: &Buffer, p: Pos) -> bool {
    p.col == 0 && buf.line_len(p.line) == 0
}

/// `w`: where the cursor ends up (the end of the text when it runs out).
fn fwd_word(buf: &Buffer, mut p: Pos, big: bool, count: usize) -> Pos {
    let last = buf.line_count() - 1;
    for _ in 0..count {
        let sclass = cls(buf, p, big);
        let last_line = p.line == last;
        let i = inc(buf, &mut p);
        if i == -1 || (i >= 1 && last_line) {
            return p;
        }
        if sclass != 0 {
            while cls(buf, p, big) == sclass {
                let i = inc(buf, &mut p);
                if i == -1 || (i >= 1 && last_line) {
                    return p;
                }
            }
        }
        // Next non-blank; an empty line is a word of its own.
        while cls(buf, p, big) == 0 {
            if empty_line_start(buf, p) {
                break;
            }
            let i = inc(buf, &mut p);
            if i == -1 || (i >= 1 && last_line) {
                return p;
            }
        }
    }
    p
}

/// `b`.
fn bck_word(buf: &Buffer, mut p: Pos, big: bool, count: usize) -> Pos {
    for _ in 0..count {
        if dec(buf, &mut p) == -1 {
            return p;
        }
        let mut found_empty = false;
        while cls(buf, p, big) == 0 {
            if empty_line_start(buf, p) {
                found_empty = true;
                break;
            }
            if dec(buf, &mut p) == -1 {
                return p;
            }
        }
        if found_empty {
            continue;
        }
        let class = cls(buf, p, big);
        if skip_chars(buf, &mut p, class, false, big) {
            return p;
        }
        // Overshot by one.
        inc(buf, &mut p);
    }
    p
}

/// `e`. With `stop`, a cursor already on the last char of a word stays
/// there for the first count (what `cw` needs).
fn end_word(buf: &Buffer, mut p: Pos, big: bool, count: usize, mut stop: bool) -> Pos {
    for _ in 0..count {
        let sclass = cls(buf, p, big);
        if inc(buf, &mut p) == -1 {
            return p;
        }
        if cls(buf, p, big) == sclass && sclass != 0 {
            if skip_chars(buf, &mut p, sclass, true, big) {
                return p;
            }
        } else if !stop || sclass == 0 {
            while cls(buf, p, big) == 0 {
                if inc(buf, &mut p) == -1 {
                    return p;
                }
            }
            let class = cls(buf, p, big);
            if skip_chars(buf, &mut p, class, true, big) {
                return p;
            }
        }
        dec(buf, &mut p);
        stop = false;
    }
    p
}

/// `w` under an operator (vim's `fwd_word` with `eol`): the last word moved
/// over stops at the end of its line instead of going on to the next one.
fn fwd_word_eol(buf: &Buffer, mut p: Pos, big: bool, count: usize) -> Pos {
    let last = buf.line_count() - 1;
    for left in (0..count).rev() {
        let sclass = cls(buf, p, big);
        let last_line = p.line == last;
        let i = inc(buf, &mut p);
        // At the end of the text, or started on the last char of a line.
        if i == -1 || (i >= 1 && (last_line || left == 0)) {
            return p;
        }
        if sclass != 0 {
            while cls(buf, p, big) == sclass {
                let i = inc(buf, &mut p);
                if i == -1 || (i >= 1 && left == 0) {
                    return p;
                }
            }
        }
        // Next non-blank; an empty line is a word of its own.
        while cls(buf, p, big) == 0 {
            if empty_line_start(buf, p) {
                break;
            }
            let i = inc(buf, &mut p);
            if i == -1 || (i >= 1 && left == 0) {
                return p;
            }
        }
    }
    p
}

/// `w`/`W`/`e`/`E` under an operator (vim's `nv_wordcmd`); `None` for any
/// other motion. `w` stops at the end of the line its last word is on;
/// with `change`, `w` on a non-blank acts as `e` and keeps to a word's last
/// char (`cw` = `ce`). A motion that runs out of text still covers what it
/// passed, and a range ending past a line's last char takes that char
/// inclusively.
pub fn word_for_operator(
    buf: &Buffer,
    cur: Pos,
    m: Motion,
    count: usize,
    change: bool,
) -> Option<Target> {
    let (big, mut word_end) = match m {
        Motion::WordFwd { big } => (big, false),
        Motion::WordEnd { big } => (big, true),
        _ => return None,
    };
    let count = count.max(1);
    let line = cur.line.min(buf.line_count() - 1);
    let cur = Pos {
        line,
        col: cur.col.min(buf.line_len(line)),
    };
    let mut stop = false;
    if !word_end && change && cur.col < buf.line_len(line) {
        word_end = cls(buf, cur, big) != 0;
        stop = true;
    }
    let mut pos = if word_end {
        end_word(buf, cur, big, count, stop)
    } else {
        fwd_word_eol(buf, cur, big, count)
    };
    let mut kind = if word_end {
        MotionKind::Inclusive
    } else {
        MotionKind::Exclusive
    };
    // vim's `adjust_cursor`: never rest on the end-of-line "NUL".
    if pos > cur && pos.col > 0 && pos.col >= buf.line_len(pos.line) {
        pos.col -= 1;
        kind = MotionKind::Inclusive;
    }
    Some(Target {
        pos,
        kind,
        curswant: None,
    })
}

// --- pairs and paragraphs ---------------------------------------------------

/// `%`: the partner of the first bracket at or after the cursor on its
/// line, searched across lines (quotes are not special).
fn match_pair(buf: &Buffer, cur: Pos) -> Option<Pos> {
    const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
    let len = buf.line_len(cur.line);
    let base = buf.char_index(Pos {
        line: cur.line,
        col: 0,
    });
    let (start, open, close, forward) = (cur.col..len).find_map(|col| {
        let c = buf.char_at(base + col)?;
        PAIRS.iter().find_map(|&(o, cl)| {
            if c == o {
                Some((base + col, o, cl, true))
            } else if c == cl {
                Some((base + col, cl, o, false))
            } else {
                None
            }
        })
    })?;
    let mut depth = 1usize;
    let mut i = start;
    loop {
        i = if forward {
            let n = i + 1;
            if n >= buf.len_chars() {
                return None;
            }
            n
        } else {
            i.checked_sub(1)?
        };
        match buf.char_at(i)? {
            c if c == open => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(buf.pos_at_char(i));
                }
            }
            _ => {}
        }
    }
}

/// `{` / `}`: the `count`-th empty line away from the cursor's line (a
/// paragraph boundary), or the start or end of the text. Like vim, the last
/// count never fails, even without moving (so `d}` on the last char takes
/// it).
fn paragraph(buf: &Buffer, cur: Pos, count: usize, forward: bool) -> Option<Target> {
    let last = buf.line_count() - 1;
    let mut curr = cur.line;
    for left in (0..count).rev() {
        let mut did_skip = false;
        let mut first = true;
        loop {
            if buf.line_len(curr) != 0 {
                did_skip = true;
            }
            if !first && did_skip && buf.line_len(curr) == 0 {
                break;
            }
            let next = if forward {
                (curr < last).then_some(curr + 1)
            } else {
                curr.checked_sub(1)
            };
            match next {
                Some(n) => curr = n,
                None if left > 0 => return None,
                None => break,
            }
            first = false;
        }
    }
    let len = buf.line_len(curr);
    let (col, kind) = if forward && curr == last && len > 0 {
        // The last char of the text, inclusive (vim's special case).
        (len - 1, MotionKind::Inclusive)
    } else {
        (0, MotionKind::Exclusive)
    };
    Some(Target {
        pos: Pos { line: curr, col },
        kind,
        curswant: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CX: VimContext = VimContext { page: 20 };

    fn at(text: &str, line: usize, col: usize, m: Motion) -> Option<Target> {
        let buf = Buffer::from_text(text);
        target(&buf, Pos { line, col }, col, m, 1, None, &CX)
    }

    #[test]
    fn kinds_follow_vim() {
        use MotionKind::*;
        let t = "ab cd\nef";
        for (m, want) in [
            (Motion::Right, Exclusive),
            (Motion::WordFwd { big: false }, Exclusive),
            (Motion::WordEnd { big: true }, Inclusive),
            (Motion::LineEnd, Inclusive),
            (Motion::Down, Linewise),
            (Motion::LastLine(None), Linewise),
            (
                Motion::Find {
                    ch: 'c',
                    forward: true,
                    till: false,
                },
                Inclusive,
            ),
            (
                Motion::Find {
                    ch: 'a',
                    forward: false,
                    till: true,
                },
                Exclusive,
            ),
            (Motion::HalfPageDown, Linewise),
        ] {
            let col = if matches!(m, Motion::Find { forward: false, .. }) {
                1
            } else {
                0
            };
            assert_eq!(at(t, 0, col, m).map(|t| t.kind), Some(want), "{m:?}");
        }
    }

    #[test]
    fn target_has_no_side_effects_and_can_fail() {
        let buf = Buffer::from_text("abc");
        let before = buf.cursor();
        assert!(target(&buf, before, 0, Motion::Down, 1, None, &CX).is_none());
        assert!(target(
            &buf,
            before,
            0,
            Motion::RepeatFind { reverse: false },
            1,
            None,
            &CX
        )
        .is_none());
        assert_eq!(buf.cursor(), before);
        // `w` on the last char lands one past it, for `dw`.
        let t = at("abc", 0, 2, Motion::WordFwd { big: false });
        assert_eq!(t.map(|t| t.pos), Some(Pos { line: 0, col: 3 }));
        // `$` remembers the end of the line.
        assert_eq!(
            at("abc", 0, 0, Motion::LineEnd).and_then(|t| t.curswant),
            Some(usize::MAX)
        );
    }
}
