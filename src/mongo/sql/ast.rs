//! The tree of a `SELECT`, as the person wrote it.
//!
//! It says what the text says and nothing of MongoDB: which field a path
//! names, how a condition treats `NULL` and in which stage each part goes is
//! for the translation. Two spellings of the same thing are one node
//! (`YEAR(a)` and `EXTRACT(YEAR FROM a)`, `CONCAT(a, b)` and `a || b`), and
//! what the translation does not take was already refused by the
//! [parser](super::parse).
//!
//! Every expression and condition knows where it is in the text. Positions
//! count neither in the comparison of two trees nor in their `Debug` text: two
//! parts are equal when they say the same.
//!
//! The parser keeps the tree at most [`MAX_DEPTH`] levels deep, so any function
//! may walk it by recursion.

use std::fmt;
use std::hash::{Hash, Hasher};

use super::error::{NameFault, SqlError, SqlErrorKind};
use super::moment::Moment;

/// How many levels an expression or a condition may have, one inside another.
/// Each one becomes up to a handful of levels of JavaScript, and all of them
/// have to fit in the 100 that the engine converts.
pub(crate) const MAX_DEPTH: usize = 16;

/// A `SELECT`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Select {
    /// Whether it is a `SELECT DISTINCT`.
    pub(crate) distinct: bool,
    /// The columns: at least one, and none a `*` when `distinct`.
    pub(crate) items: Vec<Item>,
    /// The collection after `FROM`.
    pub(crate) from: Source,
    /// The `JOIN`s, in order.
    pub(crate) joins: Vec<Join>,
    /// The condition of `WHERE`.
    pub(crate) filter: Option<Cond>,
    /// What `GROUP BY` groups by.
    pub(crate) group: Vec<Expr>,
    /// The condition of `HAVING`.
    pub(crate) having: Option<Cond>,
    /// What `ORDER BY` sorts by.
    pub(crate) order: Vec<Order>,
    /// The rows to show, at most `i64::MAX`.
    pub(crate) limit: Option<u64>,
    /// The rows to leave out before them, at most `i64::MAX`.
    pub(crate) offset: Option<u64>,
}

/// Bytes `start..end` of the text of the statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// A part of a path, an alias or a qualifier: a text that MongoDB cannot take
/// for an operator, a variable or another path.
///
/// Two names are equal when their texts are, with quotes or without.
#[derive(Clone)]
pub(crate) struct Name {
    text: String,
    in_double_quotes: bool,
}

impl Name {
    /// The name `text`, which is at byte `at` of the statement. A name is not
    /// empty, does not start with `$` and has no `.` nor NUL.
    pub(crate) fn new(text: &str, at: usize) -> Result<Name, SqlError> {
        let fault = if text.is_empty() {
            NameFault::Empty
        } else if text.contains('\0') {
            NameFault::Nul
        } else if text.starts_with('$') {
            NameFault::Dollar
        } else if text.contains('.') {
            NameFault::Dot
        } else {
            return Ok(Name {
                text: text.to_string(),
                in_double_quotes: false,
            });
        };
        let what = SqlErrorKind::name(text, fault);
        Err(SqlError { what, at })
    }

    /// The name that [`Key::Internal`](super::js::Key::Internal) writes for `word` and `n`:
    /// one of the translation, and never of the person. `word` alone is one too.
    pub(super) fn internal(word: &'static str, n: Option<usize>) -> Name {
        let n = n.map(|n| n.to_string());
        Name {
            text: word.to_string() + &n.unwrap_or_default(),
            in_double_quotes: false,
        }
    }

    /// The same name, as one written between `"` or not.
    pub(super) fn written_in_double_quotes(self, in_double_quotes: bool) -> Name {
        Name {
            in_double_quotes,
            ..self
        }
    }

    /// Whether the person wrote it between `"`, which other databases take for a
    /// text: `uf = "SP"`. Between `` ` ``, it is only a name.
    pub(crate) fn is_in_double_quotes(&self) -> bool {
        self.in_double_quotes
    }

    /// The text of the name.
    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Name) -> bool {
        self.text == other.text
    }
}

impl Eq for Name {}

impl Hash for Name {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.text.hash(state);
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.text.fmt(f)
    }
}

/// A column of the `SELECT`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Item {
    /// `*`.
    All(At),
    /// `p.*`: everything of one collection, by its qualifier.
    AllOf(Name, At),
    /// An expression, with the name after `AS` when it has one.
    Value(Expr, Option<Alias>),
}

impl Item {
    /// What it is as the person writes it, and where it is, when it is a `*`.
    pub(super) fn all(&self) -> Option<(String, usize)> {
        match self {
            Item::All(at) => Some(("*".into(), at.0)),
            Item::AllOf(name, at) => Some((format!("{}.*", name.as_str()), at.0)),
            Item::Value(..) => None,
        }
    }
}

/// Where a part that holds nothing else starts. It counts as [`Span`] does in
/// an [`Expr`]: not at all in a comparison.
#[derive(Clone, Copy)]
pub(crate) struct At(pub(crate) usize);

impl PartialEq for At {
    fn eq(&self, _: &At) -> bool {
        true
    }
}

impl fmt::Debug for At {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("_")
    }
}

/// The name a person gives to a column.
#[derive(Clone, PartialEq)]
pub(crate) struct Alias {
    pub(crate) name: Name,
    pub(crate) at: At,
}

impl fmt::Debug for Alias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.name.fmt(f)
    }
}

/// A collection that the `SELECT` reads.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Source {
    /// The name of the collection, dots included. It is not a [`Name`]: only
    /// [`js::collection`](super::js::collection) and a text may write it.
    pub(crate) collection: String,
    /// What qualifies its fields: the alias, or else the last part of the name.
    pub(crate) name: Name,
    /// Where the collection starts.
    pub(crate) at: At,
    /// Where the alias starts, or the collection when it has none.
    pub(crate) name_at: At,
}

/// A `JOIN` with a collection.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Join {
    pub(crate) kind: JoinKind,
    pub(crate) source: Source,
    /// The whole condition after `ON`.
    pub(crate) on: Cond,
}

/// Which rows a `JOIN` keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinKind {
    /// Only the rows with a pair.
    Inner,
    /// Every row of the left side.
    Left,
}

/// A key of `ORDER BY`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Order {
    pub(crate) by: Expr,
    pub(crate) descending: bool,
}

/// An expression: what gives a value.
#[derive(Clone)]
pub(crate) struct Expr {
    pub(crate) kind: ExprKind,
    /// Where it is, with the parentheses around it.
    pub(crate) span: Span,
}

/// What an expression is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ExprKind {
    Null,
    Bool(bool),
    /// A number written with digits only, with its sign.
    Int(i64),
    /// A number written with a dot or an exponent, with its sign. It is finite.
    Double(f64),
    Text(String),
    /// `DATE '…'`, `TIMESTAMP '…'` or `ISODate('…')`, in UTC when the text has
    /// no offset. The first two of a day alone are its midnight.
    Date(Moment),
    /// The 24 hexadecimal digits of an `ObjectId`, in lowercase.
    ObjectId(String),
    /// The digits of a UUID, in lowercase and with the hyphens.
    Uuid(String),
    /// A path as written: its first part may be a qualifier. Never empty.
    Field(Vec<Name>),
    /// `-a`, of what is not a number.
    Neg(Box<Expr>),
    /// `a + b - c`: two terms or more, from left to right. The first one is
    /// always a [`Term::Plus`].
    Add(Vec<Term>),
    /// `a * b * c`: two parts or more, from left to right.
    Mul(Vec<Expr>),
    Div(Box<Expr>, Box<Expr>),
    Rem(Box<Expr>, Box<Expr>),
    /// `a || b || c`, or `CONCAT(a, b, c)`: one part or more. It is `NULL` when
    /// any part is.
    Concat(Vec<Expr>),
    /// `a + INTERVAL '7 days'`, or `a - INTERVAL '7 days'` when `back`. An
    /// interval is nothing outside this.
    Shift {
        date: Box<Expr>,
        back: bool,
        count: u32,
        unit: Unit,
    },
    /// `CASE WHEN a = 1 THEN 'x' … ELSE 'y' END`. At least one branch.
    Case {
        branches: Vec<(Cond, Expr)>,
        otherwise: Option<Box<Expr>>,
    },
    /// `CASE a WHEN 1 THEN 'x' … ELSE 'y' END`: a branch counts when `of` equals
    /// its first value, as `=` compares. At least one branch.
    CaseOf {
        of: Box<Expr>,
        branches: Vec<(Expr, Expr)>,
        otherwise: Option<Box<Expr>>,
    },
    /// `CAST(a AS INT)`, or `DATE(a)`.
    Cast(Box<Expr>, Type),
    /// `EXTRACT(YEAR FROM a)`, or `YEAR(a)`. Never a week nor a quarter.
    Extract(Unit, Box<Expr>),
    /// `DATE_TRUNC('month', a)`.
    DateTrunc(Unit, Box<Expr>),
    /// Any other function, with as many arguments as it takes.
    Call(Function, Vec<Expr>),
    Aggregate(Aggregate),
}

impl Expr {
    /// How many parts it has, when it is a sum, a product or a text in parts.
    pub(super) fn parts(&self) -> Option<usize> {
        match &self.kind {
            ExprKind::Add(all) => Some(all.len()),
            ExprKind::Mul(all) | ExprKind::Concat(all) => Some(all.len()),
            _ => None,
        }
    }

    /// The expression of its first `n` parts: `a + b + c` is `(a + b) + c`.
    pub(super) fn start(&self, n: usize) -> Option<Expr> {
        let kind = match &self.kind {
            ExprKind::Add(all) => ExprKind::Add(all.get(..n)?.to_vec()),
            ExprKind::Mul(all) => ExprKind::Mul(all.get(..n)?.to_vec()),
            ExprKind::Concat(all) => ExprKind::Concat(all.get(..n)?.to_vec()),
            _ => return None,
        };
        let span = self.span;
        Some(Expr { kind, span })
    }
}

/// A part of a sum, with the sign before it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Term {
    Plus(Expr),
    Minus(Expr),
}

impl Term {
    /// The expression, without the sign.
    pub(crate) fn of(&self) -> &Expr {
        match self {
            Term::Plus(of) | Term::Minus(of) => of,
        }
    }
}

/// A function of one row that has no node of its own in [`ExprKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Function {
    /// `COALESCE`, with one argument or more, or `IFNULL`.
    Coalesce,
    /// Two arguments.
    NullIf,
    Lower,
    Upper,
    Length,
    Trim,
    /// A text, the position of the first character and, maybe, how many.
    Substring,
    Abs,
    /// A number and, maybe, how many decimals.
    Round,
    Ceil,
    Floor,
    /// `NOW()` or `CURRENT_TIMESTAMP`, with no arguments.
    Now,
    /// No arguments.
    CurrentDate,
}

/// An aggregate, of the values of a group of rows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Aggregate {
    /// `COUNT(*)`.
    CountRows,
    /// `COUNT(a)`: the ones that are not `NULL`.
    Count(Box<Expr>),
    CountDistinct(Box<Expr>),
    Sum(Box<Expr>),
    Avg(Box<Expr>),
    Min(Box<Expr>),
    Max(Box<Expr>),
}

/// A type of `CAST`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Type {
    Int,
    BigInt,
    Double,
    Decimal,
    Text,
    Date,
    Timestamp,
}

/// A unit of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

/// A condition: what is true, false or not known for a row. It is not a value.
#[derive(Clone)]
pub(crate) struct Cond {
    pub(crate) kind: CondKind,
    /// Where it is, with the parentheses around it.
    pub(crate) span: Span,
}

/// What a condition is. A negated test (`NOT IN`, `NOT LIKE`, `NOT BETWEEN`,
/// `IS NOT NULL`) is the test in a [`CondKind::Not`]: the two say the same, of
/// a `NULL` too.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CondKind {
    /// Two conditions or more.
    And(Vec<Cond>),
    /// Two conditions or more.
    Or(Vec<Cond>),
    Not(Box<Cond>),
    /// The sides are in the order of the text, and none is a written `NULL`.
    Compare(Expr, Comparison, Expr),
    /// Neither the value nor the limits are a written `NULL`.
    Between {
        of: Expr,
        low: Expr,
        high: Expr,
    },
    /// One value or more. A written `NULL` may be among them only where the
    /// condition has to be true, not false: it is equal to nothing, so the
    /// translation leaves it out.
    In(Expr, Vec<Expr>),
    IsNull(Expr),
    /// The pattern is the text as written: `%`, `_`, `\%` and `\_` are in it.
    Like {
        of: Expr,
        pattern: String,
        ignore_case: bool,
    },
}

/// How two values are compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

/// A node of the tree, to go down it with [`children`](Node::children).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Node<'t> {
    Expr(&'t Expr),
    Cond(&'t Cond),
}

impl<'t> Node<'t> {
    /// The nodes right inside this one, in the order of the text. This is the
    /// one place that knows where every kind keeps them.
    pub(crate) fn children(self) -> Vec<Node<'t>> {
        match self {
            Node::Expr(e) => e.kind.children(),
            Node::Cond(c) => c.kind.children(),
        }
    }

    /// Whether `test` holds for this node or for any inside it.
    pub(crate) fn any(self, test: &mut dyn FnMut(Node<'t>) -> bool) -> bool {
        test(self) || self.children().into_iter().any(|child| child.any(test))
    }

    /// Gives this node to `visit` and, where it says so, the ones inside it.
    pub(crate) fn walk(self, visit: &mut dyn FnMut(Node<'t>) -> bool) {
        if visit(self) {
            for child in self.children() {
                child.walk(visit);
            }
        }
    }
}

/// The nodes of `all`, expressions.
fn exprs<'t>(all: impl IntoIterator<Item = &'t Expr>) -> Vec<Node<'t>> {
    all.into_iter().map(Node::Expr).collect()
}

impl ExprKind {
    /// The nodes right inside it, in the order of the text; the argument of an
    /// aggregate too.
    pub(crate) fn children(&self) -> Vec<Node<'_>> {
        use Aggregate::{Avg, Count, CountDistinct, CountRows, Max, Min, Sum};
        match self {
            ExprKind::Null
            | ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::Double(_)
            | ExprKind::Text(_)
            | ExprKind::Date(_)
            | ExprKind::ObjectId(_)
            | ExprKind::Uuid(_)
            | ExprKind::Field(_)
            | ExprKind::Aggregate(CountRows) => Vec::new(),
            ExprKind::Neg(of)
            | ExprKind::Shift { date: of, .. }
            | ExprKind::Cast(of, _)
            | ExprKind::Extract(_, of)
            | ExprKind::DateTrunc(_, of)
            | ExprKind::Aggregate(
                Count(of) | CountDistinct(of) | Sum(of) | Avg(of) | Min(of) | Max(of),
            ) => vec![Node::Expr(of)],
            ExprKind::Add(terms) => exprs(terms.iter().map(Term::of)),
            ExprKind::Mul(all) | ExprKind::Concat(all) | ExprKind::Call(_, all) => exprs(all),
            ExprKind::Div(a, b) | ExprKind::Rem(a, b) => vec![Node::Expr(a), Node::Expr(b)],
            ExprKind::Case {
                branches,
                otherwise,
            } => {
                let pairs = branches.iter();
                let mut all: Vec<_> = pairs
                    .flat_map(|(when, then)| [Node::Cond(when), Node::Expr(then)])
                    .collect();
                all.extend(otherwise.as_deref().map(Node::Expr));
                all
            }
            ExprKind::CaseOf {
                of,
                branches,
                otherwise,
            } => {
                let pairs = branches.iter().flat_map(|(when, then)| [when, then]);
                let first = std::iter::once(&**of);
                exprs(first.chain(pairs).chain(otherwise.as_deref()))
            }
        }
    }
}

impl CondKind {
    /// The nodes right inside it, in the order of the text.
    pub(crate) fn children(&self) -> Vec<Node<'_>> {
        match self {
            CondKind::And(all) | CondKind::Or(all) => all.iter().map(Node::Cond).collect(),
            CondKind::Not(of) => vec![Node::Cond(of)],
            CondKind::Compare(a, _, b) => exprs([a, b]),
            CondKind::Between { of, low, high } => exprs([of, low, high]),
            CondKind::In(of, list) => exprs(std::iter::once(of).chain(list)),
            CondKind::IsNull(of) | CondKind::Like { of, .. } => exprs([of]),
        }
    }
}

impl PartialEq for Expr {
    fn eq(&self, other: &Expr) -> bool {
        self.kind == other.kind
    }
}

impl PartialEq for Cond {
    fn eq(&self, other: &Cond) -> bool {
        self.kind == other.kind
    }
}

impl fmt::Debug for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.kind.fmt(f)
    }
}

impl fmt::Debug for Cond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.kind.fmt(f)
    }
}
