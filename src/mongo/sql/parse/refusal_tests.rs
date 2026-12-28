//! Tests of what the reading refuses: what it says, and where.

use super::super::error::NameFault;
use super::tests::refused;
use super::*;

/// Checks each text of `cases`, where `^` marks the position of the refusal.
#[track_caller]
fn check_refused(cases: Vec<(&str, SqlErrorKind)>) {
    for (marked, what) in cases {
        let at = marked.find('^').expect(marked);
        let text = marked.replacen('^', "", 1);
        assert_eq!(refused(&text), SqlError { what, at }, "{text}");
    }
}

fn s(text: &str) -> String {
    text.to_string()
}

#[test]
fn what_a_select_does_not_have() {
    use SqlErrorKind::*;
    check_refused(vec![
        ("^WITH x AS (SELECT 1) SELECT * FROM x", With),
        (
            "SELECT a FROM t ^UNION SELECT a FROM u",
            SetOperation(s("UNION")),
        ),
        (
            "SELECT a FROM t ^except SELECT a FROM u",
            SetOperation(s("except")),
        ),
        ("SELECT a FROM (^SELECT 1) x", Subquery),
        ("SELECT (^SELECT 1) FROM t", Subquery),
        ("SELECT a FROM t WHERE a IN (^SELECT b FROM u)", Subquery),
        ("SELECT a FROM t WHERE a > (^SELECT b FROM u)", Subquery),
        ("SELECT a FROM t WHERE EXISTS (^SELECT b FROM u)", Subquery),
        ("SELECT a FROM t JOIN (^SELECT 1) x ON a = b", Subquery),
        ("SELECT a FROM t ^RIGHT JOIN u ON a = b", RightJoin),
        ("SELECT a FROM t ^RIGHT OUTER JOIN u ON a = b", RightJoin),
        (
            "SELECT a FROM t ^FULL OUTER JOIN u ON a = b",
            OtherJoin(s("FULL OUTER JOIN")),
        ),
        ("SELECT a FROM t ^CROSS JOIN u", OtherJoin(s("CROSS JOIN"))),
        ("SELECT a FROM t^, u", CommaJoin),
        ("SELECT a FROM t ^NATURAL JOIN u", JoinByName(s("NATURAL"))),
        ("SELECT a FROM t JOIN u ^USING (a)", JoinByName(s("USING"))),
        ("SELECT SUM(a) ^OVER (ORDER BY b) FROM t", Window),
        ("SELECT RANK() ^OVER (ORDER BY b) FROM t", Window),
        ("SELECT SUM(a) ^OVER w FROM t", Window),
        ("SELECT 1^", NoFrom),
        ("SELECT 1^;", NoFrom),
        ("SELECT a ^WHERE a = 1", NoFrom),
        ("SELECT a^[0] FROM t", ArrayIndex(s("[0]"))),
        ("SELECT a.b^.0 FROM t", ArrayIndex(s(".0"))),
        ("SELECT a FROM t WHERE a^[0].b = 1", ArrayIndex(s("[0]"))),
        ("SELECT a^::date FROM t", CastOperator),
        (
            "SELECT CAST(a AS ^BOOLEAN) FROM t",
            CastBoolean(s("BOOLEAN")),
        ),
        (
            "SELECT CAST(a AS ^DECIMAL(10,2)) FROM t",
            CastSize(s("DECIMAL(10,2)")),
        ),
        ("SELECT CAST(a AS ^money) FROM t", CastType(s("money"))),
        ("SELECT DISTINCT ^* FROM t", DistinctAll(s("*"))),
        ("SELECT DISTINCT a, ^p.* FROM t p", DistinctAll(s("p.*"))),
        (
            "SELECT ^SUM(DISTINCT a) FROM t",
            DistinctAggregate(s("SUM(DISTINCT a)")),
        ),
        ("SELECT a FROM t ^FETCH FIRST 5 ROWS ONLY", Fetch),
        ("SELECT a FROM t LIMIT 5 ^FOR UPDATE", Lock(s("FOR UPDATE"))),
        (
            "SELECT a FROM t ORDER BY a ^NULLS LAST",
            NullsOrder(s("NULLS LAST")),
        ),
        (
            "SELECT a FROM t ORDER BY a DESC ^NULLS FIRST",
            NullsOrder(s("NULLS FIRST")),
        ),
        (
            "SELECT a FROM t LIMIT 5 ^WHERE a = 1",
            ClauseOrder(s("WHERE")),
        ),
        (
            "SELECT a FROM t WHERE a = 1 ^JOIN u ON a = b",
            ClauseOrder(s("JOIN")),
        ),
        ("SELECT a FROM t LIMIT 5 ^LIMIT 6", ClauseOrder(s("LIMIT"))),
        (
            "SELECT a FROM t OFFSET 5 LIMIT 5 ^OFFSET 6",
            ClauseOrder(s("OFFSET")),
        ),
        (
            "SELECT a FROM t OFFSET 5 ^OFFSET 6",
            ClauseOrder(s("OFFSET")),
        ),
        (
            "SELECT a FROM t LIMIT 5, 6 ^OFFSET 7",
            ClauseOrder(s("OFFSET")),
        ),
        (
            "SELECT a FROM t OFFSET 7 LIMIT 5^, 6",
            Unexpected(s(","), Wanted::Clause),
        ),
        (
            "SELECT a FROM t ^ANTI JOIN u ON a = b",
            OtherJoin(s("ANTI JOIN")),
        ),
        (
            "SELECT a FROM t x ^semi join u ON a = b",
            OtherJoin(s("semi join")),
        ),
        (
            "SELECT a FROM t ^LEFT ANTI JOIN u ON a = b",
            OtherJoin(s("LEFT ANTI JOIN")),
        ),
        (
            "SELECT a FROM t ^RIGHT ANTI JOIN u ON a = b",
            OtherJoin(s("RIGHT ANTI JOIN")),
        ),
        ("SELECT a FROM ^ONLY t", Hint(s("ONLY"))),
        ("SELECT a FROM ^only (t)", Hint(s("only"))),
        ("SELECT a FROM t JOIN ^ONLY u ON a = b", Hint(s("ONLY"))),
        ("SELECT ^SQL_NO_CACHE a FROM t", Hint(s("SQL_NO_CACHE"))),
        (
            "SELECT ^SQL_CALC_FOUND_ROWS * FROM t",
            Hint(s("SQL_CALC_FOUND_ROWS")),
        ),
        (
            "SELECT DISTINCT ^sql_no_cache a FROM t",
            Hint(s("sql_no_cache")),
        ),
        ("SELECT ^STRAIGHT_JOIN (a) FROM t", Hint(s("STRAIGHT_JOIN"))),
        ("SELECT ^* EXCEPT (a) FROM t", AllExcept(s("* EXCEPT"))),
        (
            "SELECT ^p.* except (a) FROM t p",
            AllExcept(s("p.* except")),
        ),
        (
            "SELECT * ^EXCEPT SELECT a FROM t",
            SetOperation(s("EXCEPT")),
        ),
        ("SELECT ^union FROM t", ReservedName(s("union"))),
        ("SELECT a AS ^except, b FROM t", ReservedName(s("except"))),
        ("SELECT ^SOUNDEX(a) FROM t", UnknownFunction(s("SOUNDEX"))),
        ("SELECT ^LOWER() FROM t", Arguments(s("LOWER"), "(text)")),
        ("SELECT ^SUM(a, b) FROM t", Arguments(s("SUM"), "(number)")),
        (
            "SELECT EXTRACT(^dow FROM a) FROM t",
            Unit(s("dow"), words::EXTRACT_UNITS),
        ),
        (
            "SELECT EXTRACT(^WEEK FROM a) FROM t",
            Unit(s("WEEK"), words::EXTRACT_UNITS),
        ),
        (
            "SELECT DATE_TRUNC(^'era', a) FROM t",
            Unit(s("'era'"), words::TRUNC_UNITS),
        ),
    ]);
}

#[test]
fn conditions_and_values_that_are_refused() {
    use SqlErrorKind::*;
    check_refused(vec![
        (
            "SELECT a FROM t WHERE ^a = NULL",
            NullComparison(s("a = NULL")),
        ),
        (
            "SELECT a FROM t WHERE ^NULL <> a",
            NullComparison(s("NULL <> a")),
        ),
        (
            "SELECT a FROM t WHERE ^a = (NULL)",
            NullComparison(s("a = (NULL)")),
        ),
        (
            "SELECT a FROM t WHERE ^a BETWEEN 1 AND NULL",
            NullLimit(s("a BETWEEN 1 AND NULL")),
        ),
        (
            "SELECT a FROM t WHERE ^a NOT BETWEEN 1 AND NULL",
            NullLimit(s("a NOT BETWEEN 1 AND NULL")),
        ),
        (
            "SELECT a FROM t WHERE ^a BETWEEN (NULL) AND 1",
            NullLimit(s("a BETWEEN (NULL) AND 1")),
        ),
        (
            "SELECT a FROM t WHERE ^a BETWEEN NULL AND NULL",
            NullComparison(s("a BETWEEN NULL AND NULL")),
        ),
        (
            "SELECT a FROM t WHERE ^NULL BETWEEN 1 AND 2",
            NullComparison(s("NULL BETWEEN 1 AND 2")),
        ),
        ("SELECT +^(a = 1) FROM t", ConditionAsValue(s("(a = 1)"))),
        (
            "SELECT CASE a WHEN ^NULL THEN 1 END FROM t",
            NullComparison(s("NULL")),
        ),
        ("SELECT a FROM t WHERE a NOT IN (1, ^NULL)", NullInNotIn),
        (
            "SELECT a FROM t WHERE NOT (b = 1 OR a IN (1, ^NULL))",
            NullInNotIn,
        ),
        ("SELECT ^a > 5 FROM t", ConditionAsValue(s("a > 5"))),
        // A sum takes no `TRUE`.
        ("SELECT SUM(^a > 5) FROM t", ConditionInSum(s("a > 5"))),
        (
            "SELECT AVG(^(a = 1 OR b = 2)) FROM t",
            ConditionInSum(s("(a = 1 OR b = 2)")),
        ),
        (
            "SELECT SUM(COALESCE(^a > 5, 1)) FROM t",
            ConditionAsValue(s("a > 5")),
        ),
        ("SELECT MAX(^a > 5) FROM t", ConditionAsValue(s("a > 5"))),
        // A count takes `FALSE` for one more; and there are two of them, or one.
        ("SELECT COUNT(^a > 5) FROM t", ConditionInCount(s("a > 5"))),
        (
            "SELECT COUNT(DISTINCT ^a > 5) FROM t",
            ConditionAsValue(s("a > 5")),
        ),
        (
            "SELECT ^a = 1 OR b = 2 FROM t",
            ConditionAsValue(s("a = 1 OR b = 2")),
        ),
        (
            "SELECT a FROM t WHERE ^a = b = c",
            ConditionAsValue(s("a = b")),
        ),
        ("SELECT a FROM t WHERE ^ativo", ValueAsCondition(s("ativo"))),
        (
            "SELECT a FROM t WHERE a = 1 AND ^ativo OR b = 2",
            ValueAsCondition(s("ativo")),
        ),
        (
            "SELECT a FROM t WHERE NOT ^ativo",
            ValueAsCondition(s("ativo")),
        ),
        ("SELECT a FROM t WHERE a ^IS TRUE", IsTruth(s("IS TRUE"))),
        (
            "SELECT a FROM t WHERE a ^IS NOT false",
            IsTruth(s("IS NOT false")),
        ),
        ("SELECT a FROM t WHERE a LIKE ^b", LikePattern(s("b"))),
        ("SELECT a FROM t WHERE a LIKE 'x!%' ^ESCAPE '!'", Escape),
        ("SELECT a FROM t WHERE a ^REGEXP 'x'", Regexp(s("REGEXP"))),
        (
            "SELECT a FROM t WHERE a ^== 1",
            Operator(s("=="), Some("=")),
        ),
        (
            "SELECT a FROM t WHERE a = 1 ^&& b = 2",
            Operator(s("&&"), Some("AND")),
        ),
        ("SELECT a FROM t WHERE a ^~ 'x'", Regexp(s("~"))),
        ("SELECT ^5n FROM t", Number(s("5n"))),
        ("SELECT ^0x1F FROM t", Number(s("0x1F"))),
        ("SELECT ^1_000 FROM t", Number(s("1_000"))),
        ("SELECT ^1..a FROM t", Number(s("1..a"))),
        ("SELECT ^1e999 FROM t", NumberSize(s("1e999"))),
        (
            "SELECT ^99999999999999999999 FROM t",
            NumberSize(s("99999999999999999999")),
        ),
        (
            "SELECT ^9223372036854775808 FROM t",
            NumberSize(s("9223372036854775808")),
        ),
        (
            "SELECT a FROM t LIMIT ^9223372036854775808",
            CountSize(s("9223372036854775808")),
        ),
        (
            "SELECT a FROM t LIMIT ^1.5",
            Unexpected(s("1.5"), Wanted::Count),
        ),
        (
            "SELECT a FROM t LIMIT ^-1",
            Unexpected(s("-"), Wanted::Count),
        ),
        ("SELECT DATE ^'2026-13-01' FROM t", Date(s("'2026-13-01'"))),
        ("SELECT ISODate(^'x') FROM t", Date(s("'x'"))),
        (
            "SELECT DATE ^'10000-01-01' FROM t",
            DateYear(s("'10000-01-01'")),
        ),
        (
            "SELECT TIMESTAMP ^'-0044-03-15 10:00' FROM t",
            DateYear(s("'-0044-03-15 10:00'")),
        ),
        (
            "SELECT TIMESTAMP ^'2026-01-01 10:30:00.123456' FROM t",
            DatePrecision(s("'2026-01-01 10:30:00.123456'")),
        ),
        (
            "SELECT ISODate(^'2026-01-01T10:30:00.1234Z') FROM t",
            DatePrecision(s("'2026-01-01T10:30:00.1234Z'")),
        ),
        (
            "SELECT TIMESTAMP ^'2026-01-01 10:30:00.123456 BRT' FROM t",
            Date(s("'2026-01-01 10:30:00.123456 BRT'")),
        ),
        ("SELECT ^preço€ FROM t", NameCharacter(s("preço€"), '€')),
        ("SELECT a.^b™ FROM t", NameCharacter(s("b™"), '™')),
        ("SELECT a ^– 1 FROM t", Operator(s("–"), Some("-"))),
        ("SELECT a FROM t WHERE a ^≥ 5", Operator(s("≥"), Some(">="))),
        ("SELECT a FROM t WHERE a^≤5", Operator(s("≤"), Some("<="))),
        ("SELECT a FROM t WHERE a ^≠ 5", Operator(s("≠"), Some("<>"))),
        ("SELECT ObjectId(^'x') FROM t", ObjectId(s("'x'"))),
        ("SELECT UUID(^'x') FROM t", Uuid(s("'x'"))),
        (
            "SELECT ^INTERVAL '1 day' FROM t",
            Interval(s("INTERVAL '1 day'")),
        ),
        (
            "SELECT a + ^INTERVAL -7 day FROM t",
            Interval(s("INTERVAL -7")),
        ),
        (
            "SELECT a + ^INTERVAL '-7 days' FROM t",
            Interval(s("INTERVAL '-7 days'")),
        ),
        (
            "SELECT 1 ^.5 FROM t",
            Unexpected(s(".5"), Wanted::Either(",", "FROM")),
        ),
        (
            "SELECT a FROM t ^OUTER JOIN u ON a = b",
            Unexpected(s("OUTER"), Wanted::Clause),
        ),
        (
            "SELECT a + ^INTERVAL '7 dias' FROM t",
            Interval(s("INTERVAL '7 dias'")),
        ),
        ("SELECT ^'abc FROM t", UnclosedText(s("'abc FROM t"))),
        ("SELECT ^\"abc FROM t", UnclosedName(s("\"abc FROM t"))),
        ("SELECT a FROM t ^/* abc", UnclosedComment),
        ("SELECT a ^/* FROM t", UnclosedComment),
        ("SELECT ^‘pago’ FROM t", OddCharacter(s("‘pago’"), '‘')),
        ("SELECT ^a\u{a0}FROM t", OddCharacter(s("a FROM"), '\u{a0}')),
        ("SELECT ^order FROM t", ReservedName(s("order"))),
        ("SELECT a AS ^order FROM t", ReservedName(s("order"))),
        ("SELECT a FROM ^order", ReservedName(s("order"))),
        ("SELECT ^FROM t", Unexpected(s("FROM"), Wanted::Value)),
        ("SELECT a, ^FROM t", Unexpected(s("FROM"), Wanted::Value)),
        (
            "SELECT a ^1 FROM t",
            Unexpected(s("1"), Wanted::Either(",", "FROM")),
        ),
    ]);
}

#[test]
fn a_parameter_is_refused_by_its_name() {
    for name in [":x", "?", "?1", "$1", "${x}", "@x"] {
        for text in [
            "SELECT ^ FROM t",
            "SELECT a FROM t WHERE a =^",
            "SELECT a FROM t LIMIT ^",
        ] {
            let at = text.find('^').unwrap();
            let what = SqlErrorKind::Parameter(name.into());
            let text = text.replace('^', name);
            // The lexer reads `=@` and `=?` in two parts, and `=:` in one.
            assert_eq!(refused(&text), SqlError { what, at }, "{text}");
        }
    }
}

/// What other databases have, with what to write here instead of it.
#[test]
fn what_other_databases_have_says_what_to_write() {
    use SqlErrorKind::*;
    let instead = |part: &str, other: &str| Instead(part.into(), other.into());
    check_refused(vec![
        ("SELECT ^TOP 10 * FROM t", instead("TOP 10", "LIMIT 10")),
        ("SELECT ^top (10) a FROM t", instead("top", "LIMIT 10")),
        ("SELECT a FROM t WHERE a ^rlike 'x'", Regexp(s("rlike"))),
        (
            "SELECT a FROM t WHERE a NOT ^REGEXP 'x'",
            Regexp(s("REGEXP")),
        ),
        (
            "SELECT a FROM t WHERE a ^SIMILAR TO 'x'",
            Regexp(s("SIMILAR")),
        ),
        ("SELECT a FROM t WHERE a ^!~ 'x'", Regexp(s("!~"))),
        (
            "SELECT ^ISNULL(a, 0) FROM t",
            instead("ISNULL", "COALESCE(a, b)`, `a IS NULL"),
        ),
        ("SELECT ^nvl(a, 0) FROM t", instead("nvl", "COALESCE(a, b)")),
        ("SELECT ^CEILING(a) FROM t", instead("CEILING", "CEIL(a)")),
        (
            "SELECT ^CHAR_LENGTH(a) FROM t",
            instead("CHAR_LENGTH", "LENGTH(a)"),
        ),
        (
            "SELECT ^LEFT(a, 3) FROM t",
            instead("LEFT", "SUBSTRING(a, 1, 3)"),
        ),
        (
            "SELECT a FROM t WHERE a > ^CURDATE()",
            instead("CURDATE", "CURRENT_DATE"),
        ),
        (
            "SELECT ^IF(a = 1, b, c) FROM t",
            instead("IF", "CASE WHEN a = 1 THEN b ELSE c END"),
        ),
        (
            "SELECT ^DATE_ADD(a, INTERVAL 7 DAY) FROM t",
            instead("DATE_ADD", "a + INTERVAL '7 days'"),
        ),
        (
            "SELECT a FROM t WHERE a = ^ANY (1, 2)",
            instead("ANY", "a IN (1, 2)"),
        ),
        (
            "SELECT a FROM t WHERE a ^<=> b",
            instead("<=>", "(a = b OR a IS NULL AND b IS NULL)"),
        ),
        ("SELECT a^->>'$.b' FROM t", instead("->>", "a.b")),
        (
            "SELECT ^DISTINCT ON (a) a, b FROM t",
            instead("DISTINCT ON", "GROUP BY a"),
        ),
        (
            "SELECT COUNT(*) ^FILTER (WHERE a = 1) FROM t",
            instead("FILTER", "SUM(CASE WHEN a = 1 THEN b END)"),
        ),
        (
            "SELECT a FROM t WHERE a ^NOTNULL",
            instead("NOTNULL", "IS NOT NULL"),
        ),
        ("SELECT a AS ^'Nome do''s' FROM t", {
            instead("'Nome do''s'", "\"Nome do's\"")
        }),
        (
            "SELECT ^COUNT(DISTINCT a, b) FROM t",
            CountDistinctMany(s("COUNT(DISTINCT a, b)")),
        ),
        ("SELECT a FROM t ^LIMIT ALL", Needless(s("LIMIT ALL"))),
        ("SELECT ^ALL a FROM t", Needless(s("ALL"))),
        ("SELECT a FROM t WHERE a IN ^()", EmptyList(s("()"))),
        ("SELECT a FROM t WHERE a = ^'D\\'Avila'", {
            EscapedQuote(s("'D\\'"))
        }),
    ]);
    // Names, as they were.
    for text in [
        "SELECT top, filter, notnull, regexp FROM t",
        "SELECT top a, all_a FROM t WHERE top = 1 AND filter > 2",
        "SELECT SUM(a) filter FROM t ORDER BY filter",
        "SELECT a isnull FROM t WHERE regexp LIKE 'x%'",
    ] {
        parse(text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
    }
}

/// What a message says to write is accepted.
#[test]
fn each_suggestion_is_translated() {
    let translate = |sql: &str| {
        if let Err(e) = super::super::translate(sql) {
            panic!("{sql}: {}", e.message());
        }
    };
    for (word, others) in words::ELSEWHERE {
        for other in others.split("`, `") {
            let (clauses, conditions) = (["LIMIT", "GROUP"], [" IN ", " IS NULL"]);
            translate(&if clauses.iter().any(|c| other.starts_with(c)) {
                format!("SELECT a FROM t {other}")
            } else if other.starts_with("IS ") {
                format!("SELECT * FROM t WHERE a {other}")
            } else if conditions.iter().any(|c| other.contains(c)) {
                format!("SELECT * FROM t WHERE x = 1 AND {other}")
            } else {
                format!("SELECT {other} FROM t")
            });
        }
        assert!(words::elsewhere(&word.to_lowercase()).is_some(), "{word}");
    }
    for sql in [
        "SELECT a FROM t WHERE a LIKE '%a%'",
        "SELECT a FROM t WHERE a = 'D''Avila'",
        "SELECT a AS \"Nome\" FROM t",
        "SELECT a, b, COUNT(*) FROM t GROUP BY a, b",
        "SELECT CONCAT(a, CAST(b AS TEXT)), LENGTH(CAST(b AS TEXT)) FROM t",
        "SELECT \"SQL_NO_CACHE\" FROM t",
        "SELECT a.b FROM t",
    ] {
        translate(sql);
    }
}

/// A name of MongoDB's operators and variables is refused wherever a name goes.
#[test]
fn a_name_cannot_be_an_operator_a_variable_or_a_path() {
    let names = [
        ("\"$expr\"", "$expr", NameFault::Dollar),
        ("`$comment`", "$comment", NameFault::Dollar),
        ("\"$ROOT\"", "$ROOT", NameFault::Dollar),
        ("\"$$ROOT\"", "$$ROOT", NameFault::Dollar),
        ("$where", "$where", NameFault::Dollar),
        ("\"a.b\"", "a.b", NameFault::Dot),
        ("\"\"", "", NameFault::Empty),
        ("\"a\0\"", "a\u{fffd}", NameFault::Nul),
    ];
    let places = [
        "SELECT ^ FROM t",
        "SELECT a AS ^ FROM t",
        "SELECT ^.* FROM t",
        "SELECT p.^ FROM t",
        "SELECT p.^.b FROM t",
        "SELECT a FROM t WHERE ^ = 1",
        "SELECT a FROM t WHERE p.^ IS NULL",
        "SELECT a FROM t GROUP BY ^",
        "SELECT a FROM t HAVING MAX(^) > 1",
        "SELECT a FROM t ORDER BY ^",
        "SELECT a FROM t JOIN u ON ^ = u.a",
        "SELECT a FROM t JOIN u ON t.a = u.^",
        "SELECT a FROM t AS ^",
    ];
    for (written, shown, fault) in names {
        for place in places {
            let at = place.find('^').unwrap();
            let what = SqlErrorKind::Name(shown.into(), fault);
            let text = place.replace('^', written);
            assert_eq!(refused(&text), SqlError { what, at }, "{text}");
        }
    }
    // A collection may have dots, and none of the rest.
    for (written, shown, fault) in names {
        if fault != NameFault::Dot {
            let text = format!("SELECT a FROM {written}");
            let what = SqlErrorKind::Name(shown.into(), fault);
            assert_eq!(refused(&text), SqlError { what, at: 14 }, "{text}");
        }
    }
}

#[test]
fn the_end_comes_too_soon() {
    for (text, wanted) in [
        ("SELECT", Wanted::Value),
        ("SELECT a FROM", Wanted::Collection),
        ("SELECT a, ", Wanted::Value),
        ("SELECT a AS", Wanted::Name),
        ("SELECT a FROM t WHERE", Wanted::Value),
        ("SELECT a FROM t WHERE a =", Wanted::Value),
        ("SELECT a FROM t WHERE a IN", Wanted::Word("(")),
        ("SELECT a FROM t WHERE a IN (1", Wanted::Either(",", ")")),
        ("SELECT a FROM t WHERE (a = 1", Wanted::Word(")")),
        ("SELECT a FROM t WHERE a NOT", Wanted::Either("IN", "LIKE")),
        ("SELECT a FROM t GROUP", Wanted::Word("BY")),
        ("SELECT a FROM t LIMIT", Wanted::Count),
        ("SELECT a FROM t JOIN u", Wanted::Word("ON")),
        ("SELECT CASE", Wanted::Value),
        ("SELECT CASE a", Wanted::Word("WHEN")),
        ("SELECT p.", Wanted::Name),
    ] {
        let what = SqlErrorKind::Unfinished(wanted);
        let at = text.trim_end().len();
        for text in [text.to_string(), format!("{text} -- end")] {
            assert_eq!(
                refused(&text),
                SqlError {
                    what: what.clone(),
                    at
                },
                "{text}"
            );
        }
    }
}

#[test]
fn javascript_after_a_select_says_to_end_it() {
    let select = "SELECT * FROM a";
    for (before, line) in [
        (select, "db.b.find()"),
        (select, "ids"),
        (select, "last = 3"),
        (select, "first.x"),
        (select, "first[0]"),
        (select, "desc (1)"),
        (select, "limit = 5"),
        (select, "left.x = 1"),
        (select, "over = 1"),
        ("SELECT * FROM a ORDER BY b", "last = db.b.findOne()"),
        ("SELECT * FROM a WHERE b = c", "(function () { f() })()"),
        ("SELECT * FROM a WHERE b = c", "(1)"),
        ("SELECT * FROM a x", "ids"),
        ("SELECT * FROM a LIMIT 5", "const x = 1"),
        ("SELECT * FROM a WHERE a = 1", "db.b.find()"),
        ("SELECT * FROM a WHERE (a = 1)", "[1, 2].map(f)"),
        ("SELECT * FROM a ORDER BY b", "var x"),
        ("SELECT * FROM a ORDER BY b", "for (const x of y) z()"),
        ("SELECT * FROM a ORDER BY CASE WHEN a = 1 THEN 1 END", "`x`"),
        ("SELECT * FROM a ORDER BY b", "$x = 1"),
        ("SELECT * FROM a -- all", "if (x) { y }"),
        ("SELECT * FROM a -- all", "!function () {}()"),
        ("SELECT 1", "db.b.find()"),
    ] {
        for (text, more) in [("", ""), ("  ", ""), ("", "\n  .from(1)")] {
            let text = format!("{before}\n{text}{line}{more}");
            let e = refused(&text);
            assert_eq!(e.what, SqlErrorKind::Script(part(line)), "{text}");
            assert_eq!(e.at, text.find(line).unwrap(), "{text}");
        }
    }
    // A line that goes on with the `SELECT` says what is wrong in it.
    for (text, what) in [
        ("SELECT\n  a\n  b\nFROM t", "b"),
        ("SELECT * FROM t WHERE (\n a = 1 b\n)", "b"),
        ("SELECT * FROM t\nWHERE a = 1 b", "b"),
        ("SELECT * FROM t\nLIMIT x", "x"),
        ("SELECT * FROM t ORDER\nBY (a) b", "b"),
        ("SELECT * FROM t WHERE\n(a = 1) b", "b"),
        ("SELECT a FROM t WHERE a = 1\nAND (b = 1) c", "c"),
        // The line before does not end the `SELECT`, so this one goes on with it.
        ("SELECT * FROM t WHERE\n  a = 1 b", "b"),
        ("SELECT * FROM t ORDER BY a,\n  b c", "c"),
        ("SELECT * FROM t GROUP BY\n  a b", "b"),
        ("SELECT * FROM\n  t x y", "y"),
        ("SELECT * FROM t JOIN u ON\n  t.a = u.a c", "c"),
    ] {
        let e = refused(text);
        let SqlErrorKind::Unexpected(part, _) = e.what else {
            panic!("{text}: {e:?}");
        };
        assert_eq!((part.as_str(), e.at), (what, text.rfind(what).unwrap()));
    }
    // The `(` of a function may be on another line, inside what is still open.
    for text in [
        "SELECT soundex\n(a) FROM t",
        "SELECT * FROM t WHERE (soundex\n(a) = 1)",
    ] {
        let what = SqlErrorKind::UnknownFunction(s("soundex"));
        assert_eq!(refused(text).what, what, "{text}");
    }
    let cast = refused("SELECT * FROM t WHERE\n  a::date = b");
    assert_eq!(cast.what, SqlErrorKind::CastOperator);
}
