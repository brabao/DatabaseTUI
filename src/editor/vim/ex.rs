//! Ex commands, the `:` line (Decision 16): the parser, the substitute
//! engine and the commands the engine runs itself (`:{N}`, `:s`, `:noh`).
//! The commands that reach outside the buffer (`:w`, `:q`, `:wq`, `:x`,
//! `:e`) go to the app as [`VimOutcome::Ex`].
//!
//! The grammar: an optional range — `%`, or one or two addresses `a,b`,
//! each `N`, `.`, `$`, `'<` or `'>` (or nothing, meaning `.`) followed by
//! any `+N`/`-N` offsets — then a command, or nothing (go to the range's
//! last line). Commands: `w[rite][!] [file]`, `q[uit][!]`, `wq[!]`,
//! `x[it][!]`, `e[dit] {file}`, `noh[lsearch]` and
//! `s[ubstitute]{d}pattern{d}replacement[{d}[flags]]`, `{d}` any ASCII
//! punctuation but `\`, `"` and `|`, the flags `g`, `i` and `I`. Only `:s`
//! takes a range.

use regex::Captures;

use super::motion::first_non_blank;
use super::search::{sets_case, to_query};
use super::{clamp_normal, Vim, VimOutcome, VimShared};
use crate::editor::buffer::{Buffer, Pos};
use crate::editor::search::{self, SearchError, SearchQuery};
use crate::i18n::{tr, trf, Msg};

/// The lines a command acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineRange {
    /// The cursor's line (no range given).
    Current,
    /// Every line (`%`).
    All,
    /// Lines `.0..=.1`, 0-based.
    Lines(usize, usize),
}

/// A parsed `:` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExCommand {
    /// `:w`, `:w!` (save), `:w {file}`, `:w! {file}` (save as, the path
    /// relative to the workspace root).
    Write {
        /// The file to save as.
        path: Option<String>,
    },
    /// `:q` (close the tab, asking when it has unsaved changes) and `:q!`
    /// (close it discarding them).
    Quit {
        /// `!`: discard without asking.
        force: bool,
    },
    /// `:wq`, `:x`: save, then close the tab once it is clean.
    WriteQuit,
    /// `:e {file}`: open an existing workspace file.
    Edit(String),
    /// `:{N}`: go to line N (1-based; 0 is line 1, past the end the last).
    Goto(usize),
    /// `:[range]s/pattern/replacement/[flags]`.
    Substitute {
        /// The lines to work on.
        range: LineRange,
        /// The vim pattern; empty means the last search.
        pattern: String,
        /// The replacement, unexpanded (`&`, `\1`, `\r`…).
        replacement: String,
        /// `g`: every match on a line, not just the first.
        global: bool,
        /// `I` (`Some(true)`) or `i` (`Some(false)`); `\c`/`\C` in the
        /// pattern win over it.
        case_sensitive: Option<bool>,
    },
    /// `:noh[lsearch]`: turn the search highlight off.
    NoHighlight,
}

/// Why a `:` line could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExError {
    /// Not a command this editor knows (the text typed).
    Unknown(String),
    /// The command needs an argument (`:e` without a file).
    ArgumentRequired,
    /// An address before the first line or past the last, a range
    /// backwards, or a range on a command that takes none.
    BadRange,
    /// Flags of `:s` other than `g`, `i`, `I`.
    BadFlags(String),
    /// `'<`/`'>` without a visual selection made before.
    NoVisualSelection,
}

impl ExError {
    /// The message for the status bar.
    pub fn message(&self) -> String {
        match self {
            ExError::Unknown(cmd) => trf(Msg::VimUnknownCommand, &[("cmd", cmd)]),
            ExError::ArgumentRequired => tr(Msg::VimArgumentRequired).to_string(),
            ExError::BadRange => tr(Msg::VimBadRange).to_string(),
            ExError::BadFlags(flags) => trf(Msg::VimBadFlags, &[("flags", flags)]),
            ExError::NoVisualSelection => tr(Msg::VimNoVisual).to_string(),
        }
    }
}

/// A range as written, before a command says what it may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Written {
    None,
    All,
    /// The two addresses (one address gives the same line twice), 0-based,
    /// not yet checked against the text.
    Lines(usize, usize),
}

/// Reads a `:` line.
struct Parser<'a> {
    rest: &'a str,
    cur_line: usize,
    last_line: usize,
    marks: Option<(usize, usize)>,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.rest.chars().next()
    }

    fn bump(&mut self) {
        if let Some(c) = self.peek() {
            self.rest = &self.rest[c.len_utf8()..];
        }
    }

    /// A run of digits, saturating; `None` when there is none.
    fn number(&mut self) -> Option<usize> {
        let digits = self.rest.len()
            - self
                .rest
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .len();
        if digits == 0 {
            return None;
        }
        let n = self.rest[..digits].bytes().fold(0usize, |n, d| {
            n.saturating_mul(10).saturating_add(usize::from(d - b'0'))
        });
        self.rest = &self.rest[digits..];
        Some(n)
    }

    /// One address (0-based), `None` when there is none.
    fn address(&mut self) -> Result<Option<usize>, ExError> {
        let base = match self.peek() {
            Some(c) if c.is_ascii_digit() => self.number().map(|n| n.saturating_sub(1)),
            Some('.') => {
                self.bump();
                Some(self.cur_line)
            }
            Some('$') => {
                self.bump();
                Some(self.last_line)
            }
            Some('\'') => {
                self.bump();
                let which = self.peek();
                self.bump();
                let (first, last) = match which {
                    Some('<' | '>') => self.marks.ok_or(ExError::NoVisualSelection)?,
                    // No other marks in this editor.
                    _ => return Err(ExError::BadRange),
                };
                Some(if which == Some('<') { first } else { last })
            }
            _ => None,
        };
        let mut line = base;
        while let Some(sign @ ('+' | '-')) = self.peek() {
            self.bump();
            let n = self.number().unwrap_or(1);
            let from = line.unwrap_or(self.cur_line);
            line = Some(if sign == '+' {
                from.saturating_add(n)
            } else {
                from.checked_sub(n).ok_or(ExError::BadRange)?
            });
        }
        Ok(line)
    }

    /// The range before the command.
    fn range(&mut self) -> Result<Written, ExError> {
        if self.peek() == Some('%') {
            self.bump();
            return Ok(Written::All);
        }
        let a = self.address()?;
        if self.peek() != Some(',') {
            return Ok(a.map_or(Written::None, |a| Written::Lines(a, a)));
        }
        self.bump();
        let b = self.address()?;
        Ok(Written::Lines(
            a.unwrap_or(self.cur_line),
            b.unwrap_or(self.cur_line),
        ))
    }
}

/// Whether `name` is `full` cut to at least `min` chars (vim's command
/// abbreviations: `w`, `wri`, `write`).
fn abbrev(name: &str, full: &str, min: usize) -> bool {
    name.len() >= min && full.starts_with(name)
}

/// Parses the `:` line `s` (without the `:`). `cur_line` and `last_line`
/// are the cursor's and the last line (0-based); `marks` the lines of
/// `'<` and `'>`, when a visual selection was made.
pub fn parse(
    s: &str,
    cur_line: usize,
    last_line: usize,
    marks: Option<(usize, usize)>,
) -> Result<ExCommand, ExError> {
    // Vim skips leading blanks and colons.
    let s = s.trim_start_matches(|c: char| c == ':' || c.is_whitespace());
    let typed = s.trim_end();
    let unknown = || ExError::Unknown(typed.to_string());
    let mut p = Parser {
        rest: s,
        cur_line,
        last_line,
        marks,
    };
    let range = p.range()?;
    let rest = p.rest.trim_start();
    let name_len = rest.len()
        - rest
            .trim_start_matches(|c: char| c.is_ascii_alphabetic())
            .len();
    let (name, after) = rest.split_at(name_len);
    if name.is_empty() {
        if !after.trim().is_empty() {
            return Err(unknown());
        }
        // A range alone goes to its last line.
        return match range {
            Written::None => Err(unknown()),
            Written::All => Ok(ExCommand::Goto(last_line.saturating_add(1))),
            Written::Lines(a, b) if a > b => Err(ExError::BadRange),
            Written::Lines(_, b) => Ok(ExCommand::Goto(b.saturating_add(1))),
        };
    }
    if abbrev(name, "substitute", 1) {
        let range = match range {
            Written::None => LineRange::Current,
            Written::All => LineRange::All,
            Written::Lines(a, b) if a > b || b > last_line => return Err(ExError::BadRange),
            Written::Lines(a, b) => LineRange::Lines(a, b),
        };
        return substitute_args(after, range).ok_or_else(unknown)?;
    }
    if range != Written::None {
        return Err(ExError::BadRange);
    }
    let (bang, args) = match after.strip_prefix('!') {
        Some(a) => (true, a.trim()),
        None => (false, after.trim()),
    };
    // A command name runs into its argument only through blanks.
    if !after.is_empty() && !after.starts_with(['!', ' ', '\t']) {
        return Err(unknown());
    }
    let no_args = |cmd: ExCommand| {
        if args.is_empty() {
            Ok(cmd)
        } else {
            Err(unknown())
        }
    };
    if name == "wq" {
        no_args(ExCommand::WriteQuit)
    } else if abbrev(name, "write", 1) {
        Ok(ExCommand::Write {
            path: (!args.is_empty()).then(|| args.to_string()),
        })
    } else if abbrev(name, "quit", 1) {
        no_args(ExCommand::Quit { force: bang })
    } else if abbrev(name, "xit", 1) {
        no_args(ExCommand::WriteQuit)
    } else if abbrev(name, "edit", 1) && !bang {
        if args.is_empty() {
            Err(ExError::ArgumentRequired)
        } else {
            Ok(ExCommand::Edit(args.to_string()))
        }
    } else if abbrev(name, "nohlsearch", 3) && !bang {
        no_args(ExCommand::NoHighlight)
    } else {
        Err(unknown())
    }
}

/// The arguments of `:s` after its name: `{d}pattern{d}replacement{d}flags`
/// (the last delimiter, or the last two, may be left out). Escapes stay
/// as typed: `\{d}` matches (or puts) the delimiter itself. `None` when
/// no delimiter follows the name.
fn substitute_args(after: &str, range: LineRange) -> Option<Result<ExCommand, ExError>> {
    let mut chars = after.chars();
    let d = chars
        .next()
        .filter(|&d| d.is_ascii_punctuation() && !matches!(d, '\\' | '"' | '|'))?;
    let mut fields = vec![String::new()];
    while let Some(c) = chars.next() {
        if fields.len() == 3 {
            fields[2].push(c);
            continue;
        }
        let Some(field) = fields.last_mut() else {
            break;
        };
        match c {
            '\\' => {
                field.push(c);
                if let Some(n) = chars.next() {
                    field.push(n);
                }
            }
            c if c == d => fields.push(String::new()),
            c => field.push(c),
        }
    }
    let mut fields = fields.into_iter();
    let pattern = fields.next().unwrap_or_default();
    let replacement = fields.next().unwrap_or_default();
    let flags = fields.next().unwrap_or_default();
    let flags = flags.trim();
    let mut global = false;
    let mut case_sensitive = None;
    for f in flags.chars() {
        match f {
            'g' => global = true,
            'i' => case_sensitive = Some(false),
            'I' => case_sensitive = Some(true),
            _ => return Some(Err(ExError::BadFlags(flags.to_string()))),
        }
    }
    Some(Ok(ExCommand::Substitute {
        range,
        pattern,
        replacement,
        global,
        case_sensitive,
    }))
}

/// One piece of a replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    Group(usize),
}

/// A replacement (Decision 16) in pieces: `&` and `\0` are the match,
/// `\1`–`\9` its groups, `\r` and `\n` a line break, `\t` a tab; any
/// other escaped char stands for itself (`\&`, `\\`, the delimiter).
fn pieces(replacement: &str) -> Vec<Piece> {
    fn group(text: &mut String, out: &mut Vec<Piece>, g: usize) {
        if !text.is_empty() {
            out.push(Piece::Text(std::mem::take(text)));
        }
        out.push(Piece::Group(g));
    }
    let mut out = Vec::new();
    let mut text = String::new();
    let mut chars = replacement.chars();
    while let Some(c) = chars.next() {
        match c {
            '&' => group(&mut text, &mut out, 0),
            '\\' => match chars.next() {
                Some(d @ '0'..='9') => group(&mut text, &mut out, d as usize - '0' as usize),
                Some('r' | 'n') => text.push('\n'),
                Some('t') => text.push('\t'),
                Some(c) => text.push(c),
                None => text.push('\\'),
            },
            c => text.push(c),
        }
    }
    if !text.is_empty() {
        out.push(Piece::Text(text));
    }
    out
}

/// Appends the replacement `pieces` for match `caps` to `out`.
fn expand(pieces: &[Piece], caps: &Captures<'_>, out: &mut String) {
    for p in pieces {
        match p {
            Piece::Text(t) => out.push_str(t),
            Piece::Group(g) => out.push_str(caps.get(*g).map_or("", |m| m.as_str())),
        }
    }
}

/// `:s` on `buf`: replaces the first match of `q` on each line of `range`
/// (every match with `global`) by `replacement` (Decision 16), matching
/// line by line. Like vim, an empty match at the end of a line counts only
/// when it is the line's first. The lines change in one edit (one undo
/// step); the cursor goes to the start of the line where the last
/// replacement ends. Returns how many replacements were made, on how many
/// lines (`(0, 0)`: nothing matched and nothing changed); `Err` with the
/// reason for an invalid pattern.
pub fn substitute(
    buf: &mut Buffer,
    range: LineRange,
    q: &SearchQuery,
    replacement: &str,
    global: bool,
) -> Result<(usize, usize), String> {
    let re = match search::regex_for(q) {
        Ok(Some(re)) => re,
        Ok(None) => return Ok((0, 0)),
        Err(SearchError::InvalidRegex(msg)) => return Err(msg),
    };
    let last_line = buf.line_count() - 1;
    let (first, last) = match range {
        LineRange::Current => (buf.cursor().line, buf.cursor().line),
        LineRange::All => (0, last_line),
        LineRange::Lines(a, b) => (a.min(last_line), b.min(last_line)),
    };
    let pieces = pieces(replacement);
    let mut out = String::new();
    let (mut count, mut lines) = (0usize, 0usize);
    // Byte offset in `out` where the last replacement ends.
    let mut last_end = 0usize;
    for i in first..=last {
        let line = buf.line(i);
        let mut pos = 0usize;
        let mut on_line = 0usize;
        for caps in re.captures_iter(&line) {
            let Some(m) = caps.get(0) else {
                continue;
            };
            if m.is_empty() && on_line > 0 && (m.start() == line.len() || m.start() == pos) {
                continue;
            }
            out.push_str(&line[pos..m.start()]);
            expand(&pieces, &caps, &mut out);
            last_end = out.len();
            pos = m.end();
            on_line += 1;
            if !global {
                break;
            }
        }
        out.push_str(&line[pos..]);
        if on_line > 0 {
            count += on_line;
            lines += 1;
        }
        if i < last {
            out.push('\n');
        }
    }
    if count == 0 {
        return Ok((0, 0));
    }
    let start = buf.char_index(Pos {
        line: first,
        col: 0,
    });
    let end = buf.char_index(Pos {
        line: last,
        col: buf.line_len(last),
    });
    let line_start = out[..last_end].rfind('\n').map_or(0, |i| i + 1);
    let cursor = start + out[..line_start].chars().count();
    buf.replace_chars(start, end, &out, cursor);
    Ok((count, lines))
}

impl Vim {
    /// Runs the `:` line `text`: the commands on the buffer here (`:{N}`,
    /// `:s`, `:noh`), the others handed to the app as [`VimOutcome::Ex`].
    /// An empty line does nothing; an unparsable one is an error.
    pub(super) fn ex_command(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        text: &str,
    ) -> VimOutcome {
        if text
            .trim_start_matches(|c: char| c == ':' || c.is_whitespace())
            .is_empty()
        {
            return VimOutcome::Handled;
        }
        let last_line = buf.line_count() - 1;
        let marks = self.last_visual.map(|v| {
            let (a, b) = (v.anchor.line.min(last_line), v.cursor.line.min(last_line));
            (a.min(b), a.max(b))
        });
        let cmd = match parse(text, buf.cursor().line, last_line, marks) {
            Ok(cmd) => cmd,
            Err(e) => return VimOutcome::Error(e.message()),
        };
        match cmd {
            ExCommand::Goto(n) => {
                let line = n.saturating_sub(1).min(last_line);
                buf.clear_selection();
                buf.set_cursor(Pos {
                    line,
                    col: first_non_blank(buf, line),
                });
                self.curswant = None;
                clamp_normal(buf);
                VimOutcome::Handled
            }
            ExCommand::NoHighlight => {
                sh.set_highlight(false);
                VimOutcome::Handled
            }
            ExCommand::Substitute {
                range,
                pattern,
                replacement,
                global,
                case_sensitive,
            } => self.ex_substitute(
                sh,
                buf,
                range,
                pattern,
                &replacement,
                global,
                case_sensitive,
            ),
            cmd @ (ExCommand::Write { .. }
            | ExCommand::Quit { .. }
            | ExCommand::WriteQuit
            | ExCommand::Edit(_)) => VimOutcome::Ex(cmd),
        }
    }

    /// `:s`: an empty pattern is the last search; the pattern becomes the
    /// last search, highlighted. One undo step; the cursor on the first
    /// non-blank of the line where the last replacement ends.
    #[allow(clippy::too_many_arguments)]
    fn ex_substitute(
        &mut self,
        sh: &mut VimShared,
        buf: &mut Buffer,
        range: LineRange,
        pattern: String,
        replacement: &str,
        global: bool,
        case_sensitive: Option<bool>,
    ) -> VimOutcome {
        let pattern = if pattern.is_empty() {
            match sh.last_search() {
                Some(last) => last.to_string(),
                None => return VimOutcome::Error(tr(Msg::VimNoPreviousPattern).to_string()),
            }
        } else {
            pattern
        };
        let mut q = to_query(&pattern);
        if let (Some(cs), false) = (case_sensitive, sets_case(&pattern)) {
            q.case_sensitive = cs;
        }
        if let Err(SearchError::InvalidRegex(msg)) = search::regex_for(&q) {
            return VimOutcome::Error(trf(Msg::VimInvalidPattern, &[("msg", &msg)]));
        }
        sh.set_last_search(&pattern);
        let mut res = Ok((0, 0));
        self.change(buf, |buf| {
            res = substitute(buf, range, &q, replacement, global);
        });
        match res {
            Err(msg) => VimOutcome::Error(trf(Msg::VimInvalidPattern, &[("msg", &msg)])),
            Ok((0, _)) => VimOutcome::Error(trf(Msg::VimPatternNotFound, &[("pattern", &pattern)])),
            Ok((n, lines)) => {
                let line = buf.cursor().line;
                buf.set_cursor(Pos {
                    line,
                    col: first_non_blank(buf, line),
                });
                clamp_normal(buf);
                VimOutcome::Info(trf(Msg::VimSubstituted, &[("n", &n), ("lines", &lines)]))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{self, Locale};

    fn sub(range: LineRange, pattern: &str, replacement: &str, global: bool) -> ExCommand {
        ExCommand::Substitute {
            range,
            pattern: pattern.to_string(),
            replacement: replacement.to_string(),
            global,
            case_sensitive: None,
        }
    }

    #[test]
    fn parse_cases() {
        let p = |s: &str| parse(s, 0, 9, None);
        let write = |path: Option<&str>| ExCommand::Write {
            path: path.map(str::to_string),
        };
        assert_eq!(p("w"), Ok(write(None)));
        assert_eq!(p("w foo.sql"), Ok(write(Some("foo.sql"))));
        assert_eq!(p("w! foo.sql"), Ok(write(Some("foo.sql"))));
        assert_eq!(p("w!"), Ok(write(None)));
        assert_eq!(p("write"), Ok(write(None)));
        assert_eq!(p("q"), Ok(ExCommand::Quit { force: false }));
        assert_eq!(p("q!"), Ok(ExCommand::Quit { force: true }));
        assert_eq!(p("quit"), Ok(ExCommand::Quit { force: false }));
        assert_eq!(p("wq"), Ok(ExCommand::WriteQuit));
        assert_eq!(p("x"), Ok(ExCommand::WriteQuit));
        assert_eq!(p("e a.sql"), Ok(ExCommand::Edit("a.sql".into())));
        assert_eq!(p("12"), Ok(ExCommand::Goto(12)));
        assert_eq!(p("$"), Ok(ExCommand::Goto(10)));
        assert_eq!(p(" :3 "), Ok(ExCommand::Goto(3)));
        assert_eq!(p("noh"), Ok(ExCommand::NoHighlight));
        assert_eq!(p("nohlsearch"), Ok(ExCommand::NoHighlight));
        assert_eq!(p("s/a/b/"), Ok(sub(LineRange::Current, "a", "b", false)));
        assert_eq!(p("s/a/b"), Ok(sub(LineRange::Current, "a", "b", false)));
        assert_eq!(p("s/a"), Ok(sub(LineRange::Current, "a", "", false)));
        assert_eq!(p("%s/a/b/g"), Ok(sub(LineRange::All, "a", "b", true)));
        assert_eq!(
            parse("'<,'>s/a/b/gi", 0, 9, Some((1, 3))),
            Ok(ExCommand::Substitute {
                range: LineRange::Lines(1, 3),
                pattern: "a".into(),
                replacement: "b".into(),
                global: true,
                case_sensitive: Some(false),
            })
        );
        assert_eq!(
            p("2,3s#a#b#"),
            Ok(sub(LineRange::Lines(1, 2), "a", "b", false))
        );
        assert_eq!(
            parse(".,$s/a/b/", 4, 9, None),
            Ok(sub(LineRange::Lines(4, 9), "a", "b", false))
        );
        // A count before `:` gives `.,.+N`; escaped delimiters stay escaped.
        assert_eq!(
            parse(".,.+2s/a\\/b/c\\/d/", 4, 9, None),
            Ok(sub(LineRange::Lines(4, 6), "a\\/b", "c\\/d", false))
        );
        assert_eq!(
            p("s/a/b/I").map(|c| matches!(
                c,
                ExCommand::Substitute {
                    case_sensitive: Some(true),
                    ..
                }
            )),
            Ok(true)
        );
        // Errors.
        assert_eq!(p("e"), Err(ExError::ArgumentRequired));
        assert_eq!(p("foo"), Err(ExError::Unknown("foo".into())));
        assert_eq!(p("s/a/b/c"), Err(ExError::BadFlags("c".into())));
        assert_eq!(p("'<,'>s/a/b/"), Err(ExError::NoVisualSelection));
        assert_eq!(p("3,1s/a/b/"), Err(ExError::BadRange));
        assert_eq!(p("1,11s/a/b/"), Err(ExError::BadRange));
        assert_eq!(p(".-1s/a/b/"), Err(ExError::BadRange));
        assert_eq!(p("%w"), Err(ExError::BadRange));
        assert_eq!(p("q foo"), Err(ExError::Unknown("q foo".into())));
        assert_eq!(p("e! a.sql"), Err(ExError::Unknown("e! a.sql".into())));
        assert_eq!(p("s"), Err(ExError::Unknown("s".into())));
        assert_eq!(p("s|a|b|"), Err(ExError::Unknown("s|a|b|".into())));
        assert_eq!(p("wfoo"), Err(ExError::Unknown("wfoo".into())));
    }

    #[test]
    fn error_messages() {
        i18n::init(Locale::PtBr);
        assert_eq!(
            ExError::Unknown("foo".into()).message(),
            trf(Msg::VimUnknownCommand, &[("cmd", &"foo")])
        );
        assert_eq!(ExError::BadRange.message(), tr(Msg::VimBadRange));
        assert_eq!(
            ExError::BadFlags("c".into()).message(),
            trf(Msg::VimBadFlags, &[("flags", &"c")])
        );
    }

    /// Runs `substitute` on `text` over `range` (the cursor at the start);
    /// the text after and the result.
    fn run(
        text: &str,
        range: LineRange,
        pattern: &str,
        replacement: &str,
        global: bool,
    ) -> (String, Result<(usize, usize), String>) {
        let mut buf = Buffer::from_text(text);
        let res = substitute(&mut buf, range, &to_query(pattern), replacement, global);
        (buf.text(), res)
    }

    #[test]
    fn substitute_cases() {
        let all = LineRange::All;
        assert_eq!(
            run("a a\na", all, "a", "b", false),
            ("b a\nb".into(), Ok((2, 2)))
        );
        assert_eq!(
            run("a a\na", all, "a", "b", true),
            ("b b\nb".into(), Ok((3, 2)))
        );
        assert_eq!(
            run("a,b", all, ",", ",\\r", true),
            ("a,\nb".into(), Ok((1, 1)))
        );
        assert_eq!(
            run("foo bar", all, "(\\w+) (\\w+)", "\\2 \\1", false).0,
            "bar foo"
        );
        assert_eq!(run("x", all, "x", "[&]", false).0, "[x]");
        assert_eq!(run("x", all, "x", "\\&\\\\", false).0, "&\\");
        assert_eq!(run("x", all, "y", "z", false), ("x".into(), Ok((0, 0))));
        // Vim's own results (vim 9.1).
        assert_eq!(
            run("a b", all, "(\\w) (\\w)", "\\2\\0\\1&\\&\\\\", false).0,
            "ba baa b&\\"
        );
        assert_eq!(run("a/b", all, "\\/", "#", false).0, "a#b");
        assert_eq!(run("a#b", all, "\\#", "\\/", false).0, "a/b");
        assert_eq!(run("ab", all, "a", "x\\ty", false).0, "x\tyb");
        assert_eq!(run("abc", all, "x*", "-", true).0, "-a-b-c");
        assert_eq!(run("abc", all, "b*", "-", true).0, "-a-c");
        assert_eq!(run("abc", all, "c*", "-", true).0, "-a-b-");
        assert_eq!(run("aaa", all, "a*", "-", true).0, "-");
        assert_eq!(run("", all, "x*", "-", true).0, "-");
        assert_eq!(run("abc\nd", all, "$", "!", true).0, "abc!\nd!");
        assert_eq!(run("a\nb", all, "^", "-- ", false).0, "-- a\n-- b");
        // Only the range's lines; the cursor where the last one ends.
        let mut buf = Buffer::from_text("a\na,b,c\na");
        let res = substitute(
            &mut buf,
            LineRange::Lines(1, 1),
            &to_query(","),
            "\\r",
            true,
        );
        assert_eq!(res, Ok((2, 1)));
        assert_eq!(buf.text(), "a\na\nb\nc\na");
        assert_eq!(buf.cursor(), Pos { line: 3, col: 0 });
        // One undo step.
        assert!(buf.undo());
        assert_eq!(buf.text(), "a\na,b,c\na");
        assert!(!buf.undo());
        // An invalid pattern.
        assert!(run("x", all, "(", "y", false).1.is_err());
    }
}
