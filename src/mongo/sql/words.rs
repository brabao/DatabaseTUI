//! The words of a `SELECT` of a MongoDB tab: the reserved ones and the
//! functions. Each list is here and nowhere else.

use super::ast::{Aggregate, Expr, Function, Type, Unit};

/// The reserved words: without quotes, none is a name, nor an alias. They are
/// only the ones that would make a statement read in two ways; any other word
/// (`date`, `key`, `count`, `desc`) is a name where a name goes.
pub(crate) const RESERVED: &[&str] = &[
    "ALL",
    "AND",
    "AS",
    "BETWEEN",
    "CASE",
    "CROSS",
    "DISTINCT",
    "ELSE",
    "END",
    "EXCEPT",
    "FALSE",
    "FETCH",
    "FOR",
    "FROM",
    "FULL",
    "GROUP",
    "HAVING",
    "ILIKE",
    "IN",
    "INNER",
    "INTERSECT",
    "IS",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NATURAL",
    "NOT",
    "NULL",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "RIGHT",
    "SELECT",
    "THEN",
    "TRUE",
    "UNION",
    "USING",
    "WHEN",
    "WHERE",
    "WITH",
];

/// The words after `SELECT` that tell another database how to run it.
const HINTS: &[&str] = &[
    "HIGH_PRIORITY",
    "SQL_BIG_RESULT",
    "SQL_BUFFER_RESULT",
    "SQL_CALC_FOUND_ROWS",
    "SQL_NO_CACHE",
    "SQL_SMALL_RESULT",
    "STRAIGHT_JOIN",
];

/// The words that may start a line of a `SELECT`, besides the reserved ones.
const STARTS_A_LINE: &[&str] = &[
    "ASC", "BY", "DESC", "ESCAPE", "FIRST", "LAST", "NULLS", "OVER",
];

fn is_in(list: &[&str], word: &str) -> bool {
    list.iter().any(|w| w.eq_ignore_ascii_case(word))
}

/// Whether `word`, in any case, is one of [`RESERVED`].
pub(crate) fn is_reserved(word: &str) -> bool {
    is_in(RESERVED, word)
}

/// Whether `word`, in any case, is one of [`HINTS`].
pub(super) fn is_hint(word: &str) -> bool {
    is_in(HINTS, word)
}

/// Whether a line that starts with `word` goes on with a `SELECT`.
pub(super) fn continues_a_select(word: &str) -> bool {
    is_reserved(word) || is_in(STARTS_A_LINE, word)
}

/// Whether a `(` may come after `word` in a `SELECT`, when it is one of the
/// words that [continue](continues_a_select) one.
pub(super) fn may_go_before_parenthesis(word: &str) -> bool {
    let never = [
        "ASC", "DESC", "FIRST", "FOR", "LAST", "LIMIT", "NULLS", "OFFSET",
    ];
    !is_in(&never, word)
}

/// A function of [`FUNCTIONS`].
pub(crate) struct Builtin {
    /// Its name, in uppercase.
    pub(crate) name: &'static str,
    /// Its arguments, as a person writes them.
    pub(crate) args: &'static str,
    pub(super) call: Call,
}

/// How the arguments of a function are read, and what it is in the tree.
#[derive(Clone, Copy)]
pub(super) enum Call {
    /// `COUNT`, the one that takes `*` and `DISTINCT`.
    Count,
    Aggregate(fn(Box<Expr>) -> Aggregate),
    /// From the first number of arguments to the second.
    Plain(Function, usize, usize),
    /// No arguments, and the `()` may be left out: a name written like this one
    /// needs quotes.
    Bare(Function),
    Concat,
    Cast,
    CastTo(Type),
    Extract,
    Part(Unit),
    DateTrunc,
    Date,
    ObjectId,
    Uuid,
}

/// The most arguments of a function that takes any number of them.
const ANY: usize = usize::MAX;

const fn builtin(name: &'static str, args: &'static str, call: Call) -> Builtin {
    Builtin { name, args, call }
}

/// Every function, in the order the errors show them.
pub(crate) const FUNCTIONS: &[Builtin] = &[
    builtin("COUNT", "(* | value | DISTINCT value)", Call::Count),
    builtin("SUM", "(number)", Call::Aggregate(Aggregate::Sum)),
    builtin("AVG", "(number)", Call::Aggregate(Aggregate::Avg)),
    builtin("MIN", "(value)", Call::Aggregate(Aggregate::Min)),
    builtin("MAX", "(value)", Call::Aggregate(Aggregate::Max)),
    builtin(
        "COALESCE",
        "(value, …)",
        Call::Plain(Function::Coalesce, 1, ANY),
    ),
    builtin("IFNULL", "(a, b)", Call::Plain(Function::Coalesce, 2, 2)),
    builtin("NULLIF", "(a, b)", Call::Plain(Function::NullIf, 2, 2)),
    builtin("LOWER", "(text)", Call::Plain(Function::Lower, 1, 1)),
    builtin("UPPER", "(text)", Call::Plain(Function::Upper, 1, 1)),
    builtin("LENGTH", "(text)", Call::Plain(Function::Length, 1, 1)),
    builtin("TRIM", "(text)", Call::Plain(Function::Trim, 1, 1)),
    builtin(
        "SUBSTRING",
        "(text, start, count)",
        Call::Plain(Function::Substring, 2, 3),
    ),
    builtin(
        "SUBSTR",
        "(text, start, count)",
        Call::Plain(Function::Substring, 2, 3),
    ),
    builtin("CONCAT", "(text, …)", Call::Concat),
    builtin("ABS", "(number)", Call::Plain(Function::Abs, 1, 1)),
    builtin(
        "ROUND",
        "(number, decimals)",
        Call::Plain(Function::Round, 1, 2),
    ),
    builtin("CEIL", "(number)", Call::Plain(Function::Ceil, 1, 1)),
    builtin("FLOOR", "(number)", Call::Plain(Function::Floor, 1, 1)),
    builtin("YEAR", "(date)", Call::Part(Unit::Year)),
    builtin("MONTH", "(date)", Call::Part(Unit::Month)),
    builtin("DAY", "(date)", Call::Part(Unit::Day)),
    builtin("HOUR", "(date)", Call::Part(Unit::Hour)),
    builtin("EXTRACT", "(YEAR FROM date)", Call::Extract),
    builtin("DATE", "(date)", Call::CastTo(Type::Date)),
    builtin("DATE_TRUNC", "('month', date)", Call::DateTrunc),
    builtin("NOW", "()", Call::Plain(Function::Now, 0, 0)),
    builtin("CURRENT_DATE", "()", Call::Bare(Function::CurrentDate)),
    builtin("CURRENT_TIMESTAMP", "()", Call::Bare(Function::Now)),
    builtin("CAST", "(value AS type)", Call::Cast),
    builtin("ObjectId", "('…')", Call::ObjectId),
    builtin("ISODate", "('…')", Call::Date),
    builtin("UUID", "('…')", Call::Uuid),
];

/// The function called `name`, in any case.
pub(super) fn function(name: &str) -> Option<&'static Builtin> {
    FUNCTIONS.iter().find(|f| f.name.eq_ignore_ascii_case(name))
}

/// What other databases have, and what to write here: functions, with `()` after the name, and
/// words and signs. More than one thing to write has a "`, `" between them.
pub(super) const ELSEWHERE: &[(&str, &str)] = &[
    ("ANY()", "a IN (1, 2)"),
    ("CEILING()", "CEIL(a)"),
    ("CHAR_LENGTH()", "LENGTH(a)"),
    ("CURDATE()", "CURRENT_DATE"),
    ("DATE_ADD()", "a + INTERVAL '7 days'"),
    ("DATE_SUB()", "a - INTERVAL '7 days'"),
    ("IF()", "CASE WHEN a = 1 THEN b ELSE c END"),
    ("ISNULL()", "COALESCE(a, b)`, `a IS NULL"),
    ("LEFT()", "SUBSTRING(a, 1, 3)"),
    ("NVL()", "COALESCE(a, b)"),
    ("TOP()", "LIMIT 10"),
    ("TOP", "LIMIT 10"),
    ("DISTINCT ON", "GROUP BY a"),
    ("FILTER", "SUM(CASE WHEN a = 1 THEN b END)"),
    ("ISNULL", "IS NULL"),
    ("NOTNULL", "IS NOT NULL"),
    ("<=>", "(a = b OR a IS NULL AND b IS NULL)"),
    ("->", "a.b"),
    ("->>", "a.b"),
];

/// What to write here for `word` of another database, as [`ELSEWHERE`] has it and in any case.
pub(super) fn elsewhere(word: &str) -> Option<&'static str> {
    let found = ELSEWHERE.iter().find(|(w, _)| w.eq_ignore_ascii_case(word));
    found.map(|&(_, other)| other)
}

/// The function that `word`, in any case, calls with no `()` after it.
pub(super) fn bare_function(word: &str) -> Option<Function> {
    match function(word)?.call {
        Call::Bare(function) => Some(function),
        _ => None,
    }
}

/// Whether `word`, in any case, where a value starts is not the field called so,
/// and needs quotes to be: a reserved word, or a function called with no `()`.
pub(crate) fn is_no_field(word: &str) -> bool {
    is_reserved(word) || bare_function(word).is_some()
}

/// The types of `CAST`, by every name they have.
const TYPES: &[(&str, Type)] = &[
    ("INT", Type::Int),
    ("BIGINT", Type::BigInt),
    ("DOUBLE", Type::Double),
    ("DECIMAL", Type::Decimal),
    ("TEXT", Type::Text),
    ("DATE", Type::Date),
    ("TIMESTAMP", Type::Timestamp),
    ("INTEGER", Type::Int),
    ("FLOAT", Type::Double),
    ("NUMERIC", Type::Decimal),
    ("VARCHAR", Type::Text),
    ("DATETIME", Type::Timestamp),
];

/// The names of the types that an error shows, one of each.
pub(super) const TYPE_LIST: &str = "INT, BIGINT, DOUBLE, DECIMAL, TEXT, DATE, TIMESTAMP";

/// The type called `name`, in any case.
pub(super) fn cast_type(name: &str) -> Option<Type> {
    let found = TYPES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name));
    found.map(|&(_, t)| t)
}

const UNITS: &[(&str, Unit)] = &[
    ("YEAR", Unit::Year),
    ("MONTH", Unit::Month),
    ("DAY", Unit::Day),
    ("HOUR", Unit::Hour),
    ("MINUTE", Unit::Minute),
    ("SECOND", Unit::Second),
    ("WEEK", Unit::Week),
    ("QUARTER", Unit::Quarter),
];

/// The units of `EXTRACT`, as an error shows them.
pub(super) const EXTRACT_UNITS: &str = "YEAR, MONTH, DAY, HOUR, MINUTE, SECOND";

/// The units of `DATE_TRUNC`, as an error shows them.
pub(super) const TRUNC_UNITS: &str =
    "'year', 'quarter', 'month', 'week', 'day', 'hour', 'minute', 'second'";

/// The unit called `name`, in any case and in the singular.
pub(super) fn unit(name: &str) -> Option<Unit> {
    let found = UNITS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name));
    found.map(|&(_, u)| u)
}

/// Every word of this file, each once.
#[cfg(test)]
pub(crate) fn every() -> std::collections::BTreeSet<&'static str> {
    let lists = [RESERVED, HINTS, STARTS_A_LINE].concat();
    let functions = FUNCTIONS.iter().map(|f| f.name);
    let types = TYPES.iter().map(|&(name, _)| name);
    let units = UNITS.iter().map(|&(name, _)| name);
    let all = lists.into_iter().chain(functions).chain(types).chain(units);
    all.collect()
}
