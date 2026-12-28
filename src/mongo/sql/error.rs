//! What a `SELECT` of a MongoDB tab may not have, and what to write instead.
//!
//! Every refusal is a [`SqlErrorKind`] with its own message. The message says
//! first the part that is not accepted, as the person wrote it, and then what
//! to use.

use std::fmt::Display;

use crate::i18n::{tr, trf, Msg};

use super::words;

/// The part of a `SELECT` that cannot be translated, and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlError {
    /// What is refused.
    pub what: SqlErrorKind,
    /// The byte of the statement where the part starts: always between two
    /// characters, and at most the length of the statement.
    pub at: usize,
}

impl SqlError {
    /// The text for the person, in the language of the interface.
    pub fn message(&self) -> String {
        self.what.message()
    }
}

/// What a `SELECT` was refused for. The `String` of a variant is the part that
/// is not accepted, as the person wrote it, cut when it is long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqlErrorKind {
    /// A statement of SQL that is not a `SELECT`, by its [first word](super::Kind::OtherSql).
    OtherStatement(&'static str),
    /// A line that is not SQL, after a `SELECT` with no `;`.
    Script(String),
    /// A part where another was expected.
    Unexpected(String, Wanted),
    /// The text ends where a part was expected.
    Unfinished(Wanted),
    /// A clause after the ones that come after it, or for the second time.
    ClauseOrder(String),
    /// A reserved word where a name goes.
    ReservedName(String),
    /// A text that cannot be a name.
    Name(String, NameFault),
    /// A word with a blank or a quote that is not one of SQL's (a no-break
    /// space, `’`), as text pasted from a document has.
    OddCharacter(String, char),
    /// A word with a character that a name has only between quotes (`preço€`).
    NameCharacter(String, char),
    /// A text with no closing `'`.
    UnclosedText(String),
    /// A quoted name with no closing quote.
    UnclosedName(String),
    /// A comment with no `*/`.
    UnclosedComment,
    /// A placeholder for a value (`:x`, `?`).
    Parameter(String),
    /// `WITH`.
    With,
    /// `UNION`, `INTERSECT` or `EXCEPT`.
    SetOperation(String),
    /// A `SELECT` inside another.
    Subquery,
    /// A window function.
    Window,
    /// A `SELECT` with no `FROM`.
    NoFrom,
    /// A `,` between collections.
    CommaJoin,
    /// `RIGHT JOIN`.
    RightJoin,
    /// `FULL JOIN`, `CROSS JOIN`, `ANTI JOIN` and the like.
    OtherJoin(String),
    /// `NATURAL` or `USING`.
    JoinByName(String),
    /// The position of an element of an array.
    ArrayIndex(String),
    /// `a::type`.
    CastOperator,
    /// `CAST` to a boolean.
    CastBoolean(String),
    /// `CAST` to a type with a size.
    CastSize(String),
    /// `CAST` to a type that is not in the list.
    CastType(String),
    /// A comparison with a written `NULL`.
    NullComparison(String),
    /// A `BETWEEN` with one limit that is a written `NULL`.
    NullLimit(String),
    /// A written `NULL` in a `NOT IN`.
    NullInNotIn,
    /// A condition where a value goes.
    ConditionAsValue(String),
    /// A condition in a `SUM` or an `AVG`.
    ConditionInSum(String),
    /// A condition in a `COUNT`, which would count every row.
    ConditionInCount(String),
    /// A value where a condition goes.
    ValueAsCondition(String),
    /// `IS TRUE`, `IS NOT FALSE` and the like.
    IsTruth(String),
    /// `SELECT DISTINCT *`.
    DistinctAll(String),
    /// `* EXCEPT (a)`.
    AllExcept(String),
    /// `DISTINCT` in an aggregate that is not `COUNT`.
    DistinctAggregate(String),
    /// A `LIKE` with a pattern that is not a written text.
    LikePattern(String),
    /// `ESCAPE`.
    Escape,
    /// A number of a form that SQL does not have.
    Number(String),
    /// A number that does not fit in 64 bits.
    NumberSize(String),
    /// More rows than the server counts, in `LIMIT` or `OFFSET`.
    CountSize(String),
    /// A text that is not a date.
    Date(String),
    /// A date of a year with a sign or with more than four digits.
    DateYear(String),
    /// A time with a part smaller than a millisecond.
    DatePrecision(String),
    /// A text that is not an `ObjectId`.
    ObjectId(String),
    /// A text that is not a UUID.
    Uuid(String),
    /// What is not an interval, or an interval out of a sum with a date.
    Interval(String),
    /// What is not a unit of time, with the ones that go there.
    Unit(String, &'static str),
    /// `NULLS FIRST` or `NULLS LAST` where the server does the opposite.
    NullsOrder(String),
    /// `FETCH FIRST`.
    Fetch,
    /// `FOR UPDATE` or `FOR SHARE`.
    Lock(String),
    /// A word of another database that changes how a `SELECT` runs (`ONLY`,
    /// `SQL_NO_CACHE`).
    Hint(String),
    /// An operator that is not accepted, with the one to use when there is one.
    Operator(String, Option<&'static str>),
    /// A function, a word or a sign of other databases, and what to write here.
    Instead(String, String),
    /// A test with a regular expression (`REGEXP`, `~`).
    Regexp(String),
    /// A word that changes nothing (`LIMIT ALL`).
    Needless(String),
    /// An `IN` with no values.
    EmptyList(String),
    /// A text that ends at a `\'`, which other databases read as a quote inside it.
    EscapedQuote(String),
    /// A `COUNT(DISTINCT a, b)`.
    CountDistinctMany(String),
    /// A function that is not in the list.
    UnknownFunction(String),
    /// A function with fewer or more arguments than it takes, and how it is
    /// written.
    Arguments(String, &'static str),
    /// Too many levels, one inside another.
    TooDeep,
    /// A qualifier that is not the one of the collection, and the one that is.
    Qualifier(String, String),
    /// The start of a path that is none of the collections of a `JOIN`, the ones there are, and
    /// how to write the path as a field.
    NotACollection(String, String, String),
    /// A collection in an `ON` before the one of its own `JOIN`.
    LaterCollection(String),
    /// The name of a collection where a field goes, and a field of it.
    CollectionAsField(String, String),
    /// A field with no qualifier in a `SELECT` with a `JOIN`, and the same with one.
    NoQualifier(String, String),
    /// The same of a name between `"`, which may be meant as a text.
    QuotedNoQualifier(String, String),
    /// A field with no qualifier in a `SELECT` with a `JOIN`, which the groups do not have
    /// either, and how it may be there.
    NoQualifierInGroup(String, String),
    /// The name of a column where it is not seen, in a `SELECT` with a `JOIN`, and its
    /// expression, when it can be shown as it is.
    ColumnNotSeen(String, Option<String>),
    /// The same of a name that is a field too, and the field with its qualifier.
    ColumnNotSeenOrField(String, String, String),
    /// A path that starts with the name of a column, in a `SELECT` with a `JOIN`: as a field, and
    /// as a part of the column.
    FieldOrColumnPart(String, String, String),
    /// The name of a column that is a constant in a `GROUP BY`, and the field of that name.
    ConstantInGroupBy(String, String),
    /// The same in a `WHERE` or an `ON`, when the expression is an aggregate.
    AggregateOrField(String, String, String),
    /// The qualifier of two collections.
    DuplicateAlias(String),
    /// An `ON` with no equality of a field of each side, and one for example.
    NoJoinEquality(String, String),
    /// A name that two columns have.
    DuplicateColumn(String),
    /// A second `*`.
    SecondAll(String),
    /// A value in an `ORDER BY` that is no position of a column.
    NoOrder(String),
    /// A number added to a date, or subtracted from it.
    DateAndNumber(String),
    /// A `SUBSTRING` that starts before the first character.
    SubstringStart(String),
    /// A field that is neither in the `GROUP BY` nor in an aggregate.
    NotGrouped(String),
    /// A name between `"` in a `HAVING` that is not in the `GROUP BY`.
    QuotedInHaving(String),
    /// The name of a column in a `HAVING`, and what is the field with that name, if there is
    /// one.
    ColumnInHaving(String, String),
    /// An aggregate in a `WHERE`.
    AggregateInWhere(String),
    /// An aggregate in an `ON`.
    AggregateInOn(String),
    /// An aggregate in a `GROUP BY`.
    AggregateInGroupBy(String),
    /// An aggregate inside another.
    NestedAggregate(String),
    /// A value that is never a number, in a `SUM` or an `AVG`.
    NotANumber(String),
    /// A `*` in a `SELECT` with a `GROUP BY`, a `HAVING` or an aggregate.
    AllWithGroup(String),
    /// A value in a `GROUP BY` that is no position of a column.
    NoGroup(String),
    /// A name in a `GROUP BY` that may be a field or a column, each one with other
    /// groups, and what is always the field.
    ColumnOrField(String, String),
    /// What a `SELECT DISTINCT` is sorted by and is not one of its columns.
    DistinctOrder(String),
}

/// What was expected in a place of the `SELECT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    /// A column, a value or an expression with them.
    Value,
    /// A comparison, after a value alone.
    Comparison,
    /// A name.
    Name,
    /// A collection.
    Collection,
    /// A text between `'`.
    Text,
    /// A whole number, from zero up.
    Count,
    /// This word or sign.
    Word(&'static str),
    /// One of these two.
    Either(&'static str, &'static str),
    /// Another clause, or the end.
    Clause,
}

/// Why a text cannot be a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameFault {
    /// It is empty.
    Empty,
    /// It starts with `$`, as MongoDB's operators do.
    Dollar,
    /// It has a dot, which separates the parts of a path.
    Dot,
    /// It has the character NUL.
    Nul,
}

/// The longest part that a message shows, in characters.
const MAX_PART: usize = 40;

/// `text` in one line, cut when it is long, to show in a message.
pub(crate) fn part(text: &str) -> String {
    let mut out = String::new();
    let words = text.split_whitespace().take(MAX_PART);
    for (i, word) in words.enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let shown = word.chars().take(MAX_PART + 1);
        out.extend(shown.map(|c| if is_hidden(c) { '\u{fffd}' } else { c }));
    }
    cut(out)
}

/// `text`, already in one line, cut when it is long, to show in a message.
pub(super) fn cut(mut text: String) -> String {
    if let Some((end, _)) = text.char_indices().nth(MAX_PART) {
        text.truncate(end);
        text.push('…');
    }
    text
}

/// Whether `c` shows nothing, or changes the order the text around it is shown
/// in.
pub(super) fn is_hidden(c: char) -> bool {
    c.is_control()
        || (c.is_whitespace() && c != ' ')
        || matches!(
            c,
            '\u{ad}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{feff}'
        )
        || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}')
}

impl SqlErrorKind {
    /// The refusal of `text` as a name.
    pub(super) fn name(text: &str, fault: NameFault) -> SqlErrorKind {
        SqlErrorKind::Name(part(text), fault)
    }

    /// The text for the person, in the language of the interface.
    pub fn message(&self) -> String {
        use SqlErrorKind::*;
        let with = |msg: Msg, part: &dyn Display| trf(msg, &[("part", part)]);
        match self {
            OtherStatement(word) => {
                let (statement, instead) = match *word {
                    "INSERT" => ("INSERT", Msg::SqlInsteadOfInsert),
                    "UPDATE" => ("UPDATE", Msg::SqlInsteadOfUpdate),
                    "DELETE" => ("DELETE", Msg::SqlInsteadOfDelete),
                    "CREATE" => ("CREATE TABLE", Msg::SqlInsteadOfCreate),
                    "DROP" => ("DROP TABLE", Msg::SqlInsteadOfDrop),
                    "ALTER" => ("ALTER TABLE", Msg::SqlInsteadOfAlter),
                    "TRUNCATE" => ("TRUNCATE TABLE", Msg::SqlInsteadOfTruncate),
                    // `EXPLAIN`, the last one of `STATEMENTS`: a test goes through them.
                    _ => ("EXPLAIN", Msg::SqlInsteadOfExplain),
                };
                with(instead, &statement)
            }
            Script(p) => with(Msg::SqlScript, p),
            Unexpected(p, w) => trf(Msg::SqlUnexpected, &[("wanted", &w.text()), ("part", p)]),
            Unfinished(w) => trf(Msg::SqlUnfinished, &[("wanted", &w.text())]),
            ClauseOrder(p) => with(Msg::SqlClauseOrder, p),
            ReservedName(p) => with(Msg::SqlReservedName, p),
            Name(p, fault) => {
                let msg = match fault {
                    NameFault::Empty => Msg::SqlNameEmpty,
                    NameFault::Dollar => Msg::SqlNameDollar,
                    NameFault::Dot => Msg::SqlNameDot,
                    NameFault::Nul => Msg::SqlNameNul,
                };
                with(msg, p)
            }
            OddCharacter(p, c) => {
                let code = format!("U+{:04X}", u32::from(*c));
                trf(Msg::SqlOddCharacter, &[("code", &code), ("part", p)])
            }
            NameCharacter(p, c) => trf(Msg::SqlNameCharacter, &[("char", c), ("part", p)]),
            UnclosedText(p) => with(Msg::SqlUnclosedText, p),
            UnclosedName(p) => with(Msg::SqlUnclosedName, p),
            UnclosedComment => tr(Msg::SqlUnclosedComment).into(),
            Parameter(p) => with(Msg::SqlParameter, p),
            With => tr(Msg::SqlWith).into(),
            SetOperation(p) => with(Msg::SqlSetOperation, p),
            Subquery => tr(Msg::SqlSubquery).into(),
            Window => tr(Msg::SqlWindow).into(),
            NoFrom => tr(Msg::SqlNoFrom).into(),
            CommaJoin => tr(Msg::SqlCommaJoin).into(),
            RightJoin => tr(Msg::SqlRightJoin).into(),
            OtherJoin(p) => with(Msg::SqlOtherJoin, p),
            JoinByName(p) => with(Msg::SqlJoinByName, p),
            ArrayIndex(p) => with(Msg::SqlArrayIndex, p),
            CastOperator => tr(Msg::SqlCastOperator).into(),
            CastBoolean(p) => with(Msg::SqlCastBoolean, p),
            CastSize(p) => with(Msg::SqlCastSize, p),
            CastType(p) => trf(
                Msg::SqlCastType,
                &[("list", &words::TYPE_LIST), ("part", p)],
            ),
            NullComparison(p) => with(Msg::SqlNullComparison, p),
            NullLimit(p) => with(Msg::SqlNullLimit, p),
            NullInNotIn => tr(Msg::SqlNullInNotIn).into(),
            ConditionAsValue(p) => with(Msg::SqlConditionAsValue, p),
            ConditionInSum(p) => with(Msg::SqlConditionInSum, p),
            ConditionInCount(p) => with(Msg::SqlConditionInCount, p),
            ValueAsCondition(p) => with(Msg::SqlValueAsCondition, p),
            IsTruth(p) => with(Msg::SqlIsTruth, p),
            DistinctAll(p) => with(Msg::SqlDistinctAll, p),
            AllExcept(p) => with(Msg::SqlAllExcept, p),
            DistinctAggregate(p) => with(Msg::SqlDistinctAggregate, p),
            LikePattern(p) => with(Msg::SqlLikePattern, p),
            Escape => tr(Msg::SqlEscape).into(),
            Number(p) => with(Msg::SqlNumber, p),
            NumberSize(p) => with(Msg::SqlNumberSize, p),
            CountSize(p) => trf(Msg::SqlCountSize, &[("n", &i64::MAX), ("part", p)]),
            Date(p) => with(Msg::SqlDate, p),
            DateYear(p) => with(Msg::SqlDateYear, p),
            DatePrecision(p) => with(Msg::SqlDatePrecision, p),
            ObjectId(p) => with(Msg::SqlObjectId, p),
            Uuid(p) => with(Msg::SqlUuid, p),
            Interval(p) => with(Msg::SqlInterval, p),
            Unit(p, list) => trf(Msg::SqlUnit, &[("list", list), ("part", p)]),
            NullsOrder(p) => with(Msg::SqlNullsOrder, p),
            Fetch => tr(Msg::SqlFetch).into(),
            Lock(p) => with(Msg::SqlLock, p),
            Hint(p) => with(Msg::SqlHint, p),
            Operator(p, None) => with(Msg::SqlOperator, p),
            Operator(p, Some(other)) => trf(Msg::SqlOperatorUse, &[("other", other), ("part", p)]),
            Instead(p, other) => trf(Msg::SqlOperatorUse, &[("other", other), ("part", p)]),
            Regexp(p) => with(Msg::SqlRegexp, p),
            Needless(p) => with(Msg::SqlNeedless, p),
            EmptyList(p) => with(Msg::SqlEmptyList, p),
            EscapedQuote(p) => with(Msg::SqlEscapedQuote, p),
            CountDistinctMany(p) => with(Msg::SqlCountDistinctMany, p),
            UnknownFunction(p) => {
                let names: Vec<_> = words::FUNCTIONS.iter().map(|f| f.name).collect();
                trf(
                    Msg::SqlUnknownFunction,
                    &[("list", &names.join(", ")), ("part", p)],
                )
            }
            Arguments(p, usage) => trf(Msg::SqlArguments, &[("usage", usage), ("part", p)]),
            TooDeep => trf(Msg::SqlTooDeep, &[("n", &super::ast::MAX_DEPTH)]),
            Qualifier(p, name) => trf(Msg::SqlQualifier, &[("name", name), ("part", p)]),
            NotACollection(p, list, field) => trf(
                Msg::SqlNotACollection,
                &[("list", list), ("field", field), ("part", p)],
            ),
            LaterCollection(p) => with(Msg::SqlLaterCollection, p),
            CollectionAsField(p, field) => {
                trf(Msg::SqlCollectionAsField, &[("field", field), ("part", p)])
            }
            NoQualifier(p, field) => trf(Msg::SqlNoQualifier, &[("field", field), ("part", p)]),
            QuotedNoQualifier(p, field) => {
                trf(Msg::SqlQuotedNoQualifier, &[("field", field), ("part", p)])
            }
            NoQualifierInGroup(p, field) => {
                trf(Msg::SqlNoQualifierInGroup, &[("field", field), ("part", p)])
            }
            ColumnNotSeen(p, None) => with(Msg::SqlColumnNotShown, p),
            ColumnNotSeen(p, Some(e)) => {
                trf(Msg::SqlColumnNotSeen, &[("expression", e), ("part", p)])
            }
            ColumnNotSeenOrField(p, e, field) => trf(
                Msg::SqlColumnNotSeenOrField,
                &[("expression", e), ("field", field), ("part", p)],
            ),
            FieldOrColumnPart(p, field, e) => trf(
                Msg::SqlFieldOrColumnPart,
                &[("expression", e), ("field", field), ("part", p)],
            ),
            ConstantInGroupBy(p, field) => {
                trf(Msg::SqlConstantInGroupBy, &[("field", field), ("part", p)])
            }
            AggregateOrField(p, e, field) => trf(
                Msg::SqlAggregateOrField,
                &[("expression", e), ("field", field), ("part", p)],
            ),
            DuplicateAlias(p) => with(Msg::SqlDuplicateAlias, p),
            NoJoinEquality(p, on) => trf(Msg::SqlNoJoinEquality, &[("on", on), ("part", p)]),
            AggregateInOn(p) => with(Msg::SqlAggregateInOn, p),
            DuplicateColumn(p) => with(Msg::SqlDuplicateColumn, p),
            SecondAll(p) => with(Msg::SqlSecondAll, p),
            NoOrder(p) => with(Msg::SqlNoOrder, p),
            DateAndNumber(p) => with(Msg::SqlDateAndNumber, p),
            SubstringStart(p) => with(Msg::SqlSubstringStart, p),
            NotGrouped(p) => with(Msg::SqlNotGrouped, p),
            QuotedInHaving(p) => with(Msg::SqlQuotedInHaving, p),
            ColumnInHaving(p, field) => {
                trf(Msg::SqlColumnInHaving, &[("field", field), ("part", p)])
            }
            AggregateInWhere(p) => with(Msg::SqlAggregateInWhere, p),
            AggregateInGroupBy(p) => with(Msg::SqlAggregateInGroupBy, p),
            NestedAggregate(p) => with(Msg::SqlNestedAggregate, p),
            NotANumber(p) => with(Msg::SqlNotANumber, p),
            AllWithGroup(p) => with(Msg::SqlAllWithGroup, p),
            NoGroup(p) => with(Msg::SqlNoGroup, p),
            ColumnOrField(p, field) => trf(Msg::SqlColumnOrField, &[("field", field), ("part", p)]),
            DistinctOrder(p) => with(Msg::SqlDistinctOrder, p),
        }
    }
}

impl Wanted {
    /// What was expected, to go in a sentence.
    fn text(self) -> String {
        match self {
            Wanted::Value => tr(Msg::SqlWantedValue).into(),
            Wanted::Comparison => tr(Msg::SqlWantedComparison).into(),
            Wanted::Name => tr(Msg::SqlWantedName).into(),
            Wanted::Collection => tr(Msg::SqlWantedCollection).into(),
            Wanted::Text => tr(Msg::SqlWantedText).into(),
            Wanted::Count => tr(Msg::SqlWantedCount).into(),
            Wanted::Word(word) => format!("`{word}`"),
            Wanted::Either(a, b) => trf(Msg::SqlWantedEither, &[("a", &a), ("b", &b)]),
            Wanted::Clause => tr(Msg::SqlWantedClause).into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{with_locale, Locale};

    /// One of each kind, with parts as long as the usual ones.
    fn every_kind() -> Vec<SqlErrorKind> {
        use SqlErrorKind::*;
        let p = || "cliente.nome".to_string();
        let mut all = vec![
            Script("db.b.find()".into()),
            ClauseOrder("WHERE".into()),
            ReservedName("order".into()),
            OddCharacter("‘pago’".into(), '‘'),
            NameCharacter("preço€".into(), '€'),
            NullLimit("total BETWEEN 1 AND NULL".into()),
            AllExcept("* EXCEPT".into()),
            CountSize("9223372036854775808".into()),
            DatePrecision("'2026-01-31 10:30:15.123456'".into()),
            Hint("SQL_CALC_FOUND_ROWS".into()),
            UnclosedText("'abc".into()),
            UnclosedName("\"abc".into()),
            UnclosedComment,
            Parameter(":status".into()),
            With,
            SetOperation("INTERSECT".into()),
            Subquery,
            Window,
            NoFrom,
            CommaJoin,
            RightJoin,
            OtherJoin("CROSS JOIN".into()),
            JoinByName("NATURAL".into()),
            ArrayIndex("[0]".into()),
            CastOperator,
            CastBoolean("BOOLEAN".into()),
            CastSize("DECIMAL(10,2)".into()),
            CastType("SMALLINT".into()),
            NullComparison("cliente.nome = NULL".into()),
            NullInNotIn,
            ConditionAsValue("total > 5".into()),
            ConditionInSum("total > 5".into()),
            ConditionInCount("total > 5".into()),
            ValueAsCondition(p()),
            IsTruth("IS NOT FALSE".into()),
            DistinctAll("p.*".into()),
            DistinctAggregate("SUM(DISTINCT total)".into()),
            LikePattern(p()),
            Escape,
            Number("1_000".into()),
            NumberSize("99999999999999999999".into()),
            Date("'2026-13-01'".into()),
            DateYear("'-0044-03-15'".into()),
            ObjectId("'x'".into()),
            Uuid("'x'".into()),
            Interval("'7 dias'".into()),
            Unit("dow".into(), words::EXTRACT_UNITS),
            NullsOrder("NULLS FIRST".into()),
            Fetch,
            Lock("FOR UPDATE".into()),
            Operator("~".into(), None),
            Operator("==".into(), Some("=")),
            Regexp("REGEXP".into()),
            Needless("LIMIT ALL".into()),
            EmptyList("()".into()),
            EscapedQuote("'D\\'".into()),
            CountDistinctMany("COUNT(DISTINCT cliente, uf)".into()),
            Arguments("SUBSTRING".into(), "(text, start, count)"),
            TooDeep,
            Qualifier("pedidos".into(), "p".into()),
            DuplicateColumn("nome".into()),
            SecondAll("p.*".into()),
            NoOrder("'nome'".into()),
            DateAndNumber("7".into()),
            SubstringStart("0".into()),
            NotGrouped(p()),
            QuotedInHaving("\"SP\"".into()),
            ColumnOrField("estado".into(), "p.estado".into()),
            ColumnInHaving("pedidos".into(), "p.pedidos".into()),
            AggregateInWhere("SUM(total)".into()),
            AggregateInGroupBy("SUM(total)".into()),
            NestedAggregate("SUM(total)".into()),
            NotANumber("LOWER(nome)".into()),
            AllWithGroup("p.*".into()),
            NoGroup("9".into()),
            DistinctOrder(p()),
            NotACollection("cliente".into(), "p, c".into(), "p.cliente.nome".into()),
            LaterCollection("regioes".into()),
            CollectionAsField("clientes".into(), "MAX(clientes._id)".into()),
            NoQualifierInGroup("total".into(), "MAX(p.total)".into()),
            ColumnNotSeen("total".into(), Some("SUM(p.total)".into())),
            ColumnNotSeen("total".into(), None),
            FieldOrColumnPart(p(), "p.cliente.nome".into(), "p.dono.nome".into()),
            ConstantInGroupBy("tipo".into(), "p.tipo`, `c.tipo".into()),
            ColumnNotSeenOrField("uf".into(), "LOWER(c.uf)".into(), "c.uf".into()),
            AggregateOrField("total".into(), "SUM(p.total)".into(), "p.total".into()),
            NoQualifier("total".into(), "p.total`, `c.total".into()),
            QuotedNoQualifier("\"SP\"".into(), "p.\"SP\"`, `c.\"SP\"".into()),
            DuplicateAlias("p".into()),
            NoJoinEquality("p.total > 5".into(), "c.x = p.y".into()),
            AggregateInOn("SUM(p.total)".into()),
        ];
        let wanted = [
            Wanted::Value,
            Wanted::Comparison,
            Wanted::Name,
            Wanted::Collection,
            Wanted::Text,
            Wanted::Count,
            Wanted::Word("FROM"),
            Wanted::Either(",", "FROM"),
            Wanted::Clause,
        ];
        all.extend(super::super::STATEMENTS.iter().map(|s| OtherStatement(s.0)));
        let elsewhere = words::ELSEWHERE.iter();
        all.extend(elsewhere.map(|&(word, other)| Instead(word.into(), other.into())));
        all.extend(wanted.map(Unfinished));
        all.extend(wanted.map(|w| Unexpected(p(), w)));
        for (text, fault) in [
            ("", NameFault::Empty),
            ("$comment", NameFault::Dollar),
            ("a.b", NameFault::Dot),
            ("a\0", NameFault::Nul),
        ] {
            all.push(SqlErrorKind::name(text, fault));
        }
        all
    }

    #[test]
    fn every_message_fits_a_line_in_both_languages() {
        for locale in [Locale::En, Locale::PtBr] {
            with_locale(locale, || {
                for kind in every_kind() {
                    let said = kind.message();
                    let width = crate::result::text_width(&said);
                    assert!(width <= 110, "{width}: {said}");
                    // No `{key}` left, but for the `{}` of a call.
                    let said = said.replace("({})", "()");
                    assert!(!said.contains(['{', '}', '\n']), "{said}");
                }
                // The one that shows a list is longer.
                let said = SqlErrorKind::UnknownFunction("SOUNDEX".into()).message();
                assert!(said.starts_with("`SOUNDEX`"), "{said}");
                assert!(said.contains("COALESCE, IFNULL,"), "{said}");
            });
        }
    }

    /// Each statement that is recognised has a message of its own.
    #[test]
    fn other_statements_are_named() {
        for locale in [Locale::En, Locale::PtBr] {
            with_locale(locale, || {
                let mut seen = Vec::new();
                for (word, _) in super::super::STATEMENTS {
                    let said = SqlErrorKind::OtherStatement(word).message();
                    let name = said.split('`').nth(1).unwrap_or_default();
                    assert_eq!(name.split(' ').next(), Some(*word), "{said}");
                    assert!(!seen.contains(&said), "{said}");
                    seen.push(said);
                }
            });
        }
    }

    #[test]
    fn the_part_comes_first() {
        for locale in [Locale::En, Locale::PtBr] {
            with_locale(locale, || {
                for kind in every_kind() {
                    if matches!(kind, SqlErrorKind::Unfinished(_)) {
                        continue;
                    }
                    let said = kind.message();
                    let first = said.find('`').is_some_and(|at| at == 0);
                    let no_part = matches!(
                        kind,
                        SqlErrorKind::NoFrom
                            | SqlErrorKind::Subquery
                            | SqlErrorKind::Window
                            | SqlErrorKind::UnclosedComment
                            | SqlErrorKind::TooDeep
                            | SqlErrorKind::Name(_, NameFault::Empty)
                    );
                    assert!(first || no_part, "{said}");
                }
            });
        }
    }

    #[test]
    fn a_part_is_one_short_line() {
        assert_eq!(part("a  =\n\tNULL"), "a = NULL");
        assert_eq!(part("a\0b\u{202e}c"), "a\u{fffd}b\u{fffd}c");
        assert_eq!(part(""), "");
        let long = part(&"é".repeat(1_000_000));
        assert_eq!(long, format!("{}…", "é".repeat(MAX_PART)));
        assert_eq!(part(&"ab ".repeat(1_000_000)).chars().count(), MAX_PART + 1);
    }

    /// However long the part is, the message stays a line.
    #[test]
    fn a_long_part_does_not_make_a_long_message() {
        use SqlErrorKind::*;
        let long = || part(&"nome_do_cliente ".repeat(1_000));
        for locale in [Locale::En, Locale::PtBr] {
            with_locale(locale, || {
                for kind in [
                    Script(long()),
                    Unexpected(long(), Wanted::Name),
                    Name(long(), NameFault::Dot),
                    OddCharacter(long(), '‘'),
                    NameCharacter(long(), '€'),
                    UnclosedText(long()),
                    NullComparison(long()),
                    NullLimit(long()),
                    ConditionAsValue(long()),
                    ValueAsCondition(long()),
                    LikePattern(long()),
                    NumberSize(long()),
                    Date(long()),
                    DateYear(long()),
                    Interval(long()),
                ] {
                    let said = kind.message();
                    let width = crate::result::text_width(&said);
                    assert!(width <= 140, "{width}: {said}");
                    assert_eq!(said.matches("nome_do_cliente nome").count(), 1, "{said}");
                }
            });
        }
    }

    /// What a person wrote is never read as a placeholder of the message.
    #[test]
    fn a_part_with_braces_is_shown_as_it_is() {
        let kind = SqlErrorKind::Unexpected("{wanted}{part}".into(), Wanted::Name);
        assert!(kind.message().contains("{wanted}{part}"));
    }
}
