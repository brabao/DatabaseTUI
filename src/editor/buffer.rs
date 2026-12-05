//! Rope-backed text buffer with selection, motions and undo/redo (steps,
//! optionally grouped, remember the cursor and selection around them).
//!
//! Every text mutation goes through the private `Buffer::edit` primitive,
//! which records an `Edit` in a `Step` on the undo stack. Columns are counted in
//! Unicode scalar values (chars), never bytes or display cells. The buffer
//! only ever contains `\n` line endings: inserted text is normalized.
//!
//! Marks ([`Buffer::add_mark`]) are char positions that follow every change
//! of the text, undo and redo included, without being part of the history.
//!
//! The buffer also remembers which lines the last [`CHANGE_RING`] versions
//! touched ([`Buffer::changed_since`]), so a per-line cache such as the
//! [`TokenCache`](super::tokens::TokenCache) redoes only those.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use ropey::Rope;
use unicode_width::UnicodeWidthChar;

/// A position in the buffer: zero-based line and char column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Pos {
    /// Zero-based line index.
    pub line: usize,
    /// Zero-based column, counted in chars.
    pub col: usize,
}

/// A cursor motion understood by [`Buffer::move_cursor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// One char left (wraps to the previous line).
    Left,
    /// One char right (wraps to the next line).
    Right,
    /// One line up, keeping the desired column.
    Up,
    /// One line down, keeping the desired column.
    Down,
    /// To the previous word boundary.
    WordLeft,
    /// To the next word boundary.
    WordRight,
    /// Smart home: first non-blank char, or column 0 if already there.
    LineStart,
    /// End of the line.
    LineEnd,
    /// Up by the given number of lines.
    PageUp(usize),
    /// Down by the given number of lines.
    PageDown(usize),
    /// Start of the document.
    DocStart,
    /// End of the document.
    DocEnd,
}

/// One text replacement: `removed` was replaced by `inserted` at char
/// index `at`.
#[derive(Debug, Clone)]
struct Edit {
    at: usize,
    removed: String,
    inserted: String,
}

/// One undo step: the edits of a single user action (or of a whole undo
/// group), with the cursor and selection around them.
#[derive(Debug, Clone)]
struct Step {
    edits: Vec<Edit>,
    cursor_before: Pos,
    cursor_after: Pos,
    anchor_before: Option<Pos>,
}

/// Identifies a mark made by [`Buffer::add_mark`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MarkId(u64);

/// Which side of text inserted exactly at a mark the mark ends up on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gravity {
    /// The mark stays before the inserted text.
    Left,
    /// The mark moves past the inserted text.
    Right,
}

/// A position that follows the text; see [`Buffer::add_mark`].
#[derive(Debug, Clone)]
struct Mark {
    id: MarkId,
    at: usize,
    gravity: Gravity,
}

impl Mark {
    /// Follows the replacement of `removed` chars at `at` by `inserted`
    /// chars.
    fn shift(&mut self, at: usize, removed: usize, inserted: usize) {
        let end = at + removed;
        self.at = if self.at < at {
            self.at
        } else if self.at > end {
            self.at - removed + inserted
        } else if removed > 0 && self.at == at {
            // The text before the mark is untouched: it stays with it.
            at
        } else if removed > 0 && self.at == end {
            // The text after the mark is untouched: it stays with it.
            at + inserted
        } else {
            // A pure insertion at the mark, or a mark inside the removed text
            // (removed, then inserted at the removal's start).
            match self.gravity {
                Gravity::Left => at,
                Gravity::Right => at + inserted,
            }
        };
    }
}

/// Where an undone or redone step starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepStart {
    /// Char index where the step's first change is: the text before it is
    /// the same before and after the step.
    pub at: usize,
    /// The cursor from before the step.
    pub cursor_before: Pos,
}

impl StepStart {
    fn of(step: &Step) -> Self {
        Self {
            at: step.edits.iter().map(|e| e.at).min().unwrap_or(0),
            cursor_before: step.cursor_before,
        }
    }
}

/// How many versions [`Buffer::changed_since`] can answer for.
pub const CHANGE_RING: usize = 64;

/// What changed in a [`Buffer`] since a version, by line; see
/// [`Buffer::changed_since`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Changed {
    /// The text is the same.
    Nothing,
    /// The lines before this one are the same (same index, same text,
    /// line break included); this line and later ones may differ.
    FromLine(usize),
    /// Unknown: anything may differ.
    Everything,
}

/// The lines one text change (one version) touched.
#[derive(Debug, Clone, Copy)]
struct Touched {
    /// The first line the change touched: the lines before it are the same.
    head: usize,
    /// How many lines at the end of the text the change left as they were
    /// (counted from the end, before and after it).
    tail: usize,
}

/// Source of [`Buffer::instance`] ids.
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(0);

fn new_instance() -> u64 {
    NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed)
}

/// Whether `c` is an invisible direction, formatting or blank character that
/// the editor draws as a visible one-cell mark (`·`) instead of letting it
/// reorder, hide or blank out SQL text ("Trojan Source", spoofing).
///
/// The set is the Unicode general category Cf, minus the Cf characters that
/// really draw (`U+0600`–`U+0605`, `U+06DD`, `U+070F`, `U+08E2`, `U+110BD`),
/// plus the line and paragraph separators (the buffer does not split on them
/// and terminals may break the line) and the blank Hangul fillers:
///
/// - `U+00AD` soft hyphen, `U+061C` Arabic letter mark, `U+180E` Mongolian
///   vowel separator;
/// - `U+115F`, `U+1160`, `U+3164`, `U+FFA0`: blank Hangul fillers;
/// - `U+200B`–`U+200F`: zero-width space, (non-)joiners, LRM and RLM;
/// - `U+2028`–`U+202E`: line and paragraph separators, bidi embeddings,
///   overrides and `PDF`;
/// - `U+2060`–`U+206F`: word joiner, invisible math operators, bidi isolates
///   and the deprecated formatting characters;
/// - `U+FEFF` (BOM), `U+FFF9`–`U+FFFB` (interlinear annotation);
/// - `U+1D173`–`U+1D17A` (musical formatting), `U+E0001` and
///   `U+E0020`–`U+E007F` (tags).
///
/// Variation selectors (`U+FE00`–`U+FE0F`, `U+E0100`–`U+E01EF`) are
/// combining marks, not in this set: they stay attached to their base.
///
/// The text itself is never changed, only how it is drawn.
pub fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// Display width of `c` in cells. Control chars and invisible format chars
/// (drawn as a mark) count as one cell; combining marks as zero.
fn cell_width(c: char) -> usize {
    if is_invisible_format(c) {
        1
    } else {
        c.width().unwrap_or(1)
    }
}

/// Cells `c` takes when it starts at display column `at`: a tab runs to the
/// next multiple of `tab`, anything else is its [`cell_width`].
pub(crate) fn cell_width_at(c: char, at: usize, tab: usize) -> usize {
    if c == '\t' {
        tab - at % tab
    } else {
        cell_width(c)
    }
}

/// Display column of char column `col` within `line`, expanding tabs to
/// multiples of `tab`.
pub(crate) fn display_col(line: &str, col: usize, tab: usize) -> usize {
    line.chars()
        .take(col)
        .fold(0, |at, c| at + cell_width_at(c, at, tab))
}

/// Display column of the cell char column `col` of `line` is drawn in: the
/// same as [`display_col`], except that a zero-width char (a combining mark)
/// shares the cell of the char it combines with.
pub(crate) fn cursor_cell(line: &str, col: usize, tab: usize) -> usize {
    let mut at = 0;
    let mut base = 0;
    for c in line.chars().take(col) {
        let w = cell_width_at(c, at, tab);
        if w > 0 {
            base = at;
        }
        at += w;
    }
    match line.chars().nth(col) {
        Some(c) if cell_width_at(c, at, tab) == 0 => base,
        _ => at,
    }
}

/// An editable text buffer.
#[derive(Debug)]
pub struct Buffer {
    /// Unique among the buffers of the process (clones included).
    instance: u64,
    rope: Rope,
    cursor: Pos,
    anchor: Option<Pos>,
    desired_col: Option<usize>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Undo-stack depth at the last save; `None` if that state is unreachable.
    saved: Option<usize>,
    /// True while the last edit was a lone char insert that the next one may extend.
    typing_open: bool,
    /// Nesting depth of `begin_group` calls.
    group_depth: usize,
    /// Whether the open group already pushed its undo step.
    group_started: bool,
    version: u64,
    tab_width: usize,
    /// Whether `insert_tab` inserts a tab character instead of spaces.
    indent_tabs: bool,
    /// Width of the spaces `insert_tab` inserts; the tab width when `None`.
    indent_size: Option<usize>,
    /// Live marks, in creation order.
    marks: Vec<Mark>,
    /// Id of the next mark.
    next_mark: u64,
    /// The lines each of the last [`CHANGE_RING`] versions touched, oldest
    /// first: the last entry is the change that made `version`.
    changes: VecDeque<Touched>,
}

impl Clone for Buffer {
    /// A copy with its own [`Buffer::instance`]: the two may change apart
    /// from here, so a cache synced with one must not take the other for it.
    fn clone(&self) -> Self {
        Self {
            instance: new_instance(),
            rope: self.rope.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
            desired_col: self.desired_col,
            undo: self.undo.clone(),
            redo: self.redo.clone(),
            saved: self.saved,
            typing_open: self.typing_open,
            group_depth: self.group_depth,
            group_started: self.group_started,
            version: self.version,
            tab_width: self.tab_width,
            indent_tabs: self.indent_tabs,
            indent_size: self.indent_size,
            marks: self.marks.clone(),
            next_mark: self.next_mark,
            changes: self.changes.clone(),
        }
    }
}

impl Default for Buffer {
    fn default() -> Self {
        Self::from_text("")
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn normalize(s: &str) -> Cow<'_, str> {
    if s.contains('\r') {
        Cow::Owned(s.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(s)
    }
}

impl Buffer {
    /// Creates a buffer holding `text` (cursor at the start, clean state).
    pub fn from_text(text: &str) -> Self {
        Self {
            instance: new_instance(),
            rope: Rope::from_str(&normalize(text)),
            cursor: Pos::default(),
            anchor: None,
            desired_col: None,
            undo: Vec::new(),
            redo: Vec::new(),
            saved: Some(0),
            typing_open: false,
            group_depth: 0,
            group_started: false,
            version: 0,
            tab_width: 4,
            indent_tabs: false,
            indent_size: None,
            marks: Vec::new(),
            next_mark: 0,
            changes: VecDeque::with_capacity(CHANGE_RING),
        }
    }

    /// The whole text.
    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// Number of lines (an empty buffer has one empty line).
    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }

    /// Line `i` without its trailing `\n`; empty if out of range.
    pub fn line(&self, i: usize) -> Cow<'_, str> {
        match self.rope.get_line(i) {
            Some(l) => {
                let len = self.line_len(i);
                Cow::from(l.slice(..len))
            }
            None => Cow::Borrowed(""),
        }
    }

    /// Length of line `i` in chars, without its `\n`; 0 if out of range.
    pub fn line_len(&self, i: usize) -> usize {
        match self.rope.get_line(i) {
            Some(l) => {
                let n = l.len_chars();
                if n > 0 && l.char(n - 1) == '\n' {
                    n - 1
                } else {
                    n
                }
            }
            None => 0,
        }
    }

    /// Line `i` with its trailing `\n` (the last line has none); empty if
    /// out of range.
    pub fn line_with_break(&self, i: usize) -> Cow<'_, str> {
        self.rope.get_line(i).map_or(Cow::Borrowed(""), Cow::from)
    }

    /// The lines from `i` on, each as [`Buffer::line_with_break`] gives it,
    /// walked in order instead of looked up one by one (much cheaper for
    /// many lines).
    pub fn lines_with_breaks_from(&self, i: usize) -> impl Iterator<Item = Cow<'_, str>> {
        let n = self.rope.len_lines();
        self.rope
            .lines_at(i.min(n))
            .take(n.saturating_sub(i))
            .map(Cow::from)
    }

    /// Byte offset where line `i` starts (clamped to the text).
    pub fn line_start_byte(&self, i: usize) -> usize {
        if i >= self.line_count() {
            self.rope.len_bytes()
        } else {
            self.rope.line_to_byte(i)
        }
    }

    /// The line holding byte offset `b` (clamped to the text).
    pub fn line_of_byte(&self, b: usize) -> usize {
        self.rope.byte_to_line(b.min(self.rope.len_bytes()))
    }

    /// Number of bytes in the text.
    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    /// The text of the byte range `r` (clamped to the text); empty when an
    /// end is not on a char boundary.
    pub fn slice_bytes(&self, r: Range<usize>) -> String {
        let len = self.rope.len_bytes();
        let (a, b) = (r.start.min(len), r.end.min(len));
        self.rope
            .get_byte_slice(a.min(b)..b)
            .map(|s| s.to_string())
            .unwrap_or_default()
    }

    /// Current cursor position.
    pub fn cursor(&self) -> Pos {
        self.cursor
    }

    /// Clamps `p` into the text.
    fn clamp(&self, p: Pos) -> Pos {
        let line = p.line.min(self.line_count() - 1);
        Pos {
            line,
            col: p.col.min(self.line_len(line)),
        }
    }

    /// Char index of `p` (clamped to the text).
    pub fn char_index(&self, p: Pos) -> usize {
        let p = self.clamp(p);
        self.rope.line_to_char(p.line) + p.col
    }

    /// Position of char index `idx` (clamped to the text).
    pub fn pos_at_char(&self, idx: usize) -> Pos {
        let idx = idx.min(self.rope.len_chars());
        let line = self.rope.char_to_line(idx);
        Pos {
            line,
            col: idx - self.rope.line_to_char(line),
        }
    }

    /// Moves the cursor to `p` (clamped to the text) and clears the selection.
    pub fn set_cursor(&mut self, p: Pos) {
        self.cursor = self.clamp(p);
        self.anchor = None;
        self.desired_col = None;
        self.typing_open = false;
    }

    /// The column vertical moves aim for, when one set it (`None`: the
    /// cursor's own).
    pub fn desired_col(&self) -> Option<usize> {
        self.desired_col
    }

    /// Moves the cursor to `p` (clamped), extending the selection (mouse drag).
    pub fn extend_selection_to(&mut self, p: Pos) {
        if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = self.clamp(p);
        self.desired_col = None;
        self.typing_open = false;
    }

    /// The word around `p` (clamped) as `Ctrl+←/→` see words: the run of
    /// chars of the same class (word chars, or all the others) that holds
    /// the char at `p`, or the char before it when `p` is at the end of its
    /// line, kept within that line. `(start, end)`, `end` exclusive; both
    /// at `p` on an empty line.
    pub fn word_at(&self, p: Pos) -> (Pos, Pos) {
        let p = self.clamp(p);
        let chars: Vec<char> = self.line(p.line).chars().collect();
        let Some(last) = chars.len().checked_sub(1) else {
            return (p, p);
        };
        let at = p.col.min(last);
        let class = is_word(chars[at]);
        let start = chars[..at]
            .iter()
            .rposition(|c| is_word(*c) != class)
            .map_or(0, |i| i + 1);
        let end = chars[at..]
            .iter()
            .position(|c| is_word(*c) != class)
            .map_or(chars.len(), |i| at + i);
        let line = p.line;
        (Pos { line, col: start }, Pos { line, col: end })
    }

    /// The selection as an ordered `(start, end)` pair, if non-empty.
    pub fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        if a == self.cursor {
            None
        } else {
            Some((a.min(self.cursor), a.max(self.cursor)))
        }
    }

    /// Drops the selection, keeping the cursor.
    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    /// Selects the whole text, leaving the cursor at the end.
    pub fn select_all(&mut self) {
        self.anchor = Some(Pos::default());
        self.cursor = self.pos_at_char(self.rope.len_chars());
        self.desired_col = None;
        self.typing_open = false;
    }

    /// The selected text, if any.
    pub fn selected_text(&self) -> Option<String> {
        let (s, e) = self.selection()?;
        Some(
            self.rope
                .slice(self.char_index(s)..self.char_index(e))
                .to_string(),
        )
    }

    /// Byte offset of `p` (clamped) in the text.
    pub fn byte_offset(&self, p: Pos) -> usize {
        self.rope.char_to_byte(self.char_index(p))
    }

    /// Position of the char containing byte offset `b` (clamped to the text).
    pub fn pos_at_byte(&self, b: usize) -> Pos {
        let b = b.min(self.rope.len_bytes());
        self.pos_at_char(self.rope.byte_to_char(b))
    }

    /// Tab width used by [`Buffer::insert_tab`] (default 4).
    pub fn tab_width(&self) -> usize {
        self.tab_width
    }

    /// Sets the tab width (minimum 1).
    pub fn set_tab_width(&mut self, w: usize) {
        self.tab_width = w.max(1);
    }

    /// Makes `insert_tab` insert a tab character (`on`) or spaces (default).
    pub fn set_indent_tabs(&mut self, on: bool) {
        self.indent_tabs = on;
    }

    /// Sets the width `insert_tab` indents by when using spaces (minimum 1).
    pub fn set_indent_size(&mut self, size: usize) {
        self.indent_size = Some(size.max(1));
    }

    // ---- marks ----

    /// Adds a mark at char index `char_idx` (clamped to the text).
    ///
    /// The mark follows every later change of the text, undo and redo
    /// included: text inserted exactly at it goes after a [`Gravity::Left`]
    /// mark and before a [`Gravity::Right`] one; a removal covering it takes
    /// it to the removal's start. When a replacement starts or ends exactly
    /// at the mark, the mark stays with the untouched text on its other side.
    /// Marks are not part of the undo history.
    pub fn add_mark(&mut self, char_idx: usize, g: Gravity) -> MarkId {
        let id = MarkId(self.next_mark);
        self.next_mark += 1;
        self.marks.push(Mark {
            id,
            at: char_idx.min(self.rope.len_chars()),
            gravity: g,
        });
        id
    }

    /// The char index of mark `id`; `None` if it was removed.
    pub fn mark(&self, id: MarkId) -> Option<usize> {
        self.marks.iter().find(|m| m.id == id).map(|m| m.at)
    }

    /// Removes mark `id` (no-op if it is gone already).
    pub fn remove_mark(&mut self, id: MarkId) {
        self.marks.retain(|m| m.id != id);
    }

    /// Moves the marks along with the replacement of `removed` chars at `at`
    /// by `inserted` chars.
    fn shift_marks(&mut self, at: usize, removed: usize, inserted: usize) {
        for m in &mut self.marks {
            m.shift(at, removed, inserted);
        }
    }

    // ---- edit primitive ----

    /// Replaces `remove_len` chars at `at` with `insert`, placing the cursor at
    /// char index `cursor_idx` of the *new* text. All mutations go through here.
    fn edit(
        &mut self,
        at: usize,
        remove_len: usize,
        insert: &str,
        cursor_idx: usize,
        coalesce: bool,
    ) {
        let removed = self.rope.slice(at..at + remove_len).to_string();
        let cursor_before = self.cursor;
        let anchor_before = self.anchor;
        if remove_len > 0 {
            self.rope.remove(at..at + remove_len);
        }
        if !insert.is_empty() {
            self.rope.insert(at, insert);
        }
        let inserted = insert.chars().count();
        self.shift_marks(at, remove_len, inserted);
        self.record_change(at, inserted);
        let cursor_after = self.pos_at_char(cursor_idx);
        self.cursor = cursor_after;
        self.anchor = None;
        self.desired_col = None;

        let merge = coalesce
            && self.group_depth == 0
            && self.typing_open
            && self.undo.last().is_some_and(|l| {
                l.edits.len() == 1
                    && l.edits[0].removed.is_empty()
                    && l.edits[0].at + l.edits[0].inserted.chars().count() == at
            });
        let new = Edit {
            at,
            removed,
            inserted: insert.to_owned(),
        };
        if merge {
            if let Some(last) = self.undo.last_mut() {
                last.edits[0].inserted.push_str(insert);
                last.cursor_after = cursor_after;
            }
        } else if self.group_depth > 0 && self.group_started {
            // A save inside the group left the saved state mid-step, which
            // undo can never reach.
            if self.saved == Some(self.undo.len()) {
                self.saved = None;
            }
            if let Some(last) = self.undo.last_mut() {
                last.edits.push(new);
                last.cursor_after = cursor_after;
            }
        } else {
            self.redo.clear();
            if self.saved.is_some_and(|s| s > self.undo.len()) {
                self.saved = None;
            }
            self.undo.push(Step {
                edits: vec![new],
                cursor_before,
                cursor_after,
                anchor_before,
            });
            self.group_started = self.group_depth > 0;
        }
        self.typing_open = coalesce;
    }

    /// Replaces the range `start..end` (clamped, order-insensitive) with
    /// `text` as a single undo step; the cursor lands after the new text.
    pub fn replace_range(&mut self, start: Pos, end: Pos, text: &str) {
        let (a, b) = (self.char_index(start), self.char_index(end));
        let (a, b) = (a.min(b), a.max(b));
        let text = normalize(text);
        if a == b && text.is_empty() {
            return;
        }
        self.edit(a, b - a, &text, a + text.chars().count(), false);
    }

    /// Replaces the whole text with `text` as a single undo step, keeping
    /// the cursor where it was (clamped to the new text). Identical text is
    /// a no-op.
    pub fn replace_all(&mut self, text: &str) {
        let text = normalize(text);
        if self.rope == text.as_ref() {
            return;
        }
        let keep = self.cursor;
        self.edit(0, self.rope.len_chars(), &text, 0, false);
        self.cursor = self.clamp(keep);
        if let Some(last) = self.undo.last_mut() {
            last.cursor_after = self.cursor;
        }
    }

    /// Opens an undo group: until the matching [`Buffer::end_group`], every
    /// edit joins one undo step. Groups nest; an empty group adds no step.
    pub fn begin_group(&mut self) {
        if self.group_depth == 0 {
            self.group_started = false;
            self.typing_open = false;
        }
        self.group_depth += 1;
    }

    /// Closes the innermost undo group (no-op when none is open).
    pub fn end_group(&mut self) {
        self.group_depth = self.group_depth.saturating_sub(1);
        if self.group_depth == 0 {
            self.group_started = false;
            self.typing_open = false;
        }
    }

    /// Whether an undo group is open.
    pub fn in_group(&self) -> bool {
        self.group_depth > 0
    }

    /// Number of chars in the text.
    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    /// The char at char index `idx`, if in range.
    pub fn char_at(&self, idx: usize) -> Option<char> {
        self.rope.get_char(idx)
    }

    /// The text between char indices `a` and `b` (clamped, any order).
    pub fn slice_chars(&self, a: usize, b: usize) -> String {
        let len = self.rope.len_chars();
        let (a, b) = (a.min(len), b.min(len));
        self.rope.slice(a.min(b)..a.max(b)).to_string()
    }

    /// Replaces the chars between `a` and `b` (clamped, any order) with
    /// `text` as one edit; the cursor goes to char index `cursor` of the new
    /// text (clamped).
    pub fn replace_chars(&mut self, a: usize, b: usize, text: &str, cursor: usize) {
        let len = self.rope.len_chars();
        let (a, b) = (a.min(len), b.min(len));
        let (a, b) = (a.min(b), a.max(b));
        let text = normalize(text);
        if a == b && text.is_empty() {
            return;
        }
        self.edit(a, b - a, &text, cursor, false);
    }

    /// Char range to replace for a typing-style edit: the selection, or an
    /// empty range at the cursor.
    fn target_range(&self) -> (usize, usize) {
        match self.selection() {
            Some((s, e)) => (self.char_index(s), self.char_index(e)),
            None => {
                let i = self.char_index(self.cursor);
                (i, i)
            }
        }
    }

    /// Inserts `s` at the cursor, replacing the selection if any.
    ///
    /// Consecutive single-char inserts without selection form one undo step.
    pub fn insert_str(&mut self, s: &str) {
        let s = normalize(s);
        let (a, b) = self.target_range();
        if a == b && s.is_empty() {
            return;
        }
        let n = s.chars().count();
        let coalesce = a == b && n == 1 && s != "\n";
        self.edit(a, b - a, &s, a + n, coalesce);
    }

    /// Inserts a newline, copying the current line's indentation.
    pub fn newline(&mut self) {
        let (a, b) = self.target_range();
        let start = self.pos_at_char(a);
        let indent: String = self
            .line(start.line)
            .chars()
            .take(start.col)
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let text = format!("\n{indent}");
        let n = text.chars().count();
        self.edit(a, b - a, &text, a + n, false);
    }

    /// Deletes the selection, or the char before the cursor.
    pub fn backspace(&mut self) {
        let (a, b) = self.target_range();
        if a != b {
            self.edit(a, b - a, "", a, false);
        } else if a > 0 {
            self.edit(a - 1, 1, "", a - 1, false);
        }
    }

    /// Deletes the selection, or the char after the cursor.
    pub fn delete_forward(&mut self) {
        let (a, b) = self.target_range();
        if a != b {
            self.edit(a, b - a, "", a, false);
        } else if a < self.rope.len_chars() {
            self.edit(a, 1, "", a, false);
        }
    }

    /// Inserts spaces up to the next multiple of the tab width.
    pub fn insert_tab(&mut self) {
        let (a, b) = self.target_range();
        let start = self.pos_at_char(a);
        let col = display_col(&self.line(start.line), start.col, self.tab_width);
        if self.indent_tabs {
            self.edit(a, b - a, "\t", a + 1, false);
            return;
        }
        let size = self.indent_size.unwrap_or(self.tab_width);
        let n = size - col % size;
        self.edit(a, b - a, &" ".repeat(n), a + n, false);
    }

    /// Removes and returns the selected text.
    pub fn cut(&mut self) -> Option<String> {
        let text = self.selected_text()?;
        let (a, b) = self.target_range();
        self.edit(a, b - a, "", a, false);
        Some(text)
    }

    // ---- motions ----

    /// Moves the cursor; with `extend`, grows the selection from its anchor.
    pub fn move_cursor(&mut self, m: Motion, extend: bool) {
        self.typing_open = false;
        if !extend {
            if let (Some((s, e)), Motion::Left | Motion::Right) = (self.selection(), m) {
                self.cursor = if m == Motion::Left { s } else { e };
                self.anchor = None;
                self.desired_col = None;
                return;
            }
        } else if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        let (target, desired) = self.motion_target(m);
        self.cursor = target;
        self.desired_col = desired;
        if !extend {
            self.anchor = None;
        }
    }

    /// Computes where `m` leads, plus the desired column to remember.
    fn motion_target(&self, m: Motion) -> (Pos, Option<usize>) {
        let idx = self.char_index(self.cursor);
        let len = self.rope.len_chars();
        let Pos { line, col } = self.cursor;
        let last = self.line_count() - 1;
        let vertical = |to: usize| {
            let want = self.desired_col.unwrap_or(col);
            let p = Pos {
                line: to,
                col: want.min(self.line_len(to)),
            };
            (p, Some(want))
        };
        match m {
            Motion::Left => (self.pos_at_char(idx.saturating_sub(1)), None),
            Motion::Right => (self.pos_at_char((idx + 1).min(len)), None),
            Motion::Up if line == 0 => (Pos::default(), None),
            Motion::Up => vertical(line - 1),
            Motion::Down if line == last => (
                self.clamp(Pos {
                    line,
                    col: usize::MAX,
                }),
                None,
            ),
            Motion::Down => vertical(line + 1),
            Motion::PageUp(_) if line == 0 => (Pos::default(), None),
            Motion::PageUp(n) => vertical(line.saturating_sub(n)),
            Motion::PageDown(_) if line == last => (
                Pos {
                    line,
                    col: self.line_len(line),
                },
                None,
            ),
            Motion::PageDown(n) => vertical((line + n).min(last)),
            Motion::WordLeft => {
                let mut i = idx;
                if i > 0 {
                    let class = is_word(self.rope.char(i - 1));
                    while i > 0 && is_word(self.rope.char(i - 1)) == class {
                        i -= 1;
                    }
                }
                (self.pos_at_char(i), None)
            }
            Motion::WordRight => {
                let mut i = idx;
                if i < len {
                    let class = is_word(self.rope.char(i));
                    while i < len && is_word(self.rope.char(i)) == class {
                        i += 1;
                    }
                }
                (self.pos_at_char(i), None)
            }
            Motion::LineStart => {
                let first = self
                    .line(line)
                    .chars()
                    .take_while(|c| c.is_whitespace())
                    .count();
                let col = if col == first || first == self.line_len(line) {
                    0
                } else {
                    first
                };
                (Pos { line, col }, None)
            }
            Motion::LineEnd => (
                Pos {
                    line,
                    col: self.line_len(line),
                },
                None,
            ),
            Motion::DocStart => (Pos::default(), None),
            Motion::DocEnd => (self.pos_at_char(len), None),
        }
    }

    // ---- undo / redo / saved state ----

    fn apply_swap(&mut self, e: &Edit, forward: bool) {
        let (remove, insert) = if forward {
            (&e.removed, &e.inserted)
        } else {
            (&e.inserted, &e.removed)
        };
        let n = remove.chars().count();
        if n > 0 {
            self.rope.remove(e.at..e.at + n);
        }
        if !insert.is_empty() {
            self.rope.insert(e.at, insert);
        }
        let inserted = insert.chars().count();
        self.shift_marks(e.at, n, inserted);
        self.record_change(e.at, inserted);
    }

    /// Counts a new version, made by replacing some chars at char index
    /// `at` with `inserted` chars (the text already changed), and records
    /// the lines it touched.
    fn record_change(&mut self, at: usize, inserted: usize) {
        self.version += 1;
        let last = self.line_count() - 1;
        let len = self.rope.len_chars();
        // The text before `at` and after the inserted chars is unchanged:
        // so are the lines before `at`'s and after the inserted text's end.
        let head = self.rope.char_to_line(at.min(len));
        let end = self.rope.char_to_line((at + inserted).min(len));
        if self.changes.len() == CHANGE_RING {
            self.changes.pop_front();
        }
        self.changes.push_back(Touched {
            head,
            tail: last - end,
        });
    }

    /// The changes since `version`, newest first; `None` when they are not
    /// all known (too old, or a version this buffer has not reached).
    fn changes_since(&self, version: u64) -> Option<impl Iterator<Item = &Touched>> {
        let n = usize::try_from(self.version.checked_sub(version)?).ok()?;
        (n <= self.changes.len()).then(|| self.changes.iter().rev().take(n))
    }

    /// Closes any open group and the typing run before undo/redo.
    fn close_for_history(&mut self) {
        self.group_depth = 0;
        self.group_started = false;
        self.typing_open = false;
    }

    /// Undoes the last step, restoring the cursor and selection it started
    /// from; returns `false` if there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        self.undo_step().is_some()
    }

    /// [`Buffer::undo`], also saying where the undone step starts (for an
    /// editor that places the cursor itself, like vim's `u`).
    pub fn undo_step(&mut self) -> Option<StepStart> {
        self.close_for_history();
        let step = self.undo.pop()?;
        for e in step.edits.iter().rev() {
            self.apply_swap(e, false);
        }
        self.cursor = self.clamp(step.cursor_before);
        self.anchor = step.anchor_before.map(|a| self.clamp(a));
        self.desired_col = None;
        let start = StepStart::of(&step);
        self.redo.push(step);
        Some(start)
    }

    /// Redoes the last undone step; returns `false` if there is nothing to redo.
    pub fn redo(&mut self) -> bool {
        self.redo_step().is_some()
    }

    /// [`Buffer::redo`], also saying where the redone step starts (for an
    /// editor that places the cursor itself, like vim's `Ctrl+r`).
    pub fn redo_step(&mut self) -> Option<StepStart> {
        self.close_for_history();
        let step = self.redo.pop()?;
        for e in &step.edits {
            self.apply_swap(e, true);
        }
        self.cursor = self.clamp(step.cursor_after);
        self.anchor = None;
        self.desired_col = None;
        let start = StepStart::of(&step);
        self.undo.push(step);
        Some(start)
    }

    /// True if the text differs from the last saved state.
    pub fn is_dirty(&self) -> bool {
        self.saved != Some(self.undo.len())
    }

    /// Records the current state as saved.
    pub fn mark_saved(&mut self) {
        self.saved = Some(self.undo.len());
        self.typing_open = false;
    }

    /// Marks the buffer as differing from any saved state (e.g. its file was
    /// deleted), so it stays dirty until saved again.
    pub fn mark_unsaved(&mut self) {
        self.saved = None;
    }

    /// Counter that increments on every text change (including undo/redo).
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Which lines changed since `version` (an earlier
    /// [`Buffer::version`] of this buffer): the lowest line any change
    /// since touched, undo and redo included. Known for the last
    /// [`CHANGE_RING`] versions; older ones (and versions this buffer has
    /// not reached) give [`Changed::Everything`].
    pub fn changed_since(&self, version: u64) -> Changed {
        if version == self.version {
            return Changed::Nothing;
        }
        match self
            .changes_since(version)
            .and_then(|c| c.map(|t| t.head).min())
        {
            Some(line) => Changed::FromLine(line),
            None => Changed::Everything,
        }
    }

    /// How many lines at the end of the text no change since `version`
    /// touched: each is the same, line break included, as the line that
    /// many from the end of the text at `version`. All of them when nothing
    /// changed; 0 when [`Buffer::changed_since`] does not know.
    ///
    /// With [`Buffer::changed_since`] this bounds the lines that changed
    /// from both ends, so a cache can tell which old line a later one is
    /// (its index from the end).
    pub fn unchanged_tail_since(&self, version: u64) -> usize {
        if version == self.version {
            return self.line_count();
        }
        self.changes_since(version)
            .and_then(|c| c.map(|t| t.tail).min())
            .unwrap_or(0)
    }

    /// Identifies this buffer among all the buffers of the process; a
    /// clone gets its own. With [`Buffer::version`] it tells a cache
    /// whether it was made for this text.
    pub fn instance(&self) -> u64 {
        self.instance
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_from_match_line_by_line() {
        for text in ["", "a", "a\n", "a\nbé\n\nc", "x\r\ny\n"] {
            let b = Buffer::from_text(text);
            let n = b.line_count();
            for from in 0..=n + 1 {
                let walked: Vec<String> = b
                    .lines_with_breaks_from(from)
                    .map(|l| l.into_owned())
                    .collect();
                let looked_up: Vec<String> = (from..n)
                    .map(|i| b.line_with_break(i).into_owned())
                    .collect();
                assert_eq!(walked, looked_up, "{text:?} from {from}");
            }
        }
    }

    fn at_end(text: &str) -> Buffer {
        let mut b = Buffer::from_text(text);
        b.move_cursor(Motion::DocEnd, false);
        b
    }

    #[test]
    fn insert_and_newline_keeps_indent() {
        let mut b = at_end("  select");
        b.newline();
        assert_eq!(b.line(1), "  ");
        assert_eq!(b.cursor(), Pos { line: 1, col: 2 });
    }

    #[test]
    fn typing_groups_into_one_undo() {
        let mut b = Buffer::from_text("");
        for c in ["a", "b", "c"] {
            b.insert_str(c);
        }
        assert!(b.undo());
        assert_eq!(b.text(), "");
        assert!(b.redo());
        assert_eq!(b.text(), "abc");
    }

    #[test]
    fn mark_unsaved_makes_dirty_until_saved() {
        let mut b = Buffer::from_text("x");
        assert!(!b.is_dirty());
        b.mark_unsaved();
        assert!(b.is_dirty());
        b.insert_str("y");
        b.undo();
        assert!(b.is_dirty());
        b.mark_saved();
        assert!(!b.is_dirty());
    }

    #[test]
    fn undo_to_saved_clears_dirty() {
        let mut b = Buffer::from_text("x");
        b.mark_saved();
        assert!(!b.is_dirty());
        b.insert_str("y");
        assert!(b.is_dirty());
        b.undo();
        assert!(!b.is_dirty());
        b.redo();
        assert!(b.is_dirty());
    }

    #[test]
    fn selection_replace() {
        let mut b = Buffer::from_text("hello world");
        b.set_cursor(Pos { line: 0, col: 6 });
        for _ in 0..5 {
            b.move_cursor(Motion::Right, true);
        }
        assert_eq!(b.selected_text().as_deref(), Some("world"));
        b.insert_str("rust");
        assert_eq!(b.text(), "hello rust");
        assert!(b.selection().is_none());
        // Replacement is a single undo step.
        b.undo();
        assert_eq!(b.text(), "hello world");
    }

    #[test]
    fn smart_home() {
        let mut b = Buffer::from_text("    x");
        b.set_cursor(Pos { line: 0, col: 5 });
        b.move_cursor(Motion::LineStart, false);
        assert_eq!(b.cursor(), Pos { line: 0, col: 4 });
        b.move_cursor(Motion::LineStart, false);
        assert_eq!(b.cursor(), Pos { line: 0, col: 0 });
    }

    #[test]
    fn vertical_motion_keeps_desired_col() {
        let mut b = Buffer::from_text("abcdef\nab\nabcdef");
        b.set_cursor(Pos { line: 0, col: 5 });
        b.move_cursor(Motion::Down, false);
        assert_eq!(b.cursor(), Pos { line: 1, col: 2 });
        b.move_cursor(Motion::Down, false);
        assert_eq!(b.cursor(), Pos { line: 2, col: 5 });
    }

    #[test]
    fn word_motion() {
        let mut b = Buffer::from_text("select o.id, c.name");
        let mut stops = vec![];
        for _ in 0..9 {
            b.move_cursor(Motion::WordRight, false);
            stops.push(b.cursor().col);
        }
        assert_eq!(stops, [6, 7, 8, 9, 11, 13, 14, 15, 19]);
        b.move_cursor(Motion::WordLeft, false);
        assert_eq!(b.cursor().col, 15);
    }

    #[test]
    fn unicode_columns() {
        let mut b = Buffer::from_text("ação 🚀");
        for _ in 0..6 {
            b.move_cursor(Motion::Right, false);
        }
        assert_eq!(b.cursor().col, 6);
        b.backspace();
        assert_eq!(b.text(), "ação ");
    }

    #[test]
    fn byte_offset_roundtrip() {
        let b = Buffer::from_text("ção\nab");
        for (line, len) in [(0, 3), (1, 2)] {
            for col in 0..=len {
                let p = Pos { line, col };
                assert_eq!(b.pos_at_byte(b.byte_offset(p)), p);
            }
        }
        assert_eq!(b.byte_offset(Pos { line: 1, col: 0 }), 6);
    }

    #[test]
    fn set_cursor_clamps() {
        let mut b = Buffer::from_text("ab\nc");
        b.set_cursor(Pos { line: 99, col: 99 });
        assert_eq!(b.cursor(), Pos { line: 1, col: 1 });
        b.set_cursor(Pos { line: 0, col: 99 });
        assert_eq!(b.cursor(), Pos { line: 0, col: 2 });
    }

    #[test]
    fn cursor_move_breaks_typing_group() {
        let mut b = Buffer::from_text("");
        b.insert_str("a");
        b.move_cursor(Motion::Left, false);
        b.move_cursor(Motion::Right, false);
        b.insert_str("b");
        b.undo();
        assert_eq!(b.text(), "a");
    }

    #[test]
    fn tab_newline_cut_and_delete() {
        let mut b = Buffer::from_text("ab");
        b.set_cursor(Pos { line: 0, col: 1 });
        b.insert_tab();
        assert_eq!(b.text(), "a   b");
        b.select_all();
        assert_eq!(b.cut().as_deref(), Some("a   b"));
        assert_eq!(b.text(), "");
        b.undo();
        assert_eq!(b.text(), "a   b");
        b.set_cursor(Pos { line: 0, col: 0 });
        b.delete_forward();
        assert_eq!(b.text(), "   b");
        assert!(b.cut().is_none());
    }

    #[test]
    fn version_bumps_on_every_text_change() {
        let mut b = Buffer::from_text("a");
        let v0 = b.version();
        b.insert_str("b");
        let v1 = b.version();
        assert!(v1 > v0);
        b.undo();
        assert!(b.version() > v1);
        b.move_cursor(Motion::Left, false);
        let v2 = b.version();
        b.move_cursor(Motion::Right, false);
        assert_eq!(b.version(), v2);
    }

    #[test]
    fn changed_since_reports_lowest_line() {
        let text = (0..10).map(|i| format!("l{i}")).collect::<Vec<_>>();
        let mut b = Buffer::from_text(&text.join("\n"));
        let v = b.version();
        assert_eq!(b.changed_since(v), Changed::Nothing);
        b.set_cursor(p(5, 1));
        b.insert_str("x");
        assert_eq!(b.changed_since(v), Changed::FromLine(5));
        b.set_cursor(p(2, 0));
        b.newline();
        assert_eq!(b.changed_since(v), Changed::FromLine(2));
        // A later version only sees what changed after it.
        let w = b.version();
        assert_eq!(b.changed_since(w), Changed::Nothing);
        // Undo and redo count as changes too.
        assert!(b.undo());
        assert_eq!(b.changed_since(w), Changed::FromLine(2));
        let u = b.version();
        assert!(b.undo());
        assert_eq!(b.changed_since(u), Changed::FromLine(5));
        let r = b.version();
        assert!(b.redo());
        assert_eq!(b.changed_since(r), Changed::FromLine(5));
        // Lines at the end that no change touched, counted from the end.
        assert_eq!(b.unchanged_tail_since(r), 4);
        assert_eq!(b.unchanged_tail_since(b.version()), b.line_count());
        // Past the last 64 versions, or a version from the future: unknown.
        let old = b.version();
        for _ in 0..64 {
            b.set_cursor(p(9, 0));
            b.insert_str("y");
        }
        assert_eq!(b.changed_since(old), Changed::FromLine(9));
        b.insert_str("y");
        assert_eq!(b.changed_since(old), Changed::Everything);
        assert_eq!(b.unchanged_tail_since(old), 0);
        assert_eq!(b.changed_since(b.version() + 1), Changed::Everything);
    }

    #[test]
    fn clones_are_distinct_instances() {
        let a = Buffer::from_text("x");
        let b = a.clone();
        assert_ne!(a.instance(), b.instance());
        assert_ne!(a.instance(), Buffer::from_text("x").instance());
    }

    #[test]
    fn replace_all_is_one_undo_step_and_keeps_cursor() {
        let mut b = Buffer::from_text("hello world");
        b.mark_saved();
        b.set_cursor(p(0, 6));
        b.extend_selection_to(p(0, 8));
        b.replace_all("HELLO WORLD!");
        assert_eq!(b.text(), "HELLO WORLD!");
        assert_eq!(b.cursor(), p(0, 8));
        assert!(b.selection().is_none());
        assert!(b.is_dirty());
        b.set_cursor(p(0, 12));
        b.replace_all("ab\r\ncd");
        assert_eq!(b.text(), "ab\ncd");
        assert_eq!(b.cursor(), p(0, 2), "clamped to the new text");
        assert!(b.undo());
        assert_eq!(b.text(), "HELLO WORLD!");
        assert_eq!(b.cursor(), p(0, 12));
        assert!(b.undo());
        assert_eq!(b.text(), "hello world");
        assert!(!b.is_dirty());
        assert!(b.redo());
        assert_eq!(b.text(), "HELLO WORLD!");
        assert_eq!(b.cursor(), p(0, 8));
        // The same text records nothing.
        let v = b.version();
        b.replace_all("HELLO WORLD!");
        assert_eq!(b.version(), v);
        assert!(b.undo());
        assert_eq!(b.text(), "hello world");
    }

    #[test]
    fn replace_range_is_one_step_and_normalizes_crlf() {
        let mut b = Buffer::from_text("hello world");
        b.replace_range(Pos { line: 0, col: 0 }, Pos { line: 0, col: 5 }, "a\r\nb");
        assert_eq!(b.text(), "a\nb world");
        b.undo();
        assert_eq!(b.text(), "hello world");
    }

    fn p(line: usize, col: usize) -> Pos {
        Pos { line, col }
    }

    #[test]
    fn edit_after_undo_makes_saved_state_unreachable() {
        let mut b = Buffer::from_text("");
        b.insert_str("a");
        b.mark_saved();
        b.undo();
        assert!(b.is_dirty());
        b.insert_str("b");
        // Undo depth equals the saved depth again, but the saved text is gone.
        assert!(b.is_dirty());
        b.undo();
        assert!(b.is_dirty());
    }

    #[test]
    fn backspace_breaks_typing_group() {
        let mut b = Buffer::from_text("");
        b.insert_str("a");
        b.insert_str("b");
        b.backspace();
        b.insert_str("c");
        assert_eq!(b.text(), "ac");
        b.undo();
        assert_eq!(b.text(), "a");
        b.undo();
        assert_eq!(b.text(), "ab");
        b.undo();
        assert_eq!(b.text(), "");
    }

    #[test]
    fn delete_forward_breaks_typing_group() {
        let mut b = Buffer::from_text("");
        b.insert_str("a");
        b.insert_str("b");
        b.move_cursor(Motion::Left, false);
        b.delete_forward();
        b.insert_str("c");
        assert_eq!(b.text(), "ac");
        b.undo();
        assert_eq!(b.text(), "a");
        b.undo();
        assert_eq!(b.text(), "ab");
        b.undo();
        assert_eq!(b.text(), "");
    }

    #[test]
    fn select_all_breaks_typing_group() {
        let mut b = Buffer::from_text("");
        b.insert_str("a");
        b.select_all();
        b.clear_selection();
        b.insert_str("b");
        b.undo();
        assert_eq!(b.text(), "a");
    }

    #[test]
    fn extend_selection_breaks_typing_group() {
        let mut b = Buffer::from_text("");
        b.insert_str("a");
        b.extend_selection_to(p(0, 1));
        b.clear_selection();
        b.insert_str("b");
        b.undo();
        assert_eq!(b.text(), "a");
    }

    #[test]
    fn set_cursor_breaks_typing_group() {
        let mut b = Buffer::from_text("");
        b.insert_str("a");
        b.set_cursor(p(0, 1));
        b.insert_str("b");
        b.undo();
        assert_eq!(b.text(), "a");
    }

    #[test]
    fn new_edit_after_undo_clears_redo() {
        let mut b = Buffer::from_text("");
        b.insert_str("a");
        assert!(b.undo());
        b.insert_str("b");
        assert!(!b.redo());
        assert_eq!(b.text(), "b");
    }

    #[test]
    fn word_left_stops() {
        let mut b = at_end("select o.id, c.name");
        let mut stops = vec![];
        for _ in 0..9 {
            b.move_cursor(Motion::WordLeft, false);
            stops.push(b.cursor().col);
        }
        assert_eq!(stops, [15, 14, 13, 11, 9, 8, 7, 6, 0]);
        b.move_cursor(Motion::WordLeft, false);
        assert_eq!(b.cursor().col, 0);
    }

    #[test]
    fn page_motions_keep_desired_col_and_clamp() {
        let mut b = Buffer::from_text("abcdef\nab\nabcdef\nx\nabcdef");
        b.set_cursor(p(0, 5));
        b.move_cursor(Motion::PageDown(2), false);
        assert_eq!(b.cursor(), p(2, 5));
        b.move_cursor(Motion::PageDown(99), false);
        assert_eq!(b.cursor(), p(4, 5));
        b.move_cursor(Motion::PageUp(1), false);
        assert_eq!(b.cursor(), p(3, 1));
        b.move_cursor(Motion::PageUp(1), false);
        assert_eq!(b.cursor(), p(2, 5));
        b.move_cursor(Motion::PageUp(99), false);
        assert_eq!(b.cursor(), p(0, 5));
    }

    #[test]
    fn up_on_first_line_and_down_on_last_line() {
        let mut b = Buffer::from_text("abcdef\nxyz");
        b.set_cursor(p(0, 3));
        b.move_cursor(Motion::Up, false);
        assert_eq!(b.cursor(), p(0, 0));
        b.set_cursor(p(1, 1));
        b.move_cursor(Motion::Down, false);
        assert_eq!(b.cursor(), p(1, 3));
    }

    #[test]
    fn multibyte_insert_undo_restores_text_and_cursor() {
        let mut b = Buffer::from_text("ab");
        b.set_cursor(p(0, 1));
        b.insert_str("ção🚀");
        assert_eq!(b.text(), "ação🚀b");
        assert_eq!(b.cursor(), p(0, 5));
        b.undo();
        assert_eq!(b.text(), "ab");
        assert_eq!(b.cursor(), p(0, 1));
        b.redo();
        assert_eq!(b.cursor(), p(0, 5));
    }

    #[test]
    fn set_tab_width_changes_tab_stops() {
        let mut b = Buffer::from_text("a");
        b.set_tab_width(2);
        assert_eq!(b.tab_width(), 2);
        b.move_cursor(Motion::LineEnd, false);
        b.insert_tab();
        assert_eq!(b.text(), "a ");
        b.insert_tab();
        assert_eq!(b.text(), "a   ");
        b.set_tab_width(0);
        assert_eq!(b.tab_width(), 1);
    }

    #[test]
    fn indent_tabs_inserts_tab_char() {
        let mut b = Buffer::from_text("a");
        b.set_indent_tabs(true);
        b.move_cursor(Motion::LineEnd, false);
        b.insert_tab();
        assert_eq!(b.text(), "a\t");
        assert_eq!(b.cursor(), p(0, 2));
    }

    #[test]
    fn indent_size_sets_space_indent_width() {
        let mut b = Buffer::from_text("");
        b.set_indent_size(2);
        b.insert_tab();
        assert_eq!(b.text(), "  ");
        assert_eq!(b.tab_width(), 4);
    }

    #[test]
    fn undo_and_redo_steps_say_where_they_start() {
        let mut b = Buffer::from_text("abc\ndef");
        b.set_cursor(p(1, 2));
        b.begin_group();
        b.replace_chars(5, 6, "", 5);
        b.replace_chars(1, 2, "X", 2);
        b.end_group();
        assert_eq!(b.text(), "aXc\ndf");
        let want = StepStart {
            at: 1,
            cursor_before: p(1, 2),
        };
        assert_eq!(b.undo_step(), Some(want));
        assert_eq!((b.text().as_str(), b.cursor()), ("abc\ndef", p(1, 2)));
        assert_eq!(b.redo_step(), Some(want));
        assert_eq!(b.text(), "aXc\ndf");
        assert_eq!(b.redo_step(), None);
        assert!(b.undo());
        assert!(!b.undo());
        assert_eq!(b.undo_step(), None);
    }

    #[test]
    fn group_is_one_undo_step() {
        let mut b = Buffer::from_text("");
        b.begin_group();
        assert!(b.in_group());
        b.insert_str("a");
        b.newline();
        b.insert_str("b");
        b.end_group();
        assert!(!b.in_group());
        assert_eq!(b.text(), "a\nb");
        assert!(b.undo());
        assert_eq!(b.text(), "");
        assert!(b.redo());
        assert_eq!(b.text(), "a\nb");
        assert_eq!(b.cursor(), p(1, 1));
        assert!(b.undo());

        b.begin_group();
        b.begin_group();
        b.insert_str("x");
        b.end_group();
        assert!(b.in_group());
        b.insert_str("y");
        b.end_group();
        assert_eq!(b.text(), "xy");
        assert!(b.undo());
        assert_eq!(b.text(), "");
        assert!(!b.undo());

        b.begin_group();
        b.end_group();
        assert!(!b.undo());
    }

    #[test]
    fn undo_inside_open_group_closes_it() {
        let mut b = Buffer::from_text("");
        b.insert_str("a");
        b.begin_group();
        b.insert_str("b");
        b.newline();
        assert!(b.undo());
        assert!(!b.in_group());
        assert_eq!(b.text(), "a");
        b.insert_str("c");
        assert!(b.undo());
        assert_eq!(b.text(), "a");
    }

    #[test]
    fn undo_restores_selection() {
        let mut b = Buffer::from_text("abc def");
        b.set_cursor(p(0, 0));
        b.extend_selection_to(p(0, 3));
        b.insert_str("X");
        assert_eq!(b.text(), "X def");
        assert!(b.undo());
        assert_eq!(b.selected_text().as_deref(), Some("abc"));
        assert!(b.redo());
        assert!(b.selection().is_none());
        assert_eq!(b.cursor(), p(0, 1));
    }

    #[test]
    fn dirty_tracks_groups() {
        let mut b = Buffer::from_text("a");
        b.mark_saved();
        b.begin_group();
        b.insert_str("b");
        b.newline();
        b.end_group();
        assert!(b.is_dirty());
        assert!(b.undo());
        assert!(!b.is_dirty());
        assert!(b.redo());
        assert!(b.is_dirty());
    }

    #[test]
    fn save_inside_group_keeps_one_step() {
        let mut b = Buffer::from_text("a");
        b.begin_group();
        b.insert_str("b");
        b.mark_saved();
        assert!(!b.is_dirty());
        b.newline();
        b.insert_str("c");
        b.end_group();
        assert!(b.is_dirty());
        assert!(b.undo());
        assert_eq!(b.text(), "a");
        assert!(b.is_dirty());
        assert!(!b.undo());
    }

    #[test]
    fn char_accessors() {
        let mut b = Buffer::from_text("aç\n東x");
        assert_eq!(b.len_chars(), 5);
        assert_eq!(b.char_at(4), Some('x'));
        assert_eq!(b.char_at(5), None);
        assert_eq!(b.pos_at_char(3), p(1, 0));
        assert_eq!(b.char_index(p(9, 9)), 5);
        assert_eq!(b.slice_chars(4, 1), "ç\n東");
        assert_eq!(b.line_len(1), 2);
        b.replace_chars(0, 2, "Z", 1);
        assert_eq!(b.text(), "Z\n東x");
        assert_eq!(b.cursor(), p(0, 1));
        assert!(b.undo());
        assert_eq!(b.text(), "aç\n東x");
        assert!(!b.undo());
    }

    #[test]
    fn page_and_home_edges() {
        let mut b = Buffer::from_text("abcdef\nxy");
        b.set_cursor(p(0, 3));
        b.move_cursor(Motion::PageUp(10), false);
        assert_eq!(b.cursor(), p(0, 0));
        b.set_cursor(p(1, 0));
        b.move_cursor(Motion::PageDown(10), false);
        assert_eq!(b.cursor(), p(1, 2));
        let mut b = Buffer::from_text("    ");
        b.move_cursor(Motion::LineStart, false);
        assert_eq!(b.cursor(), p(0, 0));
        b.move_cursor(Motion::LineStart, false);
        assert_eq!(b.cursor(), p(0, 0));
    }

    #[test]
    fn display_col_counts_combining_marks_as_zero() {
        assert_eq!(display_col("e\u{301}x", 2, 4), 1);
        assert_eq!(display_col("a\u{308}\u{308}b", 3, 4), 1);
        // Invisible format chars take one cell.
        assert_eq!(display_col("a\u{202E}\u{200B}b", 3, 4), 3);
        assert_eq!(cursor_cell("e\u{301}x", 1, 4), 0);
        assert_eq!(cursor_cell("e\u{301}x", 2, 4), 1);
        assert_eq!(cursor_cell("東\u{301}x", 1, 4), 0);
    }

    #[test]
    fn copy_keeps_invisible_format_chars() {
        let mut b = Buffer::from_text("a\u{202E}b");
        b.set_cursor(Pos { line: 0, col: 0 });
        b.extend_selection_to(Pos { line: 0, col: 3 });
        assert_eq!(b.selected_text().as_deref(), Some("a\u{202E}b"));
    }

    #[test]
    fn insert_tab_uses_display_columns() {
        let mut b = at_end("\tx");
        b.insert_tab();
        assert_eq!(b.text(), "\tx   ");
        let mut b = at_end("東");
        b.insert_tab();
        assert_eq!(b.text(), "東  ");
    }

    #[test]
    fn marks_follow_edits() {
        let mut b = Buffer::from_text("abcdef");
        let left = b.add_mark(2, Gravity::Left);
        let right = b.add_mark(2, Gravity::Right);
        let before = b.add_mark(1, Gravity::Right);
        let after = b.add_mark(4, Gravity::Left);
        // An insertion exactly at the marks splits them by gravity.
        b.replace_chars(2, 2, "XY", 4);
        assert_eq!(b.text(), "abXYcdef");
        assert_eq!(
            [left, right, before, after].map(|m| b.mark(m)),
            [Some(2), Some(4), Some(1), Some(6)]
        );
        // A removal covering marks takes them to its start.
        b.replace_chars(1, 5, "", 1);
        assert_eq!(b.text(), "adef");
        assert_eq!(
            [left, right, before, after].map(|m| b.mark(m)),
            [Some(1), Some(1), Some(1), Some(2)]
        );
        // A replacement keeps a mark at its start and moves one at its end
        // past the new text; marks strictly inside go by gravity.
        let (s, e) = (b.add_mark(1, Gravity::Right), b.add_mark(3, Gravity::Left));
        let (il, ir) = (b.add_mark(2, Gravity::Left), b.add_mark(2, Gravity::Right));
        b.replace_chars(1, 3, "1234", 5);
        assert_eq!(b.text(), "a1234f");
        assert_eq!(
            [s, e, il, ir].map(|m| b.mark(m)),
            [Some(1), Some(5), Some(1), Some(5)]
        );
        // Marks clamp on creation, vanish when removed, and are no history.
        let end = b.add_mark(99, Gravity::Left);
        assert_eq!(b.mark(end), Some(6));
        b.remove_mark(end);
        assert_eq!(b.mark(end), None);
        b.remove_mark(end);
        let mut fresh = Buffer::from_text("x");
        fresh.add_mark(0, Gravity::Left);
        assert!(!fresh.is_dirty());
        assert!(!fresh.undo());
    }

    #[test]
    fn marks_follow_undo_redo() {
        let mut b = Buffer::from_text("hello world");
        b.set_cursor(p(0, 6));
        b.insert_str("big ");
        let start = b.add_mark(6, Gravity::Left);
        let end = b.add_mark(10, Gravity::Right);
        let tail = b.add_mark(15, Gravity::Left);
        assert_eq!(b.slice_chars(6, 10), "big ");
        // Undo removes the text the marks were around: both collapse onto
        // its start, and the tail moves back with the text after it.
        assert!(b.undo());
        assert_eq!(b.text(), "hello world");
        assert_eq!(
            [start, end, tail].map(|m| b.mark(m)),
            [Some(6), Some(6), Some(11)]
        );
        // Redo inserts at the collapsed marks: gravity splits them again.
        assert!(b.redo());
        assert_eq!(
            [start, end, tail].map(|m| b.mark(m)),
            [Some(6), Some(10), Some(15)]
        );
        // A replacement undone and redone keeps the marks at its edges.
        b.set_cursor(p(0, 6));
        b.extend_selection_to(p(0, 9));
        b.insert_str("small");
        assert_eq!(b.text(), "hello small world");
        assert_eq!(
            [start, end, tail].map(|m| b.mark(m)),
            [Some(6), Some(12), Some(17)]
        );
        assert!(b.undo());
        assert_eq!(
            [start, end, tail].map(|m| b.mark(m)),
            [Some(6), Some(10), Some(15)]
        );
        assert!(b.redo());
        assert_eq!(
            [start, end, tail].map(|m| b.mark(m)),
            [Some(6), Some(12), Some(17)]
        );
    }

    #[test]
    fn extend_selection_and_tab_width() {
        let mut b = Buffer::from_text("abc");
        b.set_cursor(p(0, 1));
        b.extend_selection_to(p(0, 3));
        assert_eq!(b.selection(), Some((p(0, 1), p(0, 3))));
        b.extend_selection_to(p(0, 2));
        assert_eq!(b.selection(), Some((p(0, 1), p(0, 2))));
        b.extend_selection_to(p(5, 5));
        assert_eq!(b.cursor(), p(0, 3));
        assert_eq!(b.selection(), Some((p(0, 1), p(0, 3))));
        b.set_tab_width(0);
        assert_eq!(b.tab_width(), 1);
    }
}
