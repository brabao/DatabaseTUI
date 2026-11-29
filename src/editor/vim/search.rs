//! Vim searches and the command line they are typed on: a vim pattern
//! turned into a [`SearchQuery`] (Decision 15), the next match from a
//! position (wrapping around the text), the word `*`/`#` look for, and the
//! engine's side of `/`, `?`, `n`, `N`, `*`, `#`, the `:`/`/`/`?` line and
//! the highlight of the matches.
//!
//! Matches are the non-overlapping, non-empty matches of the whole text, in
//! order (the ones highlighted): `n` goes to the next of them after the
//! cursor, `N` to the one before.

use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::motion::{Motion as M, Target};
use super::{
    clamp_normal, clamp_visual_pos, is_escape, MotionKind, Vim, VimContext, VimOutcome, VimShared,
};
use crate::editor::buffer::{Buffer, Pos};
use crate::editor::find::MAX_MATCHES;
use crate::editor::search::{self, SearchError, SearchQuery};
use crate::i18n::{tr, trf, Msg};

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

/// The `count`-th match of `q` in `text` from byte `from`: forward, the
/// matches starting after `from`; backward, those starting before it. Past
/// the end of the text the search goes on from the other end; the `bool`
/// says it did. `Ok(None)` when `q` matches nothing in the whole text.
/// Two passes over the text whatever the count (it is reduced modulo the
/// number of matches), and no list of the matches is kept.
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
    let starts = || {
        re.find_iter(text)
            .filter(|m| !m.is_empty())
            .map(|m| m.start())
    };
    // `behind`: the matches the search leaves behind it, forward those
    // starting at or before `from`, backward those starting before it.
    let (mut total, mut behind) = (0usize, 0usize);
    for s in starts() {
        total += 1;
        if s < from || (forward && s == from) {
            behind += 1;
        }
    }
    if total == 0 {
        return Ok(None);
    }
    let steps = count.max(1) - 1;
    let (index, wrapped) = if forward {
        // The first match ahead is number `behind`.
        ((behind + steps % total) % total, steps >= total - behind)
    } else if steps < behind {
        // The first match back is number `behind - 1`.
        (behind - 1 - steps, false)
    } else {
        let back = (steps - behind) % total;
        (total - 1 - back, true)
    };
    let found = starts().nth(index);
    Ok(found.map(|s| (s, wrapped)))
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

/// The last search, for `n`, `N` and an empty pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LastSearch {
    /// The vim pattern.
    pub(super) pattern: String,
    /// `/` (or `*`): `n` goes forward.
    pub(super) forward: bool,
}

/// The matches last highlighted: for the buffer at `version` and
/// `pattern`; `None` for an invalid pattern.
#[derive(Debug, Clone)]
pub(super) struct Highlights {
    version: u64,
    pattern: String,
    matches: Option<Vec<Range<usize>>>,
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
        self.last_search = Some(LastSearch {
            pattern: pattern.to_string(),
            forward,
        });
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

    /// The matches to highlight in `buf` (byte ranges, at most
    /// [`MAX_MATCHES`]): while a search is typed, those of the text typed so
    /// far (none for an invalid pattern); otherwise those of the last
    /// search, while the highlight is on. Kept until the buffer or the
    /// pattern changes.
    pub fn highlights(&mut self, sh: &VimShared, buf: &Buffer) -> Option<&[Range<usize>]> {
        let typed = self
            .cmdline
            .as_ref()
            .filter(|l| l.kind != ':' && !l.text.is_empty())
            .map(|l| l.text.as_str());
        let pattern = match typed {
            Some(p) => p,
            None if sh.hlsearch => sh.last_search.as_ref()?.pattern.as_str(),
            None => return None,
        };
        let fresh = self
            .highlights
            .as_ref()
            .is_some_and(|h| h.version == buf.version() && h.pattern == pattern);
        if !fresh {
            let matches = search::find_limited(&buf.text(), &to_query(pattern), MAX_MATCHES)
                .ok()
                .map(|(m, _)| m);
            self.highlights = Some(Highlights {
                version: buf.version(),
                pattern: pattern.to_string(),
                matches,
            });
        }
        self.highlights.as_ref()?.matches.as_deref()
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
        // An invalid pattern is reported and not remembered.
        if let Err(SearchError::InvalidRegex(msg)) = search::regex_for(&to_query(&pattern)) {
            self.clear_pending();
            return VimOutcome::Error(trf(Msg::VimInvalidPattern, &[("msg", &msg)]));
        }
        sh.last_search = Some(LastSearch {
            pattern,
            forward: line.kind == '/',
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
        let (pattern, forward, from) = match m {
            M::Star | M::Hash => {
                let Some((col, pattern)) = word_at(buf, cur) else {
                    return VimOutcome::Handled;
                };
                let forward = m == M::Star;
                sh.last_search = Some(LastSearch {
                    pattern: pattern.clone(),
                    forward,
                });
                let from = buf.byte_offset(Pos {
                    line: cur.line,
                    col,
                });
                (pattern, forward, from)
            }
            M::SearchNext { reverse } => {
                let Some(last) = &sh.last_search else {
                    return VimOutcome::Handled;
                };
                (
                    last.pattern.clone(),
                    last.forward != reverse,
                    buf.byte_offset(cur),
                )
            }
            _ => return VimOutcome::Handled,
        };
        sh.hlsearch = true;
        let found = find_from(&buf.text(), &to_query(&pattern), from, forward, count);
        let (byte, wrapped) = match found {
            Ok(Some(hit)) => hit,
            Ok(None) => {
                return VimOutcome::Error(trf(Msg::VimPatternNotFound, &[("pattern", &pattern)]))
            }
            Err(SearchError::InvalidRegex(msg)) => {
                return VimOutcome::Error(trf(Msg::VimInvalidPattern, &[("msg", &msg)]))
            }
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
