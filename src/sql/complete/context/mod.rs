//! Completion context: what kind of name fits at the cursor, the typed prefix
//! and the tables, CTEs and aliases in scope.
//!
//! [`analyze`] makes one pass over the lexer's tokens. It never fails, never
//! panics and runs in time linear in the number of tokens.

use std::collections::HashSet;

mod mongodb;
mod prefix;

use self::prefix::{ident_text, locate, tokenize_split, Located};
use super::super::keywords::is_reserved;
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
    /// Byte where the identifier ends after the cursor, including the
    /// closing quote of a quoted one (see
    /// [`replace_range`](super::replace_range)).
    pub word_end: usize,
    /// Whether the quoted identifier has its closing quote after the
    /// cursor (`"Ped|ido"`, `"Ped|"`, `"Pedido"|`); `false` when unquoted.
    pub closed: bool,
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
    /// The table name, without quotes. In [`Dialect::Mongodb`] it is the
    /// whole name of the collection, with its dots, and there is no schema.
    pub name: String,
}

/// What a table reference in scope refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A table or view of the database.
    Table(TableRef),
    /// A CTE of the statement, by name (its columns are in [`Scope::ctes`]).
    Cte(String),
    /// A subquery, table function or `VALUES` list in `FROM`, with its
    /// derived columns (those of its alias column list, when it has one).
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
    /// What qualifies its columns as the statement writes it, quotes
    /// included: the alias token or, without one, the table name's (the
    /// last part, `O` of `FROM orders O`, `Orders` of `FROM app.Orders`).
    /// Empty for a subquery without alias.
    pub written: String,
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
    /// Aliases of the `SELECT` list, filled in `ORDER BY` and `GROUP BY`,
    /// and in `HAVING` for [`Dialect::Mysql`].
    pub select_aliases: Vec<String>,
}

/// Analyzes the statement `stmt` with the cursor at byte `cursor`.
///
/// `stmt` is the statement under the cursor (see
/// [`statement_at`](crate::sql::statement_at) and, for [`Dialect::Mongodb`],
/// [`select_at`](crate::mongo::sql::select_at)). Never fails nor panics: an
/// out-of-range cursor is clamped and malformed SQL yields a best-effort
/// context. Runs in time linear in the number of tokens.
pub fn analyze(stmt: &str, cursor: usize, dialect: Dialect) -> Context {
    let mut cursor = cursor.min(stmt.len());
    while !stmt.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let mut toks = tokenize(stmt, dialect);
    if dialect == Dialect::Mongodb {
        mongodb::unreserve(stmt, &mut toks);
    }
    let located = match locate(stmt, &toks, cursor, dialect) {
        Ok(found) => found,
        Err(split) => {
            // An open quoted name would swallow the rest of the statement:
            // end it where the typed name ends and lex the rest on its own.
            toks = tokenize_split(stmt, split, dialect);
            if dialect == Dialect::Mongodb {
                mongodb::unreserve(stmt, &mut toks);
            }
            locate(stmt, &toks, cursor, dialect).unwrap_or_else(|_| Located::nothing(cursor))
        }
    };
    let mut a = Analyzer::new(stmt, &toks, &located, dialect);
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

/// Keywords that end a table reference, start a clause or a join, so they
/// are never read as a table name or alias. Any other keyword in a table
/// position (`key`, `index`, `view`, …) is a name.
const TABLE_END_WORDS: &[&str] = &[
    "ADD",
    "ALTER",
    "AS",
    "ATTACH",
    "BY",
    "CASCADE",
    "CROSS",
    "DEFAULT",
    "DELETE",
    "DETACH",
    "DO",
    "DROP",
    "EXCEPT",
    "ESCAPE",
    "EXISTS",
    "FOR",
    "FROM",
    "FULL",
    "GROUP",
    "HAVING",
    "IF",
    "IGNORE",
    "IN",
    "INDEXED",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "JOIN",
    "LEFT",
    "LIMIT",
    "NATURAL",
    "NOT",
    "OF",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "PARTITION",
    "RENAME",
    "RESTRICT",
    "RETURNING",
    "RIGHT",
    "SELECT",
    "SET",
    "TABLE",
    "TO",
    "UNION",
    "UPDATE",
    "USING",
    "VALUES",
    "WHERE",
    "WINDOW",
    "WITH",
    "WITHOUT",
];

/// Keywords that start a join after a complete table reference or an `ON`
/// condition.
const JOIN_MODIFIERS: &[&str] = &["CROSS", "FULL", "INNER", "LEFT", "NATURAL", "RIGHT"];

fn is_one_of(word: &str, list: &[&str]) -> bool {
    list.iter().any(|w| word.eq_ignore_ascii_case(w))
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
        /// The last part's source text.
        written: String,
    },
    /// After a complete reference (`table` indexes the level's tables).
    After { table: Option<usize>, aliased: bool },
    /// After `AS`, waiting for the alias.
    Alias { table: Option<usize> },
    /// After `LEFT`, `OUTER`, `NATURAL`…, waiting for `JOIN`.
    Modifier,
    /// After a join's `USING`: its column list, then the next reference.
    Using,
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
    /// See [`ScopeTable::written`].
    written: String,
    /// The target of an `INSERT`, visible only where its columns are
    /// written (see [`Level::target_shown`]).
    target: bool,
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
    /// The `INSERT` target is in scope here: `VALUES`, `RETURNING`,
    /// `ON CONFLICT … DO UPDATE SET` and `ON DUPLICATE KEY UPDATE`.
    target_shown: bool,
    /// The table list is a `FROM` (or `JOIN`, `USING`) list, where `name(`
    /// is a table function.
    from_list: bool,
    /// The table reference being read follows a `JOIN`.
    after_join: bool,
    /// For a `LATERAL` subquery: the byte where it starts. The enclosing
    /// level's references at or after it (itself and later siblings) are
    /// not visible from it.
    cutoff: Option<usize>,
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
            target_shown: false,
            from_list: false,
            after_join: false,
            cutoff: None,
        }
    }
}

/// The context at the anchor, taken when the pass reaches it.
struct Snap {
    level: usize,
    kind: ContextKind,
    /// Levels on the cursor's path whose `INSERT` target is in scope.
    targets_shown: Vec<usize>,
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
    prev3: Option<usize>,
    dialect: Dialect,
    /// The last token was `(`: a `SELECT`/`WITH` now makes it a subquery.
    pending: bool,
    snap: Option<Snap>,
}

impl<'a> Analyzer<'a> {
    fn new(src: &'a str, toks: &'a [Token], loc: &'a Located, dialect: Dialect) -> Analyzer<'a> {
        Analyzer {
            src,
            toks,
            loc,
            levels: vec![Level::new(None, true, 0)],
            parens: Vec::new(),
            cur: 0,
            prev: None,
            prev2: None,
            prev3: None,
            dialect,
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

    /// Whether token `i` can be a name where a name goes: an identifier,
    /// quoted or not, or a keyword that is not reserved (`next`, `key`).
    fn is_name_like(&self, i: usize) -> bool {
        match self.toks[i].kind {
            TokenKind::Identifier | TokenKind::QuotedIdentifier => true,
            TokenKind::Keyword => !is_reserved(self.text(i)),
            _ => false,
        }
    }

    fn is_prefix(&self, i: usize) -> bool {
        self.loc.prefix_tok == Some(self.toks[i].start)
    }

    fn step(&mut self, i: usize) {
        if std::mem::take(&mut self.pending)
            && (self.is_kw(Some(i), "SELECT")
                || self.is_kw(Some(i), "WITH")
                || (self.is_kw(Some(i), "VALUES")
                    && self
                        .parens
                        .last()
                        .is_some_and(|p| matches!(p.role, Role::Derived { .. }))))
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
                TokenKind::Number if self.dialect == Dialect::Mongodb => self.digits(i),
                _ => self.record(i),
            }
        }
        self.prev3 = self.prev2;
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

    /// A table reference comes next; `from` when the list is a `FROM`
    /// list.
    fn expect_table(&mut self, join: bool, from: bool) {
        self.set_mode(Mode::Tables(Tref::Expect {
            join,
            lateral: false,
        }));
        let l = &mut self.levels[self.cur];
        l.after_join = join;
        l.from_list = from;
    }

    /// Whether the current table reference can take a name now: a table,
    /// a qualified part or an alias.
    fn takes_name(&self) -> bool {
        matches!(
            self.levels[self.cur].mode,
            Mode::Tables(
                Tref::Expect { .. }
                    | Tref::Name { .. }
                    | Tref::After { aliased: false, .. }
                    | Tref::Alias { .. }
            )
        )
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
                // `WITH next AS (…)`: a CTE named like a keyword.
                (WithSt::Name, _) if !is_reserved(up) => {
                    self.name_token(i);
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
                // `FROM key k`: a keyword that ends no reference is a name.
                _ if !is_one_of(up, TABLE_END_WORDS) && self.takes_name() => {
                    self.table_name(i);
                    return true;
                }
                _ => {}
            }
        }
        let prev = self.prev;
        if matches!(self.levels[cur].mode, Mode::Expr(Clause::On))
            && is_one_of(up, JOIN_MODIFIERS)
            && prev.is_some_and(|p| self.ends_operand(p))
        {
            // `ON a.id = b.id LEFT JOIN …`: the next join starts.
            self.set_mode(Mode::Tables(Tref::Modifier));
            return true;
        }
        let at_start = matches!(self.levels[cur].mode, Mode::Start);
        // Where a statement starts, after its `WITH` list too.
        let stmt_start = at_start || matches!(self.levels[cur].mode, Mode::With(WithSt::AfterBody));
        let insert = self.levels[cur].kind == StmtKind::Insert;
        match up {
            "SELECT" => {
                self.set_mode(Mode::Expr(Clause::Select));
                let l = &mut self.levels[cur];
                if l.select == SelState::NotSeen {
                    l.select = SelState::Collecting;
                }
            }
            // `x IS [NOT] DISTINCT FROM y`: an operator.
            "FROM"
                if self.is_kw(prev, "DISTINCT")
                    && (self.is_kw(self.prev2, "IS")
                        || (self.is_kw(self.prev2, "NOT") && self.is_kw(self.prev3, "IS"))) =>
            {
                return false;
            }
            "FROM" => self.expect_table(false, true),
            "JOIN" => self.expect_table(true, true),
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
            "USING" if in_tables && self.levels[cur].after_join => {
                self.set_mode(Mode::Tables(Tref::Using));
            }
            "USING" if in_tables && self.levels[cur].kind == StmtKind::Delete => {
                self.expect_table(false, true);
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
            "SET" | "RETURNING" | "VALUES" => {
                let clause = match up {
                    "SET" => Clause::Set,
                    "RETURNING" => Clause::Returning,
                    _ => Clause::Values,
                };
                self.set_mode(Mode::Expr(clause));
                if insert {
                    // The target's columns are written or returned here.
                    self.levels[cur].target_shown = true;
                }
            }
            "INSERT" => {
                self.levels[cur].kind = StmtKind::Insert;
                self.set_mode(Mode::KeywordOnly);
            }
            "REPLACE" if at_start => {
                self.levels[cur].kind = StmtKind::Insert;
                self.set_mode(Mode::KeywordOnly);
            }
            "INTO" => {
                self.expect_table(false, false);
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
                    self.levels[cur].target_shown |= insert;
                } else if self.is_kw(prev, "DO")
                    || self.is_kw(prev, "FOR")
                    || self.is_kw(prev, "KEY")
                {
                    // `DO UPDATE SET`, `FOR [NO KEY] UPDATE`.
                    self.set_mode(Mode::KeywordOnly);
                    self.levels[cur].target_shown |= insert && self.is_kw(prev, "DO");
                } else {
                    if stmt_start {
                        self.levels[cur].kind = StmtKind::Update;
                    }
                    self.expect_table(false, false);
                }
            }
            // `EXPLAIN [ANALYZE] [QUERY PLAN]`: the statement starts after.
            "EXPLAIN" if at_start => {}
            "ANALYZE" | "QUERY"
                if at_start && (self.is_kw(prev, "EXPLAIN") || self.is_kw(prev, "ANALYZE")) => {}
            "DELETE" => {
                if stmt_start {
                    self.levels[cur].kind = StmtKind::Delete;
                }
                self.set_mode(Mode::KeywordOnly);
            }
            "TABLE" | "TRUNCATE" => self.expect_table(false, false),
            "DESC" if prev.is_none() && cur == 0 => self.expect_table(false, false),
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
        let bare = self.toks[i].kind == TokenKind::Identifier;
        let mongodb = self.dialect == Dialect::Mongodb;
        if bare && !mongodb && self.text(i).eq_ignore_ascii_case("STRAIGHT_JOIN") {
            let joins = match self.levels[cur].mode {
                Mode::Tables(_) => true,
                Mode::Expr(Clause::On) => self.prev.is_some_and(|p| self.ends_operand(p)),
                _ => false,
            };
            if joins {
                // MySQL `STRAIGHT_JOIN` is a `JOIN`.
                self.expect_table(true, true);
                return;
            }
        }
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
            Mode::Start
                if bare
                    && (self.is_kw(self.prev, "EXPLAIN")
                        || self.is_kw(self.prev, "ANALYZE")
                        || self.is_kw(self.prev, "QUERY"))
                    && ["PLAN", "VERBOSE"]
                        .iter()
                        .any(|w| self.text(i).eq_ignore_ascii_case(w)) => {}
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
        // In a MongoDB script these words are names.
        let word = self.toks[i].kind == TokenKind::Identifier && self.dialect != Dialect::Mongodb;
        let written = self.text(i);
        let Mode::Tables(tref) = &mut self.levels[cur].mode else {
            return;
        };
        let alias_of = match tref {
            Tref::Expect { lateral, .. } => {
                if word && name.eq_ignore_ascii_case("LATERAL") {
                    *lateral = true;
                } else if !(word && name.eq_ignore_ascii_case("ONLY")) {
                    *tref = Tref::Name {
                        parts: vec![name],
                        offset,
                        dot: false,
                        excluded,
                        written: written.to_string(),
                    };
                }
                return;
            }
            Tref::Name {
                parts,
                dot,
                excluded: ex,
                written: w,
                ..
            } if *dot => {
                parts.push(name);
                *dot = false;
                *ex |= excluded;
                *w = written.to_string();
                return;
            }
            Tref::Name { .. } => self.finish_name(cur),
            Tref::After {
                table,
                aliased: false,
            }
            | Tref::Alias { table } => *table,
            Tref::After { aliased: true, .. } | Tref::Modifier | Tref::Using => return,
        };
        if !excluded {
            if let Some(t) = alias_of.and_then(|t| self.levels[cur].tables.get_mut(t)) {
                t.alias = Some(name);
                t.written = written.to_string();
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
            written,
        }) = std::mem::replace(&mut self.levels[lvl].mode, after)
        else {
            return None;
        };
        if dot {
            return None;
        }
        let target = if self.dialect == Dialect::Mongodb {
            TableRef {
                schema: None,
                name: parts.join("."),
            }
        } else {
            let name = parts.pop()?;
            TableRef {
                schema: parts.pop(),
                name,
            }
        };
        let l = &mut self.levels[lvl];
        let is_target = std::mem::take(&mut l.awaiting_insert_target);
        if is_target {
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
        let table = self.push_table(lvl, source, offset, written);
        if let Some(t) = table.and_then(|t| self.levels[lvl].tables.get_mut(t)) {
            t.target = is_target;
        }
        self.levels[lvl].mode = Mode::Tables(Tref::After {
            table,
            aliased: false,
        });
        table
    }

    fn push_table(
        &mut self,
        lvl: usize,
        source: Source,
        offset: usize,
        written: String,
    ) -> Option<usize> {
        let l = &mut self.levels[lvl];
        if l.frozen {
            return None;
        }
        l.tables.push(RawTable {
            source,
            alias: None,
            offset,
            written,
            target: false,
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
            Mode::Tables(_) | Mode::Expr(Clause::On) => {
                let from = self.levels[cur].from_list;
                self.expect_table(false, from);
            }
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

    /// A number of a [`Dialect::Mongodb`] statement: right after a name in a
    /// table list, the `.2024` of `logs.2024` is a part of it.
    fn digits(&mut self, i: usize) {
        let digits = self.text(i);
        let t = self.toks[i];
        let adjacent = self.prev.is_some_and(|p| self.toks[p].end == t.start);
        if let Mode::Tables(Tref::Name {
            parts, dot: false, ..
        }) = &mut self.levels[self.cur].mode
        {
            if let Some(digits) = digits.strip_prefix('.').filter(|_| adjacent) {
                parts.push(digits.to_string());
                return;
            }
        }
        self.record(i);
    }

    /// A token inside a parenthesis that is not a subquery: only the names
    /// of a column list matter (a keyword that is not reserved is one).
    fn group_token(&mut self, i: usize) {
        if !self.is_name_like(i) {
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
                // `name(`: a table function, not a table. In a `FROM` list
                // it is a source, named by its alias.
                let after = Mode::Tables(Tref::After {
                    table: None,
                    aliased: false,
                });
                let old = std::mem::replace(&mut self.levels[cur].mode, after);
                if let Mode::Tables(Tref::Name {
                    offset,
                    excluded: false,
                    ..
                }) = old
                {
                    if self.levels[cur].from_list {
                        let table = self.push_table(
                            cur,
                            Source::Subquery(Vec::new()),
                            offset,
                            String::new(),
                        );
                        self.levels[cur].mode = Mode::Tables(Tref::After {
                            table,
                            aliased: false,
                        });
                    }
                }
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
        if l.kind != StmtKind::Insert || l.insert_paren_done || l.from_list {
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
        let cutoff = matches!(p.role, Role::Derived { lateral: true }).then_some(p.start);
        let idx = self.levels.len();
        p.level = Some(idx);
        let l = &mut self.levels[cur];
        l.groups = l.groups.saturating_sub(1);
        let mut level = Level::new(Some(cur), sees_outer, depth);
        level.cutoff = cutoff;
        self.levels.push(level);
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
                        self.push_table(cur, Source::Subquery(cols), p.start, String::new())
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
            // `SELECT next, t.key`: a keyword that is not reserved names a
            // column where a name goes.
            (Chain::Start | Chain::Dot, TokenKind::Keyword, w) if !is_reserved(w) => Chain::Name,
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
                                | TokenKind::Parameter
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
            TokenKind::QuotedIdentifier
            | TokenKind::Number
            | TokenKind::String
            | TokenKind::Parameter => true,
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
        let mut targets_shown = Vec::new();
        let mut l = Some(self.cur);
        while let Some(x) = l {
            if self.levels[x].target_shown {
                targets_shown.push(x);
            }
            l = self.levels[x].parent;
        }
        self.snap = Some(Snap {
            level: self.cur,
            kind,
            targets_shown,
        });
    }

    /// The context kind at the anchor, from the state before it.
    fn decide(&self) -> ContextKind {
        let qualifier = &self.loc.prefix.qualifier;
        let prev = self.prev;
        let l = &self.levels[self.cur];
        if l.groups == 0 && matches!(l.mode, Mode::With(WithSt::AfterAs(_))) {
            // `WITH x AS |`: `(`, `MATERIALIZED` or `NOT` follow.
            return if qualifier.is_empty() {
                KEYWORD
            } else {
                ContextKind::None
            };
        }
        if self.is_kw(prev, "AS") {
            return ContextKind::None;
        }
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
                schema: match self.dialect {
                    // The qualifier is the start of the collection's name.
                    Dialect::Mongodb => None,
                    _ => qualifier.last().cloned(),
                },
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
        // `NULLS |` takes `FIRST` or `LAST`.
        if self.prev.is_some_and(|p| self.ends_operand(p)) || self.is_kw(self.prev, "NULLS") {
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
        // A `LATERAL` subquery hides its own entry and later siblings.
        let mut cutoff: Option<usize> = None;
        while let Some(x) = l {
            let lv = &self.levels[x];
            let target_shown = snap.targets_shown.contains(&x);
            tables.extend(
                lv.tables
                    .iter()
                    .filter(|t| target_shown || !t.target)
                    .filter(|t| cutoff.is_none_or(|c| t.offset < c))
                    .map(|t| ScopeTable {
                        source: t.source.clone(),
                        alias: t.alias.clone(),
                        level,
                        offset: t.offset,
                        written: t.written.clone(),
                    }),
            );
            if !lv.sees_outer {
                break;
            }
            cutoff = lv.cutoff;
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
        // MySQL resolves `SELECT` aliases in `HAVING` too.
        let select_aliases = match snap.kind {
            ContextKind::Expression {
                clause: Clause::OrderBy | Clause::GroupBy,
                ..
            } => self.levels[snap.level].aliases.clone(),
            ContextKind::Expression {
                clause: Clause::Having,
                ..
            } if self.dialect == Dialect::Mysql => self.levels[snap.level].aliases.clone(),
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
mod tests;
