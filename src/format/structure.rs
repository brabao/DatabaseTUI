//! The shallow structure of a statement and the role of each token in it
//! (design §6.6.2, step 2).
//!
//! This is not a parser. [`Statement::parse`] recognizes only what layout
//! needs and leaves everything else as plain tokens ("atoms") that never
//! break:
//!
//! - **per token** ([`Tok`]): whether a space separates it from the token
//!   before it on a line ([`Tok::space`]), whether it must start a line
//!   ([`Tok::break_before`]: after a line comment, around a comment that
//!   was alone on its line, a string continued on the next line), and
//!   whether keyword case applies to it ([`Tok::recase`]: a keyword that is
//!   not in a name position, design §6.6.3, or a word of a keyword phrase,
//!   design M8 §6.9);
//! - **per statement** ([`Statement`]): its top-level clauses
//!   ([`Statement::clauses`]) and the `;` with the comments after it
//!   ([`Statement::tail`]);
//! - **inside a clause** ([`Node`]): comma lists, parenthesis groups (a
//!   subquery, a call's arguments, a plain list or a bracket), conditions
//!   split at their top-level `AND`/`OR`, `CASE` expressions, the `ON` of a
//!   `JOIN` (a nested [`Clause`]), the clauses inside a window or an ordered
//!   aggregate (`PARTITION BY`, `ORDER BY`, a frame, `SEPARATOR`, also
//!   nested [`Clause`]s) and single tokens.
//!
//! # Shape
//!
//! Every node names its tokens by index into [`Statement::tokens`] (the
//! significant tokens, comments included, whitespace dropped). Walking the
//! tree in order, a [`Node::Token`] at a time, the head before the body and
//! the delimiters where they sit, visits every token of
//! `0..tail.start` exactly once, in order (see `Statement::flatten`, used by
//! the tests), so a layout engine can build its document from the tree
//! alone and never lose or reorder a token:
//!
//! ```text
//! Statement { tokens, shape, clauses: [Clause], tail: `;` and its comments }
//! Clause    { kind, start, head: start of the head..end, body: [Node] }
//!             tokens start..head.start are own-line comments before the head
//! Node::Token(i)
//! Node::List(items)         every item but the last ends with its `,` token
//! Node::Condition(parts)    every part but the first starts with its AND/OR
//! Node::Paren { kind, open, body, close }    close is None when unbalanced
//!                           (the body then runs to the end of its range);
//!                           a Subquery's body is Node::Clause items, and
//!                           so is a Call's or List's that holds window or
//!                           aggregate clauses (the arguments before them
//!                           are an Other clause)
//! Node::Case { case, operand, arms, end }    each arm starts with its
//!                           WHEN (… THEN …) or ELSE token
//! Node::Clause(Clause)      the ON of a JOIN, as the last node of its body;
//!                           a subquery's, window's or aggregate's clause
//! ```
//!
//! A layout gives each [`Node`] a flat form (its tokens joined by the
//! [`Tok::space`] rule) and a broken form: a list one item per line, a
//! condition a line before each `AND`/`OR`, a paren group its body indented
//! on its own lines (a subquery's clauses each on a line), a `CASE` one arm
//! per line with `END` back at the `CASE`'s level, the `ON` of a join on the
//! next line, a window's or aggregate's clauses each on a line (their commas
//! a list of their own, not arguments). A [`Tok::break_before`] token always starts a line, so a group
//! holding one is always broken. The compact layout (`layout.rs`) is that
//! reading of the tree.

use std::ops::Range;

use super::phrases;
use crate::sql::keywords::is_reserved;
use crate::sql::{tokenize, Dialect, Token, TokenKind};

/// A significant token of a statement (whitespace dropped, comments kept),
/// with what layout needs to know about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tok {
    /// Lexical category.
    pub kind: TokenKind,
    /// Start byte offset in the source (inclusive).
    pub start: usize,
    /// End byte offset in the source (exclusive).
    pub end: usize,
    /// The source had a line break between this token and the one before
    /// it (true for the statement's first token).
    pub newline_before: bool,
    /// The source had whitespace between this token and the one before it.
    pub ws_before: bool,
    /// On a line, a single space separates this token from the token before
    /// it (otherwise they touch). Only meaningful when both share a line.
    pub space: bool,
    /// This token must start a new line.
    pub break_before: bool,
    /// A keyword in keyword position, or a word of a keyword phrase
    /// (`TIME` of `WITH TIME ZONE`, see `format::phrases`): the keyword case
    /// option applies. Names (identifiers, functions, keywords used as
    /// names, such as a column named `key` in a column list) keep their
    /// case.
    pub recase: bool,
    /// A `--` or `#` comment, which always ends its line.
    pub line_comment: bool,
    /// A comment that was alone on its line, and stays so.
    pub own_line: bool,
}

/// The statements the formatter lays out (design §6.6.2); the others are
/// left exactly as they were.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// `SELECT`, `WITH`, `VALUES` or `TABLE`.
    Query,
    /// `INSERT` or `REPLACE`.
    Insert,
    /// `UPDATE`.
    Update,
    /// `DELETE`.
    Delete,
    /// `CREATE [OR REPLACE] [MATERIALIZED] VIEW`.
    CreateView,
    /// `CREATE [TEMP] TABLE`.
    CreateTable,
    /// `CREATE [UNIQUE] INDEX`.
    CreateIndex,
}

/// What a clause is, by its head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClauseKind {
    /// `WITH [RECURSIVE]`.
    With,
    /// `SELECT [DISTINCT | ALL]` (and MySQL's modifiers, such as
    /// `STRAIGHT_JOIN`).
    Select,
    /// `FROM`.
    From,
    /// Any `JOIN`: `[NATURAL] [LEFT | RIGHT | FULL] [OUTER] | INNER | CROSS`.
    Join,
    /// The `ON` of a `JOIN`, nested as the last node of the join's body.
    On,
    /// `WHERE`.
    Where,
    /// `GROUP BY`.
    GroupBy,
    /// `HAVING`.
    Having,
    /// `WINDOW`.
    Window,
    /// `ORDER BY`, of a query, a window or an aggregate.
    OrderBy,
    /// `LIMIT`.
    Limit,
    /// `OFFSET`.
    Offset,
    /// `FETCH FIRST | NEXT`.
    Fetch,
    /// `UNION`, `INTERSECT` or `EXCEPT`, with `ALL` or `DISTINCT`.
    SetOperation,
    /// `INSERT [modifiers] [INTO]` or `REPLACE [INTO]`.
    Insert,
    /// `VALUES`.
    Values,
    /// `UPDATE`.
    Update,
    /// `SET`.
    Set,
    /// `DELETE [FROM]`.
    Delete,
    /// `USING` of a `DELETE`.
    Using,
    /// `RETURNING`.
    Returning,
    /// `ON CONFLICT`.
    OnConflict,
    /// `ON DUPLICATE KEY UPDATE`.
    OnDuplicateKeyUpdate,
    /// `FOR UPDATE`, `FOR SHARE`, `FOR [NO] KEY …`.
    Locking,
    /// `CREATE … VIEW | TABLE | INDEX`, whose body runs up to the query of
    /// a `… AS SELECT`.
    Create,
    /// `TABLE` (the PostgreSQL statement).
    Table,
    /// `PARTITION BY` of a window.
    PartitionBy,
    /// The frame of a window: `ROWS`, `RANGE` or `GROUPS`, then its bounds.
    Frame,
    /// `SEPARATOR` of MySQL's `GROUP_CONCAT`.
    Separator,
    /// Tokens before any recognized head (in a window or an aggregate:
    /// the window name or the arguments); its head is empty.
    Other,
}

/// A clause: its head keywords, then its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clause {
    /// What the head says.
    pub kind: ClauseKind,
    /// The clause's first token: the head, or an own-line comment right
    /// before it, which belongs with the clause.
    pub start: usize,
    /// The head's tokens (empty for [`ClauseKind::Other`]).
    pub head: Range<usize>,
    /// The rest of the clause.
    pub body: Vec<Node>,
}

/// What a parenthesis group holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParenKind {
    /// A query: the first token inside is `SELECT`, `WITH` or `VALUES`.
    Subquery,
    /// The arguments of a function call (or a type's parameters).
    Call,
    /// Any other `( … )`: a value list, column list or grouping.
    List,
    /// `[ … ]`.
    Bracket,
}

/// A parenthesis group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paren {
    /// What it holds.
    pub kind: ParenKind,
    /// The `(` or `[` token.
    pub open: usize,
    /// What is inside: [`Node::Clause`] items for a subquery, and for a
    /// call or list holding window or aggregate clauses
    /// ([`ClauseKind::PartitionBy`], [`ClauseKind::OrderBy`],
    /// [`ClauseKind::Frame`], [`ClauseKind::Separator`]; the arguments
    /// before them are a [`ClauseKind::Other`] clause).
    pub body: Vec<Node>,
    /// The matching `)` or `]`, or `None` when it is missing.
    pub close: Option<usize>,
}

/// A `CASE … END` expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    /// The `CASE` token.
    pub case: usize,
    /// The operand of a simple `CASE x WHEN …` (empty for a searched one).
    pub operand: Vec<Node>,
    /// Each `WHEN … THEN …` and the `ELSE …`, starting with that token.
    pub arms: Vec<Vec<Node>>,
    /// The `END` token.
    pub end: usize,
}

/// A piece of a statement's structure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    /// One token, which never breaks inside.
    Token(usize),
    /// A nested clause (the `ON` of a `JOIN`, a subquery's clauses, a
    /// window's or an ordered aggregate's clauses).
    Clause(Clause),
    /// Items separated by top-level commas; every item but the last ends
    /// with its `,` token.
    List(Vec<Vec<Node>>),
    /// A parenthesis group.
    Paren(Paren),
    /// Operands separated by top-level `AND`/`OR` (not the `AND` of a
    /// `BETWEEN`); every part but the first starts with its `AND`/`OR`.
    Condition(Vec<Vec<Node>>),
    /// A `CASE` expression.
    Case(Case),
}

/// A statement the formatter supports, with its tokens and structure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// Significant tokens (comments included), in source order.
    pub tokens: Vec<Tok>,
    /// What kind of statement it is.
    pub shape: Shape,
    /// Its top-level clauses, covering the tokens before [`Self::tail`].
    pub clauses: Vec<Clause>,
    /// The `;` and the comments after it on its line (empty without `;`).
    pub tail: Range<usize>,
}

/// Comparison operators and arithmetic that take a space on each side.
const BINARY: &[&str] = &[
    "=", "==", "<>", "!=", "<", ">", "<=", ">=", "<=>", "+", "-", "*", "/", "%", "||",
];

/// The binary operators PostgreSQL splits a sign off: a run of operator
/// characters holding one of `~ ! @ # % ^ & | ` ?` is one operator there
/// (`%-`, `||-` and `!=-` are not `%` then `-`).
const PG_SPLIT_BEFORE_SIGN: &[&str] = &["=", "<", ">", "<=", ">=", "<>", "+", "-", "*", "/"];

/// Words a MySQL `SELECT` may take before its list (`STRAIGHT_JOIN` there
/// is not a join), with `DISTINCT` and `ALL`.
pub(super) const SELECT_MODIFIERS: &[&str] = &[
    "DISTINCT",
    "ALL",
    "DISTINCTROW",
    "HIGH_PRIORITY",
    "STRAIGHT_JOIN",
    "SQL_SMALL_RESULT",
    "SQL_BIG_RESULT",
    "SQL_BUFFER_RESULT",
    "SQL_CACHE",
    "SQL_NO_CACHE",
    "SQL_CALC_FOUND_ROWS",
];

/// Operators that may be unary and are then glued to their operand.
const UNARY: &[&str] = &["-", "+", "~"];

/// Keywords that stay keywords right before `(` (design §6.6.3, plus the
/// clause, constraint and subquery words that are never function names:
/// `WITHIN GROUP (…)`, `AS MATERIALIZED (…)`). `LATERAL`, a name to the
/// lexer, is handled in [`Parser::functions`].
const PAREN_KEYWORDS: &[&str] = &[
    "ALL",
    "AND",
    "AS",
    "BETWEEN",
    "BY",
    "CASE",
    "CAST",
    "CHECK",
    "CONFLICT",
    "DEFAULT",
    "DISTINCT",
    "ELSE",
    "EXCEPT",
    "EXISTS",
    "FILTER",
    "FROM",
    "GROUP",
    "HAVING",
    "IN",
    "INDEX",
    "INTERSECT",
    "IS",
    "JOIN",
    "KEY",
    "LIMIT",
    "MATERIALIZED",
    "NOT",
    "OFFSET",
    "ON",
    "OR",
    "OVER",
    "PARTITION",
    "RETURNING",
    "ROW",
    "SELECT",
    "SET",
    "SETS",
    "THEN",
    "UNION",
    "UNIQUE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
];

/// Keywords after `AS` that are not names.
const AFTER_AS: &[&str] = &["SELECT", "WITH", "VALUES", "TABLE", "NOT", "MATERIALIZED"];

/// Keywords that end an operand (so a `-` after them is binary), and that
/// never name a column ([`Parser::name_keyword`]). The niladic values the
/// lexer lists as keywords are all here; the others (`CURRENT_USER`,
/// `LOCALTIME`, `USER`…) are names to the lexer and keep their case.
const VALUE_KEYWORDS: &[&str] = &[
    "NULL",
    "END",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
];

/// Words before `UPDATE` that make it part of another clause, not a table
/// position (`FOR UPDATE`, `DO UPDATE`, `ON UPDATE`…).
const NOT_UPDATE_STATEMENT: &[&str] = &["FOR", "DO", "KEY", "NO", "ON", "OF"];

/// Keywords that may follow a table of a table list without being its
/// alias (the reserved ones aside): `FOR UPDATE`, `WINDOW`, `FETCH`,
/// MySQL's `PARTITION (p)` and `IGNORE INDEX`, SQLite's `INDEXED BY`.
const TABLE_FOLLOWERS: &[&str] = &["FETCH", "FOR", "IGNORE", "INDEXED", "PARTITION", "WINDOW"];

/// Words that end a table list (`FROM a, b WHERE …`): a `,` after them, at
/// the list's depth, is not followed by a table.
const TABLE_LIST_ENDS: &[&str] = &[
    "DUPLICATE",
    "EXCEPT",
    "FETCH",
    "FOR",
    "GROUP",
    "HAVING",
    "INTERSECT",
    "INTO",
    "LIMIT",
    "OFFSET",
    "ORDER",
    "RETURNING",
    "SELECT",
    "SET",
    "UNION",
    "VALUES",
    "WHERE",
    "WINDOW",
];

/// Words between `INSERT` and `INTO`.
const INSERT_MODIFIERS: &[&str] = &[
    "OR",
    "REPLACE",
    "IGNORE",
    "ABORT",
    "FAIL",
    "ROLLBACK",
    "LOW_PRIORITY",
    "DELAYED",
    "HIGH_PRIORITY",
];

/// Words between `DELETE` and `FROM`.
const DELETE_MODIFIERS: &[&str] = &["LOW_PRIORITY", "QUICK", "IGNORE"];

/// Keywords that may follow a sort key in an `ORDER BY` item.
const SORT_WORDS: &[&str] = &["ASC", "DESC", "NULLS", "FIRST", "LAST"];

/// Keywords that open a constraint or an index in the list of a
/// `CREATE TABLE`, not a column (`KEY` is told apart in
/// [`Parser::column_name`]).
const CONSTRAINT_WORDS: &[&str] = &[
    "CONSTRAINT",
    "PRIMARY",
    "UNIQUE",
    "FOREIGN",
    "CHECK",
    "INDEX",
];

/// Words that may come before `JOIN`.
const JOIN_WORDS: &[&str] = &[
    "NATURAL", "LEFT", "RIGHT", "FULL", "INNER", "CROSS", "OUTER",
];

impl Statement {
    /// Reads a statement from `tokens`, all the tokens of one statement as
    /// [`tokenize`] gives them for `src` (whitespace included, offsets into
    /// `src`), from its first significant token to its last (the `;` and
    /// the comments after it included).
    ///
    /// Returns `None` when the statement is not one the formatter supports
    /// ([`Shape`]), or has no code.
    pub fn parse(src: &str, tokens: &[Token], dialect: Dialect) -> Option<Statement> {
        let toks = significant(src, tokens);
        let lo = toks.first()?.start;
        let hi = toks.last()?.end;
        let mut p = Parser {
            src,
            dialect,
            upper: src[lo..hi].to_ascii_uppercase(),
            lo,
            prev_code: vec![None; toks.len()],
            next_code: vec![None; toks.len()],
            close: vec![None; toks.len()],
            name: vec![false; toks.len()],
            name_pos: vec![false; toks.len()],
            phrase: vec![false; toks.len()],
            target: vec![false; toks.len()],
            func: vec![false; toks.len()],
            unary: vec![false; toks.len()],
            binary: vec![false; toks.len()],
            toks,
        };
        let semi = p.toks.iter().position(|t| t.kind == TokenKind::Semicolon);
        let tail = semi.map_or(p.toks.len()..p.toks.len(), |s| s..p.toks.len());
        p.link_code();
        let shape = p.shape()?;
        p.names();
        p.phrases();
        p.match_groups(tail.start);
        p.functions();
        p.operators();
        p.spacing();
        let clauses = p.clauses(0, tail.start, shape);
        p.keep_names(&clauses);
        Some(Statement {
            tokens: p.toks,
            shape,
            clauses,
            tail,
        })
    }

    /// The token indices in tree order (tests check it is `0..tail.start`).
    #[cfg(test)]
    pub(crate) fn flatten(&self) -> Vec<usize> {
        fn node(n: &Node, out: &mut Vec<usize>) {
            match n {
                Node::Token(i) => out.push(*i),
                Node::Clause(c) => clause(c, out),
                Node::List(items) | Node::Condition(items) => {
                    items.iter().flatten().for_each(|n| node(n, out))
                }
                Node::Paren(p) => {
                    out.push(p.open);
                    p.body.iter().for_each(|n| node(n, out));
                    out.extend(p.close);
                }
                Node::Case(c) => {
                    out.push(c.case);
                    c.operand.iter().for_each(|n| node(n, out));
                    c.arms.iter().flatten().for_each(|n| node(n, out));
                    out.push(c.end);
                }
            }
        }
        fn clause(c: &Clause, out: &mut Vec<usize>) {
            out.extend(c.start..c.head.end.max(c.start));
            c.body.iter().for_each(|n| node(n, out));
        }
        let mut out = Vec::new();
        self.clauses.iter().for_each(|c| clause(c, &mut out));
        out
    }
}

/// The significant tokens of `tokens`, with what the whitespace before each
/// one held.
fn significant(src: &str, tokens: &[Token]) -> Vec<Tok> {
    let mut out = Vec::with_capacity(tokens.len());
    let (mut ws, mut nl) = (false, true);
    for t in tokens {
        if t.kind == TokenKind::Whitespace {
            ws = true;
            nl |= src[t.start..t.end].contains('\n');
            continue;
        }
        let text = &src[t.start..t.end];
        out.push(Tok {
            kind: t.kind,
            start: t.start,
            end: t.end,
            newline_before: nl,
            ws_before: ws && !out.is_empty(),
            space: false,
            break_before: false,
            recase: false,
            line_comment: t.kind == TokenKind::Comment && !text.starts_with("/*"),
            own_line: false,
        });
        (ws, nl) = (false, false);
    }
    out
}

/// What the tokens before the one [`Parser::name_at`] looks at set up.
#[derive(Default)]
struct NameState {
    /// A table name comes next; `Some(true)` when a column list may follow
    /// it (`INSERT INTO t (a)`), `Some(false)` in a table list.
    table_next: Option<bool>,
    /// In `CREATE INDEX`, before `ON`.
    index_on: bool,
    /// The depths (open parentheses) of the open table lists, innermost
    /// last: a `,` at the innermost one's depth is followed by a table.
    lists: Vec<usize>,
    /// For each open `(`/`[`: whether a table holds it (a join group, a
    /// derived table, a table function's arguments), so that an alias may
    /// follow its `)`.
    opens: Vec<bool>,
    /// The token before ended a table of a table list.
    after_table: bool,
    /// The statement is a `DELETE` (its `USING` lists tables).
    delete: bool,
}

impl NameState {
    /// A table list starts (or goes on) at `depth`: a table comes next.
    fn tables_next(&mut self, depth: usize) {
        self.table_next = Some(false);
        self.open_list(depth);
    }

    /// Opens a table list at `depth`, unless one is open there.
    fn open_list(&mut self, depth: usize) {
        if self.lists.last() != Some(&depth) {
            self.lists.push(depth);
        }
    }
}

/// The working state of [`Statement::parse`]. Per-token vectors are indexed
/// like `toks`.
struct Parser<'a> {
    src: &'a str,
    dialect: Dialect,
    toks: Vec<Tok>,
    /// The statement's text, ASCII-uppercased, starting at byte `lo`.
    upper: String,
    lo: usize,
    /// The previous and next tokens that are not comments.
    prev_code: Vec<Option<usize>>,
    next_code: Vec<Option<usize>>,
    /// The matching `)`/`]` of a `(`/`[`, and the `END` of a `CASE`.
    close: Vec<Option<usize>>,
    /// A keyword in a name position (its case is kept).
    name: Vec<bool>,
    /// A word (keyword or name) in a name position: no phrase holds it.
    name_pos: Vec<bool>,
    /// A word of a keyword phrase ([`phrases`]): its case changes with
    /// the phrase's, even when it is a name to the lexer (`TIME`).
    phrase: Vec<bool>,
    /// A name a column list may follow (`INSERT INTO t (a)`), so the `(`
    /// after it is not a call.
    target: Vec<bool>,
    /// A function name: the `(` after it is glued to it.
    func: Vec<bool>,
    /// A unary operator, glued to its operand.
    unary: Vec<bool>,
    /// A binary operator that takes a space on each side.
    binary: Vec<bool>,
}

impl Parser<'_> {
    fn text(&self, i: usize) -> &str {
        let t = &self.toks[i];
        &self.src[t.start..t.end]
    }

    /// The uppercased text of a keyword or identifier; `""` for any other
    /// token, and for a keyword in a name position.
    fn word(&self, i: usize) -> &str {
        let t = &self.toks[i];
        match t.kind {
            TokenKind::Keyword if !self.name[i] => &self.upper[t.start - self.lo..t.end - self.lo],
            TokenKind::Identifier => &self.upper[t.start - self.lo..t.end - self.lo],
            _ => "",
        }
    }

    fn word_at(&self, i: Option<usize>) -> &str {
        i.map_or("", |i| self.word(i))
    }

    fn is_punct(&self, i: Option<usize>, p: &str) -> bool {
        i.is_some_and(|i| self.toks[i].kind == TokenKind::Punct && self.text(i) == p)
    }

    fn is_code(&self, i: usize) -> bool {
        self.toks[i].kind != TokenKind::Comment
    }

    fn link_code(&mut self) {
        let mut prev = None;
        for i in 0..self.toks.len() {
            self.prev_code[i] = prev;
            if self.is_code(i) {
                prev = Some(i);
            }
        }
        let mut next = None;
        for i in (0..self.toks.len()).rev() {
            self.next_code[i] = next;
            if self.is_code(i) {
                next = Some(i);
            }
        }
    }

    /// The first code token.
    fn first_code(&self) -> Option<usize> {
        (0..self.toks.len()).find(|&i| self.is_code(i))
    }

    /// The code tokens after `i`, by uppercased word.
    fn words_after(&self, i: usize) -> impl Iterator<Item = (usize, &str)> {
        std::iter::successors(self.next_code[i], |&j| self.next_code[j]).map(|j| (j, self.word(j)))
    }

    /// What kind of supported statement this is.
    fn shape(&self) -> Option<Shape> {
        let first = self.first_code()?;
        // A query may open with parentheses: `(SELECT 1) UNION (SELECT 2)`.
        let mut lead = Some(first);
        while self.is_punct(lead, "(") {
            lead = lead.and_then(|i| self.next_code[i]);
        }
        if lead != Some(first) {
            return matches!(self.word_at(lead), "SELECT" | "WITH" | "VALUES")
                .then_some(Shape::Query);
        }
        // `name` is not computed yet: words are read without it.
        Some(match self.word(first) {
            "SELECT" | "WITH" | "VALUES" | "TABLE" => Shape::Query,
            "INSERT" | "REPLACE" => Shape::Insert,
            "UPDATE" => Shape::Update,
            "DELETE" => Shape::Delete,
            "CREATE" => {
                let mut words = self.words_after(first).map(|(_, w)| w).peekable();
                if words.peek() == Some(&"OR") {
                    words.next();
                    if words.next() != Some("REPLACE") {
                        return None;
                    }
                }
                let what =
                    words.find(|w| !matches!(*w, "TEMP" | "TEMPORARY" | "MATERIALIZED" | "UNIQUE"));
                match what {
                    Some("VIEW") => Shape::CreateView,
                    Some("TABLE") => Shape::CreateTable,
                    Some("INDEX") => Shape::CreateIndex,
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    /// Marks keywords in name positions (design §6.6.3) and the names a
    /// column list may follow.
    fn names(&mut self) {
        let mut state = NameState::default();
        for c in 0..self.toks.len() {
            if self.is_code(c) {
                let (name, target) = self.name_at(c, &mut state);
                let kind = self.toks[c].kind;
                self.name[c] = name && kind == TokenKind::Keyword;
                // A name to the lexer is in a name position also after `AS`
                // and before `(` (an alias, a function or a column list).
                let (prev, next) = (self.prev_code[c], self.next_code[c]);
                self.name_pos[c] = name
                    || (kind != TokenKind::Keyword
                        && (self.word_at(prev) == "AS" || self.is_punct(next, "(")));
                self.target[c] = target;
            }
        }
    }

    /// Marks the words of keyword phrases ([`phrases::mark`]), outside name
    /// positions.
    ///
    /// Only names to the lexer are affected (a keyword outside a name
    /// position is recased anyway, and one inside is in no phrase), so a
    /// statement holding no name that a phrase could hold skips the work.
    fn phrases(&mut self) {
        let candidate = (0..self.toks.len()).any(|i| {
            self.toks[i].kind == TokenKind::Identifier
                && !self.name_pos[i]
                && phrases::may_hold(self.text(i))
        });
        if !candidate {
            return;
        }
        let code: Vec<usize> = (0..self.toks.len()).filter(|&i| self.is_code(i)).collect();
        let words: Vec<Option<&str>> = code
            .iter()
            .map(|&i| {
                let word = matches!(
                    self.toks[i].kind,
                    TokenKind::Keyword | TokenKind::Identifier
                );
                let comma = self.is_punct(Some(i), ",");
                ((word && !self.name_pos[i]) || comma).then(|| self.text(i))
            })
            .collect();
        let marked = phrases::mark(&words);
        for (&i, m) in code.iter().zip(marked) {
            self.phrase[i] = m;
        }
    }

    /// Whether code token `c` is in a name position and a name a column
    /// list may follow, given what the tokens before it set up in `state`
    /// ([`NameState`]), which it updates for the next token.
    ///
    /// A table name comes after `FROM`, `JOIN`, `STRAIGHT_JOIN`, `UPDATE`,
    /// MySQL's multi-table `DELETE`, `DELETE … USING`, and after a `,` of
    /// such a table list (also inside a parenthesized join, `FROM (a, b)`);
    /// a keyword right after a table of such a list that is neither
    /// reserved nor one of [`TABLE_FOLLOWERS`] is its alias (`FROM t
    /// nulls`). Table names and aliases can be case-sensitive (MySQL on
    /// Linux), so they keep their case and no phrase holds them.
    fn name_at(&self, c: usize, state: &mut NameState) -> (bool, bool) {
        let kind = self.toks[c].kind;
        let word_like = matches!(
            kind,
            TokenKind::Keyword | TokenKind::Identifier | TokenKind::QuotedIdentifier
        );
        let (prev, next) = (self.prev_code[c], self.next_code[c]);
        // `name[c]` is not set yet, so this is the plain word.
        let w = self.word(c);
        let depth = state.opens.len();
        let (mut name, mut target) = (false, false);
        // Whether `c` ends a table of a table list, so an alias may follow.
        let mut table_ends = false;
        // Whether `c` is a `(` where a table goes (a join group or a
        // derived table).
        let mut table_paren = false;
        if let Some(list) = state.table_next {
            let is_if = |p: Option<usize>| self.word_at(p) == "IF";
            // `IF [NOT] EXISTS`, the `ON` of `CREATE INDEX ON t` and
            // `LATERAL` come before the name.
            let passes = (w == "IF" && matches!(self.word_at(next), "NOT" | "EXISTS"))
                || w == "LATERAL"
                || (w == "NOT" && is_if(prev))
                || (w == "EXISTS"
                    && (is_if(prev)
                        || (self.word_at(prev) == "NOT"
                            && is_if(prev.and_then(|p| self.prev_code[p])))))
                || (w == "ON" && state.index_on);
            if !passes && !list && self.is_punct(Some(c), "(") {
                table_paren = true;
                // A join group, `FROM (a, b JOIN c)`, holds tables too; a
                // derived table holds a query.
                if matches!(self.word_at(next), "SELECT" | "WITH" | "VALUES" | "TABLE") {
                    state.table_next = None;
                } else {
                    state.open_list(depth + 1);
                }
            } else if !passes {
                state.table_next = None;
                name = word_like;
                target = word_like && list;
                table_ends = word_like && !list;
            }
        }
        if self.is_punct(prev, ".") || self.is_punct(next, ".") {
            name = true;
            let before_dot = prev.and_then(|p| self.prev_code[p]);
            target |= self.is_punct(prev, ".") && before_dot.is_some_and(|b| self.target[b]);
        }
        // A qualified table name, `s.t`, ends at its last part.
        if state.after_table && (self.is_punct(Some(c), ".") || self.is_punct(prev, ".")) {
            table_ends = word_like || self.is_punct(Some(c), ".");
        }
        if kind == TokenKind::Keyword {
            if self.word_at(prev) == "AS" && !AFTER_AS.contains(&w) {
                name = true;
            }
            if self.is_punct(next, "(") {
                if w == "VALUES" {
                    name |= prev.is_some_and(|p| self.toks[p].kind == TokenKind::Operator);
                } else if !PAREN_KEYWORDS.contains(&w) {
                    name = true;
                }
            }
            // The alias of a table: `FROM t nulls`.
            if state.after_table && !table_ends && !is_reserved(w) && !TABLE_FOLLOWERS.contains(&w)
            {
                name = true;
            }
        }
        if kind == TokenKind::Keyword && !name {
            match w {
                "FROM" if self.word_at(prev) != "DISTINCT" => state.tables_next(depth),
                "JOIN" => state.tables_next(depth),
                "UPDATE" if !NOT_UPDATE_STATEMENT.contains(&self.word_at(prev)) => {
                    state.tables_next(depth)
                }
                "DELETE" if self.word_at(prev) != "ON" => {
                    state.delete = true;
                    // MySQL's multi-table `DELETE t1, t2 FROM …`.
                    let target = self
                        .words_after(c)
                        .map(|(_, w)| w)
                        .find(|w| !DELETE_MODIFIERS.contains(w));
                    if target.is_some_and(|w| w != "FROM") {
                        state.tables_next(depth);
                    }
                }
                "USING" if state.delete && !self.is_punct(next, "(") => state.tables_next(depth),
                "INTO" | "TABLE" | "REFERENCES" | "VIEW" => state.table_next = Some(true),
                "INDEX" => {
                    state.table_next = Some(true);
                    state.index_on = true;
                }
                "ON" if state.index_on => {
                    state.table_next = Some(true);
                    state.index_on = false;
                }
                _ if TABLE_LIST_ENDS.contains(&w) && state.lists.last() == Some(&depth) => {
                    state.lists.pop();
                }
                _ => {}
            }
        }
        // `STRAIGHT_JOIN` (a name to the lexer) joins a table, unless it is a
        // modifier of MySQL's `SELECT` list.
        if kind == TokenKind::Identifier
            && w == "STRAIGHT_JOIN"
            && !name
            && !(self.word_at(prev) == "SELECT" || SELECT_MODIFIERS.contains(&self.word_at(prev)))
        {
            state.tables_next(depth);
        }
        if kind == TokenKind::Punct {
            match self.text(c) {
                "," if state.lists.last() == Some(&depth) => state.table_next = Some(false),
                "(" | "[" => {
                    // The arguments of a table function: `FROM f(1) x`.
                    state.opens.push(table_paren || state.after_table);
                }
                ")" | "]" => {
                    let table = state.opens.pop().unwrap_or(false);
                    let depth = state.opens.len();
                    while state.lists.last().is_some_and(|&d| d > depth) {
                        state.lists.pop();
                    }
                    table_ends = table && state.lists.last() == Some(&depth);
                }
                _ => {}
            }
        }
        state.after_table = table_ends;
        (name && word_like, target)
    }

    /// Links each `(`/`[` to its closer and each `CASE` to its `END`, for
    /// the tokens before `end`. Unmatched ones stay `None`.
    fn match_groups(&mut self, end: usize) {
        let mut stack: Vec<usize> = Vec::new();
        for i in 0..end {
            if !self.is_code(i) {
                continue;
            }
            let is_punct = self.toks[i].kind == TokenKind::Punct;
            match (is_punct, self.text(i)) {
                (true, "(" | "[") => stack.push(i),
                (true, ")" | "]") => {
                    let opener = if self.text(i) == ")" { "(" } else { "[" };
                    let found = stack.iter().rposition(|&o| {
                        self.toks[o].kind == TokenKind::Punct && self.text(o) == opener
                    });
                    if let Some(at) = found {
                        self.close[stack[at]] = Some(i);
                        stack.truncate(at);
                    }
                }
                _ => match self.word(i) {
                    "CASE" if self.toks[i].kind == TokenKind::Keyword => stack.push(i),
                    "END" if self.toks[i].kind == TokenKind::Keyword => {
                        if let Some(&top) = stack.last() {
                            if self.word(top) == "CASE" {
                                self.close[top] = Some(i);
                                stack.pop();
                            }
                        }
                    }
                    _ => {}
                },
            }
        }
    }

    /// Marks function names: a name right before `(` that no column list
    /// follows, and `CAST(`/`ROW(`. `LATERAL (…)` is not a call: the lexer
    /// reads `LATERAL` as a name (the completion analyzer relies on it).
    fn functions(&mut self) {
        for c in 0..self.toks.len() {
            if !self.is_punct(self.next_code[c], "(") {
                continue;
            }
            self.func[c] = match self.toks[c].kind {
                TokenKind::Identifier => !self.target[c] && self.word(c) != "LATERAL",
                TokenKind::QuotedIdentifier => !self.target[c],
                TokenKind::Keyword => {
                    (self.name[c] && !self.target[c]) || matches!(self.word(c), "CAST" | "ROW")
                }
                _ => false,
            };
        }
    }

    /// Whether an operator `b` right after operator `a` (no space between)
    /// is a separate operator, so a space may go between them: a binary
    /// operator followed by a sign, a MySQL `@variable` or a `?` parameter.
    /// Anything else stays glued, since PostgreSQL reads a run of operator
    /// characters as one operator (`<->`, `@>`, `?|`, `|/`) and the lexer
    /// splits some of them. In PostgreSQL only the runs it splits itself
    /// are split ([`PG_SPLIT_BEFORE_SIGN`]): `5%-2` is an error there, and
    /// `5 % -2` would not be.
    fn splittable(&self, a: &str, b: &str) -> bool {
        let binary = if self.dialect == Dialect::Postgres {
            PG_SPLIT_BEFORE_SIGN
        } else {
            BINARY
        };
        binary.contains(&a)
            && (matches!(b, "-" | "+")
                || (b == "@" && self.dialect == Dialect::Mysql)
                || (b == "?" && self.dialect != Dialect::Postgres))
    }

    /// Marks unary and spaced binary operators.
    fn operators(&mut self) {
        let n = self.toks.len();
        let is_op = |s: &Self, i: usize| s.toks[i].kind == TokenKind::Operator;
        // Operators glued to an operator before them that must stay glued.
        let glued: Vec<bool> = (0..n)
            .map(|i| {
                i > 0
                    && is_op(self, i)
                    && is_op(self, i - 1)
                    && !self.toks[i].ws_before
                    && !self.splittable(self.text(i - 1), self.text(i))
            })
            .collect();
        for i in 0..n {
            if !is_op(self, i) || glued[i] || glued.get(i + 1).copied().unwrap_or(false) {
                continue;
            }
            let text = self.text(i);
            let prev = self.prev_code[i];
            let after_operand = prev.is_some_and(|p| {
                let t = &self.toks[p];
                match t.kind {
                    TokenKind::Operator | TokenKind::Semicolon => false,
                    TokenKind::Punct => matches!(self.text(p), ")" | "]"),
                    TokenKind::Keyword => self.name[p] || VALUE_KEYWORDS.contains(&self.word(p)),
                    _ => true,
                }
            });
            if UNARY.contains(&text) && !after_operand {
                self.unary[i] = true;
            } else if BINARY.contains(&text) {
                self.binary[i] = true;
            }
        }
    }

    /// Fills [`Tok::space`], [`Tok::break_before`], [`Tok::own_line`] and
    /// [`Tok::recase`].
    fn spacing(&mut self) {
        let n = self.toks.len();
        for i in 0..n {
            let t = self.toks[i];
            let alone_after = i + 1 == n || self.toks[i + 1].newline_before;
            self.toks[i].own_line =
                t.kind == TokenKind::Comment && t.newline_before && (t.line_comment || alone_after);
            self.toks[i].recase = (t.kind == TokenKind::Keyword && !self.name[i]) || self.phrase[i];
        }
        for i in 1..n {
            let (a, b) = (self.toks[i - 1], self.toks[i]);
            let space = self.space_between(i - 1, i);
            self.toks[i].space = space || !self.glue_safe(i - 1, i);
            self.toks[i].break_before = a.line_comment
                || a.own_line
                || b.own_line
                || (a.kind == TokenKind::String && b.kind == TokenKind::String && b.newline_before);
        }
    }

    /// Whether a space goes between adjacent tokens `a` and `b = a + 1` on
    /// a line (design §6.6.1).
    fn space_between(&self, a: usize, b: usize) -> bool {
        use TokenKind as K;
        let (ta, tb) = (&self.toks[a], &self.toks[b]);
        let (xa, xb) = (self.text(a), self.text(b));
        let punct = |t: &Tok, x: &str, set: &[&str]| t.kind == K::Punct && set.contains(&x);
        if tb.kind == K::Comment {
            // `f( -- c`: a line comment is set apart even after an opener.
            return tb.line_comment || !punct(ta, xa, &["(", "["]);
        }
        if ta.kind == K::Comment {
            return !(tb.kind == K::Semicolon || punct(tb, xb, &[",", ")", "]"]));
        }
        if tb.kind == K::Semicolon || punct(tb, xb, &[","]) {
            return false;
        }
        if punct(ta, xa, &["(", "["]) || punct(tb, xb, &[")", "]"]) {
            return false;
        }
        if punct(ta, xa, &["."]) || punct(tb, xb, &["."]) {
            return false;
        }
        let op = |t: &Tok, x: &str, s: &str| t.kind == K::Operator && x == s;
        if op(ta, xa, "::") || op(tb, xb, "::") {
            return false;
        }
        // A unary operator is glued to its operand, but never glued to an
        // operator the source kept apart: PostgreSQL would read `~ -1`
        // glued as the one operator `~-`.
        if self.unary[a] {
            return tb.kind == K::Operator && tb.ws_before;
        }
        if punct(tb, xb, &["("]) {
            return !self.func[a];
        }
        if punct(tb, xb, &["["]) {
            let indexable = matches!(ta.kind, K::Identifier | K::QuotedIdentifier)
                || punct(ta, xa, &["]", ")"])
                || (ta.kind == K::Keyword && self.name[a]);
            return !indexable;
        }
        if punct(ta, xa, &[","]) {
            return true;
        }
        let odd = |t: &Tok, x: &str| t.kind == K::Unknown || punct(t, x, &["{", "}"]);
        if odd(ta, xa) || odd(tb, xb) {
            return tb.ws_before;
        }
        if ta.kind == K::Operator {
            return self.binary[a] || tb.ws_before;
        }
        if tb.kind == K::Operator {
            return self.binary[b] || self.unary[b] || tb.ws_before;
        }
        // A prefix such as `N'…'`, `x'…'` or `_utf8'…'` is part of the
        // literal.
        if ta.kind == K::Identifier && tb.kind == K::String {
            return tb.ws_before;
        }
        true
    }

    /// Whether tokens `a` and `b = a + 1` can touch and still lex as the
    /// same two tokens (`-` `-` would become a comment, `1` `.5` one
    /// number, `a` `$1` one name).
    fn glue_safe(&self, a: usize, b: usize) -> bool {
        use TokenKind as K;
        let (ta, tb) = (&self.toks[a], &self.toks[b]);
        let (xa, xb) = (self.text(a), self.text(b));
        let word = |k: K| matches!(k, K::Identifier | K::Keyword | K::QuotedIdentifier);
        // Single-byte punctuation never continues a token nor starts one
        // with the next byte. A token before `b` is complete (only the last
        // token of a text can be unterminated).
        let closed_punct = |t: &Tok, x: &str| {
            t.kind == K::Semicolon
                || (t.kind == K::Punct && matches!(x, "(" | ")" | "[" | "]" | ","))
        };
        if closed_punct(ta, xa) || closed_punct(tb, xb) {
            return true;
        }
        if ta.kind == K::Punct && xa == "." && !xb.starts_with(|c: char| c.is_ascii_digit()) {
            return true;
        }
        if tb.kind == K::Punct && xb == "." && word(ta.kind) {
            return true;
        }
        if xa == "::" && word(tb.kind) {
            return true;
        }
        if xb == "::" && (word(ta.kind) || matches!(ta.kind, K::Number | K::String)) {
            return true;
        }
        let joined = format!("{xa}{xb}");
        let lexed = tokenize(&joined, self.dialect);
        matches!(
            lexed.as_slice(),
            [x, y] if x.kind == ta.kind && x.end == xa.len() && y.kind == tb.kind
        )
    }

    /// The index after `i` at the same nesting level: past a matched group
    /// that `i` opens, if it closes before `hi`; `hi` for a `(`/`[` that does
    /// not (its group runs to `hi`).
    fn step(&self, i: usize, hi: usize) -> usize {
        match self.close[i] {
            Some(c) if c < hi => c + 1,
            _ if self.opens_group(i) => hi,
            _ => i + 1,
        }
    }

    /// A `(` or `[`, matched or not.
    fn opens_group(&self, i: usize) -> bool {
        self.toks[i].kind == TokenKind::Punct && matches!(self.text(i), "(" | "[")
    }

    /// The top-level code tokens of `lo..hi`.
    fn top(&self, lo: usize, hi: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut i = lo;
        while i < hi {
            if self.is_code(i) {
                out.push(i);
            }
            i = self.step(i, hi);
        }
        out
    }

    /// The end of a head starting at `i` that continues with `words` (any
    /// of them, any number of times): the index after its last word.
    fn absorb(&self, i: usize, words: &[&str]) -> usize {
        let mut end = i + 1;
        for (j, w) in self.words_after(i) {
            if !words.contains(&w) {
                break;
            }
            end = j + 1;
        }
        end
    }

    /// The end of a head starting at `i` if the next code word is `w`.
    fn absorb_one(&self, i: usize, w: &str) -> Option<usize> {
        let n = self.next_code[i]?;
        (self.word(n) == w).then_some(n + 1)
    }

    /// The clause head starting at `i`, if any: its kind and end.
    /// `first` is the first code token of the clause sequence.
    fn head_at(&self, i: usize, first: usize, after_delete: bool) -> Option<(ClauseKind, usize)> {
        use ClauseKind as C;
        let w = self.word(i);
        let prev = self.word_at(self.prev_code[i]);
        let next = self.word_at(self.next_code[i]);
        let one = i + 1;
        Some(match w {
            "WITH" if i == first || prev == "AS" || self.cte_follows(i) => {
                (C::With, self.absorb(i, &["RECURSIVE"]))
            }
            "SELECT" => {
                let mut end = self.absorb(i, SELECT_MODIFIERS);
                // `DISTINCT ON (…)` belongs to the head too.
                let on = self.next_code[end - 1];
                let open = on.and_then(|o| self.next_code[o]);
                if self.word(end - 1) == "DISTINCT"
                    && self.word_at(on) == "ON"
                    && self.is_punct(open, "(")
                {
                    if let Some(c) = open.and_then(|o| self.close[o]) {
                        end = c + 1;
                    }
                }
                (C::Select, end)
            }
            "FROM" if prev != "DISTINCT" => (C::From, one),
            "WHERE" => (C::Where, one),
            "GROUP" => (C::GroupBy, self.absorb_one(i, "BY")?),
            "ORDER" => (C::OrderBy, self.absorb_one(i, "BY")?),
            "HAVING" => (C::Having, one),
            "WINDOW" => (C::Window, one),
            "LIMIT" => (C::Limit, one),
            "OFFSET" => (C::Offset, one),
            "FETCH" if matches!(next, "FIRST" | "NEXT") => {
                (C::Fetch, self.absorb(i, &["FIRST", "NEXT"]))
            }
            "UNION" | "INTERSECT" | "EXCEPT" => {
                (C::SetOperation, self.absorb(i, &["ALL", "DISTINCT"]))
            }
            "INSERT" => {
                let end = self.absorb(i, INSERT_MODIFIERS);
                (C::Insert, self.absorb_one(end - 1, "INTO").unwrap_or(end))
            }
            "REPLACE" if next == "INTO" || i == first => {
                (C::Insert, self.absorb_one(i, "INTO").unwrap_or(one))
            }
            "VALUES"
                if prev != "DEFAULT"
                    && !self.prev_code[i]
                        .is_some_and(|p| self.toks[p].kind == TokenKind::Operator) =>
            {
                (C::Values, one)
            }
            "UPDATE" if !NOT_UPDATE_STATEMENT.contains(&prev) => (C::Update, one),
            "SET" => (C::Set, one),
            "DELETE" if prev != "ON" => {
                let end = self.absorb(i, DELETE_MODIFIERS);
                (C::Delete, self.absorb_one(end - 1, "FROM").unwrap_or(end))
            }
            "USING" if after_delete => (C::Using, one),
            "RETURNING" => (C::Returning, one),
            "ON" if next == "CONFLICT" => (C::OnConflict, self.absorb_one(i, "CONFLICT")?),
            "ON" if next == "DUPLICATE" => {
                let mut words = self.words_after(i).skip(1);
                match (words.next(), words.next()) {
                    (Some((_, "KEY")), Some((u, "UPDATE"))) => (C::OnDuplicateKeyUpdate, u + 1),
                    _ => return None,
                }
            }
            "FOR" if matches!(next, "UPDATE" | "SHARE" | "NO" | "KEY") => (
                C::Locking,
                self.absorb(i, &["NO", "KEY", "UPDATE", "SHARE"]),
            ),
            "TABLE" if i == first => (C::Table, one),
            "JOIN" | "STRAIGHT_JOIN" => (C::Join, one),
            _ if JOIN_WORDS.contains(&w) => {
                let end = self.absorb(i, JOIN_WORDS);
                (C::Join, self.absorb_one(end - 1, "JOIN")?)
            }
            _ => return None,
        })
    }

    /// Whether the `WITH` at `i` introduces CTEs (`WITH RECURSIVE`, or
    /// `WITH name [(columns)] AS`), as in `INSERT INTO t (a) WITH …`, and
    /// is not `WITH ORDINALITY AS …`, `WITH TIME ZONE`, `WITH ROLLUP`,
    /// `WITH (options)` and the like.
    fn cte_follows(&self, i: usize) -> bool {
        let Some(name) = self.next_code[i] else {
            return false;
        };
        if self.word(name) == "RECURSIVE" {
            return true;
        }
        let word_like = matches!(
            self.toks[name].kind,
            TokenKind::Identifier | TokenKind::QuotedIdentifier | TokenKind::Keyword
        );
        if !word_like || self.word(name) == "ORDINALITY" {
            return false;
        }
        let mut after = self.next_code[name];
        if self.is_punct(after, "(") {
            after = after
                .and_then(|p| self.close[p])
                .and_then(|c| self.next_code[c]);
        }
        self.word_at(after) == "AS"
    }

    /// Whether `i` starts the query of a `CREATE … AS SELECT`.
    fn starts_query(&self, i: usize) -> bool {
        let w = self.word(i);
        w == "SELECT"
            || (matches!(w, "WITH" | "VALUES" | "TABLE") && self.word_at(self.prev_code[i]) == "AS")
    }

    /// The end of the `CREATE … VIEW | TABLE | INDEX` head at `i`.
    fn create_head(&self, i: usize) -> usize {
        self.words_after(i)
            .find(|(_, w)| matches!(*w, "VIEW" | "TABLE" | "INDEX"))
            .map_or(i + 1, |(j, _)| j + 1)
    }

    /// The clauses of `lo..hi`: a statement (with its `shape`) or the body
    /// of a subquery (`Shape::Query`).
    fn clauses(&self, lo: usize, hi: usize, shape: Shape) -> Vec<Clause> {
        let Some(first) = (lo..hi).find(|&i| self.is_code(i)) else {
            return vec![self.other(lo, hi)];
        };
        let mut create = matches!(
            shape,
            Shape::CreateView | Shape::CreateTable | Shape::CreateIndex
        );
        let mut heads: Vec<(usize, ClauseKind, usize)> = Vec::new();
        let mut after_delete = false;
        let mut i = lo;
        while i < hi {
            let found = if !self.is_code(i) {
                None
            } else if create && i == first {
                Some((ClauseKind::Create, self.create_head(i)))
            } else if create && !self.starts_query(i) {
                None
            } else {
                create = false;
                self.head_at(i, first, after_delete)
            };
            match found {
                Some((kind, end)) => {
                    after_delete |= kind == ClauseKind::Delete;
                    heads.push((i, kind, end.min(hi)));
                    i = end.min(hi);
                }
                None => i = self.step(i, hi),
            }
        }
        self.assemble(lo, hi, &heads)
    }

    /// The clauses of `lo..hi` given their `heads` (each head's first
    /// token, kind and end, in order; at least one). Own-line comments
    /// right before a head go with its clause, and the tokens before the
    /// first head (comments aside) are a [`ClauseKind::Other`] clause.
    fn assemble(&self, lo: usize, hi: usize, heads: &[(usize, ClauseKind, usize)]) -> Vec<Clause> {
        let mut out = Vec::new();
        let mut boundary = lo;
        for (k, &(h, kind, end)) in heads.iter().enumerate() {
            let mut start = self.leading_comments(boundary, h);
            if k == 0 {
                if (lo..start).any(|j| self.is_code(j)) {
                    out.push(self.other(lo, start));
                } else {
                    start = lo;
                }
            } else if let Some(prev) = out.last_mut() {
                let prev: &mut Clause = prev;
                prev.body = self.body(prev.kind, boundary, start);
            }
            out.push(Clause {
                kind,
                start,
                head: h..end,
                body: Vec::new(),
            });
            boundary = end;
        }
        match out.last_mut() {
            Some(last) => last.body = self.body(last.kind, boundary, hi),
            None => out.push(self.other(lo, hi)),
        }
        out
    }

    /// A clause of tokens before any head.
    fn other(&self, lo: usize, hi: usize) -> Clause {
        Clause {
            kind: ClauseKind::Other,
            start: lo,
            head: lo..lo,
            body: self.seq(lo, hi),
        }
    }

    /// The start of a clause whose head is at `h`: the own-line comments
    /// right before it (not before `boundary`) go with it.
    fn leading_comments(&self, boundary: usize, h: usize) -> usize {
        let mut s = h;
        while s > boundary && self.toks[s - 1].own_line {
            s -= 1;
        }
        s
    }

    /// The body of a clause of `kind` over `lo..hi`.
    fn body(&self, kind: ClauseKind, lo: usize, hi: usize) -> Vec<Node> {
        if kind != ClauseKind::Join {
            return self.seq(lo, hi);
        }
        let on = self
            .top(lo, hi)
            .into_iter()
            .find(|&i| self.toks[i].kind == TokenKind::Keyword && self.word(i) == "ON");
        let Some(on) = on else {
            return self.seq(lo, hi);
        };
        let start = self.leading_comments(lo, on);
        let mut nodes = self.seq(lo, start);
        nodes.push(Node::Clause(Clause {
            kind: ClauseKind::On,
            start,
            head: on..on + 1,
            body: self.seq(on + 1, hi),
        }));
        nodes
    }

    /// A comma list of `lo..hi`, or a single item.
    fn seq(&self, lo: usize, hi: usize) -> Vec<Node> {
        let commas: Vec<usize> = self
            .top(lo, hi)
            .into_iter()
            .filter(|&i| self.is_punct(Some(i), ","))
            .collect();
        if commas.is_empty() {
            return self.item(lo, hi);
        }
        let mut items = Vec::with_capacity(commas.len() + 1);
        let mut s = lo;
        for c in commas {
            let mut item = self.item(s, c);
            item.push(Node::Token(c));
            items.push(item);
            s = c + 1;
        }
        if s < hi {
            items.push(self.item(s, hi));
        }
        vec![Node::List(items)]
    }

    /// A condition of `lo..hi` split at its top-level `AND`/`OR`, or plain
    /// atoms.
    fn item(&self, lo: usize, hi: usize) -> Vec<Node> {
        let mut ops = Vec::new();
        let mut between = false;
        for i in self.top(lo, hi) {
            match self.word(i) {
                "BETWEEN" => between = true,
                "AND" if between => between = false,
                "AND" | "OR" if self.toks[i].kind == TokenKind::Keyword => ops.push(i),
                _ => {}
            }
        }
        if ops.is_empty() {
            return self.atoms(lo, hi);
        }
        let mut parts = Vec::with_capacity(ops.len() + 1);
        let mut s = lo;
        for op in ops {
            parts.push(self.atoms(s, op));
            s = op;
        }
        parts.push(self.atoms(s, hi));
        vec![Node::Condition(parts)]
    }

    /// Tokens, parenthesis groups and `CASE` expressions of `lo..hi`.
    fn atoms(&self, lo: usize, hi: usize) -> Vec<Node> {
        let mut nodes = Vec::new();
        let mut i = lo;
        while i < hi {
            let close = self.close[i].filter(|&c| c < hi);
            if self.opens_group(i) {
                nodes.push(Node::Paren(self.paren(i, close, hi)));
            } else if let Some(end) = close {
                nodes.push(Node::Case(self.case(i, end)));
            } else {
                nodes.push(Node::Token(i));
            }
            i = self.step(i, hi);
        }
        nodes
    }

    /// The group opened at `open`, closed at `close` or running to `hi`.
    fn paren(&self, open: usize, close: Option<usize>, hi: usize) -> Paren {
        let end = close.unwrap_or(hi);
        let first = (open + 1..end).find(|&i| self.is_code(i));
        let kind = if self.text(open) == "[" {
            ParenKind::Bracket
        } else if first.is_some_and(|f| matches!(self.word(f), "SELECT" | "WITH" | "VALUES")) {
            ParenKind::Subquery
        } else if self.prev_code[open].is_some_and(|p| self.func[p]) {
            ParenKind::Call
        } else {
            ParenKind::List
        };
        let clauses = match kind {
            ParenKind::Subquery => Some(self.clauses(open + 1, end, Shape::Query)),
            ParenKind::Call | ParenKind::List => self.inner_clauses(open + 1, end),
            ParenKind::Bracket => None,
        };
        let body = match clauses {
            Some(clauses) => clauses.into_iter().map(Node::Clause).collect(),
            None => self.seq(open + 1, end),
        };
        Paren {
            kind,
            open,
            body,
            close,
        }
    }

    /// The clauses of an aggregate's or a window's parentheses over
    /// `lo..hi`, when they hold one at the top level: `PARTITION BY`,
    /// `ORDER BY`, a frame (`ROWS`/`RANGE`/`GROUPS`) or MySQL's
    /// `SEPARATOR`. The arguments or window name before the first one are a
    /// [`ClauseKind::Other`] clause. `None` for a plain argument list.
    fn inner_clauses(&self, lo: usize, hi: usize) -> Option<Vec<Clause>> {
        let heads: Vec<(usize, ClauseKind, usize)> = self
            .top(lo, hi)
            .into_iter()
            .filter_map(|i| {
                let (kind, end) = self.inner_head_at(i)?;
                Some((i, kind, end.min(hi)))
            })
            .collect();
        (!heads.is_empty()).then(|| self.assemble(lo, hi, &heads))
    }

    /// The head of a window or aggregate clause starting at code token `i`,
    /// if any: its kind and end.
    fn inner_head_at(&self, i: usize) -> Option<(ClauseKind, usize)> {
        use ClauseKind as C;
        let next = self.next_code[i];
        let keyword = self.toks[i].kind == TokenKind::Keyword;
        match self.word(i) {
            "PARTITION" if keyword => Some((C::PartitionBy, self.absorb_one(i, "BY")?)),
            "ORDER" if keyword => Some((C::OrderBy, self.absorb_one(i, "BY")?)),
            // `ROWS BETWEEN …`, `RANGE UNBOUNDED PRECEDING`,
            // `GROUPS CURRENT ROW`, `ROWS 2 PRECEDING`: not a column named
            // `range`.
            "ROWS" | "RANGE" | "GROUPS" => {
                let bound = matches!(self.word_at(next), "BETWEEN" | "UNBOUNDED" | "CURRENT")
                    || matches!(
                        self.word_at(next.and_then(|n| self.next_code[n])),
                        "PRECEDING" | "FOLLOWING"
                    );
                bound.then_some((C::Frame, i + 1))
            }
            "SEPARATOR"
                if keyword && next.is_some_and(|n| self.toks[n].kind == TokenKind::String) =>
            {
                Some((C::Separator, i + 1))
            }
            _ => None,
        }
    }

    /// Keeps the case of keywords that name a column where the tree shows
    /// one (design §6.9): a bare sort key or `SELECT` item (`SELECT key,
    /// next`), the columns of a column list (`CREATE TABLE t (key int)`,
    /// `INSERT INTO t (key)`, `WITH c (key) AS`, `ON CONFLICT (key)`) and the
    /// target of a `SET` (`SET key = 1`). Only keywords that are not
    /// reserved ([`is_reserved`]) count; the words of a column list keep
    /// their case even when a phrase holds them (`(true int)`).
    fn keep_names(&mut self, clauses: &[Clause]) {
        let mut keep = Vec::new();
        for c in clauses {
            self.names_in_clause(c, &mut keep);
        }
        for i in keep {
            self.toks[i].recase = false;
        }
    }

    fn names_in_clause(&self, c: &Clause, keep: &mut Vec<usize>) {
        use ClauseKind as C;
        match c.kind {
            C::Select | C::GroupBy | C::OrderBy | C::Returning | C::PartitionBy => {
                keep.extend(items(&c.body).filter_map(|item| self.bare_key(item)));
            }
            C::Set | C::OnDuplicateKeyUpdate => {
                keep.extend(items(&c.body).filter_map(|item| self.set_target(item)));
            }
            C::With => {
                // `name (columns) AS (…)`.
                for item in items(&c.body) {
                    let mut code = item.iter().filter(|n| !self.comment_node(n));
                    if let (Some(Node::Token(_)), Some(Node::Paren(p))) = (code.next(), code.next())
                    {
                        if p.kind != ParenKind::Subquery {
                            self.column_list(p, keep);
                        }
                    }
                }
            }
            C::OnConflict => {
                if let Some(Node::Paren(p)) = c.body.iter().find(|n| !self.comment_node(n)) {
                    self.column_list(p, keep);
                }
            }
            _ => {}
        }
        self.names_in_nodes(&c.body, keep);
    }

    fn names_in_nodes(&self, nodes: &[Node], keep: &mut Vec<usize>) {
        for n in nodes {
            match n {
                Node::Token(_) => {}
                Node::Clause(c) => self.names_in_clause(c, keep),
                Node::List(parts) | Node::Condition(parts) => {
                    parts.iter().for_each(|p| self.names_in_nodes(p, keep))
                }
                Node::Paren(p) => {
                    if self.prev_code[p.open].is_some_and(|q| self.target[q]) {
                        self.column_list(p, keep);
                    }
                    self.names_in_nodes(&p.body, keep);
                }
                Node::Case(c) => {
                    self.names_in_nodes(&c.operand, keep);
                    c.arms.iter().for_each(|a| self.names_in_nodes(a, keep));
                }
            }
        }
    }

    /// Whether `n` is a comment token.
    fn comment_node(&self, n: &Node) -> bool {
        matches!(n, Node::Token(i) if !self.is_code(*i))
    }

    /// Whether token `i` is a keyword that may name a column: not reserved
    /// and not a value (`CURRENT_DATE`).
    fn name_keyword(&self, i: usize) -> bool {
        let t = &self.toks[i];
        if t.kind != TokenKind::Keyword {
            return false;
        }
        let w = &self.upper[t.start - self.lo..t.end - self.lo];
        !is_reserved(w) && !VALUE_KEYWORDS.contains(&w)
    }

    /// The keyword of an item that is one keyword alone, maybe with a sort
    /// direction (`key`, `next DESC NULLS LAST`).
    fn bare_key(&self, item: &[Node]) -> Option<usize> {
        let mut first = None;
        for n in item {
            let &Node::Token(i) = n else {
                return None;
            };
            if !self.is_code(i) {
                continue;
            }
            if first.is_none() {
                if !self.name_keyword(i) {
                    return None;
                }
                first = Some(i);
            } else if !self.is_punct(Some(i), ",")
                && !(self.toks[i].kind == TokenKind::Keyword && SORT_WORDS.contains(&self.word(i)))
            {
                return None;
            }
        }
        first
    }

    /// The keyword assigned to in a `SET` item (`key = 1`).
    fn set_target(&self, item: &[Node]) -> Option<usize> {
        let first = item.iter().find(|n| !self.comment_node(n));
        let Some(&Node::Token(k)) = first else {
            return None;
        };
        let assigns = self.next_code[k]
            .is_some_and(|n| self.toks[n].kind == TokenKind::Operator && self.text(n) == "=");
        (assigns && self.name_keyword(k)).then_some(k)
    }

    /// Keeps the names of the column list `p`: the first word of each item,
    /// when it names a column ([`Self::column_name`]).
    fn column_list(&self, p: &Paren, keep: &mut Vec<usize>) {
        if p.kind == ParenKind::Subquery {
            return;
        }
        for item in items(&p.body) {
            let first = item.iter().find(|n| !self.comment_node(n));
            if let Some(&Node::Token(k)) = first {
                if self.column_name(k) {
                    keep.push(k);
                }
            }
        }
    }

    /// Whether the word `k`, first in an item of a column list, names a
    /// column: a name to the lexer, or a keyword that may name a column and
    /// does not open a constraint or index. `KEY` opens MySQL's index
    /// `KEY name (columns)` and `KEY (columns)`, and is a column otherwise
    /// (`key int`, `key varchar(10)`).
    fn column_name(&self, k: usize) -> bool {
        match self.toks[k].kind {
            TokenKind::Identifier | TokenKind::QuotedIdentifier => return true,
            TokenKind::Keyword => {}
            _ => return false,
        }
        let next = self.next_code[k];
        if !self.name_keyword(k)
            || self.is_punct(next, "(")
            || CONSTRAINT_WORDS.contains(&self.word(k))
        {
            return false;
        }
        if self.word(k) != "KEY" {
            return true;
        }
        // `KEY idx (a)` against `key varchar(10)` and `key enum('a')`.
        let open = next
            .filter(|&n| {
                matches!(
                    self.toks[n].kind,
                    TokenKind::Identifier | TokenKind::QuotedIdentifier | TokenKind::Keyword
                )
            })
            .and_then(|n| self.next_code[n])
            .filter(|&o| self.is_punct(Some(o), "("));
        let index = open.is_some_and(|o| {
            let inner = self.next_code[o];
            !inner
                .is_some_and(|i| matches!(self.toks[i].kind, TokenKind::Number | TokenKind::String))
        });
        !index
    }

    /// The `CASE` at `case` ending at `end`.
    fn case(&self, case: usize, end: usize) -> Case {
        let arms: Vec<usize> = self
            .top(case + 1, end)
            .into_iter()
            .filter(|&i| matches!(self.word(i), "WHEN" | "ELSE"))
            .collect();
        let operand = self.seq(case + 1, arms.first().copied().unwrap_or(end));
        let bounds = arms
            .iter()
            .copied()
            .zip(arms.iter().skip(1).copied().chain([end]));
        let arms = bounds
            .map(|(a, b)| {
                let then = (self.word(a) == "WHEN")
                    .then(|| {
                        self.top(a + 1, b)
                            .into_iter()
                            .find(|&i| self.word(i) == "THEN")
                    })
                    .flatten();
                let mut arm = vec![Node::Token(a)];
                match then {
                    Some(t) => {
                        arm.extend(self.seq(a + 1, t));
                        arm.push(Node::Token(t));
                        arm.extend(self.seq(t + 1, b));
                    }
                    None => arm.extend(self.seq(a + 1, b)),
                }
                arm
            })
            .collect();
        Case {
            case,
            operand,
            arms,
            end,
        }
    }
}

/// The items of a clause or group body: those of its comma list, or the
/// body as one item.
fn items(body: &[Node]) -> impl Iterator<Item = &[Node]> {
    let list = match body {
        [Node::List(items)] => Some(items),
        _ => None,
    };
    let whole = list.is_none().then_some(body);
    list.into_iter()
        .flat_map(|items| items.iter().map(Vec::as_slice))
        .chain(whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> Option<Statement> {
        Statement::parse(src, &tokenize(src, Dialect::Postgres), Dialect::Postgres)
    }

    fn texts<'a>(src: &'a str, s: &Statement, r: Range<usize>) -> Vec<&'a str> {
        s.tokens[r].iter().map(|t| &src[t.start..t.end]).collect()
    }

    #[test]
    fn tree_covers_every_token_in_order() {
        for src in [
            "select a, b from t where x = 1 and (y > 2 or z) order by a",
            "with x as (select 1 from t), y(a) as (values (1)) select * from x \
             join y on x.a = y.a and y.b between 1 and 2 union all select 2",
            "select case when a then b when c then d else e end, case x when 1 then 2 end",
            "-- lead\nselect a /* x */ -- y\n-- own\nfrom t;  -- after",
            "insert into t (a) select a from (select a from u) s where (a",
            "create view v as select a from t where a in (select 1) or exists (select 2)",
            "select f(a, g(b, c)), x[1], (select 1), (1, 2) from t",
            "select a) from t where b]",
            "((select 1) union (select 2)) order by 1",
            "with x as materialized (select 1) select * from x, lateral (select 2) y",
        ] {
            let s = parse(src).expect("supported");
            assert_eq!(s.flatten(), (0..s.tail.start).collect::<Vec<_>>(), "{src}");
        }
    }

    /// Every niladic value the lexer lists as a keyword ends an operand and
    /// names no column.
    #[test]
    fn niladic_keywords_are_values() {
        for w in [
            "CURRENT_CATALOG",
            "CURRENT_DATE",
            "CURRENT_ROLE",
            "CURRENT_SCHEMA",
            "CURRENT_TIME",
            "CURRENT_TIMESTAMP",
            "CURRENT_USER",
            "LOCALTIME",
            "LOCALTIMESTAMP",
            "SESSION_USER",
            "SYSTEM_USER",
            "USER",
        ] {
            if crate::sql::is_keyword(w) {
                assert!(VALUE_KEYWORDS.contains(&w), "{w}");
            }
        }
    }

    #[test]
    fn clauses_by_head() {
        let src = "select distinct a from t left outer join u on u.id = t.id \
                   where a group by a having b window w as () order by a limit 1 \
                   offset 2 fetch first 1 rows only for update";
        let s = parse(src).expect("supported");
        let kinds: Vec<ClauseKind> = s.clauses.iter().map(|c| c.kind).collect();
        use ClauseKind as C;
        assert_eq!(
            kinds,
            [
                C::Select,
                C::From,
                C::Join,
                C::Where,
                C::GroupBy,
                C::Having,
                C::Window,
                C::OrderBy,
                C::Limit,
                C::Offset,
                C::Fetch,
                C::Locking
            ]
        );
        assert_eq!(
            texts(src, &s, s.clauses[0].head.clone()),
            ["select", "distinct"]
        );
        assert_eq!(
            texts(src, &s, s.clauses[2].head.clone()),
            ["left", "outer", "join"]
        );
        // The ON is a nested clause at the end of the join's body.
        let Some(Node::Clause(on)) = s.clauses[2].body.last() else {
            panic!("no ON: {:?}", s.clauses[2].body);
        };
        assert_eq!(on.kind, C::On);

        let src = "insert or replace into t values (1) on conflict (a) do update set b = 1 \
                   returning *";
        let s = parse(src).expect("supported");
        let kinds: Vec<ClauseKind> = s.clauses.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [C::Insert, C::Values, C::OnConflict, C::Set, C::Returning]
        );
        assert_eq!(
            texts(src, &s, s.clauses[0].head.clone()),
            ["insert", "or", "replace", "into"]
        );

        let src = "delete from t using u where a; ";
        let s = parse(src).expect("supported");
        let kinds: Vec<ClauseKind> = s.clauses.iter().map(|c| c.kind).collect();
        assert_eq!(kinds, [C::Delete, C::Using, C::Where]);
        assert_eq!(texts(src, &s, s.tail.clone()), [";"]);

        // `CREATE … AS` then the query; nothing else is a head in a CREATE.
        let src = "create table t (a int references u (id) on delete set null) as select 1";
        let s = parse(src).expect("supported");
        let kinds: Vec<ClauseKind> = s.clauses.iter().map(|c| c.kind).collect();
        assert_eq!(kinds, [C::Create, C::Select]);
    }

    #[test]
    fn not_heads() {
        // FROM after DISTINCT, ORDER BY inside OVER, WITH not first, a name.
        let src = "select a is distinct from b, sum(x) over (order by y), \
                   t.from, timestamp(3) with time zone 'x' \
                   from unnest(a) with ordinality as u(x, n) group by a with rollup";
        let s = parse(src).expect("supported");
        let kinds: Vec<ClauseKind> = s.clauses.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [ClauseKind::Select, ClauseKind::From, ClauseKind::GroupBy]
        );
    }

    #[test]
    fn lists_conditions_parens_and_case() {
        let src = "select f(a, b), (select 1), (1, 2), x[1] from t \
                   where a between 1 and 2 and (b or c) and case when d and e then 1 end = 1";
        let s = parse(src).expect("supported");
        let Node::List(items) = &s.clauses[0].body[0] else {
            panic!("select list: {:?}", s.clauses[0].body);
        };
        assert_eq!(items.len(), 4);
        let kind_of = |item: &[Node]| match item.iter().find(|n| matches!(n, Node::Paren(_))) {
            Some(Node::Paren(p)) => p.kind,
            _ => panic!("no paren in {item:?}"),
        };
        assert_eq!(kind_of(&items[0]), ParenKind::Call);
        assert_eq!(kind_of(&items[1]), ParenKind::Subquery);
        assert_eq!(kind_of(&items[2]), ParenKind::List);
        assert_eq!(kind_of(&items[3]), ParenKind::Bracket);
        // Every item but the last ends with its comma.
        assert!(items[..3].iter().all(
            |i| matches!(i.last(), Some(Node::Token(c)) if texts(src, &s, *c..*c + 1) == [","])
        ));
        // WHERE: three parts (the BETWEEN's AND does not split, nor the
        // AND inside the parens or the CASE).
        let Node::Condition(parts) = &s.clauses[2].body[0] else {
            panic!("condition: {:?}", s.clauses[2].body);
        };
        assert_eq!(parts.len(), 3);
        let Some(Node::Case(case)) = parts[2].iter().find(|n| matches!(n, Node::Case(_))) else {
            panic!("no case in {:?}", parts[2]);
        };
        assert_eq!(case.arms.len(), 1);
        assert!(case.operand.is_empty());
    }

    /// The clause kinds of a parenthesis group's body, when it holds
    /// clauses; `None` when it is a plain argument list.
    fn paren_clauses(body: &[Node]) -> Option<Vec<ClauseKind>> {
        body.iter()
            .map(|n| match n {
                Node::Clause(c) => Some(c.kind),
                _ => None,
            })
            .collect()
    }

    /// The first parenthesis group of `nodes`, searched depth first.
    fn first_paren(nodes: &[Node]) -> Option<&Paren> {
        nodes.iter().find_map(|n| match n {
            Node::Paren(p) => Some(p),
            Node::List(items) | Node::Condition(items) => items.iter().find_map(|i| first_paren(i)),
            Node::Clause(c) => first_paren(&c.body),
            _ => None,
        })
    }

    #[test]
    fn window_and_aggregate_clauses() {
        use ClauseKind as C;
        let src_of = |s: &str| format!("select {s} from t");
        for (expr, want) in [
            (
                "sum(x) over (partition by a, b order by c rows between unbounded preceding \
                 and current row)",
                vec![C::PartitionBy, C::OrderBy, C::Frame],
            ),
            (
                "string_agg(x, ',' order by a, b)",
                vec![C::Other, C::OrderBy],
            ),
            (
                "group_concat(distinct x order by y separator ',')",
                vec![C::Other, C::OrderBy, C::Separator],
            ),
            ("array_agg(x order by y)", vec![C::Other, C::OrderBy]),
            (
                "percentile_cont(0.5) within group (order by x)",
                vec![C::OrderBy],
            ),
            (
                "count(*) over (w order by x range 2 preceding)",
                vec![C::Other, C::OrderBy, C::Frame],
            ),
        ] {
            let src = src_of(expr);
            let s = parse(&src).expect("supported");
            assert_eq!(s.flatten(), (0..s.tail.start).collect::<Vec<_>>(), "{src}");
            // The last paren of the select item holds the clauses.
            let paren = s.clauses[0].body.iter().rev().find_map(|n| match n {
                Node::Paren(p) => Some(p),
                _ => None,
            });
            let paren = paren.expect("a paren");
            assert_eq!(paren_clauses(&paren.body), Some(want), "{src}");
        }
        // The named window of a WINDOW clause.
        let src = "select sum(x) over w from t window w as (partition by a order by b)";
        let s = parse(src).expect("supported");
        let paren = first_paren(&s.clauses[2].body).expect("a paren");
        assert_eq!(
            paren_clauses(&paren.body),
            Some(vec![C::PartitionBy, C::OrderBy])
        );
        // Words that are only names or arguments here split nothing.
        for src in [
            "select f(rows, range, groups) from t",
            "select f(a, b) from t",
            "select coalesce(separator, 'x') from t",
        ] {
            let s = parse(src).expect("supported");
            let paren = first_paren(&s.clauses[0].body).expect("a paren");
            assert_eq!(paren_clauses(&paren.body), None, "{src}");
        }
    }

    #[test]
    fn leading_comment_goes_with_the_clause() {
        let src = "select a -- trailing\n-- own\nfrom t";
        let s = parse(src).expect("supported");
        let from = &s.clauses[1];
        assert_eq!(
            texts(src, &s, from.start..from.head.end),
            ["-- own", "from"]
        );
    }

    #[test]
    fn unsupported_is_none() {
        for src in [
            "alter table t add x int",
            "create function f() returns int",
            "grant select on t to u",
            "-- only a comment",
            "begin",
            "create or something view v as select 1",
            "(1)",
            "(alter table t)",
        ] {
            assert!(parse(src).is_none(), "{src}");
        }
        for src in [
            "create or replace materialized view v as select 1",
            "create temporary table t (a int)",
            "create unique index i on t (a)",
            "table t",
            "replace into t values (1)",
            "(select 1) union (select 2)",
            "((with x as (select 1) select * from x))",
        ] {
            assert!(parse(src).is_some(), "{src}");
        }
    }
}
