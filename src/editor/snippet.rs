//! Live snippet session: after a snippet body is inserted, `Tab` and
//! `Shift+Tab` walk its placeholders, typing into the active placeholder is
//! copied to its mirrors, and the expansion with everything typed in it is
//! one undo step.
//!
//! Every placeholder is a pair of buffer marks. An inactive placeholder never
//! grows at its edges (start [`Gravity::Right`], end [`Gravity::Left`]; an
//! empty one has both [`Gravity::Right`] so it cannot turn inside out), so
//! text typed next to it, such as at a `$0` right after another placeholder,
//! stays out of it. The active placeholder grows at both edges instead, so
//! that typing at its end, or into it once emptied, extends it.

use std::ops::Range;

use super::buffer::{Buffer, Gravity, MarkId};
use crate::snippets::SnippetBody;

/// What a move between placeholders did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStep {
    /// Another placeholder is selected; the session goes on.
    Moved,
    /// The cursor is at `$0` and the session is over (its undo group is
    /// closed); call [`SnippetSession::end`].
    Finished,
}

/// One placeholder of the expanded snippet, as two marks.
#[derive(Debug, Clone)]
struct Stop {
    index: u32,
    start: MarkId,
    end: MarkId,
    /// A mirror inside its own primary's default, which is never written.
    nested: bool,
    /// The stops whose default holds this one (proper containers).
    enclosing: Vec<usize>,
}

/// A snippet being filled in: its placeholders, the active one and the undo
/// group that holds the expansion.
///
/// Every session must be ended with [`SnippetSession::end`] (or have reached
/// [`SessionStep::Finished`] and then be ended) before it is dropped or
/// replaced; otherwise its undo group stays open.
#[must_use = "a snippet session must be ended with `end`, or its undo group stays open"]
#[derive(Debug)]
pub struct SnippetSession {
    /// The whole snippet's text. Both marks have left gravity: the area grows
    /// only at its start, and text typed right after it is outside.
    area: (MarkId, MarkId),
    /// Every placeholder, mirrors and `$0` included, in text order.
    stops: Vec<Stop>,
    /// The stops `Tab` walks: the first of each index ≥ 1, by index.
    order: Vec<usize>,
    /// The first `$0`.
    last: Option<usize>,
    /// Position of the active stop in `order`.
    active: usize,
    /// Whether the session still holds its undo group open.
    group_open: bool,
    finished: bool,
    /// Whether the snippet's text was empty when expanded.
    empty_body: bool,
}

impl SnippetSession {
    /// Replaces the chars `replace` (clamped) with `body`'s text and starts
    /// the session: opens an undo group that lasts until the session ends,
    /// and selects the default of the first placeholder with an index ≥ 1.
    /// Without one, the cursor goes to `$0` and the session is finished at
    /// once (see [`SnippetSession::finished`]).
    ///
    /// `body` is inserted as is: [`SnippetBody::instantiate`] it first.
    ///
    /// The session must be ended with [`SnippetSession::end`] (or reach
    /// [`SessionStep::Finished`] and then be ended) before it is dropped or
    /// replaced, or the undo group stays open.
    #[must_use = "a snippet session must be ended with `end`, or its undo group stays open"]
    pub fn start(buf: &mut Buffer, replace: Range<usize>, body: &SnippetBody) -> SnippetSession {
        buf.begin_group();
        let len = buf.len_chars();
        let a = replace.start.min(len);
        let b = replace.end.clamp(a, len);
        let body_len = body.text.chars().count();
        buf.replace_chars(a, b, &body.text, a + body_len);
        let area = (
            buf.add_mark(a, Gravity::Left),
            buf.add_mark(a + body_len, Gravity::Left),
        );
        let at = |i: usize| a + i.min(body_len);
        let first_of = |index: u32| body.placeholders.iter().position(|p| p.index == index);
        let stops: Vec<Stop> = body
            .placeholders
            .iter()
            .enumerate()
            .map(|(i, ph)| {
                let (s, e) = (at(ph.range.start), at(ph.range.end));
                let end_gravity = if s == e {
                    Gravity::Right
                } else {
                    Gravity::Left
                };
                // A mirror inside its own primary's default would grow with
                // every copy; it is left alone.
                let nested = first_of(ph.index)
                    .filter(|&f| f != i)
                    .map(|f| &body.placeholders[f].range)
                    .is_some_and(|primary| {
                        !primary.is_empty()
                            && primary.start <= ph.range.start
                            && ph.range.end <= primary.end
                    });
                let enclosing = (0..i)
                    .filter(|&j| {
                        let r = &body.placeholders[j].range;
                        r.start <= ph.range.start && ph.range.end <= r.end && !r.is_empty()
                    })
                    .collect();
                Stop {
                    enclosing,
                    index: ph.index,
                    start: buf.add_mark(s, Gravity::Right),
                    end: buf.add_mark(e, end_gravity),
                    nested,
                }
            })
            .collect();
        let mut indices: Vec<u32> = body
            .placeholders
            .iter()
            .map(|p| p.index)
            .filter(|&i| i >= 1)
            .collect();
        indices.sort_unstable();
        indices.dedup();
        let order: Vec<usize> = indices.into_iter().filter_map(first_of).collect();
        let mut session = SnippetSession {
            area,
            stops,
            order,
            last: first_of(0),
            active: 0,
            group_open: true,
            finished: false,
            empty_body: body_len == 0,
        };
        match session.order.first().copied() {
            Some(first) => {
                session.set_growing(buf, first, true);
                session.select(buf, first);
            }
            None => session.finish(buf),
        }
        session
    }

    /// Whether the session is over (it reached `$0`, or [`after_edit`]
    /// returned `false`); only [`SnippetSession::final_text`] and
    /// [`SnippetSession::end`] are then of use.
    ///
    /// [`after_edit`]: SnippetSession::after_edit
    pub fn finished(&self) -> bool {
        self.finished
    }

    /// `Tab`: selects the next placeholder; after the last one, puts the
    /// cursor at `$0`, closes the undo group and returns
    /// [`SessionStep::Finished`].
    pub fn next(&mut self, buf: &mut Buffer) -> SessionStep {
        if self.finished || self.group_lost(buf) {
            return SessionStep::Finished;
        }
        if self.active + 1 < self.order.len() {
            self.activate(buf, self.active + 1);
            SessionStep::Moved
        } else {
            self.finish(buf);
            SessionStep::Finished
        }
    }

    /// `Shift+Tab`: selects the previous placeholder (the first one stays
    /// selected).
    pub fn prev(&mut self, buf: &mut Buffer) -> SessionStep {
        if self.finished || self.group_lost(buf) {
            return SessionStep::Finished;
        }
        self.activate(buf, self.active.saturating_sub(1));
        SessionStep::Moved
    }

    /// Call after every change of the buffer or the cursor: copies the
    /// active placeholder's text to its mirrors, in the session's undo
    /// group. Returns `false`, closing the group, when the session is over:
    /// the cursor left the snippet, or the expansion was undone (an undo
    /// closes the group; the snippet's text collapsing to nothing counts
    /// too).
    pub fn after_edit(&mut self, buf: &mut Buffer) -> bool {
        if self.finished {
            return false;
        }
        if self.group_lost(buf) {
            return false;
        }
        self.cover_active(buf);
        let (start, end) = self.area_marks(buf);
        if start >= end && !self.empty_body {
            self.close_group(buf);
            self.finished = true;
            return false;
        }
        self.sync_all(buf);
        let area = self.area(buf);
        let cursor = buf.char_index(buf.cursor());
        if cursor < area.start || cursor > area.end {
            self.close_group(buf);
            self.finished = true;
            return false;
        }
        true
    }

    /// Ends the session: closes its undo group if still open and removes its
    /// marks. Every session must be ended, or its undo group stays open.
    pub fn end(mut self, buf: &mut Buffer) {
        self.close_group(buf);
        buf.remove_mark(self.area.0);
        buf.remove_mark(self.area.1);
        for s in &self.stops {
            buf.remove_mark(s.start);
            buf.remove_mark(s.end);
        }
    }

    /// The placeholders to draw (index ≥ 1, mirrors included), as char
    /// ranges, each with whether it is the active one; empty once finished.
    pub fn ranges(&self, buf: &Buffer) -> Vec<(Range<usize>, bool)> {
        if self.finished {
            return Vec::new();
        }
        let active = self.order.get(self.active).copied();
        self.stops
            .iter()
            .enumerate()
            .filter(|(_, s)| s.index >= 1)
            .map(|(i, _)| (self.span(buf, i), Some(i) == active))
            .collect()
    }

    /// Where the snippet's text starts in the buffer, in chars.
    pub fn text_start(&self, buf: &Buffer) -> usize {
        self.area(buf).start
    }

    /// The snippet's current text and the cursor's char offset in it
    /// (clamped to it), for vim's `.` once the session is over.
    pub fn final_text(&self, buf: &Buffer) -> (String, usize) {
        let area = self.area(buf);
        let cursor = buf.char_index(buf.cursor()).clamp(area.start, area.end);
        (buf.slice_chars(area.start, area.end), cursor - area.start)
    }

    // ---- internals ----

    /// Whether the session's undo group is gone (undo or redo closes every
    /// group); if so the session is over, and its group is not closed again.
    fn group_lost(&mut self, buf: &Buffer) -> bool {
        if buf.in_group() {
            return false;
        }
        self.group_open = false;
        self.finished = true;
        true
    }

    /// Makes the area reach at least the end of stop `i`.
    fn cover(&mut self, buf: &mut Buffer, i: usize) {
        let end = self.span(buf, i).end;
        if buf.mark(self.area.1).is_some_and(|e| e < end) {
            buf.remove_mark(self.area.1);
            self.area.1 = buf.add_mark(end, Gravity::Left);
        }
    }

    /// Makes the area include the active placeholder, which may have grown
    /// past its end.
    ///
    /// The stops around it grow with it: an inactive stop does not take text
    /// typed at its end, but one whose default holds the active stop does.
    fn cover_active(&mut self, buf: &mut Buffer) {
        let Some(&p) = self.order.get(self.active) else {
            return;
        };
        let (start, end) = {
            let r = self.span(buf, p);
            (r.start, r.end)
        };
        for j in self.stops[p].enclosing.clone() {
            let r = self.span(buf, j);
            if r.end < end && r.end > start {
                if let Some(stop) = self.stops.get_mut(j) {
                    buf.remove_mark(stop.end);
                    stop.end = buf.add_mark(end, Gravity::Left);
                }
            }
        }
        self.cover(buf, p);
    }

    /// The area's raw mark positions (start may pass end).
    fn area_marks(&self, buf: &Buffer) -> (usize, usize) {
        let start = buf.mark(self.area.0).unwrap_or(0);
        (start, buf.mark(self.area.1).unwrap_or(start))
    }

    /// The snippet's char range, within the text.
    fn area(&self, buf: &Buffer) -> Range<usize> {
        let (start, end) = self.area_marks(buf);
        let len = buf.len_chars();
        start.min(len)..end.clamp(start.min(len), len)
    }

    /// Stop `i`'s char range, within the text; a stop turned inside out by
    /// edits around it reads as empty at its start.
    fn span(&self, buf: &Buffer, i: usize) -> Range<usize> {
        let len = buf.len_chars();
        let Some(stop) = self.stops.get(i) else {
            return len..len;
        };
        let start = buf.mark(stop.start).unwrap_or(len).min(len);
        let end = buf.mark(stop.end).unwrap_or(start).clamp(start, len);
        start..end
    }

    /// Re-anchors stop `i` where it is now, growing at both edges
    /// (`grow`) or at neither.
    fn set_growing(&mut self, buf: &mut Buffer, i: usize, grow: bool) {
        let r = self.span(buf, i);
        let Some(stop) = self.stops.get_mut(i) else {
            return;
        };
        let (gs, ge) = if grow {
            (Gravity::Left, Gravity::Right)
        } else if r.is_empty() {
            (Gravity::Right, Gravity::Right)
        } else {
            (Gravity::Right, Gravity::Left)
        };
        buf.remove_mark(stop.start);
        buf.remove_mark(stop.end);
        stop.start = buf.add_mark(r.start, gs);
        stop.end = buf.add_mark(r.end, ge);
    }

    /// Selects all of stop `i` (just places the cursor if it is empty).
    fn select(&self, buf: &mut Buffer, i: usize) {
        let r = self.span(buf, i);
        buf.set_cursor(buf.pos_at_char(r.start));
        if !r.is_empty() {
            buf.extend_selection_to(buf.pos_at_char(r.end));
        }
    }

    /// Makes `order[k]` the active stop and selects it.
    fn activate(&mut self, buf: &mut Buffer, k: usize) {
        self.sync_all(buf);
        if let Some(&old) = self.order.get(self.active) {
            self.set_growing(buf, old, false);
        }
        self.active = k;
        if let Some(&new) = self.order.get(k) {
            self.set_growing(buf, new, true);
            self.select(buf, new);
        }
    }

    /// Goes to `$0` (or the snippet's end) and closes the group.
    fn finish(&mut self, buf: &mut Buffer) {
        self.sync_all(buf);
        if let Some(&old) = self.order.get(self.active) {
            self.set_growing(buf, old, false);
        }
        match self.last {
            Some(last) => self.select(buf, last),
            None => {
                let end = self.area(buf).end;
                buf.set_cursor(buf.pos_at_char(end));
            }
        }
        // `$0` may sit just past the area's end (at the end of the snippet).
        if let Some(last) = self.last {
            self.cover(buf, last);
        }
        self.close_group(buf);
        self.finished = true;
    }

    fn close_group(&mut self, buf: &mut Buffer) {
        if std::mem::take(&mut self.group_open) {
            buf.end_group();
        }
    }

    /// Brings the mirrors of every index (not just the active one) up to
    /// date with their primaries, in one pass, outer primaries before inner
    /// ones (text order), without recursion.
    fn sync_all(&mut self, buf: &mut Buffer) {
        if !self.group_open {
            return;
        }
        self.cover_active(buf);
        let mut primaries = self.order.clone();
        primaries.sort_unstable();
        for p in primaries {
            self.sync_mirrors(buf, p);
        }
        self.cover_active(buf);
    }

    /// Writes stop `p`'s text into each of its mirrors that differs, keeping
    /// the cursor where it was relative to the text around it.
    fn sync_mirrors(&mut self, buf: &mut Buffer, p: usize) {
        let grows = self.order.get(self.active) == Some(&p);
        let index = self.stops[p].index;
        let r = self.span(buf, p);
        let text = buf.slice_chars(r.start, r.end);
        let mirrors: Vec<usize> = (0..self.stops.len())
            .filter(|&i| i != p && self.stops[i].index == index && !self.stops[i].nested)
            .filter(|&i| {
                let m = self.span(buf, i);
                buf.slice_chars(m.start, m.end) != text
            })
            .collect();
        if mirrors.is_empty() {
            return;
        }
        let n = text.chars().count();
        let cursor = buf.char_index(buf.cursor());
        // Inside the stop the cursor keeps its offset in it.
        let offset = (r.start <= cursor && cursor <= r.end).then(|| cursor - r.start);
        let mut cursor = cursor;
        // While mirrors are written the stop must not swallow one written
        // next to it, and each mirror must take all of its new text.
        self.set_growing(buf, p, false);
        for m in mirrors {
            self.set_growing(buf, m, true);
            let mr = self.span(buf, m);
            let start = self.span(buf, p).start;
            let new_start = if mr.end <= start {
                start - mr.len() + n
            } else {
                start
            };
            cursor = match offset {
                Some(o) => new_start + o,
                None if mr.end <= cursor => cursor - mr.len() + n,
                None if cursor <= mr.start => cursor,
                None => mr.start + n,
            };
            buf.replace_chars(mr.start, mr.end, &text, cursor);
            self.set_growing(buf, m, false);
            self.cover(buf, m);
        }
        self.set_growing(buf, p, grows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{Motion, Pos};
    use crate::snippets::{builtins, parse_body, SnippetBody};

    fn builtin(prefix: &str) -> SnippetBody {
        builtins()
            .into_iter()
            .find(|s| s.prefix == prefix)
            .unwrap()
            .body
    }

    /// A buffer holding `text`, whose last `prefix_len` chars were just typed
    /// and are expanded into `body`.
    fn expand(text: &str, prefix_len: usize, body: &SnippetBody) -> (Buffer, SnippetSession) {
        let mut buf = Buffer::from_text(text);
        buf.move_cursor(Motion::DocEnd, false);
        let end = buf.len_chars();
        let s = SnippetSession::start(&mut buf, end - prefix_len..end, body);
        (buf, s)
    }

    fn p(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }

    fn selected(buf: &Buffer) -> Option<String> {
        buf.selected_text()
    }

    /// Every range the session draws lies within the text.
    fn assert_ranges_in_text(s: &SnippetSession, buf: &Buffer) {
        for (r, _) in s.ranges(buf) {
            assert!(r.start <= r.end && r.end <= buf.len_chars(), "{r:?}");
        }
    }

    #[test]
    fn expand_selects_first_placeholder() {
        let (buf, s) = expand("sel", 3, &builtin("sel"));
        assert_eq!(buf.text(), "SELECT *\nFROM table;");
        // `$1` comes first even though `$2` is earlier in the text.
        assert_eq!(selected(&buf).as_deref(), Some("table"));
        assert_eq!(buf.cursor(), p(1, 10));
        assert!(buf.in_group());
        assert!(!s.finished());
        assert_eq!(s.ranges(&buf), vec![(7..8, false), (14..19, true)]);
    }

    #[test]
    fn typing_replaces_default_and_tab_moves() {
        let (mut buf, mut s) = expand("sel", 3, &builtin("sel"));
        buf.insert_str("users");
        assert!(s.after_edit(&mut buf));
        assert_eq!(buf.text(), "SELECT *\nFROM users;");
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert_eq!(selected(&buf).as_deref(), Some("*"));
        assert_eq!(s.ranges(&buf), vec![(7..8, true), (14..19, false)]);
        buf.insert_str("id");
        assert!(s.after_edit(&mut buf));
        // The last placeholder: Tab goes to `$0` and ends the session.
        assert_eq!(s.next(&mut buf), SessionStep::Finished);
        assert_eq!(buf.text(), "SELECT id\nFROM users;");
        assert_eq!(buf.cursor(), p(1, 10));
        assert!(buf.selection().is_none());
        assert!(!buf.in_group());
        assert!(s.finished());
        assert!(s.ranges(&buf).is_empty());
        assert_eq!(
            s.final_text(&buf),
            ("SELECT id\nFROM users;".to_string(), 20)
        );
        assert_eq!(s.next(&mut buf), SessionStep::Finished);
        assert!(!s.after_edit(&mut buf));
        s.end(&mut buf);
        assert!(!buf.in_group());
    }

    #[test]
    fn prev_goes_back() {
        let (mut buf, mut s) = expand("sel", 3, &builtin("sel"));
        // At the first placeholder, Shift+Tab stays there.
        assert_eq!(s.prev(&mut buf), SessionStep::Moved);
        assert_eq!(selected(&buf).as_deref(), Some("table"));
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert_eq!(selected(&buf).as_deref(), Some("*"));
        assert_eq!(s.prev(&mut buf), SessionStep::Moved);
        assert_eq!(selected(&buf).as_deref(), Some("table"));
        buf.insert_str("t");
        assert!(s.after_edit(&mut buf));
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert_eq!(s.prev(&mut buf), SessionStep::Moved);
        assert_eq!(selected(&buf).as_deref(), Some("t"));
        assert!(buf.in_group());
    }

    #[test]
    fn mirrors_follow() {
        let body = builtin("cte").instantiate("", "    ");
        let (mut buf, mut s) = expand("cte", 3, &body);
        assert_eq!(
            buf.text(),
            "WITH name AS (\n    SELECT 1\n)\nSELECT *\nFROM name;"
        );
        assert_eq!(selected(&buf).as_deref(), Some("name"));
        buf.insert_str("x");
        assert!(s.after_edit(&mut buf));
        assert_eq!(
            buf.text(),
            "WITH x AS (\n    SELECT 1\n)\nSELECT *\nFROM x;"
        );
        assert_eq!(buf.cursor(), p(0, 6));
        // Typing at the end of the placeholder grows it and its mirror.
        buf.insert_str("y");
        assert!(s.after_edit(&mut buf));
        assert_eq!(
            buf.text(),
            "WITH xy AS (\n    SELECT 1\n)\nSELECT *\nFROM xy;"
        );
        assert_eq!(buf.cursor(), p(0, 7));
        // Emptied and typed again, both still follow.
        buf.backspace();
        buf.backspace();
        assert!(s.after_edit(&mut buf));
        assert_eq!(buf.text(), "WITH  AS (\n    SELECT 1\n)\nSELECT *\nFROM ;");
        buf.insert_str("z");
        assert!(s.after_edit(&mut buf));
        assert_eq!(
            buf.text(),
            "WITH z AS (\n    SELECT 1\n)\nSELECT *\nFROM z;"
        );
        assert_eq!(buf.cursor(), p(0, 6));
        let end = buf.len_chars();
        assert!(s.ranges(&buf).contains(&(end - 2..end - 1, false)));
        assert!(s.ranges(&buf).contains(&(5..6, true)));
        s.end(&mut buf);
        assert!(buf.undo());
        assert_eq!(buf.text(), "cte");
    }

    #[test]
    fn session_ends_when_cursor_leaves() {
        let (mut buf, mut s) = expand("-- top\nsel", 3, &builtin("sel"));
        // Anywhere in the snippet, its edges included, keeps the session.
        buf.set_cursor(p(1, 0));
        assert!(s.after_edit(&mut buf));
        buf.move_cursor(Motion::DocEnd, false);
        assert!(s.after_edit(&mut buf));
        assert!(buf.in_group());
        buf.set_cursor(p(0, 2));
        assert!(!s.after_edit(&mut buf));
        assert!(!buf.in_group());
        assert!(s.finished());
        assert!(s.ranges(&buf).is_empty());
        s.end(&mut buf);
        assert!(!buf.in_group());
    }

    #[test]
    fn undo_after_session_removes_whole_snippet() {
        let (mut buf, mut s) = expand("sel", 3, &builtin("sel"));
        for c in ["o", "r", "d"] {
            buf.insert_str(c);
            assert!(s.after_edit(&mut buf));
        }
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        buf.insert_str("id");
        assert!(s.after_edit(&mut buf));
        assert_eq!(s.next(&mut buf), SessionStep::Finished);
        s.end(&mut buf);
        assert_eq!(buf.text(), "SELECT id\nFROM ord;");
        assert!(buf.undo());
        assert_eq!(buf.text(), "sel");
        assert_eq!(buf.cursor(), p(0, 3));
        assert!(!buf.undo());
        assert!(buf.redo());
        assert_eq!(buf.text(), "SELECT id\nFROM ord;");
    }

    #[test]
    fn undo_inside_session_ends_it() {
        let (mut buf, mut s) = expand("sel", 3, &builtin("sel"));
        buf.insert_str("x");
        assert!(s.after_edit(&mut buf));
        assert!(buf.undo());
        assert_eq!(buf.text(), "sel");
        assert!(!s.after_edit(&mut buf));
        assert!(s.finished());
        // The session's group is gone already: ending it leaves a group
        // opened since alone.
        buf.begin_group();
        s.end(&mut buf);
        assert!(buf.in_group());
    }

    #[test]
    fn indentation_applied() {
        let body = builtin("cte").instantiate("    ", "  ");
        let (mut buf, mut s) = expand("    cte", 3, &body);
        assert_eq!(
            buf.text(),
            "    WITH name AS (\n      SELECT 1\n    )\n    SELECT *\n    FROM name;"
        );
        assert_eq!(selected(&buf).as_deref(), Some("name"));
        assert_eq!(buf.cursor(), p(0, 13));
        buf.insert_str("t");
        assert!(s.after_edit(&mut buf));
        assert_eq!(buf.line(4), "    FROM t;");
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert_eq!(selected(&buf).as_deref(), Some("SELECT 1"));
        assert_eq!(buf.cursor(), p(1, 14));
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert_eq!(selected(&buf).as_deref(), Some("*"));
        assert_eq!(s.next(&mut buf), SessionStep::Finished);
        assert_eq!(buf.cursor(), p(4, 10));
        let (text, cursor) = s.final_text(&buf);
        assert_eq!(
            text,
            "WITH t AS (\n      SELECT 1\n    )\n    SELECT *\n    FROM t;"
        );
        assert_eq!(cursor, text.chars().count() - 1);
        s.end(&mut buf);
    }

    #[test]
    fn nested_placeholder_collapses() {
        let body = parse_body("${1:a ${2:b}} $1").unwrap();
        let (mut buf, mut s) = expand("", 0, &body);
        assert_eq!(buf.text(), "a b a b");
        assert_eq!(selected(&buf).as_deref(), Some("a b"));
        buf.insert_str("x");
        assert!(s.after_edit(&mut buf));
        assert_eq!(buf.text(), "x x");
        assert_ranges_in_text(&s, &buf);
        // `$2` went with the text it was in: an empty stop after the `x`.
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert!(buf.selection().is_none());
        assert_eq!(buf.cursor(), p(0, 1));
        assert_ranges_in_text(&s, &buf);
        buf.insert_str("y");
        assert!(s.after_edit(&mut buf));
        assert_eq!(buf.text(), "xy x");
        assert_ranges_in_text(&s, &buf);
        assert_eq!(s.prev(&mut buf), SessionStep::Moved);
        assert_eq!(selected(&buf).as_deref(), Some("x"));
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert_eq!(s.next(&mut buf), SessionStep::Finished);
        assert_eq!(buf.cursor(), p(0, 4));
        s.end(&mut buf);
    }

    #[test]
    fn empty_placeholder_grows_when_typed() {
        let body = parse_body("f($1, $2) $1$0").unwrap();
        let (mut buf, mut s) = expand("", 0, &body);
        assert_eq!(buf.text(), "f(, ) ");
        assert_eq!(buf.cursor(), p(0, 2));
        for c in ["a", "b"] {
            buf.insert_str(c);
            assert!(s.after_edit(&mut buf));
        }
        assert_eq!(buf.text(), "f(ab, ) ab");
        assert_eq!(buf.cursor(), p(0, 4));
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert_eq!(buf.cursor(), p(0, 6));
        buf.insert_str("c");
        assert!(s.after_edit(&mut buf));
        assert_eq!(s.next(&mut buf), SessionStep::Finished);
        assert_eq!(buf.text(), "f(ab, c) ab");
        // `$0` was pushed along by the mirror written at it.
        assert_eq!(buf.cursor(), p(0, 11));
        s.end(&mut buf);
    }

    #[test]
    fn mirror_before_primary_and_inside_own_default() {
        // The first occurrence is the one typed into; the other follows.
        let body = parse_body("$1 ${1:x}").unwrap();
        let (mut buf, mut s) = expand("", 0, &body);
        assert_eq!(selected(&buf).as_deref(), Some("x"));
        for c in ["a", "b"] {
            buf.insert_str(c);
            assert!(s.after_edit(&mut buf));
        }
        assert_eq!(buf.text(), "ab ab");
        assert_eq!(buf.cursor(), p(0, 2));
        s.end(&mut buf);
        // A mirror inside its own default is never written (it would grow
        // with every copy).
        let body = parse_body("${1:a $1}").unwrap();
        let (mut buf, mut s) = expand("", 0, &body);
        for c in ["x", "y"] {
            buf.insert_str(c);
            assert!(s.after_edit(&mut buf));
        }
        assert_eq!(buf.text(), "xy");
        assert_ranges_in_text(&s, &buf);
        s.end(&mut buf);
    }

    #[test]
    fn without_placeholders_finishes_at_once() {
        let body = parse_body("now()").unwrap();
        let (mut buf, mut s) = expand("x", 1, &body);
        assert_eq!(buf.text(), "now()");
        assert!(s.finished());
        assert!(!buf.in_group());
        assert_eq!(buf.cursor(), p(0, 5));
        assert_eq!(s.final_text(&buf), ("now()".to_string(), 5));
        assert_eq!(s.next(&mut buf), SessionStep::Finished);
        s.end(&mut buf);
        assert!(buf.undo());
        assert_eq!(buf.text(), "x");
    }

    #[test]
    fn crlf_body_selects_right_text() {
        let body = parse_body("a\r\nb ${1:cd} e").unwrap();
        let (buf, s) = expand("", 0, &body);
        assert_eq!(buf.text(), "a\nb cd e");
        assert_eq!(selected(&buf).as_deref(), Some("cd"));
        let mut buf = buf;
        s.end(&mut buf);
    }

    #[test]
    fn nested_mirror_follows_inner_edit() {
        let body = parse_body("${2:a ${1:b}} $2").unwrap();
        let (mut buf, mut s) = expand("", 0, &body);
        assert_eq!(buf.text(), "a b a b");
        assert_eq!(selected(&buf).as_deref(), Some("b"));
        buf.insert_str("z");
        assert!(s.after_edit(&mut buf));
        assert_eq!(buf.text(), "a z a z");
        assert_eq!(buf.cursor(), p(0, 3));
        // Moving on syncs as well.
        buf.insert_str("w");
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert_eq!(buf.text(), "a zw a zw");
        s.end(&mut buf);
    }

    #[test]
    fn typing_after_snippet_end_leaves_session() {
        let body = parse_body("f(${1:a})").unwrap();
        let (mut buf, mut s) = expand("", 0, &body);
        buf.move_cursor(Motion::DocEnd, false);
        assert!(s.after_edit(&mut buf));
        buf.insert_str("; sel");
        assert!(!s.after_edit(&mut buf));
        assert_eq!(s.final_text(&buf).0, "f(a)");
        s.end(&mut buf);
        assert!(!buf.in_group());
    }

    #[test]
    fn placeholder_at_body_end_still_grows() {
        let body = parse_body("f(${1:a}, ${2:b})").unwrap();
        let (mut buf, mut s) = expand("", 0, &body);
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        // Placeholder 2 is not last; use one that is.
        s.end(&mut buf);
        let body = parse_body("x ${1:a}").unwrap();
        let (mut buf, mut s) = expand("", 0, &body);
        buf.move_cursor(Motion::DocEnd, false);
        buf.insert_str("bc");
        assert!(s.after_edit(&mut buf));
        assert_eq!(buf.text(), "x abc");
        assert_eq!(s.ranges(&buf), vec![(2..5, true)]);
        assert_eq!(s.final_text(&buf).0, "x abc");
        s.end(&mut buf);
    }

    #[test]
    fn area_covers_grown_active_placeholder() {
        // Replacing the selected last placeholder and growing it keeps it
        // inside the area.
        let body = parse_body("x ${1:a}").unwrap();
        let (mut buf, mut s) = expand("", 0, &body);
        buf.insert_str("hello");
        assert!(s.after_edit(&mut buf));
        assert_eq!(s.final_text(&buf).0, "x hello");
        // An empty placeholder at the very end, then typed into.
        s.end(&mut buf);
        let body = parse_body("x $1").unwrap();
        let (mut buf, mut s) = expand("", 0, &body);
        buf.insert_str("hi");
        assert!(s.after_edit(&mut buf));
        assert_eq!(s.final_text(&buf).0, "x hi");
        s.end(&mut buf);
    }

    #[test]
    fn next_and_prev_after_undo_finish_without_closing_a_group() {
        for forward in [true, false] {
            let (mut buf, mut s) = expand("sel", 3, &builtin("sel"));
            assert!(buf.undo());
            assert!(!buf.in_group());
            let step = if forward {
                s.next(&mut buf)
            } else {
                s.prev(&mut buf)
            };
            assert_eq!(step, SessionStep::Finished);
            assert!(s.finished());
            assert_eq!(buf.text(), "sel");
            // A group opened since is not the session's: `end` leaves it.
            buf.begin_group();
            s.end(&mut buf);
            assert!(buf.in_group());
        }
    }

    #[test]
    fn unicode_session() {
        let body = parse_body("東 ${1:ção} é $1 ${2:日本}").unwrap();
        let (mut buf, mut s) = expand("ação ", 0, &body);
        assert_eq!(buf.text(), "ação 東 ção é ção 日本");
        assert_eq!(selected(&buf).as_deref(), Some("ção"));
        buf.insert_str("ü日");
        assert!(s.after_edit(&mut buf));
        assert_eq!(buf.text(), "ação 東 ü日 é ü日 日本");
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert_eq!(selected(&buf).as_deref(), Some("日本"));
        assert_eq!(s.next(&mut buf), SessionStep::Finished);
        let (text, cursor) = s.final_text(&buf);
        assert_eq!(text, "東 ü日 é ü日 日本");
        assert_eq!(cursor, 12);
        s.end(&mut buf);
        assert!(buf.undo());
        assert_eq!(buf.text(), "ação ");
    }

    #[test]
    fn session_inside_outer_group() {
        let mut buf = Buffer::from_text("a sel");
        buf.move_cursor(Motion::DocEnd, false);
        buf.begin_group();
        buf.insert_str("!");
        let end = buf.len_chars();
        let mut s = SnippetSession::start(&mut buf, end - 4..end, &builtin("sel"));
        buf.insert_str("t");
        assert!(s.after_edit(&mut buf));
        assert_eq!(s.next(&mut buf), SessionStep::Moved);
        assert_eq!(s.next(&mut buf), SessionStep::Finished);
        s.end(&mut buf);
        // The outer group is still open, and one undo step undoes it all.
        assert!(buf.in_group());
        buf.end_group();
        assert!(!buf.in_group());
        assert!(buf.undo());
        assert_eq!(buf.text(), "a sel");
    }
}
