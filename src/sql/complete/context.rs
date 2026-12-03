//! Completion context: what kind of name fits at the cursor, the typed prefix
//! and the tables, CTEs and aliases in scope.
//!
//! [`analyze`] makes one pass over the lexer's tokens. It never fails, never
//! panics and runs in time linear in the number of tokens.

use std::collections::HashSet;

use super::super::{tokenize, Dialect, Token, TokenKind};

/// Maximum nesting of subquery levels; deeper `( SELECT` parentheses are
/// treated as plain parentheses.
const MAX_LEVELS: usize = 64;

/// What the analyzer found at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    /// The kind of name that fits at the cursor.
    pub kind: ContextKind,
    /// The identifier typed up to the cursor.
    pub prefix: Prefix,
    /// Tables, CTEs and aliases visible at the cursor.
    pub scope: Scope,
}

/// The identifier typed up to the cursor, possibly quoted or qualified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefix {
    /// The identifier typed up to the cursor, without quotes.
    pub text: String,
    /// The quote the user opened, `"` or `` ` ``.
    pub quote: Option<char>,
    /// Byte where the identifier starts, including its opening quote.
    pub start: usize,
    /// Byte where the identifier ends after the cursor (what `Tab` replaces).
    pub word_end: usize,
    /// The qualifier path before the identifier: `a.b.` gives `["a", "b"]`,
    /// without quotes.
    pub qualifier: Vec<String>,
}

/// The kind of name that fits at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextKind {
    /// Nothing fits: inside a string, comment or number, or where a new name
    /// is being declared (after `AS`).
    None,
    /// A keyword; `statement_start` when nothing precedes the cursor.
    Keyword {
        /// Whether the cursor is at the start of the statement.
        statement_start: bool,
    },
    /// A table name, after `FROM`, `JOIN`, `UPDATE`, `INTO`, `TABLE`, …
    TableName {
        /// The schema typed as qualifier (`app.|`).
        schema: Option<String>,
        /// Whether the table follows a `JOIN`.
        after_join: bool,
    },
    /// A column (or member) of a qualifier in an expression: `o.|`.
    ColumnOf {
        /// The qualifier path, without quotes.
        qualifier: Vec<String>,
    },
    /// An expression: columns, functions and keywords.
    Expression {
        /// Whether the cursor follows `JOIN … ON` directly.
        after_on: bool,
        /// The clause the expression belongs to.
        clause: Clause,
    },
    /// The column list of `INSERT INTO t (…)`.
    InsertColumns {
        /// The table being inserted into.
        table: TableRef,
    },
}

/// The clause an expression belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clause {
    /// The `SELECT` list.
    Select,
    /// `WHERE`.
    Where,
    /// `JOIN … ON`.
    On,
    /// `HAVING`.
    Having,
    /// `GROUP BY`.
    GroupBy,
    /// `ORDER BY`.
    OrderBy,
    /// `UPDATE … SET`.
    Set,
    /// `RETURNING`.
    Returning,
    /// `VALUES`.
    Values,
    /// Arguments of a function call.
    FunctionArgs,
    /// Any other expression position (`LIMIT`, `USING`, …).
    Other,
}

/// A table named in the statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRef {
    /// The schema, when the name is qualified.
    pub schema: Option<String>,
    /// The table name, without quotes.
    pub name: String,
}

/// What a table reference in scope refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A table or view of the database.
    Table(TableRef),
    /// A CTE of the statement, by name (its columns are in [`Scope::ctes`]).
    Cte(String),
    /// A subquery in `FROM`, with its derived columns.
    Subquery(Vec<DerivedColumn>),
}

/// A column derived from a `SELECT` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DerivedColumn {
    /// A named column.
    Named(String),
    /// `*` (`None`) or `q.*` (`Some(q)`).
    Star(Option<String>),
}

/// A table reference visible at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeTable {
    /// What the reference refers to.
    pub source: Source,
    /// The alias given to it.
    pub alias: Option<String>,
    /// 0 is the cursor's query level; 1, 2, … are the enclosing ones.
    pub level: usize,
    /// Byte of the reference in the statement.
    pub offset: usize,
}

/// A CTE visible at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cte {
    /// The CTE's name, without quotes.
    pub name: String,
    /// Its columns: the explicit list (`WITH x(a, b)`) or those derived from
    /// its `SELECT` list.
    pub columns: Vec<DerivedColumn>,
}

/// Names visible at the cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    /// Table references, sorted by `level`, then by `offset`.
    pub tables: Vec<ScopeTable>,
    /// CTEs visible at the cursor, innermost query level first.
    pub ctes: Vec<Cte>,
    /// Aliases of the `SELECT` list, filled in `ORDER BY`.
    pub select_aliases: Vec<String>,
}

/// Analyzes the statement `stmt` with the cursor at byte `cursor`.
///
/// `stmt` is the statement under the cursor (see
/// [`statement_at`](crate::sql::statement_at)). Never fails nor panics: an
/// out-of-range cursor is clamped and malformed SQL yields a best-effort
/// context. Runs in time linear in the number of tokens.
pub fn analyze(stmt: &str, cursor: usize, dialect: Dialect) -> Context {
    let mut cursor = cursor.min(stmt.len());
    while !stmt.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let mut toks = tokenize(stmt, dialect);
    let located = match locate(stmt, &toks, cursor, dialect) {
        Ok(found) => found,
        Err(split) => {
            // An open quoted name would swallow the rest of the statement:
            // end it where the typed name ends and lex the rest on its own.
            toks = tokenize_split(stmt, split, dialect);
            locate(stmt, &toks, cursor, dialect).unwrap_or_else(|_| Located::nothing(cursor))
        }
    };
    let mut a = Analyzer::new(stmt, &toks, &located);
    for (i, t) in toks.iter().enumerate() {
        if matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment) {
            continue;
        }
        if a.snap.is_none() && t.start >= located.anchor {
            a.snapshot();
        }
        a.step(i);
    }
    if a.snap.is_none() {
        a.snapshot();
    }
    a.finish();
    let (kind, scope) = a.result();
    Context {
        kind,
        prefix: located.prefix,
        scope,
    }
}

/// Keywords that call a function when followed by `(`.
const FUNCTION_KEYWORDS: &[&str] = &["CAST", "FILTER", "LEFT", "OVER", "REPLACE", "RIGHT", "ROW"];

/// Keywords that end an operand, after which an operator or keyword follows.
const OPERAND_KEYWORDS: &[&str] = &[
    "ASC",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "DEFAULT",
    "DESC",
    "END",
    "FIRST",
    "LAST",
    "NULL",
];

/// Unreserved words the lexer reads as identifiers but that act as operators
/// or prefixes, so an operand still follows them.
const OPERATOR_WORDS: &[&str] = &[
    "ANY", "ARRAY", "DIV", "ILIKE", "INTERVAL", "MOD", "RLIKE", "SIMILAR", "SOME", "XOR",
];

fn is_one_of(word: &str, list: &[&str]) -> bool {
    list.iter().any(|w| word.eq_ignore_ascii_case(w))
}

/// Where the cursor is, before any structure is known.
struct Located {
    /// The cursor is inside a string, comment, number or operator.
    inside: bool,
    prefix: Prefix,
    /// Start byte of the identifier token being typed.
    prefix_tok: Option<usize>,
    /// Start of the prefix including its qualifier: the structure seen
    /// before this byte decides the context.
    anchor: usize,
}

impl Located {
    fn nothing(cursor: usize) -> Located {
        Located {
            inside: true,
            prefix: empty_prefix(cursor),
            prefix_tok: None,
            anchor: cursor,
        }
    }
}

fn empty_prefix(cursor: usize) -> Prefix {
    Prefix {
        text: String::new(),
        quote: None,
        start: cursor,
        word_end: cursor,
        qualifier: Vec::new(),
    }
}

/// Finds the prefix and its qualifier at `cursor`. `Err(split)` asks for the
/// statement to be lexed again with a break at `split`, where the name typed
/// in an open quote ends.
fn locate(src: &str, toks: &[Token], cursor: usize, d: Dialect) -> Result<Located, usize> {
    let mut prefix = empty_prefix(cursor);
    let mut prefix_tok = None;
    // The token holding the cursor or ending at it.
    let idx = toks.partition_point(|t| t.end < cursor);
    let before = match toks.get(idx).filter(|t| t.start < cursor) {
        None => None,
        Some(t) => {
            let text = &src[t.start..t.end];
            match t.kind {
                TokenKind::Identifier | TokenKind::Keyword => {
                    prefix.text = src[t.start..cursor].to_string();
                    prefix.start = t.start;
                    prefix.word_end = t.end;
                    prefix_tok = Some(t.start);
                    idx.checked_sub(1)
                }
                TokenKind::QuotedIdentifier => {
                    let closed = quoted_closed(text);
                    if !closed {
                        let end = ident_end(src, cursor);
                        if end < t.end {
                            return Err(end);
                        }
                    }
                    // The opening quote is an ASCII `"` or `` ` ``.
                    let quote = char::from(src.as_bytes()[t.start]);
                    let body_end = if closed && cursor == t.end {
                        t.end - 1
                    } else {
                        cursor
                    };
                    prefix.text = unescape(&src[t.start + 1..body_end], quote);
                    prefix.quote = Some(quote);
                    prefix.start = t.start;
                    prefix.word_end = t.end;
                    prefix_tok = Some(t.start);
                    idx.checked_sub(1)
                }
                TokenKind::Whitespace => None,
                TokenKind::String if cursor == t.end && string_closed(text, d) => Some(idx),
                TokenKind::Comment if cursor == t.end && block_comment_closed(text, d) => Some(idx),
                TokenKind::String | TokenKind::Comment | TokenKind::Number => {
                    return Ok(Located::nothing(cursor));
                }
                _ if cursor < t.end => return Ok(Located::nothing(cursor)),
                _ => Some(idx),
            }
        }
    };
    // The qualifier: `name.` pairs right before the prefix.
    let mut anchor = prefix.start;
    let mut k = before;
    while let Some(dot) = k {
        let t = toks[dot];
        if dot == 0 || t.kind != TokenKind::Punct || &src[t.start..t.end] != "." {
            break;
        }
        let name = toks[dot - 1];
        if !matches!(
            name.kind,
            TokenKind::Identifier | TokenKind::QuotedIdentifier | TokenKind::Keyword
        ) {
            break;
        }
        prefix.qualifier.push(ident_text(src, name));
        anchor = name.start;
        k = (dot - 1).checked_sub(1);
    }
    prefix.qualifier.reverse();
    Ok(Located {
        inside: false,
        prefix,
        prefix_tok,
        anchor,
    })
}

fn tokenize_split(src: &str, split: usize, d: Dialect) -> Vec<Token> {
    let mut toks = tokenize(&src[..split], d);
    toks.extend(tokenize(&src[split..], d).into_iter().map(|t| Token {
        start: t.start + split,
        end: t.end + split,
        ..t
    }));
    toks
}

/// End of the identifier characters starting at `from` (always a char
/// boundary: it stops at an ASCII byte or the end).
fn ident_end(src: &str, from: usize) -> usize {
    let b = src.as_bytes();
    let mut i = from;
    while i < b.len()
        && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$' || b[i] >= 0x80)
    {
        i += 1;
    }
    i
}

/// The text of an identifier token, without quotes.
fn ident_text(src: &str, t: Token) -> String {
    let text = &src[t.start..t.end];
    if t.kind != TokenKind::QuotedIdentifier {
        return text.to_string();
    }
    let quote = char::from(src.as_bytes()[t.start]);
    let body = if quoted_closed(text) {
        &text[1..text.len() - 1]
    } else {
        &text[1..]
    };
    unescape(body, quote)
}

/// Turns doubled quotes into one.
fn unescape(body: &str, quote: char) -> String {
    let mut doubled = String::with_capacity(2);
    doubled.push(quote);
    doubled.push(quote);
    body.replace(&doubled, &quote.to_string())
}

/// Whether the quoted run opening at `b[open]` closes exactly at the end of
/// `b` (the lexer's rules: a doubled quote escapes it; with `backslash`,
/// `\x` too).
fn quoted_run_closed(b: &[u8], open: usize, backslash: bool) -> bool {
    let Some(&q) = b.get(open) else {
        return false;
    };
    let mut i = open + 1;
    while i < b.len() {
        if backslash && b[i] == b'\\' {
            i += 2;
        } else if b[i] == q {
            if b.get(i + 1) == Some(&q) {
                i += 2;
            } else {
                return i + 1 == b.len();
            }
        } else {
            i += 1;
        }
    }
    false
}

fn quoted_closed(text: &str) -> bool {
    quoted_run_closed(text.as_bytes(), 0, false)
}

/// Whether a string token (as the lexer produced it) has its closing quote.
fn string_closed(text: &str, d: Dialect) -> bool {
    let b = text.as_bytes();
    match b.first() {
        Some(b'$') => {
            let Some(p) = text[1..].find('$') else {
                return false;
            };
            let tag = &text[..p + 2];
            text.len() >= 2 * tag.len() && text.ends_with(tag)
        }
        Some(b'e' | b'E') => quoted_run_closed(b, 1, true),
        _ => quoted_run_closed(b, 0, d == Dialect::Mysql),
    }
}

/// Whether a comment token is a block comment with its closing `*/`. Line
/// comments run to the end of the line, so the cursor at their end is in
/// them.
fn block_comment_closed(text: &str, d: Dialect) -> bool {
    let b = text.as_bytes();
    if !text.starts_with("/*") {
        return false;
    }
    if d != Dialect::Postgres {
        return b.len() >= 4 && text.ends_with("*/");
    }
    // PostgreSQL block comments nest.
    let mut depth = 0usize;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
            depth = depth.saturating_sub(1);
            i += 2;
            if depth == 0 {
                return i == b.len();
            }
        } else {
            i += 1;
        }
    }
    false
}

/// What the statement of a query level is, where it matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StmtKind {
    Other,
    Insert,
    Update,
    Delete,
}

/// Progress through the first `SELECT` list of a level, whose items give the
/// level's derived columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelState {
    NotSeen,
    Collecting,
    Done,
}

/// Where a query level is in its statement.
#[derive(Debug)]
enum Mode {
    /// Before any word, or after `UNION`.
    Start,
    /// Only a keyword can come next (`INSERT |`, `DELETE |`, `CREATE |`).
    KeywordOnly,
    /// `GROUP`, `ORDER` or `PARTITION`, waiting for `BY`.
    PendingBy(Clause),
    /// An expression clause.
    Expr(Clause),
    /// A list of table references (`FROM`, `JOIN`, `UPDATE`, `INTO`, …).
    Tables(Tref),
    /// The CTE list of a `WITH`.
    With(WithSt),
}

/// Progress through one table reference.
#[derive(Debug)]
enum Tref {
    /// A table comes next; `lateral` after `LATERAL`.
    Expect { join: bool, lateral: bool },
    /// Reading `a.b.c`; `dot` after a trailing dot.
    Name {
        parts: Vec<String>,
        offset: usize,
        dot: bool,
        excluded: bool,
    },
    /// After a complete reference (`table` indexes the level's tables).
    After { table: Option<usize>, aliased: bool },
    /// After `AS`, waiting for the alias.
    Alias { table: Option<usize> },
    /// After `LEFT`, `OUTER`, `NATURAL`…, waiting for `JOIN`.
    Modifier,
}

/// Progress through a `WITH` list; the payload indexes the level's CTEs.
#[derive(Debug, Clone, Copy)]
enum WithSt {
    Name,
    AfterName(usize),
    AfterCols(usize),
    AfterAs(usize),
    AfterBody,
}

/// What an open parenthesis is.
#[derive(Debug)]
enum Role {
    /// Grouping or a list: the enclosing clause continues inside.
    Group,
    Function,
    /// `name(` in a table list.
    TableFunction,
    InsertColumns(TableRef),
    CteColumns(usize),
    /// `(subquery) alias(a, b)`; indexes the level's tables.
    AliasColumns(usize),
    /// A parenthesis where a table goes; a subquery when `SELECT` follows.
    Derived {
        lateral: bool,
    },
    CteBody(usize),
}

#[derive(Debug)]
struct Paren {
    role: Role,
    start: usize,
    /// The query level this parenthesis opened, if it holds a subquery.
    level: Option<usize>,
    /// Names listed in a `CteColumns` or `AliasColumns` parenthesis.
    names: Vec<String>,
}

#[derive(Debug)]
struct RawTable {
    source: Source,
    alias: Option<String>,
    offset: usize,
}

#[derive(Debug)]
struct CteDef {
    name: String,
    offset: usize,
    /// The name is the prefix being typed: not a CTE yet.
    hidden: bool,
    columns: Vec<DerivedColumn>,
    explicit: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Chain {
    /// Nothing yet.
    #[default]
    Start,
    /// `a` or `a.b`.
    Name,
    /// `a.`
    Dot,
    /// `*` or `a.*`.
    Star,
    /// Anything else.
    Broken,
}

/// The `SELECT` item being read: only its top-level tokens count.
#[derive(Debug, Default)]
struct Item {
    count: usize,
    chain: Chain,
    /// The last three token indices, newest first.
    last: [Option<usize>; 3],
    /// Skipping the `( … )` of `DISTINCT ON`.
    skip_group: bool,
}

/// One query level: the statement or a parenthesized subquery.
#[derive(Debug)]
struct Level {
    parent: Option<usize>,
    /// Whether the enclosing levels are visible (correlated subqueries);
    /// false for CTE bodies and non-`LATERAL` derived tables.
    sees_outer: bool,
    depth: usize,
    mode: Mode,
    /// Open parentheses of this level that are not subqueries.
    groups: usize,
    kind: StmtKind,
    tables: Vec<RawTable>,
    ctes: Vec<CteDef>,
    /// Lowercased names of the visible CTEs, for lookups.
    cte_names: HashSet<String>,
    cols: Vec<DerivedColumn>,
    aliases: Vec<String>,
    select: SelState,
    item: Item,
    /// Past a set operation after the cursor's branch: references no longer
    /// count.
    frozen: bool,
    awaiting_insert_target: bool,
    insert_target: Option<TableRef>,
    insert_paren_done: bool,
}

impl Level {
    fn new(parent: Option<usize>, sees_outer: bool, depth: usize) -> Level {
        Level {
            parent,
            sees_outer,
            depth,
            mode: Mode::Start,
            groups: 0,
            kind: StmtKind::Other,
            tables: Vec::new(),
            ctes: Vec::new(),
            cte_names: HashSet::new(),
            cols: Vec::new(),
            aliases: Vec::new(),
            select: SelState::NotSeen,
            item: Item::default(),
            frozen: false,
            awaiting_insert_target: false,
            insert_target: None,
            insert_paren_done: false,
        }
    }
}

/// The context at the anchor, taken when the pass reaches it.
struct Snap {
    level: usize,
    kind: ContextKind,
}

const KEYWORD: ContextKind = ContextKind::Keyword {
    statement_start: false,
};

/// The single pass over the significant tokens.
struct Analyzer<'a> {
    src: &'a str,
    toks: &'a [Token],
    loc: &'a Located,
    levels: Vec<Level>,
    parens: Vec<Paren>,
    cur: usize,
    prev: Option<usize>,
    prev2: Option<usize>,
    /// The last token was `(`: a `SELECT`/`WITH` now makes it a subquery.
    pending: bool,
    snap: Option<Snap>,
}

impl<'a> Analyzer<'a> {
    fn new(src: &'a str, toks: &'a [Token], loc: &'a Located) -> Analyzer<'a> {
        Analyzer {
            src,
            toks,
            loc,
            levels: vec![Level::new(None, true, 0)],
            parens: Vec::new(),
            cur: 0,
            prev: None,
            prev2: None,
            pending: false,
            snap: None,
        }
    }

    fn text(&self, i: usize) -> &'a str {
        let t = self.toks[i];
        &self.src[t.start..t.end]
    }

    fn name(&self, i: usize) -> String {
        ident_text(self.src, self.toks[i])
    }

    fn is_kw(&self, i: Option<usize>, word: &str) -> bool {
        i.is_some_and(|i| {
            self.toks[i].kind == TokenKind::Keyword && self.text(i).eq_ignore_ascii_case(word)
        })
    }

    fn is_punct(&self, i: Option<usize>, p: &str) -> bool {
        i.is_some_and(|i| self.toks[i].kind == TokenKind::Punct && self.text(i) == p)
    }

    fn is_prefix(&self, i: usize) -> bool {
        self.loc.prefix_tok == Some(self.toks[i].start)
    }

    fn step(&mut self, i: usize) {
        if std::mem::take(&mut self.pending)
            && (self.is_kw(Some(i), "SELECT") || self.is_kw(Some(i), "WITH"))
        {
            self.open_level();
        }
        let t = self.toks[i];
        let text = self.text(i);
        if t.kind == TokenKind::Punct && text == "(" {
            self.open_paren(i);
        } else if t.kind == TokenKind::Punct && text == ")" {
            self.close_paren(Some(i));
        } else if self.levels[self.cur].groups > 0 {
            self.group_token(i);
        } else {
            match t.kind {
                TokenKind::Keyword => {
                    if !self.keyword(i) {
                        self.record(i);
                    }
                }
                TokenKind::Identifier | TokenKind::QuotedIdentifier => self.name_token(i),
                TokenKind::Punct if text == "," => self.comma(),
                TokenKind::Punct if text == "." => self.dot(i),
                _ => self.record(i),
            }
        }
        self.prev2 = self.prev;
        self.prev = Some(i);
    }

    /// Changes the mode of the current level, completing a pending table
    /// name and the `SELECT` list it leaves.
    fn set_mode(&mut self, mode: Mode) {
        let cur = self.cur;
        self.finish_name(cur);
        self.finish_select(cur, matches!(mode, Mode::Expr(Clause::Select)));
        self.levels[cur].mode = mode;
    }

    fn expect_table(&mut self, join: bool) {
        self.set_mode(Mode::Tables(Tref::Expect {
            join,
            lateral: false,
        }));
    }

    /// Handles a keyword at the top of the current level. Returns false when
    /// it is just part of an expression.
    fn keyword(&mut self, i: usize) -> bool {
        let up = self.text(i).to_ascii_uppercase();
        let up = up.as_str();
        let cur = self.cur;
        if let Mode::With(w) = self.levels[cur].mode {
            match (w, up) {
                (WithSt::Name, "RECURSIVE") | (WithSt::AfterAs(_), "NOT" | "MATERIALIZED") => {
                    return true;
                }
                (WithSt::AfterName(c) | WithSt::AfterCols(c), "AS") => {
                    self.levels[cur].mode = Mode::With(WithSt::AfterAs(c));
                    return true;
                }
                _ => {}
            }
        }
        let in_tables = matches!(self.levels[cur].mode, Mode::Tables(_));
        if in_tables {
            match up {
                "AS" => {
                    let table = match &self.levels[cur].mode {
                        Mode::Tables(Tref::Name { dot: false, .. }) => Some(self.finish_name(cur)),
                        Mode::Tables(Tref::After {
                            table,
                            aliased: false,
                        }) => Some(*table),
                        _ => None,
                    };
                    if let Some(table) = table {
                        self.levels[cur].mode = Mode::Tables(Tref::Alias { table });
                        return true;
                    }
                }
                "LEFT" | "RIGHT" | "FULL" | "INNER" | "CROSS" | "OUTER" | "NATURAL" => {
                    self.finish_name(cur);
                    self.levels[cur].mode = Mode::Tables(Tref::Modifier);
                    return true;
                }
                "IF" | "NOT" | "EXISTS"
                    if matches!(self.levels[cur].mode, Mode::Tables(Tref::Expect { .. })) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        let at_start = matches!(self.levels[cur].mode, Mode::Start);
        let prev = self.prev;
        match up {
            "SELECT" => {
                self.set_mode(Mode::Expr(Clause::Select));
                let l = &mut self.levels[cur];
                if l.select == SelState::NotSeen {
                    l.select = SelState::Collecting;
                }
            }
            "FROM" => self.expect_table(false),
            "JOIN" => self.expect_table(true),
            "ON" => {
                if in_tables {
                    self.set_mode(Mode::Expr(Clause::On));
                } else if matches!(self.levels[cur].mode, Mode::Expr(Clause::Select))
                    && self.is_kw(prev, "DISTINCT")
                {
                    // `DISTINCT ON (…)`: not an item of the list.
                    self.levels[cur].item.skip_group = true;
                } else {
                    self.set_mode(Mode::Expr(Clause::Other));
                }
            }
            "USING" if in_tables && self.levels[cur].kind == StmtKind::Delete => {
                self.expect_table(false);
            }
            "USING" | "LIMIT" | "OFFSET" | "WINDOW" => self.set_mode(Mode::Expr(Clause::Other)),
            "WHERE" => self.set_mode(Mode::Expr(Clause::Where)),
            "HAVING" => self.set_mode(Mode::Expr(Clause::Having)),
            "GROUP" => self.set_mode(Mode::PendingBy(Clause::GroupBy)),
            "ORDER" => self.set_mode(Mode::PendingBy(Clause::OrderBy)),
            "PARTITION" => self.set_mode(Mode::PendingBy(Clause::Other)),
            "BY" => match self.levels[cur].mode {
                Mode::PendingBy(c) => self.set_mode(Mode::Expr(c)),
                _ => return false,
            },
            "UNION" | "INTERSECT" | "EXCEPT" => self.set_operation(),
            "SET" => self.set_mode(Mode::Expr(Clause::Set)),
            "RETURNING" => self.set_mode(Mode::Expr(Clause::Returning)),
            "VALUES" => self.set_mode(Mode::Expr(Clause::Values)),
            "INSERT" => {
                self.levels[cur].kind = StmtKind::Insert;
                self.set_mode(Mode::KeywordOnly);
            }
            "REPLACE" if at_start => {
                self.levels[cur].kind = StmtKind::Insert;
                self.set_mode(Mode::KeywordOnly);
            }
            "INTO" => {
                self.expect_table(false);
                let l = &mut self.levels[cur];
                l.awaiting_insert_target = l.kind == StmtKind::Insert && l.insert_target.is_none();
            }
            "UPDATE" => {
                let duplicate = self
                    .prev2
                    .is_some_and(|p| self.text(p).eq_ignore_ascii_case("DUPLICATE"));
                if self.is_kw(prev, "KEY") && duplicate {
                    // MySQL `ON DUPLICATE KEY UPDATE a = …`.
                    self.set_mode(Mode::Expr(Clause::Set));
                } else if self.is_kw(prev, "DO")
                    || self.is_kw(prev, "FOR")
                    || self.is_kw(prev, "KEY")
                {
                    // `DO UPDATE SET`, `FOR [NO KEY] UPDATE`.
                    self.set_mode(Mode::KeywordOnly);
                } else {
                    if at_start {
                        self.levels[cur].kind = StmtKind::Update;
                    }
                    self.expect_table(false);
                }
            }
            "DELETE" => {
                if at_start {
                    self.levels[cur].kind = StmtKind::Delete;
                }
                self.set_mode(Mode::KeywordOnly);
            }
            "TABLE" | "TRUNCATE" => self.expect_table(false),
            "DESC" if prev.is_none() && cur == 0 => self.expect_table(false),
            "WITH" if at_start => self.set_mode(Mode::With(WithSt::Name)),
            _ => match self.levels[cur].mode {
                Mode::Start | Mode::Tables(_) | Mode::PendingBy(_) => {
                    self.set_mode(Mode::KeywordOnly);
                }
                _ => return false,
            },
        }
        true
    }

    /// `UNION`, `INTERSECT` or `EXCEPT`: the next branch has its own tables.
    fn set_operation(&mut self) {
        self.set_mode(Mode::Start);
        let cur = self.cur;
        if self.snap.is_none() {
            // The cursor is in a later branch.
            self.levels[cur].tables.clear();
        } else if self.on_cursor_path(cur) {
            self.levels[cur].frozen = true;
        }
    }

    /// Whether `lvl` is the cursor's level or encloses it.
    fn on_cursor_path(&self, lvl: usize) -> bool {
        let mut l = self.snap.as_ref().map(|s| s.level);
        while let Some(x) = l {
            if x == lvl {
                return true;
            }
            l = self.levels[x].parent;
        }
        false
    }

    fn name_token(&mut self, i: usize) {
        let cur = self.cur;
        match self.levels[cur].mode {
            Mode::Tables(_) => self.table_name(i),
            Mode::With(WithSt::Name) => {
                let name = self.name(i);
                let hidden = self.is_prefix(i);
                let offset = self.toks[i].start;
                let l = &mut self.levels[cur];
                if !hidden {
                    l.cte_names.insert(name.to_ascii_lowercase());
                }
                l.ctes.push(CteDef {
                    name,
                    offset,
                    hidden,
                    columns: Vec::new(),
                    explicit: false,
                });
                l.mode = Mode::With(WithSt::AfterName(l.ctes.len() - 1));
            }
            Mode::Start => {
                let describe = self.prev.is_none()
                    && cur == 0
                    && self.toks[i].kind == TokenKind::Identifier
                    && self.text(i).eq_ignore_ascii_case("DESCRIBE");
                self.levels[cur].mode = if describe {
                    Mode::Tables(Tref::Expect {
                        join: false,
                        lateral: false,
                    })
                } else {
                    Mode::KeywordOnly
                };
            }
            _ => self.record(i),
        }
    }

    /// A name in a table list: a table, a part of one or an alias.
    fn table_name(&mut self, i: usize) {
        let cur = self.cur;
        let name = self.name(i);
        let excluded = self.is_prefix(i);
        let offset = self.toks[i].start;
        let bare = self.toks[i].kind == TokenKind::Identifier;
        let Mode::Tables(tref) = &mut self.levels[cur].mode else {
            return;
        };
        let alias_of = match tref {
            Tref::Expect { lateral, .. } => {
                if bare && name.eq_ignore_ascii_case("LATERAL") {
                    *lateral = true;
                } else if !(bare && name.eq_ignore_ascii_case("ONLY")) {
                    *tref = Tref::Name {
                        parts: vec![name],
                        offset,
                        dot: false,
                        excluded,
                    };
                }
                return;
            }
            Tref::Name {
                parts,
                dot,
                excluded: ex,
                ..
            } if *dot => {
                parts.push(name);
                *dot = false;
                *ex |= excluded;
                return;
            }
            Tref::Name { .. } => self.finish_name(cur),
            Tref::After {
                table,
                aliased: false,
            }
            | Tref::Alias { table } => *table,
            Tref::After { aliased: true, .. } | Tref::Modifier => return,
        };
        if !excluded {
            if let Some(t) = alias_of.and_then(|t| self.levels[cur].tables.get_mut(t)) {
                t.alias = Some(name);
            }
        }
        self.levels[cur].mode = Mode::Tables(Tref::After {
            table: alias_of,
            aliased: true,
        });
    }

    /// Completes the table name being read in `lvl`, adding it to the
    /// level's references. Returns its index there.
    fn finish_name(&mut self, lvl: usize) -> Option<usize> {
        if !matches!(self.levels[lvl].mode, Mode::Tables(Tref::Name { .. })) {
            return None;
        }
        let after = Mode::Tables(Tref::After {
            table: None,
            aliased: false,
        });
        let Mode::Tables(Tref::Name {
            mut parts,
            offset,
            dot,
            excluded,
        }) = std::mem::replace(&mut self.levels[lvl].mode, after)
        else {
            return None;
        };
        if dot {
            return None;
        }
        let name = parts.pop()?;
        let target = TableRef {
            schema: parts.pop(),
            name,
        };
        let l = &mut self.levels[lvl];
        if l.awaiting_insert_target {
            l.awaiting_insert_target = false;
            l.insert_target = Some(target.clone());
        }
        if excluded {
            return None;
        }
        let source = if target.schema.is_none() && self.cte_visible(lvl, &target.name) {
            Source::Cte(target.name)
        } else {
            Source::Table(target)
        };
        let table = self.push_table(lvl, source, offset);
        self.levels[lvl].mode = Mode::Tables(Tref::After {
            table,
            aliased: false,
        });
        table
    }

    fn push_table(&mut self, lvl: usize, source: Source, offset: usize) -> Option<usize> {
        let l = &mut self.levels[lvl];
        if l.frozen {
            return None;
        }
        l.tables.push(RawTable {
            source,
            alias: None,
            offset,
        });
        Some(l.tables.len() - 1)
    }

    /// Whether a CTE named `name` is visible from `lvl` (bounded by the
    /// nesting limit).
    fn cte_visible(&self, lvl: usize, name: &str) -> bool {
        let key = name.to_ascii_lowercase();
        let mut l = Some(lvl);
        while let Some(x) = l {
            if self.levels[x].cte_names.contains(&key) {
                return true;
            }
            l = self.levels[x].parent;
        }
        false
    }

    fn comma(&mut self) {
        let cur = self.cur;
        match self.levels[cur].mode {
            Mode::Expr(Clause::Select) => {
                if self.levels[cur].select == SelState::Collecting {
                    self.finish_item(cur);
                }
            }
            // `FROM a JOIN b ON …, c`: back to the table list.
            Mode::Tables(_) | Mode::Expr(Clause::On) => self.expect_table(false),
            Mode::With(WithSt::AfterBody) => self.levels[cur].mode = Mode::With(WithSt::Name),
            _ => {}
        }
    }

    fn dot(&mut self, i: usize) {
        if let Mode::Tables(tref) = &mut self.levels[self.cur].mode {
            if let Tref::Name { dot, .. } = tref {
                *dot = true;
            }
            return;
        }
        self.record(i);
    }

    /// A token inside a parenthesis that is not a subquery: only the names
    /// of a column list matter.
    fn group_token(&mut self, i: usize) {
        if !matches!(
            self.toks[i].kind,
            TokenKind::Identifier | TokenKind::QuotedIdentifier
        ) {
            return;
        }
        let lists = self
            .parens
            .last()
            .is_some_and(|p| matches!(p.role, Role::CteColumns(_) | Role::AliasColumns(_)));
        if lists {
            let name = self.name(i);
            if let Some(p) = self.parens.last_mut() {
                p.names.push(name);
            }
        }
    }

    fn open_paren(&mut self, i: usize) {
        let cur = self.cur;
        let role = if self.levels[cur].groups > 0 {
            self.expr_paren_role()
        } else {
            self.record(i);
            self.top_paren_role()
        };
        self.levels[cur].groups += 1;
        self.parens.push(Paren {
            role,
            start: self.toks[i].start,
            level: None,
            names: Vec::new(),
        });
        self.pending = true;
    }

    fn expr_paren_role(&self) -> Role {
        let Some(p) = self.prev else {
            return Role::Group;
        };
        match self.toks[p].kind {
            TokenKind::Identifier | TokenKind::QuotedIdentifier => Role::Function,
            TokenKind::Keyword if is_one_of(self.text(p), FUNCTION_KEYWORDS) => Role::Function,
            _ => Role::Group,
        }
    }

    /// The role of a parenthesis at the top of the current level.
    fn top_paren_role(&mut self) -> Role {
        let cur = self.cur;
        match &self.levels[cur].mode {
            Mode::Tables(Tref::Expect { lateral, .. }) => Role::Derived { lateral: *lateral },
            Mode::Tables(Tref::Name { dot: false, .. }) => {
                if self.levels[cur].awaiting_insert_target {
                    self.finish_name(cur);
                    return self.insert_columns_role(cur).unwrap_or(Role::Group);
                }
                // `name(`: a table function, not a table.
                self.levels[cur].mode = Mode::Tables(Tref::After {
                    table: None,
                    aliased: false,
                });
                Role::TableFunction
            }
            Mode::Tables(Tref::After { table, aliased }) => {
                let (table, aliased) = (*table, *aliased);
                if let Some(role) = self.insert_columns_role(cur) {
                    return role;
                }
                let l = &self.levels[cur];
                match table {
                    Some(t)
                        if aliased
                            && matches!(
                                l.tables.get(t).map(|x| &x.source),
                                Some(Source::Subquery(_))
                            ) =>
                    {
                        Role::AliasColumns(t)
                    }
                    _ => Role::Group,
                }
            }
            Mode::With(WithSt::AfterName(c)) => Role::CteColumns(*c),
            Mode::With(WithSt::AfterAs(c)) => Role::CteBody(*c),
            Mode::Expr(_) | Mode::Start | Mode::KeywordOnly | Mode::PendingBy(_) => {
                self.expr_paren_role()
            }
            Mode::Tables(_) | Mode::With(_) => Role::Group,
        }
    }

    /// The first parenthesis after `INSERT INTO t`.
    fn insert_columns_role(&mut self, lvl: usize) -> Option<Role> {
        let l = &mut self.levels[lvl];
        if l.kind != StmtKind::Insert || l.insert_paren_done {
            return None;
        }
        let table = l.insert_target.clone()?;
        l.insert_paren_done = true;
        Some(Role::InsertColumns(table))
    }

    /// Turns the parenthesis just opened into a subquery level.
    fn open_level(&mut self) {
        let cur = self.cur;
        let depth = self.levels[cur].depth + 1;
        if depth >= MAX_LEVELS {
            return;
        }
        let Some(p) = self.parens.last_mut() else {
            return;
        };
        let sees_outer = !matches!(p.role, Role::CteBody(_) | Role::Derived { lateral: false });
        let idx = self.levels.len();
        p.level = Some(idx);
        let l = &mut self.levels[cur];
        l.groups = l.groups.saturating_sub(1);
        self.levels.push(Level::new(Some(cur), sees_outer, depth));
        self.cur = idx;
    }

    /// Closes the innermost parenthesis; `tok` is the `)` (none at the end).
    fn close_paren(&mut self, tok: Option<usize>) {
        let Some(p) = self.parens.pop() else {
            return;
        };
        if let Some(child) = p.level {
            self.end_level(child);
            self.cur = self.levels[child].parent.unwrap_or(0);
        } else {
            let l = &mut self.levels[self.cur];
            l.groups = l.groups.saturating_sub(1);
        }
        let cur = self.cur;
        let child_cols = |s: &mut Self| {
            p.level
                .map(|c| std::mem::take(&mut s.levels[c].cols))
                .unwrap_or_default()
        };
        match p.role {
            Role::Derived { .. } => {
                let table = match p.level {
                    Some(_) => {
                        let cols = child_cols(self);
                        self.push_table(cur, Source::Subquery(cols), p.start)
                    }
                    None => None,
                };
                self.levels[cur].mode = Mode::Tables(Tref::After {
                    table,
                    aliased: false,
                });
            }
            Role::CteBody(c) => {
                let cols = child_cols(self);
                if let Some(cte) = self.levels[cur].ctes.get_mut(c) {
                    if !cte.explicit {
                        cte.columns = cols;
                    }
                }
                self.levels[cur].mode = Mode::With(WithSt::AfterBody);
            }
            Role::CteColumns(c) => {
                if let Some(cte) = self.levels[cur].ctes.get_mut(c) {
                    cte.columns = p.names.into_iter().map(DerivedColumn::Named).collect();
                    cte.explicit = true;
                }
                self.levels[cur].mode = Mode::With(WithSt::AfterCols(c));
            }
            Role::AliasColumns(t) => {
                if let Some(RawTable {
                    source: Source::Subquery(cols),
                    ..
                }) = self.levels[cur].tables.get_mut(t)
                {
                    *cols = p.names.into_iter().map(DerivedColumn::Named).collect();
                }
            }
            Role::Group | Role::Function | Role::TableFunction | Role::InsertColumns(_) => {}
        }
        if let Some(i) = tok {
            if self.levels[cur].groups == 0 {
                self.record(i);
            }
        }
    }

    fn end_level(&mut self, lvl: usize) {
        self.finish_name(lvl);
        self.finish_select(lvl, false);
    }

    /// Completes the first `SELECT` list of `lvl` unless it continues.
    fn finish_select(&mut self, lvl: usize, continues: bool) {
        let l = &self.levels[lvl];
        if !continues
            && matches!(l.mode, Mode::Expr(Clause::Select))
            && l.select == SelState::Collecting
        {
            self.finish_item(lvl);
            self.levels[lvl].select = SelState::Done;
        }
    }

    /// Adds a top-level token of the current level to the `SELECT` item
    /// being read, when the level is in its first `SELECT` list.
    fn record(&mut self, i: usize) {
        let t = self.toks[i];
        let text = self.text(i);
        let l = &mut self.levels[self.cur];
        if !matches!(l.mode, Mode::Expr(Clause::Select)) || l.select != SelState::Collecting {
            return;
        }
        let item = &mut l.item;
        if item.count == 0 {
            if item.skip_group {
                if text == ")" {
                    item.skip_group = false;
                }
                return;
            }
            if t.kind == TokenKind::Keyword
                && (text.eq_ignore_ascii_case("DISTINCT") || text.eq_ignore_ascii_case("ALL"))
            {
                return;
            }
        }
        item.count += 1;
        item.chain = match (item.chain, t.kind, text) {
            (Chain::Start | Chain::Dot, TokenKind::Identifier | TokenKind::QuotedIdentifier, _) => {
                Chain::Name
            }
            (Chain::Start | Chain::Dot, TokenKind::Operator, "*") => Chain::Star,
            (Chain::Name, TokenKind::Punct, ".") => Chain::Dot,
            _ => Chain::Broken,
        };
        item.last = [Some(i), item.last[0], item.last[1]];
    }

    /// Completes the `SELECT` item being read in `lvl`.
    fn finish_item(&mut self, lvl: usize) {
        let item = std::mem::take(&mut self.levels[lvl].item);
        if let Some((col, alias)) = self.derive(&item) {
            let l = &mut self.levels[lvl];
            l.cols.push(col);
            l.aliases.extend(alias);
        }
    }

    /// The column a `SELECT` item derives, with its explicit alias.
    fn derive(&self, item: &Item) -> Option<(DerivedColumn, Option<String>)> {
        let [last, prev, prev2] = item.last;
        let last = last?;
        let kind = self.toks[last].kind;
        let aliased = |name: String| Some((DerivedColumn::Named(name.clone()), Some(name)));
        if self.is_kw(prev, "AS")
            && matches!(
                kind,
                TokenKind::Identifier | TokenKind::QuotedIdentifier | TokenKind::Keyword
            )
        {
            return aliased(self.name(last));
        }
        match item.chain {
            Chain::Name => Some((DerivedColumn::Named(self.name(last)), None)),
            Chain::Star => {
                let qualifier = if self.is_punct(prev, ".") {
                    prev2.map(|q| self.name(q))
                } else {
                    None
                };
                Some((DerivedColumn::Star(qualifier), None))
            }
            _ => {
                // `expr alias` without `AS`.
                let implicit = matches!(kind, TokenKind::Identifier | TokenKind::QuotedIdentifier)
                    && prev.is_some_and(|p| {
                        matches!(
                            self.toks[p].kind,
                            TokenKind::Identifier
                                | TokenKind::QuotedIdentifier
                                | TokenKind::Number
                                | TokenKind::String
                        ) || self.is_punct(Some(p), ")")
                            || self.is_kw(Some(p), "END")
                    });
                if implicit {
                    aliased(self.name(last))
                } else {
                    None
                }
            }
        }
    }

    /// Whether the token at `i` (the last before the anchor) ends an operand,
    /// so that an operator or keyword comes next.
    fn ends_operand(&self, i: usize) -> bool {
        let text = self.text(i);
        match self.toks[i].kind {
            TokenKind::Identifier => !is_one_of(text, OPERATOR_WORDS),
            TokenKind::QuotedIdentifier | TokenKind::Number | TokenKind::String => true,
            TokenKind::Punct => text == ")" || text == "]",
            // `SELECT *` or `t.*`, not a multiplication.
            TokenKind::Operator => {
                text == "*"
                    && (self.prev2.is_none()
                        || self.is_kw(self.prev2, "SELECT")
                        || [",", ".", "("].iter().any(|p| self.is_punct(self.prev2, p)))
            }
            TokenKind::Keyword => is_one_of(text, OPERAND_KEYWORDS),
            _ => false,
        }
    }

    fn snapshot(&mut self) {
        let kind = if self.loc.inside {
            ContextKind::None
        } else {
            self.decide()
        };
        self.snap = Some(Snap {
            level: self.cur,
            kind,
        });
    }

    /// The context kind at the anchor, from the state before it.
    fn decide(&self) -> ContextKind {
        let qualifier = &self.loc.prefix.qualifier;
        let prev = self.prev;
        if self.is_kw(prev, "AS") {
            return ContextKind::None;
        }
        let l = &self.levels[self.cur];
        if l.groups > 0 {
            let inner = self
                .parens
                .iter()
                .rev()
                .take(l.groups)
                .find(|p| !matches!(p.role, Role::Group));
            return match inner {
                Some(Paren {
                    role: Role::Function | Role::TableFunction,
                    ..
                }) => self.expression(Clause::FunctionArgs),
                Some(Paren {
                    role: Role::InsertColumns(table),
                    ..
                }) => {
                    if qualifier.is_empty()
                        && (self.is_punct(prev, "(") || self.is_punct(prev, ","))
                    {
                        ContextKind::InsertColumns {
                            table: table.clone(),
                        }
                    } else {
                        ContextKind::None
                    }
                }
                Some(Paren {
                    role: Role::Derived { .. } | Role::CteBody(_),
                    start,
                    ..
                }) => {
                    // `FROM (|` and `AS (|`: a subquery starts.
                    if qualifier.is_empty() && prev.is_some_and(|p| self.toks[p].start == *start) {
                        KEYWORD
                    } else {
                        ContextKind::None
                    }
                }
                Some(_) => ContextKind::None,
                None => match l.mode {
                    Mode::Expr(c) => self.expression(c),
                    _ => self.expression(Clause::Other),
                },
            };
        }
        let keyword = |k: ContextKind| {
            if qualifier.is_empty() {
                k
            } else {
                ContextKind::None
            }
        };
        match &l.mode {
            Mode::Start => keyword(ContextKind::Keyword {
                statement_start: prev.is_none(),
            }),
            Mode::Expr(c) => self.expression(*c),
            Mode::Tables(Tref::Expect { join, .. }) => ContextKind::TableName {
                schema: qualifier.last().cloned(),
                after_join: *join,
            },
            Mode::Tables(Tref::Name { dot: true, .. } | Tref::Alias { .. })
            | Mode::With(WithSt::Name) => ContextKind::None,
            Mode::KeywordOnly | Mode::PendingBy(_) | Mode::Tables(_) | Mode::With(_) => {
                keyword(KEYWORD)
            }
        }
    }

    fn expression(&self, clause: Clause) -> ContextKind {
        let qualifier = &self.loc.prefix.qualifier;
        if !qualifier.is_empty() {
            return ContextKind::ColumnOf {
                qualifier: qualifier.clone(),
            };
        }
        if self.prev.is_some_and(|p| self.ends_operand(p)) {
            return KEYWORD;
        }
        ContextKind::Expression {
            after_on: clause == Clause::On && self.is_kw(self.prev, "ON"),
            clause,
        }
    }

    /// Closes what is still open at the end of the statement.
    fn finish(&mut self) {
        while !self.parens.is_empty() {
            self.close_paren(None);
        }
        let cur = self.cur;
        self.end_level(cur);
    }

    fn result(self) -> (ContextKind, Scope) {
        let Some(snap) = self.snap else {
            return (ContextKind::None, Scope::default());
        };
        let mut tables = Vec::new();
        let mut level = 0;
        let mut l = Some(snap.level);
        while let Some(x) = l {
            let lv = &self.levels[x];
            tables.extend(lv.tables.iter().map(|t| ScopeTable {
                source: t.source.clone(),
                alias: t.alias.clone(),
                level,
                offset: t.offset,
            }));
            if !lv.sees_outer {
                break;
            }
            l = lv.parent;
            level += 1;
        }
        tables.sort_by_key(|t| (t.level, t.offset));
        let mut ctes = Vec::new();
        let mut l = Some(snap.level);
        while let Some(x) = l {
            let lv = &self.levels[x];
            ctes.extend(
                lv.ctes
                    .iter()
                    .filter(|c| !c.hidden && c.offset < self.loc.anchor)
                    .map(|c| Cte {
                        name: c.name.clone(),
                        columns: c.columns.clone(),
                    }),
            );
            l = lv.parent;
        }
        let select_aliases = match snap.kind {
            ContextKind::Expression {
                clause: Clause::OrderBy,
                ..
            } => self.levels[snap.level].aliases.clone(),
            _ => Vec::new(),
        };
        (
            snap.kind,
            Scope {
                tables,
                ctes,
                select_aliases,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Dialect; 4] = [
        Dialect::Generic,
        Dialect::Postgres,
        Dialect::Mysql,
        Dialect::Sqlite,
    ];

    /// Analyzes `src`, where `|` marks the cursor.
    fn ctx(src: &str, d: Dialect) -> Context {
        let (sql, cursor) = strip(src);
        analyze(&sql, cursor, d)
    }

    fn strip(src: &str) -> (String, usize) {
        let cursor = src.find('|').expect("test SQL marks the cursor with |");
        (format!("{}{}", &src[..cursor], &src[cursor + 1..]), cursor)
    }

    /// Byte offset of `needle` in `src` without the cursor mark.
    fn at(src: &str, needle: &str) -> usize {
        strip(src).0.find(needle).expect("needle in test SQL")
    }

    fn table(schema: Option<&str>, name: &str) -> Source {
        Source::Table(TableRef {
            schema: schema.map(str::to_string),
            name: name.to_string(),
        })
    }

    fn named(cols: &[&str]) -> Vec<DerivedColumn> {
        cols.iter()
            .map(|c| DerivedColumn::Named(c.to_string()))
            .collect()
    }

    fn st(source: Source, alias: Option<&str>, level: usize, offset: usize) -> ScopeTable {
        ScopeTable {
            source,
            alias: alias.map(str::to_string),
            level,
            offset,
        }
    }

    fn tname(schema: Option<&str>, after_join: bool) -> ContextKind {
        ContextKind::TableName {
            schema: schema.map(str::to_string),
            after_join,
        }
    }

    fn expr(clause: Clause) -> ContextKind {
        ContextKind::Expression {
            after_on: false,
            clause,
        }
    }

    const KEYWORD: ContextKind = ContextKind::Keyword {
        statement_start: false,
    };

    /// Sources of the scope's tables with their levels.
    fn levels(c: &Context) -> Vec<(Source, usize)> {
        c.scope
            .tables
            .iter()
            .map(|t| (t.source.clone(), t.level))
            .collect()
    }

    #[test]
    fn table_positions() {
        for d in ALL {
            for src in [
                "SELECT * FROM |",
                "UPDATE |",
                "INSERT INTO |",
                "SELECT * FROM a, |",
                "SELECT * FROM a JOIN b ON a.id = b.id, |",
                "TRUNCATE TABLE |",
                "TRUNCATE |",
                "DESCRIBE |",
                "DESC |",
                "TABLE |",
                "DELETE FROM |",
                "DROP TABLE IF EXISTS |",
            ] {
                assert_eq!(ctx(src, d).kind, tname(None, false), "{src} ({d:?})");
            }
            assert_eq!(ctx("SELECT * FROM a JOIN |", d).kind, tname(None, true));
            assert_eq!(
                ctx("SELECT * FROM a CROSS JOIN |", d).kind,
                tname(None, true)
            );
            let c = ctx("SELECT * FROM a LEFT OUTER JOIN app.|", d);
            assert_eq!(c.kind, tname(Some("app"), true));
            assert_eq!(c.prefix.qualifier, vec!["app".to_string()]);

            let c = ctx("SELECT * FROM ord|", d);
            assert_eq!(c.kind, tname(None, false));
            assert_eq!(c.prefix.text, "ord");
            assert_eq!((c.prefix.start, c.prefix.word_end), (14, 17));
            // The name being typed is not a reference yet.
            assert!(c.scope.tables.is_empty(), "{:?}", c.scope);
        }
    }

    #[test]
    fn column_of_alias() {
        for d in ALL {
            let src = "SELECT o.| FROM orders o";
            let c = ctx(src, d);
            assert_eq!(
                c.kind,
                ContextKind::ColumnOf {
                    qualifier: vec!["o".into()]
                }
            );
            assert_eq!(
                c.prefix,
                Prefix {
                    text: String::new(),
                    quote: None,
                    start: 9,
                    word_end: 9,
                    qualifier: vec!["o".into()],
                }
            );
            assert_eq!(
                c.scope.tables,
                vec![st(table(None, "orders"), Some("o"), 0, at(src, "orders"))]
            );

            let c = ctx("SELECT o.na|me FROM orders o", d);
            assert_eq!(c.prefix.text, "na");
            assert_eq!((c.prefix.start, c.prefix.word_end), (9, 13));
            assert_eq!(c.prefix.qualifier, vec!["o".to_string()]);

            let src = "SELECT app.orders.| FROM app.orders";
            let c = ctx(src, d);
            assert_eq!(
                c.kind,
                ContextKind::ColumnOf {
                    qualifier: vec!["app".into(), "orders".into()]
                }
            );
            assert_eq!(
                c.scope.tables,
                vec![st(
                    table(Some("app"), "orders"),
                    None,
                    0,
                    at(src, "FROM app") + 5
                )]
            );
        }
        let c = ctx("SELECT \"O\".| FROM orders AS \"O\"", Dialect::Postgres);
        assert_eq!(
            c.kind,
            ContextKind::ColumnOf {
                qualifier: vec!["O".into()]
            }
        );
        assert_eq!(c.scope.tables[0].alias.as_deref(), Some("O"));
    }

    #[test]
    fn from_after_cursor_is_in_scope() {
        for d in ALL {
            let src =
                "SELECT | FROM orders o JOIN customers AS c ON c.id = o.customer_id WHERE 1 = 1";
            let c = ctx(src, d);
            assert_eq!(c.kind, expr(Clause::Select));
            assert_eq!(
                c.scope.tables,
                vec![
                    st(table(None, "orders"), Some("o"), 0, at(src, "orders")),
                    st(table(None, "customers"), Some("c"), 0, at(src, "customers")),
                ]
            );
        }
    }

    #[test]
    fn subquery_levels() {
        for d in ALL {
            let c = ctx("SELECT * FROM a WHERE x IN (SELECT | FROM b)", d);
            assert_eq!(c.kind, expr(Clause::Select));
            assert_eq!(
                levels(&c),
                vec![(table(None, "b"), 0), (table(None, "a"), 1)]
            );

            let src = "SELECT s.| FROM (SELECT id, name AS n, b.* FROM b) AS s JOIN c ON true";
            let c = ctx(src, d);
            assert_eq!(
                c.scope.tables,
                vec![
                    st(
                        Source::Subquery(vec![
                            DerivedColumn::Named("id".into()),
                            DerivedColumn::Named("n".into()),
                            DerivedColumn::Star(Some("b".into())),
                        ]),
                        Some("s"),
                        0,
                        at(src, "(SELECT"),
                    ),
                    st(table(None, "c"), None, 0, at(src, "c ON")),
                ]
            );

            // A subquery's alias column list wins over its SELECT list.
            let c = ctx("SELECT | FROM (SELECT 1, 2) s(a, b)", d);
            assert_eq!(
                c.scope.tables[0].source,
                Source::Subquery(named(&["a", "b"]))
            );

            // Correlated subqueries see the enclosing levels.
            let c = ctx(
                "SELECT * FROM a WHERE x IN (SELECT y FROM b WHERE z IN (SELECT | FROM c))",
                d,
            );
            assert_eq!(
                levels(&c),
                vec![
                    (table(None, "c"), 0),
                    (table(None, "b"), 1),
                    (table(None, "a"), 2)
                ]
            );
            let c = ctx(
                "SELECT * FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.x = |)",
                d,
            );
            assert_eq!(c.kind, expr(Clause::Where));
            assert_eq!(
                levels(&c),
                vec![(table(None, "b"), 0), (table(None, "a"), 1)]
            );

            // A derived table does not see its siblings; a LATERAL one does.
            let c = ctx("SELECT * FROM a, (SELECT | FROM b) s", d);
            assert_eq!(levels(&c), vec![(table(None, "b"), 0)]);
            let c = ctx("SELECT * FROM a, LATERAL (SELECT | FROM b) s", d);
            assert!(levels(&c).contains(&(table(None, "a"), 1)), "{:?}", c.scope);

            // Function and list parentheses do not open a level.
            let c = ctx("SELECT count(|) FROM t WHERE x IN (1, 2)", d);
            assert_eq!(c.kind, expr(Clause::FunctionArgs));
            assert_eq!(levels(&c), vec![(table(None, "t"), 0)]);
            let c = ctx("SELECT * FROM t WHERE x IN (1, |)", d);
            assert_eq!(c.kind, expr(Clause::Where));
            assert_eq!(levels(&c), vec![(table(None, "t"), 0)]);
        }
    }

    #[test]
    fn union_branches_have_their_own_tables() {
        for d in ALL {
            let c = ctx("SELECT a FROM t1 UNION ALL SELECT | FROM t2", d);
            assert_eq!(levels(&c), vec![(table(None, "t2"), 0)]);
            let c = ctx("SELECT | FROM t1 UNION SELECT b FROM t2", d);
            assert_eq!(levels(&c), vec![(table(None, "t1"), 0)]);
        }
    }

    #[test]
    fn cte_columns() {
        for d in ALL {
            let c = ctx(
                "WITH x AS (SELECT o.id, total AS t, count(*) FROM o) SELECT x.| FROM x",
                d,
            );
            assert_eq!(
                c.kind,
                ContextKind::ColumnOf {
                    qualifier: vec!["x".into()]
                }
            );
            assert_eq!(
                c.scope.ctes,
                vec![Cte {
                    name: "x".into(),
                    columns: named(&["id", "t"]),
                }]
            );
            assert_eq!(levels(&c), vec![(Source::Cte("x".into()), 0)]);

            // An explicit column list wins.
            let c = ctx("WITH RECURSIVE x(a, b) AS (SELECT 1, 2) SELECT | FROM x", d);
            assert_eq!(c.scope.ctes[0].columns, named(&["a", "b"]));

            // A CTE citing an earlier CTE.
            let c = ctx(
                "WITH a AS (SELECT id FROM o), b AS MATERIALIZED (SELECT a.id, a.* FROM a) \
                 SELECT | FROM b",
                d,
            );
            assert_eq!(
                c.scope.ctes,
                vec![
                    Cte {
                        name: "a".into(),
                        columns: named(&["id"]),
                    },
                    Cte {
                        name: "b".into(),
                        columns: vec![
                            DerivedColumn::Named("id".into()),
                            DerivedColumn::Star(Some("a".into())),
                        ],
                    },
                ]
            );
            assert_eq!(levels(&c), vec![(Source::Cte("b".into()), 0)]);

            // Inside a CTE body: the earlier CTE resolves, the main query's
            // tables are not visible, and later CTEs are not either.
            let c = ctx(
                "WITH a AS (SELECT id FROM o), b AS (SELECT | FROM a), z AS (SELECT 1) \
                 SELECT * FROM b, t",
                d,
            );
            assert_eq!(levels(&c), vec![(Source::Cte("a".into()), 0)]);
            let names: Vec<&str> = c.scope.ctes.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, ["a", "b"]);

            // The CTE name being typed is not a CTE yet.
            assert_eq!(ctx("WITH ab|", d).kind, ContextKind::None);
            assert!(ctx("WITH ab|", d).scope.ctes.is_empty());
        }
    }

    #[test]
    fn insert_columns() {
        for d in ALL {
            let c = ctx("INSERT INTO app.t (a, |", d);
            assert_eq!(
                c.kind,
                ContextKind::InsertColumns {
                    table: TableRef {
                        schema: Some("app".into()),
                        name: "t".into(),
                    }
                }
            );
            let c = ctx("INSERT INTO t (|) VALUES (1)", d);
            assert_eq!(
                c.kind,
                ContextKind::InsertColumns {
                    table: TableRef {
                        schema: None,
                        name: "t".into(),
                    }
                }
            );
            assert_eq!(
                ctx("INSERT INTO t (a, b) VALUES (|", d).kind,
                expr(Clause::Values)
            );
            assert_eq!(ctx("INSERT INTO t |", d).kind, KEYWORD);
            assert_eq!(ctx("INSERT INTO t (a |", d).kind, ContextKind::None);
        }
    }

    #[test]
    fn on_and_clauses() {
        for d in ALL {
            assert_eq!(
                ctx("SELECT * FROM a JOIN b ON |", d).kind,
                ContextKind::Expression {
                    after_on: true,
                    clause: Clause::On,
                }
            );
            assert_eq!(
                ctx("SELECT * FROM a JOIN b ON a.id = |", d).kind,
                expr(Clause::On)
            );
            assert_eq!(ctx("SELECT * FROM t WHERE |", d).kind, expr(Clause::Where));
            assert_eq!(
                ctx("SELECT * FROM t WHERE a = 1 AND |", d).kind,
                expr(Clause::Where)
            );
            assert_eq!(
                ctx("SELECT * FROM t GROUP BY |", d).kind,
                expr(Clause::GroupBy)
            );
            assert_eq!(
                ctx("SELECT a FROM t GROUP BY a HAVING count(*) > |", d).kind,
                expr(Clause::Having)
            );
            assert_eq!(ctx("UPDATE t SET |", d).kind, expr(Clause::Set));
            assert_eq!(ctx("UPDATE t SET a = 1, |", d).kind, expr(Clause::Set));
            assert_eq!(
                ctx("DELETE FROM t RETURNING |", d).kind,
                expr(Clause::Returning)
            );
            assert_eq!(ctx("SELECT * FROM t LIMIT |", d).kind, expr(Clause::Other));

            let c = ctx("SELECT a AS x, b y, c, count(*) AS n FROM t ORDER BY |", d);
            assert_eq!(c.kind, expr(Clause::OrderBy));
            assert_eq!(c.scope.select_aliases, ["x", "y", "n"]);
            let c = ctx("SELECT a AS x FROM t WHERE |", d);
            assert!(c.scope.select_aliases.is_empty());

            let c = ctx("UPDATE t SET a = | WHERE id = 1", d);
            assert_eq!(levels(&c), vec![(table(None, "t"), 0)]);
        }
    }

    #[test]
    fn keyword_positions() {
        for d in ALL {
            let start = ContextKind::Keyword {
                statement_start: true,
            };
            assert_eq!(ctx("|", d).kind, start);
            assert_eq!(ctx("  /* c */ |", d).kind, start);
            let c = ctx("sel|", d);
            assert_eq!(c.kind, start);
            assert_eq!(c.prefix.text, "sel");

            for src in [
                "SELECT * FROM t |",
                "SELECT * FROM t x |",
                "SELECT * FROM t AS x |",
                "SELECT * FROM t wh|",
                "SELECT * FROM a LEFT |",
                "SELECT * FROM t WHERE a = 1 |",
                "SELECT * FROM t GROUP |",
                "SELECT a, b |",
                "SELECT * |",
                "SELECT 1 UNION |",
                "SELECT * FROM t WHERE a IN (1, 2) |",
                "UPDATE t |",
                "DELETE |",
                "SELECT * FROM (|",
            ] {
                assert_eq!(ctx(src, d).kind, KEYWORD, "{src} ({d:?})");
            }
        }
    }

    #[test]
    fn nothing_in_strings_comments_numbers() {
        for d in ALL {
            for src in [
                "SELECT 'abc|'",
                "SELECT 'abc|",
                "SELECT 1 -- x|",
                "SELECT /* | */ 1",
                "SELECT /* x|",
                "SELECT 12|",
                "SELECT 1.5|",
                "SELECT a AS |",
                "SELECT * FROM t AS |",
                "SELECT CAST(a AS |",
                "WITH |",
                "WITH x(|",
            ] {
                assert_eq!(ctx(src, d).kind, ContextKind::None, "{src} ({d:?})");
            }
            // After a closed string or comment the context resumes.
            assert_eq!(ctx("SELECT 'abc'|", d).kind, KEYWORD);
            assert_eq!(ctx("SELECT /* c */|", d).kind, expr(Clause::Select));
        }
        for src in [
            "SELECT $$ a| $$",
            "SELECT $$ a|",
            "SELECT $t$ a|$t$",
            "SELECT E'a\\'|'",
        ] {
            assert_eq!(ctx(src, Dialect::Postgres).kind, ContextKind::None, "{src}");
        }
        assert_eq!(ctx("SELECT 1 # x|", Dialect::Mysql).kind, ContextKind::None);
        assert_eq!(
            ctx("SELECT 'a\\'|'", Dialect::Mysql).kind,
            ContextKind::None
        );
        assert_eq!(
            ctx("SELECT /* a /* b */ |", Dialect::Postgres).kind,
            ContextKind::None
        );
    }

    #[test]
    fn quoted_prefix() {
        let c = ctx("SELECT \"Ped|", Dialect::Postgres);
        assert_eq!(c.kind, expr(Clause::Select));
        assert_eq!(
            c.prefix,
            Prefix {
                text: "Ped".into(),
                quote: Some('"'),
                start: 7,
                word_end: 11,
                qualifier: Vec::new(),
            }
        );
        let c = ctx("SELECT * FROM `ord|", Dialect::Mysql);
        assert_eq!(c.kind, tname(None, false));
        assert_eq!(c.prefix.quote, Some('`'));
        assert_eq!(c.prefix.text, "ord");

        let c = ctx("SELECT cust|omer_id FROM t", Dialect::Postgres);
        assert_eq!(c.prefix.text, "cust");
        assert_eq!((c.prefix.start, c.prefix.word_end), (7, 18));

        // An open quote does not swallow the rest of the statement.
        let c = ctx("SELECT \"Ped| FROM t", Dialect::Postgres);
        assert_eq!(c.prefix.word_end, 11);
        assert_eq!(levels(&c), vec![(table(None, "t"), 0)]);

        // Inside a closed quoted name, `Tab` replaces through the quote.
        let c = ctx("SELECT \"Ped|ido\" FROM t", Dialect::Postgres);
        assert_eq!(c.prefix.text, "Ped");
        assert_eq!(c.prefix.word_end, 15);

        let c = ctx("SELECT \"a\"\"b|", Dialect::Postgres);
        assert_eq!(c.prefix.text, "a\"b");
        let c = ctx("SELECT \"App\".\"Ped|", Dialect::Postgres);
        assert_eq!(c.prefix.qualifier, vec!["App".to_string()]);
        assert_eq!(c.prefix.start, 13);
    }

    #[test]
    fn deep_nesting_is_bounded() {
        let src = format!("{}|", "SELECT * FROM t WHERE x IN (".repeat(300));
        let c = ctx(&src, Dialect::Postgres);
        assert_eq!(c.kind, expr(Clause::Where));
        assert!(c.scope.tables.iter().all(|t| t.level < MAX_LEVELS));
        assert!(!c.scope.tables.is_empty());
    }

    #[test]
    fn large_statement_is_linear() {
        let mut sql = String::from("WITH ");
        for i in 0..2_000usize {
            sql += &format!("c{i} AS (SELECT a{i}, b FROM c{}), ", i.saturating_sub(1));
        }
        sql += "z AS (SELECT 1) SELECT ";
        for i in 0..20_000 {
            sql += &format!("f(t.x{i}, (1 + 2)) AS y{i}, ");
        }
        sql += "1 FROM c1999 t ";
        for i in 0..2_000 {
            sql += &format!("JOIN c{i} ON c{i}.a = (SELECT 1 FROM u WHERE u.b = t.b) ");
        }
        sql += "ORDER BY ";
        let start = std::time::Instant::now();
        let c = analyze(&sql, sql.len(), Dialect::Postgres);
        // Generous for a debug build in a busy parallel suite; quadratic work
        // over these ~400,000 tokens would take far longer.
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(c.kind, expr(Clause::OrderBy));
        assert_eq!(c.scope.select_aliases.len(), 20_000);
        assert_eq!(c.scope.tables.len(), 2_001);
        assert_eq!(c.scope.ctes.len(), 2_001);
    }

    #[test]
    fn every_offset_of_corpus_never_panics() {
        let nested = "SELECT * FROM a WHERE x IN (SELECT y FROM b WHERE y IN (SELECT z FROM c \
                      WHERE z IN (SELECT w FROM d WHERE w IN (SELECT v FROM e WHERE v IN \
                      (SELECT u FROM f)))))";
        let corpus = [
            "",
            "SELECT",
            "SELECT 'unterminated FROM t WHERE",
            "SELECT $$ never closed FROM t",
            "SELECT $tag$ a $tag FROM t",
            "SELECT (((( FROM t",
            "SELECT ))))) FROM t ((",
            "SELECT 'a;b' ; SELECT \"c;d\" FROM t; ",
            nested,
            "SELECT ação, \"Pedido\", `ordem` FROM tabela_çã t WHERE t.ñ = 'é' -- ☃",
            "WITH x(a, b AS (SELECT FROM , ) SELECT x. FROM x,, JOIN ON ON",
            "INSERT INTO app.t (a, b VALUES ((1, 2), (",
            "UPDATE t SET a = (SELECT max(b) FROM u WHERE u.id = t.id), b = DEFAULT RETURNING *",
            "DELETE FROM a USING b WHERE a.id = b.id AND",
            "SELECT * FROM a NATURAL FULL OUTER JOIN b USING (id) ORDER BY 1 DESC NULLS LAST",
            "/* open comment SELECT * FROM t",
            "SELECT e'\\' FROM t # x\n FROM `a``b` . \"c\"\"d\" .",
            "SELECT DISTINCT ON (a) a, b FROM t UNION SELECT * FROM (VALUES (1)) v(x) LATERAL",
            "WITH RECURSIVE r AS (SELECT 1 UNION ALL SELECT n + 1 FROM r) SELECT * FROM r AS",
            "SELECT a.b.c.d.* FROM \"x\".\"y\" AS z (q, r) CROSS JOIN LATERAL f(z.q) g",
            "INSERT INTO t SELECT * FROM u ON CONFLICT (a) DO UPDATE SET b = excluded.b",
            "\u{0}\u{7}\t\u{b} SELECT ?, @x, :y, $1 FROM [t] {u}",
        ];
        for d in ALL {
            for src in corpus {
                for cursor in 0..=src.len() + 2 {
                    let c = analyze(src, cursor, d);
                    let len = src.len();
                    assert!(c.prefix.start <= c.prefix.word_end && c.prefix.word_end <= len);
                    assert!(c.scope.tables.iter().all(|t| t.offset <= len));
                }
            }
        }
    }
}
