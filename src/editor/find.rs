//! State and keys of the editor's find/replace bar.
//!
//! [`FindState`] keeps the query, the replacement and the matches of the
//! query in a [`Buffer`]; it selects matches in the buffer as the user
//! moves between them, so the editor's own selection marks the current
//! match.

use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::buffer::Buffer;
use super::search::{self, SearchError, SearchQuery};

/// Most matches kept (and highlighted) at once.
pub const MAX_MATCHES: usize = 10_000;

/// The bar field being edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindField {
    /// The search pattern.
    Query,
    /// The replacement text.
    Replace,
}

/// A search option of the find bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindOption {
    /// Case sensitivity.
    Case,
    /// Whole words only.
    Word,
    /// Regular expression.
    Regex,
}

/// What a key did to the find bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindOutcome {
    /// The bar consumed the key.
    Handled,
    /// Not a bar key: the caller processes it.
    NotHandled,
    /// The bar should close (the current match stays selected).
    Close,
    /// Every match was replaced; the number of replacements.
    ReplacedAll(usize),
    /// `Ctrl+C`/`Ctrl+X`: the caller copies this field text to the
    /// clipboard (`Ctrl+X` already cleared the field).
    Copied(String),
    /// `Ctrl+V`: the caller pastes the clipboard into the active field with
    /// [`FindState::paste`].
    PasteRequested,
}

/// The find/replace bar of an editor tab.
///
/// Matches follow the buffer: [`FindState::refresh`] recomputes them when
/// the text or the query changed. Moving between matches selects them in
/// the buffer, so closing the bar leaves the current match selected.
#[derive(Debug, Clone)]
pub struct FindState {
    /// What to look for.
    pub query: SearchQuery,
    /// Replacement text.
    pub replace: String,
    /// Whether the replace field is shown.
    pub replace_mode: bool,
    /// Field receiving typed text.
    pub field: FindField,
    /// Matches in the buffer (byte ranges), at most [`MAX_MATCHES`].
    pub matches: Vec<Range<usize>>,
    /// Index in `matches` of the match selected in the buffer.
    pub current: Option<usize>,
    /// Why the query cannot run (invalid regex), if so.
    pub error: Option<String>,
    /// The buffer holds more matches than `matches` keeps.
    more: bool,
    /// Byte offset where incremental search starts: the selection start
    /// (or the cursor) when the bar first looked at the buffer.
    origin: Option<usize>,
    /// Buffer version `origin` was taken at: a different version (replace,
    /// undo/redo) makes `refresh` take a new origin.
    origin_version: u64,
    /// Buffer version and query `matches` were computed for.
    seen: Option<(u64, SearchQuery)>,
}

/// Byte offset of the selection start, or of the cursor.
fn anchor_byte(buf: &Buffer) -> usize {
    buf.byte_offset(buf.selection().map_or(buf.cursor(), |(s, _)| s))
}

impl FindState {
    /// A bar in find (or replace) mode whose query starts as `initial`
    /// (typically the editor's single-line selection).
    pub fn new(replace_mode: bool, initial: &str) -> Self {
        FindState {
            query: SearchQuery {
                pattern: initial.to_string(),
                ..SearchQuery::default()
            },
            replace: String::new(),
            replace_mode,
            field: FindField::Query,
            matches: Vec::new(),
            current: None,
            error: None,
            more: false,
            origin: None,
            origin_version: 0,
            seen: None,
        }
    }

    /// Whether the buffer holds more matches than [`MAX_MATCHES`].
    pub fn has_more(&self) -> bool {
        self.more
    }

    /// Recomputes the matches when the buffer or the query changed, and
    /// which of them is selected in the buffer. The first call, and the first
    /// after the buffer text changed (replace, undo/redo), also fix where
    /// incremental search starts.
    pub fn refresh(&mut self, buf: &Buffer) {
        if self.origin.is_none() || self.origin_version != buf.version() {
            self.origin = Some(anchor_byte(buf));
            self.origin_version = buf.version();
        }
        let fresh = self
            .seen
            .as_ref()
            .is_some_and(|(v, q)| *v == buf.version() && *q == self.query);
        if !fresh {
            self.seen = Some((buf.version(), self.query.clone()));
            match search::find_limited(&buf.text(), &self.query, MAX_MATCHES) {
                Ok((matches, more)) => {
                    self.matches = matches;
                    self.more = more;
                    self.error = None;
                }
                Err(SearchError::InvalidRegex(msg)) => {
                    self.matches.clear();
                    self.more = false;
                    self.error = Some(msg);
                }
            }
        }
        self.current = self.selected_match(buf);
    }

    /// Index of the match the buffer's selection covers exactly.
    fn selected_match(&self, buf: &Buffer) -> Option<usize> {
        let (s, e) = buf.selection()?;
        let (s, e) = (buf.byte_offset(s), buf.byte_offset(e));
        let i = self.matches.partition_point(|m| m.start < s);
        (self.matches.get(i)? == &(s..e)).then_some(i)
    }

    /// Selects match `i` in the buffer (cursor at its end).
    fn select(&mut self, buf: &mut Buffer, i: usize) {
        let Some(m) = self.matches.get(i) else {
            return;
        };
        buf.set_cursor(buf.pos_at_byte(m.start));
        buf.extend_selection_to(buf.pos_at_byte(m.end));
        self.current = Some(i);
    }

    /// Selects the next match after the current one or the cursor, wrapping.
    pub fn next(&mut self, buf: &mut Buffer) {
        self.refresh(buf);
        let n = self.matches.len();
        if n == 0 {
            return;
        }
        let i = match self.current {
            Some(i) => (i + 1) % n,
            None => {
                let from = anchor_byte(buf);
                self.matches.partition_point(|m| m.start < from) % n
            }
        };
        self.select(buf, i);
    }

    /// Selects the previous match before the current one or the cursor,
    /// wrapping.
    pub fn prev(&mut self, buf: &mut Buffer) {
        self.refresh(buf);
        let n = self.matches.len();
        if n == 0 {
            return;
        }
        let i = match self.current {
            Some(i) => (i + n - 1) % n,
            None => {
                let from = anchor_byte(buf);
                let k = self.matches.partition_point(|m| m.start < from);
                (k + n - 1) % n
            }
        };
        self.select(buf, i);
    }

    /// Re-runs the search after the query changed and selects the first
    /// match at or after the origin (wrapping); with no match, the cursor
    /// goes back to the origin.
    fn search_incremental(&mut self, buf: &mut Buffer) {
        self.refresh(buf);
        let origin = self.origin.unwrap_or_default();
        if self.matches.is_empty() {
            buf.set_cursor(buf.pos_at_byte(origin));
            self.current = None;
            return;
        }
        let i = self.matches.partition_point(|m| m.start < origin) % self.matches.len();
        self.select(buf, i);
    }

    /// Replaces the selected match and selects the next one. When no match
    /// is selected, this only selects the next one (nothing is replaced
    /// before the user has seen it).
    pub fn replace_current(&mut self, buf: &mut Buffer) {
        self.refresh(buf);
        let Some(i) = self.current else {
            self.next(buf);
            return;
        };
        // `refresh` only sets `current` to an index into `matches`.
        let m = self.matches[i].clone();
        let Ok(rep) =
            search::expand_replacement(&buf.text(), m.clone(), &self.query, &self.replace)
        else {
            return;
        };
        buf.replace_range(buf.pos_at_byte(m.start), buf.pos_at_byte(m.end), &rep);
        // The cursor is after the replacement: continue from there.
        self.next(buf);
    }

    /// Replaces every match (not only the first [`MAX_MATCHES`]) as one
    /// undo step; returns how many.
    pub fn replace_all(&mut self, buf: &mut Buffer) -> usize {
        let Ok((text, n)) = search::replace_all(&buf.text(), &self.query, &self.replace) else {
            self.refresh(buf);
            return 0;
        };
        if n > 0 {
            buf.replace_all(&text);
        }
        self.refresh(buf);
        n
    }

    fn field_text(&mut self) -> &mut String {
        match self.field {
            FindField::Query => &mut self.query.pattern,
            FindField::Replace => &mut self.replace,
        }
    }

    /// Applies an edit to the active field, re-running the search when the
    /// query changed.
    fn edit_field(&mut self, buf: &mut Buffer, f: impl FnOnce(&mut String)) {
        f(self.field_text());
        if self.field == FindField::Query {
            self.search_incremental(buf);
        }
    }

    /// Applies a key to the bar.
    ///
    /// Typed chars and `Backspace` edit the active field; `Tab` switches
    /// fields (replace mode); `Enter`/`↓` go to the next match (`Enter` in
    /// the replacement field replaces the current one first); `↑` goes to
    /// the previous one; `Alt+A` replaces all (replace mode);
    /// `Alt+C`/`Alt+W`/`Alt+R` toggle case, whole word and regex; `Ctrl+C`,
    /// `Ctrl+X` and `Ctrl+V` copy, cut and paste the active field; `Delete`
    /// does nothing (the fields have no cursor), so that none of these
    /// edit the buffer while the bar is open; `Esc` closes. Anything else is
    /// [`FindOutcome::NotHandled`].
    pub fn handle_key(&mut self, k: KeyEvent, buf: &mut Buffer) -> FindOutcome {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Char(c) if alt && !ctrl => match c.to_ascii_lowercase() {
                'a' if self.replace_mode => return FindOutcome::ReplacedAll(self.replace_all(buf)),
                'c' => self.toggle_option(FindOption::Case, buf),
                'w' => self.toggle_option(FindOption::Word, buf),
                'r' => self.toggle_option(FindOption::Regex, buf),
                _ => return FindOutcome::NotHandled,
            },
            KeyCode::Char(c) if ctrl && !alt => match c.to_ascii_lowercase() {
                'c' | 'x' => {
                    let text = self.field_text().clone();
                    if text.is_empty() {
                        return FindOutcome::Handled;
                    }
                    if c.eq_ignore_ascii_case(&'x') {
                        self.edit_field(buf, String::clear);
                    }
                    return FindOutcome::Copied(text);
                }
                'v' => return FindOutcome::PasteRequested,
                _ => return FindOutcome::NotHandled,
            },
            KeyCode::Char(c) if !ctrl && !alt => self.edit_field(buf, |s| s.push(c)),
            KeyCode::Delete if !ctrl && !alt => {}
            KeyCode::Backspace if !alt => self.edit_field(buf, |s| {
                s.pop();
            }),
            KeyCode::Tab | KeyCode::BackTab if !ctrl && !alt => {
                if self.replace_mode {
                    self.field = match self.field {
                        FindField::Query => FindField::Replace,
                        FindField::Replace => FindField::Query,
                    };
                }
            }
            KeyCode::Enter if !ctrl && !alt => match self.field {
                FindField::Query => self.next(buf),
                FindField::Replace => self.replace_current(buf),
            },
            KeyCode::Down if !ctrl && !alt => self.next(buf),
            KeyCode::Up if !ctrl && !alt => self.prev(buf),
            KeyCode::Esc => return FindOutcome::Close,
            _ => return FindOutcome::NotHandled,
        }
        FindOutcome::Handled
    }

    /// Toggles a search option, as `Alt+C`/`Alt+W`/`Alt+R` do.
    pub fn toggle_option(&mut self, opt: FindOption, buf: &mut Buffer) {
        match opt {
            FindOption::Case => self.toggle(buf, |q| &mut q.case_sensitive),
            FindOption::Word => self.toggle(buf, |q| &mut q.whole_word),
            FindOption::Regex => self.toggle(buf, |q| &mut q.regex),
        }
    }

    fn toggle(&mut self, buf: &mut Buffer, flag: impl FnOnce(&mut SearchQuery) -> &mut bool) {
        let f = flag(&mut self.query);
        *f = !*f;
        self.refresh(buf);
        // The selected occurrence still matching keeps the cursor put.
        if self.current.is_none() {
            self.search_incremental(buf);
        }
    }

    /// Inserts pasted text in the active field: only its first line, since
    /// the fields hold one line.
    pub fn paste(&mut self, text: &str, buf: &mut Buffer) {
        let line = text.lines().next().unwrap_or_default().to_string();
        self.edit_field(buf, |s| s.push_str(&line));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{Motion, Pos};

    fn p(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn alt(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT)
    }

    fn selected(b: &Buffer) -> Option<(Pos, Pos)> {
        b.selection()
    }

    #[test]
    fn next_wraps_and_selects() {
        let mut b = Buffer::from_text("ab ab ab;");
        b.move_cursor(Motion::DocEnd, false);
        let mut st = FindState::new(false, "ab");
        st.next(&mut b);
        assert_eq!(selected(&b), Some((p(0, 0), p(0, 2))));
        assert_eq!(st.current, Some(0));
        st.next(&mut b);
        assert_eq!(selected(&b), Some((p(0, 3), p(0, 5))));
        st.prev(&mut b);
        assert_eq!(st.current, Some(0));
        st.prev(&mut b);
        assert_eq!(selected(&b), Some((p(0, 6), p(0, 8))));
        assert_eq!(st.current, Some(2));
        st.next(&mut b);
        assert_eq!(st.current, Some(0));

        // From a cursor inside the second match: the next one starts after it.
        let mut b = Buffer::from_text("ab ab ab;");
        b.set_cursor(p(0, 4));
        let mut st = FindState::new(false, "ab");
        st.next(&mut b);
        assert_eq!(st.current, Some(2));
        let mut b = Buffer::from_text("ab ab ab;");
        b.set_cursor(p(0, 4));
        let mut st = FindState::new(false, "ab");
        st.prev(&mut b);
        assert_eq!(st.current, Some(1));

        // No match: nothing selected, no panic.
        let mut b = Buffer::from_text("xyz");
        let mut st = FindState::new(false, "ab");
        st.next(&mut b);
        st.prev(&mut b);
        assert_eq!(st.current, None);
        assert!(b.selection().is_none());
    }

    #[test]
    fn replace_current_then_all_single_undo() {
        let mut b = Buffer::from_text("a1 a2 a3");
        let mut st = FindState::new(true, "a");
        st.replace = "b".into();
        // Nothing selected yet: the first press only finds.
        st.replace_current(&mut b);
        assert_eq!(b.text(), "a1 a2 a3");
        assert_eq!(st.current, Some(0));
        st.replace_current(&mut b);
        assert_eq!(b.text(), "b1 a2 a3");
        // The next match is selected.
        assert_eq!(selected(&b), Some((p(0, 3), p(0, 4))));
        assert_eq!(st.replace_all(&mut b), 2);
        assert_eq!(b.text(), "b1 b2 b3");
        assert!(b.undo());
        assert_eq!(b.text(), "b1 a2 a3");
        assert!(b.undo());
        assert_eq!(b.text(), "a1 a2 a3");

        // Regex replacements expand groups, literal ones do not.
        let mut b = Buffer::from_text("a1 a2");
        let mut st = FindState::new(true, r"a(\d)");
        st.query.regex = true;
        st.replace = "${1}a".into();
        st.next(&mut b);
        st.replace_current(&mut b);
        assert_eq!(b.text(), "1a a2");
        assert_eq!(st.replace_all(&mut b), 1);
        assert_eq!(b.text(), "1a 2a");
        let mut b = Buffer::from_text("a1");
        let mut st = FindState::new(true, "a");
        st.replace = "$1".into();
        assert_eq!(st.replace_all(&mut b), 1);
        assert_eq!(b.text(), "$11");
    }

    #[test]
    fn invalid_regex_reports_and_changes_nothing() {
        let mut b = Buffer::from_text("f(x)");
        let mut st = FindState::new(true, "(");
        st.query.regex = true;
        st.refresh(&b);
        assert!(st.error.is_some());
        assert!(st.matches.is_empty());
        st.next(&mut b);
        st.replace_current(&mut b);
        assert_eq!(st.replace_all(&mut b), 0);
        assert_eq!(b.text(), "f(x)");
        st.query.regex = false;
        st.refresh(&b);
        assert_eq!(st.error, None);
        assert_eq!(st.matches, vec![1..2]);
    }

    #[test]
    fn refresh_caps_matches_and_follows_edits() {
        let mut b = Buffer::from_text(&"a".repeat(MAX_MATCHES + 5));
        let mut st = FindState::new(false, "a");
        st.refresh(&b);
        assert_eq!(st.matches.len(), MAX_MATCHES);
        assert!(st.has_more());
        b.select_all();
        b.insert_str("a b a");
        st.refresh(&b);
        assert_eq!(st.matches, vec![0..1, 4..5]);
        assert!(!st.has_more());
    }

    #[test]
    fn keys_edit_navigate_and_toggle() {
        let mut b = Buffer::from_text("Ab ab ab");
        b.move_cursor(Motion::DocEnd, false);
        let mut st = FindState::new(true, "");
        for c in "ab".chars() {
            assert_eq!(
                st.handle_key(key(KeyCode::Char(c)), &mut b),
                FindOutcome::Handled
            );
        }
        assert_eq!(st.query.pattern, "ab");
        // Incremental: the first match at/after the cursor at open, wrapping.
        assert_eq!(st.current, Some(0));
        assert_eq!(selected(&b), Some((p(0, 0), p(0, 2))));
        st.handle_key(key(KeyCode::Enter), &mut b);
        assert_eq!(st.current, Some(1));
        st.handle_key(key(KeyCode::Down), &mut b);
        assert_eq!(st.current, Some(2));
        st.handle_key(key(KeyCode::Up), &mut b);
        assert_eq!(st.current, Some(1));
        // Case sensitivity drops the capitalized match.
        st.handle_key(alt('c'), &mut b);
        assert!(st.query.case_sensitive);
        assert_eq!(st.matches, vec![3..5, 6..8]);
        st.handle_key(alt('w'), &mut b);
        assert!(st.query.whole_word);
        st.handle_key(alt('r'), &mut b);
        assert!(st.query.regex);
        st.handle_key(key(KeyCode::Backspace), &mut b);
        assert_eq!(st.query.pattern, "a");
        // `a` as a whole word matches nothing: the cursor goes back.
        assert!(st.matches.is_empty());
        assert!(b.selection().is_none());
        assert_eq!(b.cursor(), p(0, 8));
        // Tab switches to the replacement field.
        st.handle_key(key(KeyCode::Tab), &mut b);
        assert_eq!(st.field, FindField::Replace);
        st.handle_key(key(KeyCode::Char('x')), &mut b);
        assert_eq!(st.replace, "x");
        assert_eq!(st.query.pattern, "a");
        st.handle_key(key(KeyCode::BackTab), &mut b);
        assert_eq!(st.field, FindField::Query);
        st.handle_key(key(KeyCode::Char('b')), &mut b);
        st.handle_key(alt('w'), &mut b);
        st.handle_key(alt('c'), &mut b);
        assert_eq!(st.handle_key(alt('a'), &mut b), FindOutcome::ReplacedAll(3));
        assert_eq!(b.text(), "x x x");
        // Not bar keys.
        for k in [
            key(KeyCode::F(5)),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL),
            alt('1'),
            KeyEvent::new(KeyCode::Up, KeyModifiers::ALT),
            key(KeyCode::Left),
        ] {
            assert_eq!(st.handle_key(k, &mut b), FindOutcome::NotHandled, "{k:?}");
        }
        assert_eq!(st.handle_key(key(KeyCode::Esc), &mut b), FindOutcome::Close);
    }

    #[test]
    fn origin_follows_replace_and_undo() {
        let mut b = Buffer::from_text("x x x");
        let mut st = FindState::new(true, "x");
        st.replace = "y".into();
        st.next(&mut b);
        st.replace_current(&mut b);
        assert_eq!(b.text(), "y x x");
        assert_eq!(selected(&b), Some((p(0, 2), p(0, 3))));
        st.handle_key(key(KeyCode::Char('x')), &mut b);
        st.handle_key(key(KeyCode::Backspace), &mut b);
        assert_eq!(selected(&b), Some((p(0, 2), p(0, 3))));
        // Undo with the bar open: the search restarts from the cursor undo
        // left (the replaced match is selected again, at column 0), not from
        // the earlier origin.
        assert!(b.undo());
        assert_eq!(b.text(), "x x x");
        st.handle_key(key(KeyCode::Char('x')), &mut b);
        st.handle_key(key(KeyCode::Backspace), &mut b);
        assert_eq!(selected(&b), Some((p(0, 0), p(0, 1))));
        assert!(b.redo());
        st.handle_key(key(KeyCode::Char('x')), &mut b);
        st.handle_key(key(KeyCode::Backspace), &mut b);
        assert_eq!(selected(&b), Some((p(0, 2), p(0, 3))));
    }

    #[test]
    fn origin_moves_past_an_earlier_match_after_replace() {
        let mut b = Buffer::from_text("x x x");
        let mut st = FindState::new(true, "x");
        st.replace = "y".into();
        st.next(&mut b);
        st.next(&mut b);
        st.replace_current(&mut b);
        assert_eq!(b.text(), "x y x");
        assert_eq!(selected(&b), Some((p(0, 4), p(0, 5))));
        st.handle_key(key(KeyCode::Char('x')), &mut b);
        st.handle_key(key(KeyCode::Backspace), &mut b);
        assert_eq!(selected(&b), Some((p(0, 4), p(0, 5))));
    }

    #[test]
    fn toggling_option_keeps_cursor_on_current_match() {
        let mut b = Buffer::from_text("ab ab");
        let mut st = FindState::new(false, "ab");
        st.next(&mut b);
        st.next(&mut b);
        assert_eq!(selected(&b), Some((p(0, 3), p(0, 5))));
        st.handle_key(alt('w'), &mut b);
        assert_eq!(selected(&b), Some((p(0, 3), p(0, 5))));
        assert_eq!(st.current, Some(1));
    }

    #[test]
    fn find_mode_ignores_replace_keys() {
        let mut b = Buffer::from_text("ab");
        let mut st = FindState::new(false, "ab");
        assert_eq!(
            st.handle_key(key(KeyCode::Tab), &mut b),
            FindOutcome::Handled
        );
        assert_eq!(st.field, FindField::Query);
        assert_eq!(st.handle_key(alt('a'), &mut b), FindOutcome::NotHandled);
        assert_eq!(b.text(), "ab");
    }

    #[test]
    fn paste_takes_the_first_line_into_the_active_field() {
        let mut b = Buffer::from_text("select x");
        let mut st = FindState::new(true, "");
        st.paste("sel\r\nignored", &mut b);
        assert_eq!(st.query.pattern, "sel");
        assert_eq!(st.current, Some(0));
        st.field = FindField::Replace;
        st.paste("upd\nx", &mut b);
        assert_eq!(st.replace, "upd");
    }

    #[test]
    fn clipboard_and_delete_keys_act_on_the_field_not_the_buffer() {
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let mut b = Buffer::from_text("ab ab");
        let mut st = FindState::new(true, "ab");
        st.next(&mut b);
        assert_eq!(b.selected_text().as_deref(), Some("ab"));
        // Delete: the fields have no cursor, so nothing to delete forward.
        assert_eq!(
            st.handle_key(key(KeyCode::Delete), &mut b),
            FindOutcome::Handled
        );
        assert_eq!(st.query.pattern, "ab");
        // Ctrl+V asks the caller for the clipboard (pasted with `paste`).
        assert_eq!(
            st.handle_key(ctrl('v'), &mut b),
            FindOutcome::PasteRequested
        );
        // Ctrl+C copies the field; Ctrl+X cuts it.
        assert_eq!(
            st.handle_key(ctrl('c'), &mut b),
            FindOutcome::Copied("ab".into())
        );
        assert_eq!(st.query.pattern, "ab");
        assert_eq!(
            st.handle_key(ctrl('x'), &mut b),
            FindOutcome::Copied("ab".into())
        );
        assert_eq!(st.query.pattern, "");
        st.field = FindField::Replace;
        st.replace = "cd".into();
        assert_eq!(
            st.handle_key(ctrl('x'), &mut b),
            FindOutcome::Copied("cd".into())
        );
        assert_eq!(st.replace, "");
        // An empty field copies nothing.
        assert_eq!(st.handle_key(ctrl('c'), &mut b), FindOutcome::Handled);
        assert_eq!(b.text(), "ab ab");
    }
}
