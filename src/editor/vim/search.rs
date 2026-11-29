//! Vim searches and the command line they are typed on: a vim pattern
//! turned into a [`SearchQuery`] (Decision 15), the next match from a
//! position (wrapping around the text), the word `*`/`#` look for, and the
//! engine's side of `/`, `?`, `n`, `N`, `*`, `#`, the `:`/`/`/`?` line and
//! the highlight of the matches.
//!
//! Matches are taken as vim does with its default `cpoptions` (`c`): from
//! the start of a line, each search goes on at the end of the match before
//! (they do not overlap; `/aa` in `aaaa` finds columns 0 and 2). `n` goes
//! to the first of them after the cursor, `N` to the last one before it.
//!
//! Nothing here copies or scans the whole text for an ordinary search: a
//! search reads windows of whole lines around the cursor, doubling them
//! until a match turns up (so its cost follows the distance to the match),
//! and the highlight only reads the lines on screen. A pattern spanning
//! lines (`a\nb`) is matched within the window read.

use std::borrow::Cow;
use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use regex::Regex;

use super::motion::{Motion as M, Target};
use super::{
    clamp_normal, clamp_visual_pos, is_escape, MotionKind, Vim, VimContext, VimOutcome, VimShared,
};
use crate::editor::buffer::{Buffer, Pos};
use crate::editor::find::MAX_MATCHES;
use crate::editor::search::{self, SearchError, SearchQuery};
use crate::i18n::{tr, trf, Msg};

/// Lines a search window starts with (it doubles from there).
const WINDOW_LINES: usize = 128;

/// The query for vim pattern `pattern` (Decision 15): the `regex` crate's
/// syntax, case-sensitive, where `\<` and `\>` become `\b` and `\c` (`\C`)
/// anywhere make the whole pattern ignore (match) case and leave it — `\c`
/// winning when both appear, as in vim. Any other escape is kept as is.
pub fn to_query(pattern: &str) -> SearchQuery {
    let mut out = String::with_capacity(pattern.len());
    let mut ignore_case = false;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('<' | '>') => out.push_str("\\b"),
            Some('c') => ignore_case = true,
            Some('C') => {}
            Some(n) => {
                out.push('\\');
                out.push(n);
            }
            None => out.push('\\'),
        }
    }
    SearchQuery {
        pattern: out,
        case_sensitive: !ignore_case,
        whole_word: false,
        regex: true,
    }
}

/// The regex of vim pattern `pattern` (`None` when it is empty once its
/// `\c`/`\C` are taken out).
pub fn compile(pattern: &str) -> Result<Option<Regex>, SearchError> {
    search::regex_for(&to_query(pattern))
}

/// Text searched a window of whole lines at a time.
trait Lines {
    /// Number of lines (at least 1).
    fn count(&self) -> usize;
    /// Byte offset where `line` starts.
    fn start(&self, line: usize) -> usize;
    /// The line holding byte `b` (the last line past the end).
    fn line_at(&self, b: usize) -> usize;
    /// Lines `first..=last`, each with its line break.
    fn window(&self, first: usize, last: usize) -> Cow<'_, str>;
}

/// A string searched by lines.
struct StrLines<'a> {
    text: &'a str,
    /// Byte offset of every line's start.
    starts: Vec<usize>,
}

impl<'a> StrLines<'a> {
    fn new(text: &'a str) -> Self {
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        StrLines { text, starts }
    }
}

impl Lines for StrLines<'_> {
    fn count(&self) -> usize {
        self.starts.len()
    }
    fn start(&self, line: usize) -> usize {
        self.starts.get(line).copied().unwrap_or(self.text.len())
    }
    fn line_at(&self, b: usize) -> usize {
        self.starts.partition_point(|&s| s <= b).saturating_sub(1)
    }
    fn window(&self, first: usize, last: usize) -> Cow<'_, str> {
        let end = self.start(last.saturating_add(1));
        Cow::Borrowed(&self.text[self.start(first).min(end)..end])
    }
}

impl Lines for Buffer {
    fn count(&self) -> usize {
        self.line_count()
    }
    fn start(&self, line: usize) -> usize {
        self.byte_offset(Pos { line, col: 0 })
    }
    fn line_at(&self, b: usize) -> usize {
        self.pos_at_byte(b).line
    }
    fn window(&self, first: usize, last: usize) -> Cow<'_, str> {
        let last = last.min(self.line_count() - 1);
        let mut out = String::new();
        for i in first..=last {
            out.push_str(&self.line(i));
            if i + 1 < self.line_count() {
                out.push('\n');
            }
        }
        Cow::Owned(out)
    }
}

/// The non-empty matches of `re` in `text`, in order, not overlapping.
fn matches<'t>(re: &'t Regex, text: &'t str) -> impl Iterator<Item = regex::Match<'t>> + 't {
    re.find_iter(text).filter(|m| !m.is_empty())
}

/// The first match starting after byte `from`, or else (`true`: wrapped)
/// the first one from the start of the text.
fn next_after(re: &Regex, h: &dyn Lines, from: usize) -> Option<(usize, bool)> {
    let last_line = h.count() - 1;
    let l0 = h.line_at(from);
    // Ahead: windows from the cursor's line, doubling.
    let mut size = WINDOW_LINES;
    loop {
        let last = l0.saturating_add(size - 1).min(last_line);
        let win = h.window(l0, last);
        let base = h.start(l0);
        let hit = matches(re, &win).find(|m| base + m.start() > from);
        match hit {
            // A match running into the window's end may be cut short or
            // hide an earlier one: read more first.
            Some(m) if m.end() < win.len() || last == last_line => {
                return Some((base + m.start(), false))
            }
            None if last == last_line => break,
            _ => size = size.saturating_mul(2),
        }
    }
    // From the start of the text.
    let mut size = WINDOW_LINES;
    loop {
        let last = (size - 1).min(last_line);
        let win = h.window(0, last);
        let hit = matches(re, &win).next();
        match hit {
            Some(m) if m.end() < win.len() || last == last_line => return Some((m.start(), true)),
            None if last == last_line => return None,
            _ => size = size.saturating_mul(2),
        }
    }
}

/// The last match starting before byte `from`, or else (`true`: wrapped)
/// the last one of the text.
fn last_before(re: &Regex, h: &dyn Lines, from: usize) -> Option<(usize, bool)> {
    let last_line = h.count() - 1;
    let l0 = h.line_at(from);
    // Behind: windows ending with the cursor's line, doubling back.
    let mut size = WINDOW_LINES;
    loop {
        let first = l0.saturating_sub(size - 1);
        let win = h.window(first, l0);
        let base = h.start(first);
        let hit = matches(re, &win)
            .map(|m| base + m.start())
            .take_while(|&s| s < from)
            .last();
        if let Some(s) = hit {
            return Some((s, false));
        }
        if first == 0 {
            break;
        }
        size = size.saturating_mul(2);
    }
    // From the end of the text.
    let mut size = WINDOW_LINES;
    loop {
        let first = last_line.saturating_sub(size - 1);
        let win = h.window(first, last_line);
        let base = h.start(first);
        if let Some(m) = matches(re, &win).last() {
            return Some((base + m.start(), true));
        }
        if first == 0 {
            return None;
        }
        size = size.saturating_mul(2);
    }
}

/// The `count`-th match of `re` from byte `from` (see [`find_from`]).
/// The steps go one match at a time; once they come back to the first
/// match found (a full turn), the count left is reduced modulo the turn's
/// length, so a huge count costs at most one turn.
fn find_next(
    re: &Regex,
    h: &dyn Lines,
    from: usize,
    forward: bool,
    count: usize,
) -> Option<(usize, bool)> {
    let mut left = count.max(1);
    let (mut pos, mut wrapped) = (from, false);
    let mut first = None;
    let mut taken = 0usize;
    while left > 0 {
        let (p, w) = if forward {
            next_after(re, h, pos)?
        } else {
            last_before(re, h, pos)?
        };
        (pos, wrapped, left, taken) = (p, wrapped || w, left - 1, taken + 1);
        match first {
            None => first = Some(p),
            // A full turn (which went past an end).
            Some(f) if f == p && taken > 1 => {
                left %= taken - 1;
                wrapped = true;
                first = Some(usize::MAX);
            }
            Some(_) => {}
        }
    }
    Some((pos, wrapped))
}

/// The `count`-th match of `q` in `text` from byte `from`: forward, the
/// matches starting after `from`; backward, those starting before it. Past
/// the end of the text the search goes on from the other end; the `bool`
/// says it did. `Ok(None)` when `q` matches nothing in the whole text.
pub fn find_from(
    text: &str,
    q: &SearchQuery,
    from: usize,
    forward: bool,
    count: usize,
) -> Result<Option<(usize, bool)>, SearchError> {
    let Some(re) = search::regex_for(q)? else {
        return Ok(None);
    };
    Ok(find_next(&re, &StrLines::new(text), from, forward, count))
}

/// The pattern `*` and `#` search for: the word under the cursor, or else
/// the next word on its line, as a whole word (`\<word\>`); without a
/// word from the cursor on, the run of other non-blanks under or after it.
/// Escaped for the regex; `None` when the line has nothing from `cur` on.
pub fn word_pattern(buf: &Buffer, cur: Pos) -> Option<String> {
    word_at(buf, cur).map(|(_, p)| p)
}

/// Whether `c` is a word char (Decision 6): alphanumeric or `_`.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// What `*` and `#` search for, as vim finds it: the word under the
/// cursor, or else the next word on its line, as a whole word (`\<word\>`);
/// without a word from the cursor on, the run of other non-blanks under or
/// after it, as found anywhere. Escaped for the regex. With the column
/// that word starts at; `None` on a line with nothing from the cursor on.
pub(super) fn word_at(buf: &Buffer, cur: Pos) -> Option<(usize, String)> {
    let line: Vec<char> = buf.line(cur.line).chars().collect();
    let col = cur.col.min(line.len());
    let run = |start: usize, keep: &dyn Fn(char) -> bool| -> (usize, String) {
        // Under the cursor, the run starts before it.
        let mut s = start;
        if s == col {
            while s > 0 && keep(line[s - 1]) {
                s -= 1;
            }
        }
        let e = (start..line.len())
            .find(|&i| !keep(line[i]))
            .unwrap_or(line.len());
        (s, line[s..e].iter().collect())
    };
    if let Some(start) = (col..line.len()).find(|&i| is_word(line[i])) {
        let (s, word) = run(start, &is_word);
        return Some((s, format!("\\<{}\\>", regex::escape(&word))));
    }
    let other = |c: char| !is_word(c) && !is_blank(c);
    let start = (col..line.len()).find(|&i| other(line[i]))?;
    let (s, text) = run(start, &other);
    Some((s, regex::escape(&text)))
}

/// The command line being typed: `:`, `/` or `?`, and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CmdLine {
    pub(super) kind: char,
    pub(super) text: String,
}

/// The last search, for `n`, `N`, an empty pattern and the highlight.
#[derive(Debug, Clone)]
pub(super) struct LastSearch {
    /// The vim pattern.
    pub(super) pattern: String,
    /// `/` (or `*`): `n` goes forward.
    pub(super) forward: bool,
    /// Its regex, compiled once (`None`: it matches nothing).
    pub(super) regex: Option<Regex>,
}

impl LastSearch {
    /// The last search `pattern` going `forward`, compiled (an invalid
    /// pattern matches nothing).
    fn new(pattern: String, forward: bool) -> LastSearch {
        let regex = compile(&pattern).ok().flatten();
        LastSearch {
            pattern,
            forward,
            regex,
        }
    }
}

/// The matches last highlighted: for the buffer at `version`, `pattern`
/// and the screen's `lines`; `None` for an invalid pattern.
#[derive(Debug, Clone)]
pub(super) struct Highlights {
    version: u64,
    pattern: String,
    lines: Range<usize>,
    matches: Option<Vec<Range<usize>>>,
}

/// The regex of the pattern typed on the command line, compiled once per
/// text (`None`: invalid or empty).
#[derive(Debug, Clone)]
pub(super) struct TypedRegex {
    text: String,
    regex: Option<Regex>,
}

impl VimShared {
    /// The pattern of the last search (`/`, `?`, `*`, `#`, or `:s`).
    pub fn last_search(&self) -> Option<&str> {
        self.last_search.as_ref().map(|s| s.pattern.as_str())
    }

    /// Makes `pattern` the last search (`:s` does), keeping the direction
    /// `n` goes, and turns the highlight on.
    pub fn set_last_search(&mut self, pattern: &str) {
        let forward = self.last_search.as_ref().is_none_or(|s| s.forward);
        self.last_search = Some(LastSearch::new(pattern.to_string(), forward));
        self.hlsearch = true;
    }

    /// Whether the matches of the last search are highlighted.
    pub fn highlight(&self) -> bool {
        self.hlsearch
    }

    /// Turns the highlight of the last search's matches on or off (`:noh`;
    /// the next search turns it back on).
    pub fn set_highlight(&mut self, on: bool) {
        self.hlsearch = on;
    }
}

impl Vim {
    /// The command line being typed: its kind (`:`, `/` or `?`) and text.
    pub fn cmdline(&self) -> Option<(char, &str)> {
        self.cmdline.as_ref().map(|l| (l.kind, l.text.as_str()))
    }

    /// The matches to highlight on `lines` (the lines on screen) of
    /// `buf`, as byte ranges into the whole text, at most [`MAX_MATCHES`]:
    /// while a search is typed, those of the text typed so far (none for
    /// an invalid pattern); otherwise those of the last search, while the
    /// highlight is on. Only those lines are read, so the cost follows the
    /// screen, not the text. Kept until the buffer, the pattern or the
    /// lines change.
    pub fn highlights(
        &mut self,
        sh: &VimShared,
        buf: &Buffer,
        lines: Range<usize>,
    ) -> Option<&[Range<usize>]> {
        let typed = self
            .cmdline
            .as_ref()
            .filter(|l| l.kind != ':' && !l.text.is_empty())
            .map(|l| l.text.as_str());
        let (pattern, regex) = match typed {
            Some(text) => {
                let stale = self.typed_regex.as_ref().is_none_or(|t| t.text != text);
                if stale {
                    self.typed_regex = Some(TypedRegex {
                        text: text.to_string(),
                        regex: compile(text).ok().flatten(),
                    });
                }
                let t = self.typed_regex.as_ref()?;
                (t.text.as_str(), t.regex.as_ref())
            }
            None if sh.hlsearch => {
                let last = sh.last_search.as_ref()?;
                (last.pattern.as_str(), last.regex.as_ref())
            }
            None => return None,
        };
        let fresh = self.highlights.as_ref().is_some_and(|h| {
            h.version == buf.version() && h.pattern == pattern && h.lines == lines
        });
        if !fresh {
            let matches = regex.map(|re| {
                let count = buf.line_count();
                let first = lines.start.min(count - 1);
                let last = lines.end.saturating_sub(1).clamp(first, count - 1);
                let base = buf.start(first);
                let win = buf.window(first, last);
                matches(re, &win)
                    .take(MAX_MATCHES)
                    .map(|m| base + m.start()..base + m.end())
                    .collect()
            });
            self.highlights = Some(Highlights {
                version: buf.version(),
                pattern: pattern.to_string(),
                lines,
                matches,
            });
        }
        self.highlights.as_ref()?.matches.as_deref()
    }

    /// Closes the command line, if open, dropping what was pending with
    /// it (a count, an operator), as `Esc` would.
    pub fn close_cmdline(&mut self) {
        if self.cmdline.is_some() {
            self.clear_pending();
        }
    }

    /// Opens the command line for `kind` (`:`, `/`, `?`); a count or an
    /// operator typed before it stays pending.
    pub(super) fn open_cmdline(&mut self, kind: char) {
        self.cmdline = Some(CmdLine {
            kind,
            text: String::new(),
        });
    }

    /// A key while the command line is open (Decision 16): chars (AltGr's
    /// too) are typed, `Backspace` deletes (on an empty line it closes it),
    /// `Ctrl+U` clears, `Enter` runs, `Esc`/`Ctrl+C` cancel the line and
    /// whatever was pending (a count, an operator). F keys, `Alt` chords
    /// and the `Ctrl` chords the line does not use are left to the app
    /// ([`VimOutcome::NotHandled`]); other keys do nothing.
    pub(super) fn cmdline_key(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        key: KeyEvent,
        cx: &VimContext,
    ) -> VimOutcome {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if is_escape(&key) {
            self.clear_pending();
            return VimOutcome::Handled;
        }
        let Some(line) = self.cmdline.as_mut() else {
            return VimOutcome::NotHandled;
        };
        match key.code {
            KeyCode::F(_) => return VimOutcome::NotHandled,
            // AltGr arrives as Ctrl+Alt+char and types the char.
            KeyCode::Char(c) if ctrl == alt => line.text.push(c),
            KeyCode::Char('u' | 'U') if ctrl && !alt => line.text.clear(),
            _ if ctrl || alt => return VimOutcome::NotHandled,
            KeyCode::Backspace if line.text.is_empty() => self.clear_pending(),
            KeyCode::Backspace => {
                line.text.pop();
            }
            KeyCode::Enter => return self.cmdline_enter(sh, buf, cx),
            _ => {}
        }
        VimOutcome::Handled
    }

    /// Text pasted by the terminal while the command line is open: typed
    /// on it, without line breaks (and recorded for `.` as typed keys).
    pub(super) fn paste_on_cmdline(&mut self, text: &str) {
        let Some(line) = self.cmdline.as_mut() else {
            return;
        };
        for c in text.chars().filter(|c| !matches!(c, '\n' | '\r')) {
            line.text.push(c);
            if let Some(r) = self.rec.as_mut() {
                r.keys.push(KeyEvent::from(KeyCode::Char(c)));
            }
        }
    }

    /// `Enter` on the command line: a `/`/`?` search (an empty pattern is
    /// the last one) moves the cursor or gives the pending operator its
    /// range; a `:` line goes to [`Vim::ex_command`].
    fn cmdline_enter(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        cx: &VimContext,
    ) -> VimOutcome {
        let Some(line) = self.cmdline.take() else {
            return VimOutcome::Handled;
        };
        if line.kind == ':' {
            self.clear_pending();
            return self.ex_command(sh, buf, &line.text, cx);
        }
        let pattern = if line.text.is_empty() {
            match &sh.last_search {
                Some(last) => last.pattern.clone(),
                None => {
                    self.clear_pending();
                    return VimOutcome::Handled;
                }
            }
        } else {
            line.text
        };
        // Compiled once; an invalid pattern is reported and not
        // remembered.
        let regex = match compile(&pattern) {
            Ok(re) => re,
            Err(SearchError::InvalidRegex(msg)) => {
                self.clear_pending();
                return VimOutcome::Error(trf(Msg::VimInvalidPattern, &[("msg", &msg)]));
            }
        };
        sh.last_search = Some(LastSearch {
            pattern,
            forward: line.kind == '/',
            regex,
        });
        let count = self.take_count().unwrap_or(1);
        self.motion(sh, buf, M::SearchNext { reverse: false }, count, cx)
    }

    /// A `:` command line. Ex commands are not supported yet: anything
    /// but an empty line is an unknown command.
    pub(super) fn ex_command(
        &mut self,
        _sh: &mut VimShared,
        _buf: &mut Buffer,
        text: &str,
        _cx: &VimContext,
    ) -> VimOutcome {
        let cmd = text.trim();
        if cmd.is_empty() {
            return VimOutcome::Handled;
        }
        VimOutcome::Error(trf(Msg::VimUnknownCommand, &[("cmd", &cmd)]))
    }

    /// A search motion (`n`, `N`, `*`, `#`, and `/`/`?` once typed):
    /// moves the cursor (in visual mode, the selection's end) or gives
    /// `op` its range, an exclusive one to the match. `*`/`#` make their
    /// word the last search. Every search turns the highlight on. A wrap
    /// is reported unless an operator has text for the clipboard; a
    /// failed search changes nothing and reports why.
    pub(super) fn search_motion(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        op: Option<super::Operator>,
        m: M,
        count: usize,
    ) -> VimOutcome {
        let cur = buf.cursor();
        let (forward, from) = match m {
            M::Star | M::Hash => {
                let Some((col, pattern)) = word_at(buf, cur) else {
                    return VimOutcome::Handled;
                };
                let forward = m == M::Star;
                sh.last_search = Some(LastSearch::new(pattern, forward));
                let from = buf.byte_offset(Pos {
                    line: cur.line,
                    col,
                });
                (forward, from)
            }
            M::SearchNext { reverse } => {
                let Some(last) = &sh.last_search else {
                    return VimOutcome::Handled;
                };
                (last.forward != reverse, buf.byte_offset(cur))
            }
            _ => return VimOutcome::Handled,
        };
        sh.hlsearch = true;
        let Some(last) = &sh.last_search else {
            return VimOutcome::Handled;
        };
        let found = last
            .regex
            .as_ref()
            .and_then(|re| find_next(re, buf, from, forward, count));
        let Some((byte, wrapped)) = found else {
            return VimOutcome::Error(trf(Msg::VimPatternNotFound, &[("pattern", &last.pattern)]));
        };
        let note = if wrapped {
            VimOutcome::Info(tr(Msg::VimSearchWrapped).to_string())
        } else {
            VimOutcome::Handled
        };
        let t = Target {
            pos: buf.pos_at_byte(byte),
            kind: MotionKind::Exclusive,
            curswant: None,
        };
        self.curswant = None;
        match op {
            Some(op) => match self.operate(sh, buf, op, cur, &t) {
                VimOutcome::Handled => note,
                out => out,
            },
            None if self.is_visual() => {
                buf.set_cursor(clamp_visual_pos(buf, t.pos));
                note
            }
            None => {
                buf.set_cursor(t.pos);
                clamp_normal(buf);
                note
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_query_cases() {
        let q = to_query("foo");
        assert_eq!(
            (q.pattern.as_str(), q.regex, q.case_sensitive, q.whole_word),
            ("foo", true, true, false)
        );
        assert_eq!(to_query("\\<foo\\>").pattern, "\\bfoo\\b");
        let q = to_query("\\cFOO");
        assert_eq!((q.pattern.as_str(), q.case_sensitive), ("FOO", false));
        let q = to_query("\\Cfoo");
        assert_eq!((q.pattern.as_str(), q.case_sensitive), ("foo", true));
        // Anywhere in the pattern; an escaped backslash stays literal.
        let q = to_query("fo\\co");
        assert_eq!((q.pattern.as_str(), q.case_sensitive), ("foo", false));
        let q = to_query("a\\\\c");
        assert_eq!((q.pattern.as_str(), q.case_sensitive), ("a\\\\c", true));
        assert_eq!(to_query("a\\.b").pattern, "a\\.b");
        assert_eq!(to_query("a\\").pattern, "a\\");
    }

    #[test]
    fn find_from_wraps() {
        let text = "a foo b foo";
        let q = to_query("foo");
        assert_eq!(find_from(text, &q, 2, true, 1), Ok(Some((8, false))));
        assert_eq!(find_from(text, &q, 8, true, 1), Ok(Some((2, true))));
        assert_eq!(find_from(text, &q, 2, false, 1), Ok(Some((8, true))));
        assert_eq!(find_from(text, &q, 9, false, 1), Ok(Some((8, false))));
        assert_eq!(find_from(text, &q, 0, true, 1), Ok(Some((2, false))));
        // Counts, also past a full turn (it wraps).
        assert_eq!(find_from(text, &q, 0, true, 2), Ok(Some((8, false))));
        assert_eq!(find_from(text, &q, 0, true, 3), Ok(Some((2, true))));
        assert_eq!(find_from(text, &q, 0, true, 99_999), Ok(Some((2, true))));
        assert_eq!(find_from(text, &q, 9, false, 2), Ok(Some((2, false))));
        assert_eq!(find_from(text, &q, 9, false, 3), Ok(Some((8, true))));
        // The only match, from itself: found again after wrapping.
        assert_eq!(find_from("x foo", &q, 2, true, 1), Ok(Some((2, true))));
        assert_eq!(find_from("x foo", &q, 2, false, 1), Ok(Some((2, true))));
        assert_eq!(find_from(text, &to_query("zzz"), 0, true, 1), Ok(None));
        assert_eq!(find_from("", &q, 0, true, 1), Ok(None));
        // Zero-length matches are never found.
        assert_eq!(find_from("bbb", &to_query("a*"), 0, true, 1), Ok(None));
        assert!(matches!(
            find_from(text, &to_query("("), 0, true, 1),
            Err(SearchError::InvalidRegex(_))
        ));
        // Byte offsets, past multi-byte chars; `from` past the end is fine.
        let q = to_query("x");
        assert_eq!(find_from("ação x", &q, 0, true, 1), Ok(Some((7, false))));
        assert_eq!(find_from("ação x", &q, 99, true, 1), Ok(Some((7, true))));
        assert_eq!(find_from("ação x", &q, 99, false, 1), Ok(Some((7, false))));
    }

    /// A string that counts the bytes searches read from it.
    struct Counting<'a> {
        inner: StrLines<'a>,
        read: std::cell::Cell<usize>,
    }

    impl Lines for Counting<'_> {
        fn count(&self) -> usize {
            self.inner.count()
        }
        fn start(&self, line: usize) -> usize {
            self.inner.start(line)
        }
        fn line_at(&self, b: usize) -> usize {
            self.inner.line_at(b)
        }
        fn window(&self, first: usize, last: usize) -> Cow<'_, str> {
            let w = self.inner.window(first, last);
            self.read.set(self.read.get() + w.len());
            w
        }
    }

    #[test]
    fn searches_read_near_the_cursor() {
        // 200,000 lines, a match on lines 5 and 199,990.
        let mut text = "abc\n".repeat(200_000);
        text.replace_range(20..23, "xyz");
        let far = 199_990 * 4;
        text.replace_range(far..far + 3, "xyz");
        let h = Counting {
            inner: StrLines::new(&text),
            read: std::cell::Cell::new(0),
        };
        let re = compile("xyz").unwrap().unwrap();
        let read = |f: &dyn Fn() -> Option<(usize, bool)>, want| {
            h.read.set(0);
            assert_eq!(f(), want);
            h.read.get()
        };
        let small = 4 * 4 * WINDOW_LINES;
        assert!(read(&|| find_next(&re, &h, 0, true, 1), Some((20, false))) < small);
        assert!(
            read(
                &|| find_next(&re, &h, far + 4, false, 1),
                Some((far, false))
            ) < small
        );
        // Wrapping reads from the other end only as far as the match.
        assert!(read(&|| find_next(&re, &h, far + 4, true, 1), Some((20, true))) < small);
        assert!(read(&|| find_next(&re, &h, 0, false, 1), Some((far, true))) < small);
        // A huge count goes around once at most, not count times.
        let once = read(&|| find_next(&re, &h, 0, true, 2), Some((far, false)));
        let huge = read(&|| find_next(&re, &h, 0, true, 99_999), Some((20, true)));
        assert!(huge < 4 * (once + text.len()), "{huge} vs {once}");
    }

    #[test]
    fn word_pattern_cases() {
        let at = |text: &str, col: usize| {
            let buf = Buffer::from_text(text);
            word_pattern(&buf, Pos { line: 0, col })
        };
        assert_eq!(at("foo bar", 1).as_deref(), Some("\\<foo\\>"));
        assert_eq!(at("foo bar", 3).as_deref(), Some("\\<bar\\>"));
        assert_eq!(at("a.b", 1).as_deref(), Some("\\<b\\>"));
        assert_eq!(at("ação x", 2).as_deref(), Some("\\<ação\\>"));
        assert_eq!(at("my_col1", 6).as_deref(), Some("\\<my_col1\\>"));
        // No word ahead on the line: the non-blank run, escaped.
        assert_eq!(at(".. ..", 0).as_deref(), Some("\\.\\."));
        assert_eq!(at("x ..", 1).as_deref(), Some("\\.\\."));
        assert_eq!(at("x  ", 1), None);
        assert_eq!(at("", 0), None);
    }
}
