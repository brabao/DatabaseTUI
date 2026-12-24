//! The tokens of a [`Buffer`], cached per line and brought up to date
//! incrementally.
//!
//! For each line the cache keeps the lexer's state at its start and the
//! line's tokens (line break included). After an edit, [`TokenCache::sync`]
//! lexes again from the first line the buffer says changed
//! ([`Buffer::changed_since`]) and stops at the first line past the edit
//! ([`Buffer::unchanged_tail_since`]) that starts in the state it had
//! before: from there on, the lines and their tokens are the old ones,
//! only shifted. So a key typed in a large file lexes one line, while
//! opening a string or a comment lexes up to where it closes.
//!
//! The highlighting ([`EditorView`](super::EditorView)), "run statement
//! under cursor" and the completion share the cache, which lives in the
//! app's editor tab next to the buffer: they sync it before use.

use std::ops::Range;

use super::buffer::{Buffer, Changed};
use crate::lang::{tokenize_from, Language, LexState, Token, TokenKind};

/// One line of the buffer, as the lexer saw it.
#[derive(Debug, Clone)]
struct Line {
    /// The lexer's state at the start of the line.
    start: LexState,
    /// The line's tokens, its line break included, in bytes from the start
    /// of the line. A token that goes on in the next line ends here with
    /// the line.
    tokens: Vec<Token>,
}

impl Line {
    /// Length of the line in bytes, line break included.
    fn len(&self) -> usize {
        self.tokens.last().map_or(0, |t| t.end)
    }
}

/// A place between two tokens where a statement segment starts (right
/// after a separator, or at the start of the text): line `line`, before
/// its token `tok`.
///
/// The separators are those of [`split_statements`](crate::sql::split_statements):
/// a `;`, whose cut is right after it, and a whitespace run with two line
/// breaks, whose cut is right after the second one, at the start of the
/// line after a blank line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cut {
    line: usize,
    tok: usize,
}

/// Per-line cache of a buffer's tokens; see the [module](self) docs.
///
/// The lexing is incremental in every language. The line-based statement
/// split done here (a `;` or a blank line ends a statement, see `Scan` and
/// `Cut`) is SQL's: in the MongoDB shell, [`TokenCache::statement_at`] and
/// [`TokenCache::segments_around`] go through the whole text instead (the
/// shell's statements end at line breaks too, and "run statement" does not
/// run on every key).
#[derive(Debug, Clone, Default)]
pub struct TokenCache {
    /// The buffer ([`Buffer::instance`]), version and language `lines` were
    /// lexed for; `None` before the first sync.
    synced: Option<(u64, u64, Language)>,
    /// One entry per line of the buffer at that version.
    lines: Vec<Line>,
    /// How many lines the last sync lexed.
    lexed: usize,
}

impl TokenCache {
    /// An empty cache: the first [`TokenCache::sync`] lexes the whole
    /// buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Brings the cache up to date with `buf` lexed under `lang`. A
    /// different buffer or language, or more changes than the buffer
    /// remembers, lex everything again.
    pub fn sync(&mut self, buf: &Buffer, lang: Language) {
        self.lexed = 0;
        let n = buf.line_count();
        let old_n = self.lines.len();
        let (head, tail) = match self.synced {
            Some((instance, version, l)) if instance == buf.instance() && l == lang => {
                match buf.changed_since(version) {
                    Changed::Nothing if old_n == n => return,
                    Changed::FromLine(line) => (line, buf.unchanged_tail_since(version)),
                    Changed::Nothing | Changed::Everything => (0, 0),
                }
            }
            _ => (0, 0),
        };
        self.synced = Some((buf.instance(), buf.version(), lang));
        // Never trust more lines than both texts have (`n` is at least 1).
        let head = head.min(old_n.saturating_sub(1)).min(n - 1);
        let tail = tail
            .min(n - 1 - head)
            .min(old_n.saturating_sub(1).saturating_sub(head));
        // The lines before `head` are unchanged, so is the state at its start.
        // The text starts in the language's initial state: the stored one may
        // be another language's (the language changed).
        let mut state = match self.lines.get(head) {
            Some(l) if head > 0 => l.start.clone(),
            _ => LexState::initial(lang),
        };
        let mut fresh = Vec::new();
        let mut stop = old_n;
        let mut text = buf.lines_with_breaks_from(head);
        for i in head..n {
            if i + tail >= n {
                // Past every change: line `i` is old line `old` (as many
                // lines from the end), whose tokens hold if it starts in
                // the same state.
                let old = i + old_n - n;
                if self.lines[old].start == state {
                    stop = old;
                    break;
                }
            }
            let line = text.next().unwrap_or_default();
            let (tokens, end) = tokenize_from(&line, lang, state.clone());
            fresh.push(Line {
                start: std::mem::replace(&mut state, end),
                tokens,
            });
        }
        self.lexed = fresh.len();
        self.lines.splice(head..stop, fresh);
    }

    /// The lexer's state at the start of line `line` (as of the last
    /// sync): a normal state between tokens, another state when the
    /// line starts inside a string, quoted identifier, comment or dollar
    /// body. `None` past the last line.
    pub fn line_start_state(&self, line: usize) -> Option<&LexState> {
        self.lines.get(line).map(|l| &l.start)
    }

    /// The tokens of lines `lines` of `buf` (as of the last sync), in byte
    /// offsets of the whole text: the tokens of [`tokenize`](crate::lang::tokenize)
    /// on the whole text that overlap those lines, cut at their edges. A
    /// token that spans lines (a string, a comment, a whitespace run with
    /// line breaks) comes whole within them.
    pub fn tokens_in_lines(&self, buf: &Buffer, lines: Range<usize>) -> Vec<Token> {
        let end = lines.end.min(self.lines.len());
        let start = lines.start.min(end);
        let mut out: Vec<Token> = Vec::new();
        let mut base = buf.line_start_byte(start);
        for (i, line) in self.lines[start..end].iter().enumerate() {
            // A line that starts inside a token goes on with it; one that
            // starts between tokens may go on with a whitespace run.
            let goes_on = i > 0
                && line
                    .tokens
                    .first()
                    .is_some_and(|t| !line.start.is_normal() || t.kind == TokenKind::Whitespace);
            for (k, t) in line.tokens.iter().enumerate() {
                let tok = Token {
                    kind: t.kind,
                    start: base + t.start,
                    end: base + t.end,
                };
                match out.last_mut() {
                    Some(prev)
                        if k == 0 && goes_on && prev.kind == tok.kind && prev.end == tok.start =>
                    {
                        prev.end = tok.end;
                    }
                    _ => out.push(tok),
                }
            }
            base += line.len();
        }
        out
    }

    /// The statement the cursor at byte `offset` of `buf` belongs to: the
    /// same as [`statement_at`](crate::lang::statement_at) on the whole
    /// text, with the language of the last sync. In SQL it walks the lines
    /// from the cursor back to the start of its statement and on to its
    /// end, so the cost follows the statement (and the blank lines and
    /// comments between it and the cursor), not the text; in the MongoDB
    /// shell it reads the whole text.
    pub fn statement_at(&self, buf: &Buffer, offset: usize) -> Option<Range<usize>> {
        if self.lines.is_empty() {
            return None;
        }
        let offset = offset.min(buf.len_bytes());
        // `Scan` and `Cut` split statements the SQL way.
        match self.synced {
            Some((_, _, Language::Sql(_))) | None => {}
            Some((_, _, lang @ Language::MongoShell)) => {
                return crate::lang::statement_at(&buf.text(), offset, lang);
            }
        }
        // The statements from the segment of `offset` on that start at or
        // before it: the last one is the answer.
        let from = self.cut_at_or_before(buf, offset);
        let mut scan = Scan::new(self, buf, from, None);
        let mut found = None;
        while let Some(r) = scan.next(Some(offset)) {
            found = Some(r);
        }
        if found.is_some() {
            return found;
        }
        // None: the last statement of the nearest segment before that has
        // one.
        let mut end = from;
        while let Some(prev) = self.cut_before(end) {
            let mut back = Scan::new(self, buf, prev, Some(end));
            let mut last = None;
            while let Some(r) = back.next(None) {
                last = Some(r);
            }
            if last.is_some() {
                return last;
            }
            end = prev;
        }
        // No statement starts before `offset`: the first one after it.
        scan.next(None)
    }

    /// The bytes of `buf` from the start of the statement segment `span`
    /// starts in to the end of the one it ends in: from right after the
    /// last separator (a `;`, or a blank line's second line break) that
    /// ends at or before `span.start`, to right after the first one wholly
    /// after `span.end` (both of a blank line's line breaks at or after
    /// it), or the end of the text. Lexing just that text splits it into
    /// the same statements as lexing the whole text does, and so does
    /// taking `span` out of it first, unless that changes how the text
    /// after `span` lexes (`span` holds half of a quote or a comment).
    ///
    /// In the MongoDB shell, whose statements this cache does not split,
    /// the whole text.
    pub fn segments_around(&self, buf: &Buffer, span: Range<usize>) -> Range<usize> {
        let whole = matches!(self.synced, Some((_, _, Language::MongoShell)));
        if self.lines.is_empty() || whole {
            return 0..buf.len_bytes();
        }
        let len = buf.len_bytes();
        let (a, b) = (span.start.min(len), span.end.min(len));
        let start = self.cut_pos(buf, self.cut_at_or_before(buf, a.min(b)));
        start..self.cut_after(buf, a.max(b))
    }

    /// Whether line `l` is a blank line whose line break ends a segment:
    /// it starts between tokens and holds only whitespace, which with the
    /// line break before it (the previous line starts nothing that goes on)
    /// and its own makes a whitespace run with two line breaks.
    fn blank_break(&self, l: usize) -> bool {
        l >= 1
            && l + 1 < self.lines.len()
            && self.lines[l].start.is_normal()
            && self.lines[l]
                .tokens
                .iter()
                .all(|t| t.kind == TokenKind::Whitespace)
    }

    /// The byte offset of `c` in `buf`.
    fn cut_pos(&self, buf: &Buffer, c: Cut) -> usize {
        let within = match c.tok {
            0 => 0,
            t => self.lines[c.line].tokens.get(t - 1).map_or(0, |t| t.end),
        };
        buf.line_start_byte(c.line) + within
    }

    /// The last cut at or before byte `offset`.
    fn cut_at_or_before(&self, buf: &Buffer, offset: usize) -> Cut {
        let mut line = buf.line_of_byte(offset).min(self.lines.len() - 1);
        let mut base = buf.line_start_byte(line);
        loop {
            let semi = self.lines[line]
                .tokens
                .iter()
                .rposition(|t| t.kind == TokenKind::Semicolon && base + t.end <= offset);
            if let Some(i) = semi {
                return Cut { line, tok: i + 1 };
            }
            if line == 0 {
                return Cut { line: 0, tok: 0 };
            }
            if self.blank_break(line - 1) {
                return Cut { line, tok: 0 };
            }
            line -= 1;
            base -= self.lines[line].len();
        }
    }

    /// The cut right before `c`, if `c` is not the start of the text.
    fn cut_before(&self, c: Cut) -> Option<Cut> {
        let last_semi =
            |tokens: &[Token]| tokens.iter().rposition(|t| t.kind == TokenKind::Semicolon);
        if c.tok > 0 {
            if let Some(i) = last_semi(&self.lines[c.line].tokens[..c.tok - 1]) {
                return Some(Cut {
                    line: c.line,
                    tok: i + 1,
                });
            }
            if c.line >= 1 && self.blank_break(c.line - 1) {
                return Some(Cut {
                    line: c.line,
                    tok: 0,
                });
            }
        }
        let mut line = c.line;
        while line > 0 {
            line -= 1;
            if let Some(i) = last_semi(&self.lines[line].tokens) {
                return Some(Cut { line, tok: i + 1 });
            }
            if line >= 1 && self.blank_break(line - 1) {
                return Some(Cut { line, tok: 0 });
            }
        }
        let origin = Cut { line: 0, tok: 0 };
        (c != origin).then_some(origin)
    }

    /// The byte offset of the first cut whose separator is wholly at or
    /// after byte `offset` (for a blank line, the line break before it
    /// too), or the end of the text.
    fn cut_after(&self, buf: &Buffer, offset: usize) -> usize {
        let mut line = buf.line_of_byte(offset).min(self.lines.len() - 1);
        let mut base = buf.line_start_byte(line);
        loop {
            let l = &self.lines[line];
            let semi = l
                .tokens
                .iter()
                .find(|t| t.kind == TokenKind::Semicolon && base + t.start >= offset);
            if let Some(t) = semi {
                return base + t.end;
            }
            // The previous line's break is the byte before `base`.
            if base > offset && self.blank_break(line) {
                return base + l.len();
            }
            base += l.len();
            line += 1;
            if line >= self.lines.len() {
                return buf.len_bytes();
            }
        }
    }
}

/// Splits the cached lines into statements, from a cut on, the way
/// [`split_statements`](crate::sql::split_statements) splits the whole
/// text: the pieces of a token that spans lines are contiguous and of one
/// kind, so taking them one by one gives the same spans.
struct Scan<'a> {
    cache: &'a TokenCache,
    /// Line and token of the next token.
    line: usize,
    tok: usize,
    /// Byte offset where `line` starts.
    base: usize,
    /// Start and end of the significant tokens of the open segment.
    span: Option<(usize, usize)>,
    /// Whether the open segment has a token other than comments.
    code: bool,
    /// Where to stop, as at the end of the text.
    stop: Option<Cut>,
}

impl<'a> Scan<'a> {
    fn new(cache: &'a TokenCache, buf: &Buffer, from: Cut, stop: Option<Cut>) -> Self {
        Scan {
            cache,
            line: from.line,
            tok: from.tok,
            base: buf.line_start_byte(from.line),
            span: None,
            code: false,
            stop,
        }
    }

    /// Ends the open segment: its statement, if it has code.
    fn flush(&mut self) -> Option<Range<usize>> {
        let code = std::mem::take(&mut self.code);
        self.span.take().filter(|_| code).map(|(s, e)| s..e)
    }

    /// The next statement; `None` at the end of the text or at the stop
    /// cut, or, with `limit`, rather than start a statement after byte
    /// `limit` (which a later call can still return).
    fn next(&mut self, limit: Option<usize>) -> Option<Range<usize>> {
        loop {
            let here = Cut {
                line: self.line,
                tok: self.tok,
            };
            let Some(line) = self.cache.lines.get(self.line) else {
                return self.flush();
            };
            if self.stop == Some(here) {
                return self.flush();
            }
            let Some(t) = line.tokens.get(self.tok) else {
                // The end of the line, maybe a blank line's break.
                let blank = self.cache.blank_break(self.line);
                self.base += line.len();
                self.line += 1;
                self.tok = 0;
                match self.flush_if(blank) {
                    Some(r) => return Some(r),
                    None => continue,
                }
            };
            let (start, end) = (self.base + t.start, self.base + t.end);
            match t.kind {
                TokenKind::Semicolon => {
                    self.tok += 1;
                    if let Some(r) = self.flush() {
                        return Some(r);
                    }
                }
                TokenKind::Whitespace => self.tok += 1,
                kind => {
                    if self.span.is_none() && limit.is_some_and(|l| start > l) {
                        return None;
                    }
                    self.code |= kind != TokenKind::Comment;
                    self.span = Some((self.span.map_or(start, |(s, _)| s), end));
                    self.tok += 1;
                }
            }
        }
    }

    /// [`Scan::flush`] when `cond`.
    fn flush_if(&mut self, cond: bool) -> Option<Range<usize>> {
        if cond {
            self.flush()
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::Pos;
    use crate::sql::{tokenize, Dialect, LexState as SqlState};

    const ALL: [Dialect; 4] = [
        Dialect::Generic,
        Dialect::Postgres,
        Dialect::Mysql,
        Dialect::Sqlite,
    ];

    /// A small xorshift generator: the same seed, the same edits.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        /// A number in `0..n` (`n` > 0).
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn synced(buf: &Buffer, d: Dialect) -> TokenCache {
        let mut c = TokenCache::new();
        c.sync(buf, Language::Sql(d));
        c
    }

    /// The cache agrees with the whole-text lexer and statement finder of
    /// `lang`.
    fn check(cache: &TokenCache, buf: &Buffer, lang: Language, rng: &mut Rng, what: &str) {
        let text = buf.text();
        let whole = crate::lang::tokenize(&text, lang);
        let n = buf.line_count();
        assert_eq!(cache.tokens_in_lines(buf, 0..n), whole, "{what}: {text:?}");
        // A window of lines: the whole-text tokens that overlap it, cut
        // at its edges.
        let a = rng.below(n);
        let b = a + rng.below(n - a) + 1;
        let (lo, hi) = (
            buf.byte_offset(Pos { line: a, col: 0 }),
            if b < n {
                buf.byte_offset(Pos { line: b, col: 0 })
            } else {
                text.len()
            },
        );
        let clipped: Vec<Token> = whole
            .iter()
            .filter(|t| t.start < hi && t.end > lo)
            .map(|t| Token {
                kind: t.kind,
                start: t.start.max(lo),
                end: t.end.min(hi),
            })
            .collect();
        assert_eq!(
            cache.tokens_in_lines(buf, a..b),
            clipped,
            "{what}: lines {a}..{b} of {text:?}"
        );
        for _ in 0..3 {
            let at = rng.below(text.len() + 1);
            assert_eq!(
                cache.statement_at(buf, at),
                crate::lang::statement_at(&text, at, lang),
                "{what}: statement at {at} of {text:?}"
            );
        }
    }

    /// Text the random edits insert: openers and closers of every
    /// multi-line token, separators and line ends that change how the next
    /// line starts.
    const PIECES: &[&str] = &[
        "'",
        "\"",
        "`",
        "/*",
        "*/",
        "/* /* ",
        " */",
        "$a$",
        "$$",
        "--",
        "-- x",
        "#",
        "# c",
        "\\",
        "E'",
        "e'a\\",
        "'a\\'",
        "\n",
        "\n\n",
        "  \n",
        "\n  \n",
        ";",
        "; ",
        "select",
        " x ",
        "1",
        "$1",
        "::",
        "--\n",
        "-- x\n",
        "#\n",
        "\\\n",
        "/* /*\n */\n",
        "\t",
        "東",
    ];

    const START: &str = "select 1; -- note\n\
                         select 'a\\\n\
                         b' from t # c\n\
                         /* /* nested\n */ still */ x;\n\
                         \n\
                         select $a$ body\n$a$, E'x\\\n\\'y', \"q\n\"--\n\
                         -- x\n\
                         ;select `t`\n";

    /// Openers and closers of the JavaScript tokens that span lines, which
    /// the MongoDB shell's edits insert besides [`PIECES`].
    const JS_PIECES: &[&str] = &["${", "}", "`a${", "}`", "//", "/x/", "{", "\\`", "\n`\n"];

    /// `SELECT`s of a MongoDB script, what makes their first word a name of
    /// JavaScript, and what ends them; with [`PIECES`] and [`JS_PIECES`] in
    /// the shell's edits.
    const SQL_PIECES: &[&str] = &[
        "\nSELECT * FROM a\n",
        ";select ",
        "\nselect",
        "with x as (",
        " = 1",
        "(",
        ")",
        "+\n",
        "''",
        "\u{a0}",
        "db.c.find()\n",
        "\n-- 'x\n",
        "; --",
    ];

    #[test]
    fn random_edits_match_full_tokenize() {
        let langs = ALL
            .map(Language::Sql)
            .into_iter()
            .chain([Language::MongoShell]);
        for (seed, lang) in langs.enumerate() {
            let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ (seed as u64 + 1));
            let pieces: Vec<&str> = match lang {
                Language::Sql(_) => PIECES.to_vec(),
                Language::MongoShell => [PIECES, JS_PIECES, SQL_PIECES].concat(),
            };
            let mut buf = Buffer::from_text(START);
            let mut cache = TokenCache::new();
            cache.sync(&buf, lang);
            check(&cache, &buf, lang, &mut rng, "start");
            let mut edits = 0;
            while edits < 2000 {
                // A few edits between syncs, as one key (a group, an undo
                // of one) can make.
                let burst = 1 + rng.below(4);
                let group = rng.below(4) == 0;
                if group {
                    buf.begin_group();
                }
                for _ in 0..burst {
                    edits += 1;
                    let len = buf.len_chars();
                    match rng.below(10) {
                        0 if !group => {
                            buf.undo();
                        }
                        1 if !group => {
                            buf.redo();
                        }
                        2..=4 if len > 0 => {
                            let at = rng.below(len);
                            let n = 1 + rng.below(12.min(len - at));
                            buf.replace_chars(at, at + n, "", at);
                        }
                        5 if len > 0 => {
                            // A replacement across lines.
                            let at = rng.below(len);
                            let n = rng.below(40.min(len - at) + 1);
                            let piece = pieces[rng.below(pieces.len())];
                            buf.replace_chars(at, at + n, piece, at);
                        }
                        _ => {
                            let at = rng.below(len + 1);
                            let piece = pieces[rng.below(pieces.len())];
                            buf.replace_chars(at, at, piece, at);
                        }
                    }
                    // Keep the text small: the check lexes it whole.
                    if buf.len_chars() > 3000 {
                        let len = buf.len_chars();
                        buf.replace_chars(len - 1000, len, "", 0);
                    }
                }
                if group {
                    buf.end_group();
                }
                cache.sync(&buf, lang);
                check(
                    &cache,
                    &buf,
                    lang,
                    &mut rng,
                    &format!("{lang:?} edit {edits}"),
                );
            }
        }
    }

    #[test]
    fn line_start_state_reports_open_tokens() {
        let text = "select 'a\nb\n\nc' as x, /* d\ne */ 1\nfrom t";
        let buf = Buffer::from_text(text);
        let cache = synced(&buf, Dialect::Generic);
        let sql = |s: &LexState| match s {
            LexState::Sql(s) => s.clone(),
            LexState::Mongo(_) => panic!("a SQL buffer"),
        };
        let quoted = |s: &LexState| matches!(sql(s), SqlState::Quoted { quote: b'\'', .. });
        assert_eq!(cache.line_start_state(0), Some(&LexState::default()));
        assert!(cache.line_start_state(1).is_some_and(quoted));
        assert!(cache.line_start_state(2).is_some_and(quoted));
        assert!(cache.line_start_state(3).is_some_and(quoted));
        assert!(matches!(
            cache.line_start_state(4).map(sql),
            Some(SqlState::BlockComment { .. })
        ));
        assert_eq!(cache.line_start_state(5), Some(&LexState::default()));
        assert_eq!(cache.line_start_state(6), None, "past the end");
        // A dollar body (PostgreSQL) too.
        let buf = Buffer::from_text("select $$a\nb$$");
        let cache = synced(&buf, Dialect::Postgres);
        assert!(matches!(
            cache.line_start_state(1).map(sql),
            Some(SqlState::Dollar { .. })
        ));
    }

    #[test]
    fn dialect_change_rebuilds() {
        let buf = Buffer::from_text("select `a` # c\nfrom t -- x\nwhere $$a\n$$");
        let mut cache = synced(&buf, Dialect::Generic);
        let n = buf.line_count();
        for d in [Dialect::Mysql, Dialect::Postgres, Dialect::Sqlite] {
            cache.sync(&buf, Language::Sql(d));
            assert_eq!(cache.tokens_in_lines(&buf, 0..n), tokenize(&buf.text(), d));
        }
        // Another buffer at the same version is lexed from scratch too.
        let other = Buffer::from_text("'x'");
        cache.sync(&other, Language::Sql(Dialect::Sqlite));
        assert_eq!(
            cache.tokens_in_lines(&other, 0..1),
            tokenize("'x'", Dialect::Sqlite)
        );
    }

    #[test]
    fn language_change_starts_from_the_initial_state() {
        let buf = Buffer::from_text("/* a\nb */ x\n`c\nd`");
        let mut cache = TokenCache::new();
        let n = buf.line_count();
        for lang in [
            Language::Sql(Dialect::Postgres),
            Language::MongoShell,
            Language::Sql(Dialect::Postgres),
        ] {
            cache.sync(&buf, lang);
            assert_eq!(
                cache.line_start_state(0),
                Some(&LexState::initial(lang)),
                "{lang:?}"
            );
            assert_eq!(
                cache.tokens_in_lines(&buf, 0..n),
                crate::lang::tokenize(&buf.text(), lang),
                "{lang:?}"
            );
        }
    }

    #[test]
    fn typing_relexes_only_the_changed_lines() {
        let text = "select a, b from t where x = 1;\n".repeat(1000);
        let mut buf = Buffer::from_text(&text);
        let mut cache = synced(&buf, Dialect::Postgres);
        assert_eq!(cache.lexed, 1001);
        buf.set_cursor(Pos { line: 500, col: 7 });
        buf.insert_str("z");
        cache.sync(&buf, Language::Sql(Dialect::Postgres));
        assert_eq!(cache.lexed, 1, "one line typed in");
        buf.newline();
        cache.sync(&buf, Language::Sql(Dialect::Postgres));
        assert_eq!(cache.lexed, 2, "the line split in two");
        // An open quote turns the rest of the text into a string, and
        // closing it turns it back: both lex to the end.
        buf.set_cursor(Pos { line: 10, col: 0 });
        buf.insert_str("'");
        cache.sync(&buf, Language::Sql(Dialect::Postgres));
        assert_eq!(cache.lexed, buf.line_count() - 10);
        buf.insert_str("'");
        cache.sync(&buf, Language::Sql(Dialect::Postgres));
        assert_eq!(cache.lexed, buf.line_count() - 10);
        // A closed string on one line changes nothing after it.
        buf.insert_str(" 'x'");
        cache.sync(&buf, Language::Sql(Dialect::Postgres));
        assert_eq!(cache.lexed, 1);
        cache.sync(&buf, Language::Sql(Dialect::Postgres));
        assert_eq!(cache.lexed, 0, "nothing changed");
        let n = buf.line_count();
        assert_eq!(
            cache.tokens_in_lines(&buf, 0..n),
            tokenize(&buf.text(), Dialect::Postgres)
        );
    }

    #[test]
    fn statement_at_examples() {
        let cases = [
            ("select 1;\nselect 2", "1", Some("select 1")),
            ("select 1;\nselect 2", "2", Some("select 2")),
            ("select 1\n\n\nselect 2", "\n\n\n", Some("select 1")),
            ("-- a\n\n  \nselect 2", "-- a", Some("select 2")),
            ("select 1; -- c\nselect 2", "-- c", Some("-- c\nselect 2")),
            (
                "/* a\n\n b */ select 1",
                "b */",
                Some("/* a\n\n b */ select 1"),
            ),
            ("select 'a\n\nb';", "b'", Some("select 'a\n\nb'")),
            ("-- only\n", "only", None),
        ];
        for (text, marker, want) in cases {
            let buf = Buffer::from_text(text);
            let cache = synced(&buf, Dialect::Generic);
            let at = text.find(marker).expect("marker");
            let got = cache.statement_at(&buf, at).map(|r| &text[r]);
            assert_eq!(got, want, "{text:?} at {marker:?}");
        }
    }

    #[test]
    fn mongo_statement_at_uses_the_shell_rules() {
        let buf = Buffer::from_text("db.a\n  .find()\ndb.b.find()\nSELECT c\nFROM d");
        let mut cache = TokenCache::new();
        cache.sync(&buf, Language::MongoShell);
        let text = buf.text();
        assert_eq!(
            cache.statement_at(&buf, 5).map(|r| &text[r]),
            Some("db.a\n  .find()")
        );
        assert_eq!(
            cache.statement_at(&buf, text.len()).map(|r| &text[r]),
            Some("SELECT c\nFROM d")
        );
        assert_eq!(cache.segments_around(&buf, 3..4), 0..text.len());
    }

    #[test]
    fn typing_a_select_relexes_to_the_same_tokens() {
        const TEXT: &str = "db.a.find({b: 1})\n\
            let c = (d + 1) / 2\n\
            SELECT e, `f;`, \"g\" -- h\n\
            FROM i\n\
            WHERE j = 'k' /* l */ AND m > 1;\n\
            db.n.find()\n  .limit(2) // o\n\
            select p\nfrom q\n\n\
            `r ${s} t`; u / v / w\n\
            /x/.test(y)\n";
        let lang = Language::MongoShell;
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        let byte_of = |marker: &str| TEXT.find(marker).expect("marker");
        // Before the first `SELECT`, inside each part of one, after it.
        let places = [
            "db.a", "d + 1", "SELECT e", "e, `", "f;`", "h\n", "FROM i", "k'",
        ]
        .into_iter()
        .chain([
            "l */", "m > 1", "db.n", "o\n", "p\nfrom", "\n`r", "s}", "x/.test",
        ])
        .map(byte_of);
        for at in places {
            // A piece typed, then what closes it, then both taken back.
            for (open, close) in [
                ("'", "'"),
                ("\"", "\""),
                ("`", "`"),
                ("/*", "*/"),
                ("(", ")"),
                (";", ""),
                ("\n", "\n"),
                ("select ", "= "),
                ("-- ", "x"),
                ("\n--", " "),
            ] {
                let mut buf = Buffer::from_text(TEXT);
                let mut cache = TokenCache::new();
                cache.sync(&buf, lang);
                let before = cache.tokens_in_lines(&buf, 0..buf.line_count());
                let at = buf.char_index(buf.pos_at_byte(at));
                let what = |step: &str| format!("{step} {open:?} at {at}");
                buf.replace_chars(at, at, open, at);
                cache.sync(&buf, lang);
                check(&cache, &buf, lang, &mut rng, &what("typed"));
                let end = at + open.chars().count();
                buf.replace_chars(end, end, close, end);
                cache.sync(&buf, lang);
                check(&cache, &buf, lang, &mut rng, &what("closed"));
                buf.replace_chars(at, end + close.chars().count(), "", at);
                cache.sync(&buf, lang);
                check(&cache, &buf, lang, &mut rng, &what("deleted"));
                let after = cache.tokens_in_lines(&buf, 0..buf.line_count());
                assert_eq!(after, before, "{}", what("deleted"));
            }
        }
        // The `SELECT` deleted a char at a time, and typed again.
        let mut buf = Buffer::from_text(TEXT);
        let mut cache = TokenCache::new();
        cache.sync(&buf, lang);
        let at = buf.char_index(buf.pos_at_byte(byte_of("SELECT e")));
        for left in (0..6).rev() {
            buf.replace_chars(at + left, at + left + 1, "", at + left);
            cache.sync(&buf, lang);
            check(&cache, &buf, lang, &mut rng, &format!("{left} chars left"));
        }
        for (i, c) in "SELECT".chars().enumerate() {
            buf.replace_chars(at + i, at + i, &c.to_string(), at + i + 1);
            cache.sync(&buf, lang);
            check(&cache, &buf, lang, &mut rng, &format!("{} typed", i + 1));
        }
        assert_eq!(buf.text(), TEXT);
    }

    #[test]
    fn a_key_in_a_mongo_script_relexes_only_its_line() {
        let lang = Language::MongoShell;
        let text = "db.a.find({b: 1})\nSELECT c\nFROM d;\n".repeat(100);
        let mut buf = Buffer::from_text(&text);
        let mut cache = TokenCache::new();
        cache.sync(&buf, lang);
        let n = buf.line_count();
        for (line, col, key, lexed) in [
            (30, 3, "x", 1),
            (31, 8, "x", 1),
            (32, 6, "x", 1),
            // A bracket left open: no statement starts after it.
            (30, 0, "(", n - 30),
            // Inside it, a key is a key again.
            (30, 5, "x", 1),
            (30, 1, ")", n - 30),
            // In SQL a bracket changes nothing below.
            (31, 8, "(", 1),
        ] {
            buf.set_cursor(Pos { line, col });
            buf.insert_str(key);
            cache.sync(&buf, lang);
            assert_eq!(cache.lexed, lexed, "{key:?} at {line}:{col}");
        }
        assert_eq!(
            cache.tokens_in_lines(&buf, 0..n),
            crate::lang::tokenize(&buf.text(), lang)
        );
    }

    #[test]
    fn segments_around_stop_at_separators() {
        let text = "select 1;\nselect 2\nfrom t;\n\n\nselect 3";
        let buf = Buffer::from_text(text);
        let cache = synced(&buf, Dialect::Generic);
        let at = |m: &str| text.find(m).expect("marker");
        // Right after the `;` of `select 1` up to right after the next `;`.
        let r = cache.segments_around(&buf, at("2")..at("2"));
        assert_eq!(&text[r], "\nselect 2\nfrom t;");
        // A span over two statements takes both.
        let r = cache.segments_around(&buf, at("1")..at("2"));
        assert_eq!(&text[r], "select 1;\nselect 2\nfrom t;");
        // The second line break of a blank line ends a segment.
        let r = cache.segments_around(&buf, at("3")..at("3"));
        assert_eq!(&text[r], "select 3");
    }
}
