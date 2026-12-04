//! The compact layout: break only what does not fit (design §6.6.1, §6.6.2
//! step 3).
//!
//! A statement's [`structure`](super::structure) becomes a Wadler/Oppen
//! document: a flat list of commands ([`Cmd`]) holding every token once, in
//! order, with one separator between two tokens and groups marked around
//! what may break together. Printing decides each group in order, left to
//! right: it stays flat (each separator a space or nothing, by
//! [`Tok::space`]) when it and the text after it up to the next possible
//! break fit in what is left of the line, and breaks otherwise (each of its
//! lines a line break). A group inside a flat group is flat. A group holding
//! a forced break ([`Tok::break_before`]: after a line comment, around a
//! comment alone on its line) always breaks. With no width limit only those
//! break.
//!
//! The groups, by node of the structure:
//!
//! - **statement**: each top-level clause on its own line (always);
//! - **clause**: the head, then a comma list one item per line, one level in
//!   (with the head alone on its line), or anything else after a space;
//! - **condition**: a line before each top-level `AND`/`OR`, one level in
//!   (aligned with the first operand when the condition is all a
//!   parenthesis holds, since it then starts its own line);
//! - **`ON` of a `JOIN`**: on the join's line, or on the next one, one level
//!   in;
//! - **parenthesis** (subquery, call, list): the body on its own lines, one
//!   level in, and the `)` back at the level of the line that opened it; a
//!   subquery's clauses each on a line, a list one item per line. A window
//!   or an ordered aggregate puts its arguments (a list of their own) and
//!   each of its clauses (`PARTITION BY`, `ORDER BY`, the frame,
//!   `SEPARATOR`) on a line, and a clause's list breaks like a top-level
//!   clause's, only when it does not fit. One token inside (`(id)`,
//!   `count(*)`) is not a group: breaking it gains nothing;
//! - **`CASE`**: each `WHEN`/`ELSE` on a line, one level in, `END` back.
//!
//! Levels are relative to the line a group starts on, so a group that opens
//! on a line closes at that line's level. A line comment at the end of a
//! line does not count toward the width (it cannot move), and a comment
//! alone on its line that ends a list item or a clause before a `)` stays at
//! that item's level. Width counts the base indentation,
//! tabs by `tab_width` (to the next tab stop) and wide characters as two
//! columns. A token is never split: a line with nowhere to break stays long.
//!
//! [`Tok::space`]: super::structure::Tok::space
//! [`Tok::break_before`]: super::structure::Tok::break_before

use unicode_width::UnicodeWidthChar;

use super::structure::{Case, Clause, Node, Paren, Statement, Tok};
use super::{FormatOptions, KeywordCase};
use crate::sql::TokenKind;

/// Lays out `stmt`, read from `src`. The result starts at the statement's
/// first token (the caller writes the base indentation before it) and puts
/// the base indentation after every line break it writes.
pub(super) fn render(stmt: &Statement, src: &str, opts: &FormatOptions) -> String {
    let cmds = Builder::build(stmt);
    Printer::new(stmt, src, opts).print(&cmds)
}

/// How a separator between two tokens may break, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Brk {
    /// Between the atoms of an expression: never breaks for width. A forced
    /// break there is a continuation line one level in, or at the level of
    /// the comment alone on its line just before it.
    Space,
    /// Inside a clause head (and its leading comments) and before the `;`:
    /// like [`Brk::Space`], but a forced break stays at the level.
    Same,
    /// A line of the innermost group around it: flat when the group is,
    /// a line break at its level when the group breaks.
    Line,
    /// Always a line break: between the top-level clauses.
    Hard,
}

/// A separator: what goes between the token before it and `next`.
#[derive(Debug, Clone, Copy)]
struct Sep {
    brk: Brk,
    /// The indentation level of the line it starts when it breaks.
    level: usize,
    /// The token after it, whose [`Tok::space`] is the flat form and whose
    /// [`Tok::break_before`] forces a break.
    next: usize,
}

/// A command of the document.
#[derive(Debug, Clone, Copy)]
enum Cmd {
    /// A token, by index into [`Statement::tokens`].
    Text(usize),
    Sep(Sep),
    /// A group starts; `close` is the index of its [`Cmd::Close`], and
    /// `hard` says it holds a forced break.
    Open {
        close: usize,
        hard: bool,
    },
    Close,
    /// A separator that another one replaced.
    Nop,
}

/// Builds the document of a statement by walking its structure in order.
/// The walk visits every token once (structure's invariant), and each gap
/// between two tokens gets exactly one separator: the one of the innermost
/// node that holds both.
struct Builder<'a> {
    toks: &'a [Tok],
    cmds: Vec<Cmd>,
    /// The current indentation level.
    level: usize,
    /// The first token not written yet.
    next: usize,
    /// The separator written since the last token, if any.
    sep_at: Option<usize>,
}

impl<'a> Builder<'a> {
    fn build(stmt: &'a Statement) -> Vec<Cmd> {
        let mut b = Builder {
            toks: &stmt.tokens,
            cmds: Vec::with_capacity(stmt.tokens.len() * 3),
            level: 0,
            next: 0,
            sep_at: None,
        };
        for (k, c) in stmt.clauses.iter().enumerate() {
            if k > 0 {
                b.sep(Brk::Hard);
            }
            b.clause(c);
        }
        for i in stmt.tail.clone() {
            b.sep(Brk::Same);
            b.token(i);
        }
        // A separator with no token after it (only comments were left, and
        // they followed their token) is dropped.
        if let Some(at) = b.sep_at {
            b.cmds[at] = Cmd::Nop;
        }
        b.link();
        b.cmds
    }

    /// Writes the separator before the next token.
    ///
    /// A gap can be asked for twice when a comment went with the token
    /// before it ([`Self::token`]): the separator asked for before the
    /// comment then applies to the gap after it. The strongest one wins. A
    /// group line stays where it was written, in its group; any other
    /// separator moves to the later place, so that a forced break after a
    /// group that ended with such a comment is not counted inside it.
    fn sep(&mut self, brk: Brk) {
        if self.next == 0 || self.next >= self.toks.len() {
            return;
        }
        let mut new = Sep {
            brk,
            level: self.level,
            next: self.next,
        };
        if let Some(at) = self.sep_at {
            if let Cmd::Sep(old) = self.cmds[at] {
                if old.brk == Brk::Line && brk <= Brk::Line {
                    return;
                }
                if old.brk > brk {
                    new = old;
                }
            }
            self.cmds[at] = Cmd::Nop;
        }
        self.sep_at = Some(self.cmds.len());
        self.cmds.push(Cmd::Sep(new));
    }

    /// Writes token `i`, then the comments that were on its line right
    /// after it: they stay after it (design §6.6.2), and the separator of
    /// the gap moves past them. A token already written that way is
    /// skipped.
    fn token(&mut self, i: usize) {
        if i < self.next {
            return;
        }
        self.cmds.push(Cmd::Text(i));
        self.next = i + 1;
        self.sep_at = None;
        while let Some(t) = self.toks.get(self.next) {
            if t.kind != TokenKind::Comment || t.newline_before {
                break;
            }
            self.cmds.push(Cmd::Sep(Sep {
                brk: Brk::Space,
                level: self.level,
                next: self.next,
            }));
            self.cmds.push(Cmd::Text(self.next));
            self.next += 1;
        }
    }

    fn open(&mut self) {
        self.cmds.push(Cmd::Open {
            close: 0,
            hard: false,
        });
    }

    fn close(&mut self) {
        self.cmds.push(Cmd::Close);
    }

    /// A clause: its leading comments and head, then its body. A comma list
    /// after a head breaks one item per line, one level in.
    fn clause(&mut self, c: &Clause) {
        let head_end = c.head.end.max(c.start);
        for i in c.start..head_end {
            if i > c.start {
                self.sep(Brk::Same);
            }
            self.token(i);
        }
        let headed = head_end > c.start;
        match c.body.as_slice() {
            [Node::List(items)] if headed => {
                self.open();
                self.level += 1;
                self.sep(Brk::Line);
                self.items(items);
                self.level -= 1;
                self.close();
            }
            body => self.seq(body, headed),
        }
    }

    /// Nodes one after the other, a space between them (`lead`: and before
    /// the first). A nested clause (the `ON` of a `JOIN`) brings its own
    /// line. Comments alone on their lines that end the nodes (before a
    /// `)`, say) stay at the level of what they end, not one level in.
    fn seq(&mut self, nodes: &[Node], lead: bool) {
        for (k, n) in nodes.iter().enumerate() {
            if (k > 0 || lead) && !matches!(n, Node::Clause(_)) {
                let brk = if self.trailing_own_line(&nodes[k..]) {
                    Brk::Same
                } else {
                    Brk::Space
                };
                self.sep(brk);
            }
            self.node(n);
        }
    }

    /// `nodes` are comments only, the first one alone on its line.
    fn trailing_own_line(&self, nodes: &[Node]) -> bool {
        let comment =
            |n: &Node| matches!(n, Node::Token(i) if self.toks[*i].kind == TokenKind::Comment);
        matches!(nodes.first(), Some(Node::Token(i)) if self.toks[*i].own_line)
            && nodes.iter().all(comment)
    }

    fn node(&mut self, n: &Node) {
        match n {
            Node::Token(i) => self.token(*i),
            Node::Clause(c) => {
                // The `ON` of a `JOIN`: on the join's line or the next.
                self.open();
                self.level += 1;
                self.sep(Brk::Line);
                self.clause(c);
                self.level -= 1;
                self.close();
            }
            Node::List(items) => {
                self.open();
                self.items(items);
                self.close();
            }
            Node::Condition(parts) => self.condition(parts, true),
            Node::Paren(p) => self.paren(p),
            Node::Case(c) => self.case(c),
        }
    }

    /// The items of a list, a line of the current group between them (each
    /// item but the last ends with its comma).
    fn items(&mut self, items: &[Vec<Node>]) {
        for (k, item) in items.iter().enumerate() {
            if k > 0 {
                self.sep(Brk::Line);
            }
            self.seq(item, false);
        }
    }

    /// A condition: a line before each `AND`/`OR`, one level in when
    /// `indent` (it follows something on its line), else at the level of
    /// its first operand.
    fn condition(&mut self, parts: &[Vec<Node>], indent: bool) {
        self.open();
        let indent = indent && parts.len() > 1;
        if indent {
            self.level += 1;
        }
        for (k, part) in parts.iter().enumerate() {
            if k > 0 {
                self.sep(Brk::Line);
            }
            if k == 0 && indent {
                // The first operand stays on the line it starts on: its
                // groups close at that line's level.
                self.level -= 1;
                self.seq(part, false);
                self.level += 1;
            } else {
                self.seq(part, false);
            }
        }
        if indent {
            self.level -= 1;
        }
        self.close();
    }

    /// A parenthesis group: the body on its own lines one level in, the
    /// closer back at the opener's level.
    fn paren(&mut self, p: &Paren) {
        if matches!(p.body.as_slice(), [] | [Node::Token(_)]) {
            // Nothing worth breaking: `()`, `(id)`, `count(*)`.
            self.token(p.open);
            self.seq(&p.body, true);
            if let Some(c) = p.close {
                self.sep(Brk::Space);
                self.token(c);
            }
            return;
        }
        self.open();
        self.token(p.open);
        self.level += 1;
        match (p.kind, p.body.as_slice()) {
            // A subquery's clauses, or a window's or an aggregate's
            // (`PARTITION BY`, `ORDER BY`, a frame, `SEPARATOR`, after the
            // arguments): each on a line, so a list inside one is that
            // clause's, never the call's arguments.
            (_, body @ [Node::Clause(_), ..]) => {
                for n in body {
                    self.sep(Brk::Line);
                    match n {
                        Node::Clause(c) => self.clause(c),
                        n => self.node(n),
                    }
                }
            }
            (_, [Node::List(items)]) => {
                self.sep(Brk::Line);
                self.items(items);
            }
            (_, [Node::Condition(parts)]) => {
                self.sep(Brk::Line);
                self.condition(parts, false);
            }
            (_, body) => {
                self.sep(Brk::Line);
                self.seq(body, false);
            }
        }
        self.level -= 1;
        if let Some(c) = p.close {
            self.sep(Brk::Line);
            self.token(c);
        }
        self.close();
    }

    /// `CASE [operand]`, each arm on a line one level in, `END` back.
    fn case(&mut self, c: &Case) {
        self.open();
        self.token(c.case);
        self.seq(&c.operand, true);
        self.level += 1;
        for arm in &c.arms {
            self.sep(Brk::Line);
            self.seq(arm, false);
        }
        self.level -= 1;
        self.sep(Brk::Line);
        self.token(c.end);
        self.close();
    }

    /// Links each [`Cmd::Open`] to its [`Cmd::Close`] and marks the groups
    /// that hold a forced break (and so every group around them).
    fn link(&mut self) {
        let mut stack: Vec<usize> = Vec::new();
        for k in 0..self.cmds.len() {
            match self.cmds[k] {
                Cmd::Open { .. } => stack.push(k),
                Cmd::Close => {
                    let Some(o) = stack.pop() else { continue };
                    let hard = matches!(self.cmds[o], Cmd::Open { hard: true, .. });
                    self.cmds[o] = Cmd::Open { close: k, hard };
                    if hard {
                        self.mark_hard(stack.last().copied());
                    }
                }
                Cmd::Sep(s) if s.brk == Brk::Hard || self.toks[s.next].break_before => {
                    self.mark_hard(stack.last().copied());
                }
                _ => {}
            }
        }
    }

    fn mark_hard(&mut self, open: Option<usize>) {
        if let Some(o) = open {
            if let Cmd::Open { close, .. } = self.cmds[o] {
                self.cmds[o] = Cmd::Open { close, hard: true };
            }
        }
    }
}

/// Prints a document, deciding each group as it comes.
struct Printer<'a> {
    toks: &'a [Tok],
    src: &'a str,
    opts: &'a FormatOptions,
    /// One indentation level.
    unit: String,
    tab: usize,
    /// Each token's width when it holds no tab and no line break.
    widths: Vec<Option<usize>>,
    out: String,
    /// The display column the output is at.
    col: usize,
    /// The indentation level of the current line.
    line_level: usize,
    /// The last token written was a comment alone on its line.
    after_own_line: bool,
}

impl<'a> Printer<'a> {
    fn new(stmt: &'a Statement, src: &'a str, opts: &'a FormatOptions) -> Self {
        let widths = stmt
            .tokens
            .iter()
            .map(|t| {
                let text = &src[t.start..t.end];
                (!text.contains(['\t', '\n'])).then(|| text.chars().map(char_width).sum())
            })
            .collect();
        let len = match (stmt.tokens.first(), stmt.tokens.last()) {
            (Some(a), Some(b)) => b.end - a.start,
            _ => 0,
        };
        let tab = opts.indent.tab_width.max(1);
        Printer {
            toks: &stmt.tokens,
            src,
            opts,
            unit: opts.indent.unit(),
            tab,
            widths,
            out: String::with_capacity(len + len / 2),
            col: advance(0, &opts.base_indent, tab),
            line_level: 0,
            after_own_line: false,
        }
    }

    fn print(mut self, cmds: &[Cmd]) -> String {
        // Whether each open group is broken.
        let mut broken: Vec<bool> = Vec::new();
        for (k, cmd) in cmds.iter().enumerate() {
            match *cmd {
                Cmd::Open { close, hard } => {
                    let outer = broken.last().copied().unwrap_or(true);
                    broken.push(outer && (hard || !self.fits(cmds, k, close)));
                }
                Cmd::Close => {
                    broken.pop();
                }
                Cmd::Nop => {}
                Cmd::Sep(s) => {
                    let next = &self.toks[s.next];
                    let breaks = match s.brk {
                        Brk::Hard => true,
                        Brk::Line => next.break_before || broken.last().copied().unwrap_or(true),
                        Brk::Space | Brk::Same => next.break_before,
                    };
                    if breaks {
                        let level = match s.brk {
                            Brk::Space if self.after_own_line => self.line_level,
                            Brk::Space => s.level + 1,
                            _ => s.level,
                        };
                        self.newline(level);
                    } else if next.space {
                        self.out.push(' ');
                        self.col += 1;
                    }
                }
                Cmd::Text(i) => self.text(i),
            }
        }
        self.out
    }

    /// Whether the group opened at `open` (closed at `close`) fits flat:
    /// it and the text after it up to the next place a line may break stay
    /// within the width, on each line they span (a token may hold line
    /// breaks; the lines inside it are its own). A line comment does not
    /// count: it ends the line wherever it starts.
    fn fits(&self, cmds: &[Cmd], open: usize, close: usize) -> bool {
        let Some(max) = self.opts.max_line_length else {
            return true;
        };
        let mut col = self.col;
        for (j, cmd) in cmds.iter().enumerate().skip(open + 1) {
            match *cmd {
                // A line comment ends the line and may run past the width
                // (it cannot move): what came before it fits.
                Cmd::Text(i) if self.toks[i].line_comment => return true,
                Cmd::Text(i) => match self.widths[i] {
                    Some(w) => col += w,
                    None => {
                        let t = &self.toks[i];
                        let text = &self.src[t.start..t.end];
                        if let Some((first, _)) = text.split_once('\n') {
                            if advance(col, first, self.tab) > max {
                                return false;
                            }
                        }
                        col = advance(col, text, self.tab);
                    }
                },
                Cmd::Sep(s) => {
                    let next = &self.toks[s.next];
                    if j > close && (s.brk >= Brk::Line || next.break_before) {
                        return true;
                    }
                    if next.space {
                        col += 1;
                    }
                }
                Cmd::Open { .. } | Cmd::Close | Cmd::Nop => {}
            }
            if col > max {
                return false;
            }
        }
        true
    }

    fn newline(&mut self, level: usize) {
        self.out.push('\n');
        self.out.push_str(&self.opts.base_indent);
        for _ in 0..level {
            self.out.push_str(&self.unit);
        }
        let start = self.out.rfind('\n').map_or(0, |p| p + 1);
        self.col = advance(0, &self.out[start..], self.tab);
        self.line_level = level;
    }

    fn text(&mut self, i: usize) {
        let t = &self.toks[i];
        let text = &self.src[t.start..t.end];
        match (t.recase, self.opts.keyword_case) {
            (true, KeywordCase::Upper) => self
                .out
                .extend(text.chars().map(|c| c.to_ascii_uppercase())),
            (true, KeywordCase::Lower) => self
                .out
                .extend(text.chars().map(|c| c.to_ascii_lowercase())),
            _ => self.out.push_str(text),
        }
        self.col = match self.widths[i] {
            Some(w) => self.col + w,
            None => advance(self.col, text, self.tab),
        };
        self.after_own_line = t.own_line;
    }
}

/// The display width of a character other than a tab or line break: wide
/// (CJK) characters take two columns, control characters none.
fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// The display column after writing `text` at column `col`: a tab runs to
/// the next multiple of `tab`, a line break starts over at 0.
fn advance(col: usize, text: &str, tab: usize) -> usize {
    text.chars().fold(col, |at, c| match c {
        '\n' => 0,
        '\t' => at + tab - at % tab,
        c => at + char_width(c),
    })
}

#[cfg(test)]
mod tests {
    use crate::format::{format, guard, FormatOptions, Indent};
    use crate::sql::Dialect;

    /// Options with `width` and four spaces per level.
    fn opts(width: Option<usize>) -> FormatOptions {
        FormatOptions {
            max_line_length: width,
            ..FormatOptions::default()
        }
    }

    /// Formats PostgreSQL `src`, checking that the guard accepts the result
    /// and that formatting it again changes nothing.
    fn fmt(src: &str, o: &FormatOptions) -> String {
        fmt_in(Dialect::Postgres, src, o)
    }

    /// [`fmt`] in `dialect`.
    fn fmt_in(dialect: Dialect, src: &str, o: &FormatOptions) -> String {
        let out = format(src, dialect, o);
        assert_eq!(out.skipped, 0, "refused or unsupported: {src:?}");
        assert!(guard::verify(src, &out.text, dialect), "{src:?}");
        let again = format(&out.text, dialect, o);
        assert_eq!(again.text, out.text, "not idempotent: {src:?}");
        out.text
    }

    /// `want` with each leading group of four spaces turned into a tab.
    fn tabbed(want: &str) -> String {
        want.split('\n')
            .map(|line| {
                let rest = line.trim_start_matches("    ");
                let levels = (line.len() - rest.len()) / 4;
                format!("{}{rest}", "\t".repeat(levels))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The table check: `src` at `width` gives `want` with four spaces per
    /// level, and the same lines with tabs (a tab as wide as four spaces).
    fn check(src: &str, width: Option<usize>, want: &str) {
        check_in(Dialect::Postgres, src, width, want);
    }

    /// [`check`] in `dialect`.
    fn check_in(dialect: Dialect, src: &str, width: Option<usize>, want: &str) {
        assert_eq!(
            fmt_in(dialect, src, &opts(width)),
            want,
            "spaces, width {width:?}"
        );
        let tabs = FormatOptions {
            indent: Indent {
                tabs: true,
                size: 4,
                tab_width: 4,
            },
            ..opts(width)
        };
        assert_eq!(
            fmt_in(dialect, src, &tabs),
            tabbed(want),
            "tabs, width {width:?}"
        );
    }

    /// The example of design §6.6.1, at the default width and narrower.
    #[test]
    fn compact_fits() {
        let src = "select o.id, c.name, sum(i.total) as total from orders o \
                   join customers c on c.id = o.customer_id \
                   where o.status = 'paid' and o.created_at > now() - interval '7 days' \
                   group by o.id, c.name order by total desc;";
        check(
            src,
            Some(120),
            "SELECT o.id, c.name, sum(i.total) AS total\n\
             FROM orders o\n\
             JOIN customers c ON c.id = o.customer_id\n\
             WHERE o.status = 'paid' AND o.created_at > now() - interval '7 days'\n\
             GROUP BY o.id, c.name\n\
             ORDER BY total DESC;",
        );
        // Lines that fit exactly stay whole.
        check(
            "select o.id, c.name from orders o join customers c on c.id = o.customer_id",
            Some(40),
            "SELECT o.id, c.name\nFROM orders o\nJOIN customers c ON c.id = o.customer_id",
        );
    }

    #[test]
    fn select_list_breaks_one_per_line() {
        check(
            "select o.id, c.name, sum(i.total) as total from orders o",
            Some(40),
            "SELECT\n    o.id,\n    c.name,\n    sum(i.total) AS total\nFROM orders o",
        );
        // 42 columns flat: one over.
        check(
            "select o.id, c.name, sum(i.total) as total",
            Some(41),
            "SELECT\n    o.id,\n    c.name,\n    sum(i.total) AS total",
        );
        check(
            "select o.id, c.name, sum(i.total) as total",
            Some(42),
            "SELECT o.id, c.name, sum(i.total) AS total",
        );
        // Every list clause follows the same rule.
        check(
            "select a from t group by customer_id, order_date, status order by customer_id, total desc",
            Some(39),
            "SELECT a\nFROM t\nGROUP BY\n    customer_id,\n    order_date,\n    status\n\
             ORDER BY customer_id, total DESC",
        );
    }

    #[test]
    fn conditions_break_before_and_or() {
        check(
            "select a from t where a = 1 and (b = 2 or c = 3) and d = 4 or e = 5",
            Some(40),
            "SELECT a\nFROM t\nWHERE a = 1\n    AND (b = 2 OR c = 3)\n    AND d = 4\n    OR e = 5",
        );
        // The AND of BETWEEN is not a break.
        check(
            "select a from t where a between 1 and 2 and bbbbbbbbbbbbbbbbbbbbbb = 1",
            Some(40),
            "SELECT a\nFROM t\nWHERE a BETWEEN 1 AND 2\n    AND bbbbbbbbbbbbbbbbbbbbbb = 1",
        );
        // A group that does not fit opens a block; inside it the condition
        // fits on its line, or breaks before its own AND/OR, aligned.
        check(
            "select a from t where a = 1 and (bbbbbbbbbb = 2 or cccccccccc = 3)",
            Some(40),
            "SELECT a\nFROM t\nWHERE a = 1\n    AND (\n        bbbbbbbbbb = 2 OR cccccccccc = 3\n    )",
        );
        check(
            "select a from t where a = 1 and (bbbbbbbbbbbb = 2 or cccccccccccc = 3)",
            Some(40),
            "SELECT a\nFROM t\nWHERE a = 1\n    AND (\n        bbbbbbbbbbbb = 2\n        \
             OR cccccccccccc = 3\n    )",
        );
        // HAVING too.
        check(
            "select a from t group by a having count(*) > 1 and sum(total) > 1000",
            Some(30),
            "SELECT a\nFROM t\nGROUP BY a\nHAVING count(*) > 1\n    AND sum(total) > 1000",
        );
    }

    #[test]
    fn join_on_moves_down() {
        check(
            "select a from orders o join customers c on c.id = o.customer_id",
            Some(30),
            "SELECT a\nFROM orders o\nJOIN customers c\n    ON c.id = o.customer_id",
        );
        check(
            "select a from orders o left join customers c on c.id = o.customer_id \
             and c.kind = o.kind",
            Some(30),
            "SELECT a\nFROM orders o\nLEFT JOIN customers c\n    ON c.id = o.customer_id\n        \
             AND c.kind = o.kind",
        );
        check(
            "select a from orders o join customers c using (id)",
            Some(20),
            "SELECT a\nFROM orders o\nJOIN customers c USING (id)",
        );
    }

    #[test]
    fn subquery_block() {
        check(
            "select * from orders where customer_id in (select id from customers where country = 'BR')",
            Some(40),
            "SELECT *\nFROM orders\nWHERE customer_id IN (\n    SELECT id\n    FROM customers\n    \
             WHERE country = 'BR'\n)",
        );
        // One that fits stays inline.
        check(
            "select * from orders where customer_id in (select id from c)",
            Some(40),
            "SELECT *\nFROM orders\nWHERE customer_id IN (SELECT id FROM c)",
        );
        // In FROM, and nested: each `)` back at the level of its opener.
        check(
            "select s.a from (select a from t where b = 1 and c = 2) s",
            Some(40),
            "SELECT s.a\nFROM (\n    SELECT a\n    FROM t\n    WHERE b = 1 AND c = 2\n) s",
        );
        check(
            "select a from t where exists (select 1 from u where u.id = t.id and u.x in \
             (select x from v where v.kind = 'z'))",
            Some(40),
            "SELECT a\nFROM t\nWHERE EXISTS (\n    SELECT 1\n    FROM u\n    WHERE u.id = t.id\n        \
             AND u.x IN (\n            SELECT x\n            FROM v\n            \
             WHERE v.kind = 'z'\n        )\n)",
        );
    }

    #[test]
    fn function_and_in_lists() {
        check(
            "select coalesce(first_name, last_name, nickname) from t",
            Some(30),
            "SELECT coalesce(\n    first_name,\n    last_name,\n    nickname\n)\nFROM t",
        );
        check(
            "select a from t where a in (1000, 2000, 3000, 4000, 5000)",
            Some(30),
            "SELECT a\nFROM t\nWHERE a IN (\n    1000,\n    2000,\n    3000,\n    4000,\n    5000\n)",
        );
        check("select f(a, b) from t", Some(30), "SELECT f(a, b)\nFROM t");
        // In a broken list, a call that still does not fit breaks too.
        check(
            "select a, b, sum(price * quantity) as total from t",
            Some(30),
            "SELECT\n    a,\n    b,\n    sum(\n        price * quantity\n    ) AS total\nFROM t",
        );
        // A group with one token inside has nothing to break.
        check(
            "select aaaaaaaaaaaaaaaaaaaa + count(*) from t",
            Some(20),
            "SELECT aaaaaaaaaaaaaaaaaaaa + count(*)\nFROM t",
        );
    }

    #[test]
    fn case_breaks() {
        check(
            "select id, case when status = 'paid' then 1 else 0 end as paid from t",
            Some(40),
            "SELECT\n    id,\n    CASE\n        WHEN status = 'paid' THEN 1\n        ELSE 0\n    \
             END AS paid\nFROM t",
        );
        check(
            "select case kind when 1 then 'one' else 'many' end from t",
            Some(40),
            "SELECT CASE kind\n    WHEN 1 THEN 'one'\n    ELSE 'many'\nEND\nFROM t",
        );
        check(
            "select case when a then 1 else 0 end from t",
            Some(40),
            "SELECT CASE WHEN a THEN 1 ELSE 0 END\nFROM t",
        );
        // A long WHEN condition breaks before its AND, one level in.
        check(
            "select case when status = 'paid' and total > 100 then 1 end from t",
            Some(30),
            "SELECT CASE\n    WHEN status = 'paid'\n        AND total > 100 THEN 1\nEND\nFROM t",
        );
    }

    #[test]
    fn values_tuples() {
        check(
            "insert into t (a, b) values (1, 'one'), (2, 'two'), (3, 'three')",
            Some(30),
            "INSERT INTO t (a, b)\nVALUES\n    (1, 'one'),\n    (2, 'two'),\n    (3, 'three')",
        );
        check(
            "insert into t values (1, 2), (3, 4)",
            Some(30),
            "INSERT INTO t\nVALUES (1, 2), (3, 4)",
        );
        check(
            "values (1, 'one'), (2, 'two'), (3, 'three')",
            Some(30),
            "VALUES\n    (1, 'one'),\n    (2, 'two'),\n    (3, 'three')",
        );
    }

    #[test]
    fn create_table_columns() {
        check(
            "create table orders (id integer primary key, customer_id integer not null, \
             total decimal(10, 2) default 0)",
            Some(40),
            "CREATE TABLE orders (\n    id integer PRIMARY KEY,\n    customer_id integer NOT NULL,\n    \
             total decimal(10, 2) DEFAULT 0\n)",
        );
        check(
            "create table t (id integer primary key, name text)",
            Some(60),
            "CREATE TABLE t (id integer PRIMARY KEY, name text)",
        );
        // The rest of the DDL stays on its line: `(id)` has nothing to break.
        check(
            "create table t (customer_id integer not null references customers (id))",
            Some(40),
            "CREATE TABLE t (\n    customer_id integer NOT NULL REFERENCES customers (id)\n)",
        );
        check(
            "create index orders_customer on orders (customer_id)",
            Some(40),
            "CREATE INDEX orders_customer ON orders (customer_id)",
        );
        check(
            "create view paid as select id, total from orders where status = 'paid'",
            Some(40),
            "CREATE VIEW paid AS\nSELECT id, total\nFROM orders\nWHERE status = 'paid'",
        );
    }

    #[test]
    fn insert_select_update_delete() {
        check(
            "insert into archive (id, total) select id, total from orders where status = 'closed'",
            Some(40),
            "INSERT INTO archive (id, total)\nSELECT id, total\nFROM orders\nWHERE status = 'closed'",
        );
        check(
            "insert into archive (order_id, customer_id, total_amount) values (1, 2, 3)",
            Some(40),
            "INSERT INTO archive (\n    order_id,\n    customer_id,\n    total_amount\n)\n\
             VALUES (1, 2, 3)",
        );
        check(
            "update orders set status = 'shipped', shipped_at = now() where id = 1",
            Some(40),
            "UPDATE orders\nSET\n    status = 'shipped',\n    shipped_at = now()\nWHERE id = 1",
        );
        check(
            "delete from orders where created_at < now() - interval '1 year' and status = 'closed'",
            Some(40),
            "DELETE FROM orders\nWHERE created_at < now() - interval '1 year'\n    \
             AND status = 'closed'",
        );
        check(
            "insert into t (a) values (1) on conflict (a) do update set a = excluded.a, \
             b = excluded.b returning id, a, b",
            Some(30),
            "INSERT INTO t (a)\nVALUES (1)\nON CONFLICT (a) DO UPDATE\nSET\n    a = excluded.a,\n    \
             b = excluded.b\nRETURNING id, a, b",
        );
    }

    #[test]
    fn cte_and_union() {
        check(
            "with big as (select customer_id, sum(total) as s from orders group by customer_id) \
             select c.name, big.s from customers c join big on big.customer_id = c.id \
             union all select 'none', 0",
            Some(40),
            "WITH big AS (\n    SELECT customer_id, sum(total) AS s\n    FROM orders\n    \
             GROUP BY customer_id\n)\nSELECT c.name, big.s\nFROM customers c\n\
             JOIN big ON big.customer_id = c.id\nUNION ALL\nSELECT 'none', 0",
        );
        check(
            "with a as (select 1), b as (select 2) select * from a, b",
            Some(40),
            "WITH a AS (SELECT 1), b AS (SELECT 2)\nSELECT *\nFROM a, b",
        );
        check(
            "with first_cte as (select 1), second_cte as (select 2) select * from first_cte",
            Some(40),
            "WITH\n    first_cte AS (SELECT 1),\n    second_cte AS (SELECT 2)\nSELECT *\nFROM first_cte",
        );
        check(
            "(select a from t) union (select b from u)",
            Some(40),
            "(SELECT a FROM t)\nUNION (SELECT b FROM u)",
        );
    }

    #[test]
    fn width_counts_tabs_and_cjk() {
        // `名前名前名前` is 12 columns wide: 24 in all.
        check(
            "select 名前名前名前, abc from t",
            Some(24),
            "SELECT 名前名前名前, abc\nFROM t",
        );
        check(
            "select 名前名前名前, abc from t",
            Some(23),
            "SELECT\n    名前名前名前,\n    abc\nFROM t",
        );
        // With tabs of 8 columns, the inner line is 44 wide: over 40. With
        // four spaces it is 40 and fits.
        let src = "select a from t where x in (select bbbbbbbbbbbbbbbbbbbbbbbbbb, c from u)";
        assert_eq!(
            fmt(src, &opts(Some(40))),
            "SELECT a\nFROM t\nWHERE x IN (\n    SELECT bbbbbbbbbbbbbbbbbbbbbbbbbb, c\n    FROM u\n)"
        );
        let tabs = FormatOptions {
            indent: Indent {
                tabs: true,
                size: 8,
                tab_width: 8,
            },
            ..opts(Some(40))
        };
        assert_eq!(
            fmt(src, &tabs),
            "SELECT a\nFROM t\nWHERE x IN (\n\tSELECT\n\t\tbbbbbbbbbbbbbbbbbbbbbbbbbb,\n\t\tc\n\tFROM u\n)"
        );
        // The base indentation counts too, tabs included.
        let based = FormatOptions {
            base_indent: "\t".into(),
            ..tabs
        };
        assert_eq!(
            fmt("select abcdefghijklmnopqrstuvwxyz, abc", &based),
            "\tSELECT\n\t\tabcdefghijklmnopqrstuvwxyz,\n\t\tabc"
        );
        assert_eq!(
            fmt("select abcdefghijklmnopqrstuvwxyz, abc", &opts(Some(40))),
            "SELECT abcdefghijklmnopqrstuvwxyz, abc"
        );
    }

    #[test]
    fn line_comment_forces_break() {
        check(
            "select a, -- the id\n b from t",
            Some(120),
            "SELECT\n    a, -- the id\n    b\nFROM t",
        );
        check(
            "select f(a, -- first\n b) from t",
            Some(120),
            "SELECT f(\n    a, -- first\n    b\n)\nFROM t",
        );
        check(
            "select a from t where a = 1 -- one\n and b = 2",
            Some(120),
            "SELECT a\nFROM t\nWHERE a = 1 -- one\n    AND b = 2",
        );
        // A comment that ends the group: the clause break after it is enough.
        check(
            "select a, b -- end\nfrom t",
            Some(120),
            "SELECT a, b -- end\nFROM t",
        );
        // Alone on its line, at the level of the line it is on.
        check(
            "select a,\n-- note\nb from t where x in (select 1\n-- inner\nfrom u)",
            Some(120),
            "SELECT\n    a,\n    -- note\n    b\nFROM t\nWHERE x IN (\n    SELECT 1\n    -- inner\n    \
             FROM u\n)",
        );
        // Even with no width limit.
        check(
            "select a, -- the id\n b from t",
            None,
            "SELECT\n    a, -- the id\n    b\nFROM t",
        );
    }

    #[test]
    fn no_limit() {
        let long = "select customer_identifier, order_identifier, sum(line_total) as total, \
                    count(distinct product_identifier) as products from orders o \
                    join customers c on c.id = o.customer_id and c.region = o.region \
                    where o.status in (select status from statuses where kind = 'open') \
                    and o.total > 100";
        check(
            long,
            None,
            "SELECT customer_identifier, order_identifier, sum(line_total) AS total, \
             count(DISTINCT product_identifier) AS products\n\
             FROM orders o\n\
             JOIN customers c ON c.id = o.customer_id AND c.region = o.region\n\
             WHERE o.status IN (SELECT status FROM statuses WHERE kind = 'open') AND o.total > 100",
        );
    }

    #[test]
    fn window_and_aggregate_clauses() {
        // A window that fits stays whole; one that does not puts each of
        // its clauses on a line, and their commas are not arguments.
        let src = "select sum(x) over (partition by a, b order by c) from t";
        for width in [120, 80] {
            check(
                src,
                Some(width),
                "SELECT sum(x) OVER (PARTITION BY a, b ORDER BY c)\nFROM t",
            );
        }
        check(
            src,
            Some(40),
            "SELECT sum(x) OVER (\n    PARTITION BY a, b\n    ORDER BY c\n)\nFROM t",
        );
        let src = "select sum(amount) over (partition by customer_id, region order by paid_at \
                   rows between unbounded preceding and current row) as running_total_for_customer \
                   from payments";
        for width in [120, 80, 40] {
            check(
                src,
                Some(width),
                "SELECT sum(amount) OVER (\n    PARTITION BY customer_id, region\n    \
                 ORDER BY paid_at\n    ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW\n\
                 ) AS running_total_for_customer\nFROM payments",
            );
        }
        // An ordered aggregate: the arguments stay a list, the ORDER BY is
        // a clause with its own list.
        let src = "select customer_id, string_agg(product_name, ', ' order by purchased_at desc, \
                   product_name) as products from purchases group by customer_id";
        check(
            src,
            Some(120),
            "SELECT customer_id, string_agg(product_name, ', ' ORDER BY purchased_at DESC, \
             product_name) AS products\nFROM purchases\nGROUP BY customer_id",
        );
        check(
            src,
            Some(80),
            "SELECT\n    customer_id,\n    string_agg(\n        product_name, ', '\n        \
             ORDER BY purchased_at DESC, product_name\n    ) AS products\nFROM purchases\n\
             GROUP BY customer_id",
        );
        check(
            src,
            Some(40),
            "SELECT\n    customer_id,\n    string_agg(\n        product_name, ', '\n        \
             ORDER BY\n            purchased_at DESC,\n            product_name\n    \
             ) AS products\nFROM purchases\nGROUP BY customer_id",
        );
        let src = "select string_agg(x, ',' order by a, b) from t";
        for width in [120, 80, 40] {
            check(
                src,
                Some(width),
                "SELECT string_agg(x, ',' ORDER BY a, b)\nFROM t",
            );
        }
        check(
            src,
            Some(30),
            "SELECT string_agg(\n    x, ','\n    ORDER BY a, b\n)\nFROM t",
        );
        let src = "select array_agg(name order by created_at desc) as names from t";
        for width in [120, 80] {
            check(
                src,
                Some(width),
                "SELECT array_agg(name ORDER BY created_at DESC) AS names\nFROM t",
            );
        }
        check(
            src,
            Some(40),
            "SELECT array_agg(\n    name\n    ORDER BY created_at DESC\n) AS names\nFROM t",
        );
        // MySQL's GROUP_CONCAT, with its SEPARATOR.
        let src = "select customer_id, group_concat(distinct product_name order by product_name \
                   separator ', ') as products from purchases group by customer_id";
        check_in(
            Dialect::Mysql,
            src,
            Some(120),
            "SELECT customer_id, group_concat(DISTINCT product_name ORDER BY product_name \
             SEPARATOR ', ') AS products\nFROM purchases\nGROUP BY customer_id",
        );
        for width in [80, 40] {
            check_in(
                Dialect::Mysql,
                src,
                Some(width),
                "SELECT\n    customer_id,\n    group_concat(\n        DISTINCT product_name\n        \
                 ORDER BY product_name\n        SEPARATOR ', '\n    ) AS products\n\
                 FROM purchases\nGROUP BY customer_id",
            );
        }
        check_in(
            Dialect::Mysql,
            "select group_concat(x order by y separator ',') from t",
            Some(50),
            "SELECT group_concat(x ORDER BY y SEPARATOR ',')\nFROM t",
        );
        // A named window.
        let src = "select sum(x) over w from t window running as (partition by customer_id \
                   order by paid_at)";
        for width in [120, 80] {
            check(
                src,
                Some(width),
                "SELECT sum(x) OVER w\nFROM t\n\
                 WINDOW running AS (PARTITION BY customer_id ORDER BY paid_at)",
            );
        }
        check(
            src,
            Some(40),
            "SELECT sum(x) OVER w\nFROM t\nWINDOW running AS (\n    PARTITION BY customer_id\n    \
             ORDER BY paid_at\n)",
        );
        check(
            "select sum(x) over w from t window w as (partition by a order by b)",
            Some(40),
            "SELECT sum(x) OVER w\nFROM t\nWINDOW w AS (PARTITION BY a ORDER BY b)",
        );
    }

    #[test]
    fn trailing_comment_does_not_count_for_width() {
        // The IN list fits; only the comment after it runs over.
        check(
            "select a from t where c.国 in ('日本', '中国', '韓国') -- コメント\n and d = 1",
            Some(40),
            "SELECT a\nFROM t\nWHERE c.国 IN ('日本', '中国', '韓国') -- コメント\n    AND d = 1",
        );
        check(
            "select a from t where aaaa = 1 and bbbb = 2 -- a long comment that runs well past \
             the width limit of eighty columns\n",
            Some(80),
            "SELECT a\nFROM t\nWHERE aaaa = 1 AND bbbb = 2 -- a long comment that runs well past \
             the width limit of eighty columns\n",
        );
        check(
            "select first_column, second_column -- a long comment past the width\nfrom t",
            Some(40),
            "SELECT first_column, second_column -- a long comment past the width\nFROM t",
        );
    }

    #[test]
    fn comment_before_closer_at_item_level() {
        check(
            "select f(a, b\n-- c\n) from t",
            Some(120),
            "SELECT f(\n    a,\n    b\n    -- c\n)\nFROM t",
        );
        check(
            "select a from t where x in (select 1 from u\n-- inner\n)",
            Some(120),
            "SELECT a\nFROM t\nWHERE x IN (\n    SELECT 1\n    FROM u\n    -- inner\n)",
        );
        // Inside an expression, a continuation line is still one level in.
        check(
            "select a +\n-- c\nb from t",
            Some(120),
            "SELECT a +\n    -- c\n    b\nFROM t",
        );
    }

    #[test]
    fn comment_after_opener_takes_a_space() {
        check(
            "select f(-- c\na, b) from t",
            Some(120),
            "SELECT f( -- c\n    a,\n    b\n)\nFROM t",
        );
        // A block comment stays glued.
        check(
            "select f(/* c */ a, b) from t",
            Some(120),
            "SELECT f(/* c */ a, b)\nFROM t",
        );
    }

    #[test]
    fn grouping_and_frame_words_are_keywords() {
        check_in(
            Dialect::Mysql,
            "select a, count(*) from t group by a with rollup",
            Some(120),
            "SELECT a, count(*)\nFROM t\nGROUP BY a WITH ROLLUP",
        );
        check(
            "select a, b from t group by grouping sets ((a), (b)), cube (a, b), rollup (a)",
            Some(120),
            "SELECT a, b\nFROM t\nGROUP BY GROUPING SETS ((a), (b)), cube(a, b), rollup(a)",
        );
        check(
            "select sum(x) over (order by y rows between current row and unbounded following) from t",
            Some(120),
            "SELECT sum(x) OVER (ORDER BY y ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING)\n\
             FROM t",
        );
    }
}
