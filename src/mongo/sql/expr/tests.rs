//! Tests of the text of each expression.

use super::super::ast::Item;
use super::super::parse::parse;
use super::*;
use crate::mongo::sql::translate;

/// The expression `e`, as a column.
fn text(e: &str) -> Result<String, SqlError> {
    let text = format!("SELECT {e} FROM t");
    let select = parse(&text).unwrap_or_else(|err| panic!("{e}: {err:?}"));
    let names = Names::new(&text, &select).unwrap();
    let Item::Value(column, _) = &select.items[0] else {
        panic!("{e}");
    };
    value(column, &names).map(|js| js.to_string())
}

fn check(cases: &[(&str, &str)]) {
    for (e, want) in cases {
        assert_eq!(text(e).unwrap(), *want, "{e}");
    }
}

#[test]
fn a_value_is_written_again() {
    check(&[
        ("a", r#""$a""#),
        ("t.a.b", r#""$a.b""#),
        ("NULL", "null"),
        ("true", "true"),
        ("007", "7"),
        ("-2.50", "-2.5"),
        ("2147483647", "2147483647"),
        // A larger one would be a double, and a sum would lose digits.
        ("2147483648", r#"NumberLong("2147483648")"#),
        ("9007199254740993", r#"NumberLong("9007199254740993")"#),
        ("'x'", r#""x""#),
        ("'it''s \"\\'", r#""it's \"\\""#),
        // Without the `$literal` it would be a field.
        ("'$a'", r#"{$literal: "$a"}"#),
        ("'a$'", r#""a$""#),
        ("DATE '2026-01-31'", r#"ISODate("2026-01-31T00:00:00Z")"#),
        ("DATE '0001-01-01'", r#"ISODate("0001-01-01T00:00:00Z")"#),
        // `ISODate` ends a day before the year does.
        ("DATE '9999-12-31'", r#"new Date("9999-12-31T00:00:00Z")"#),
        (
            "TIMESTAMP '9999-12-31 23:59:59.5'",
            r#"new Date("9999-12-31T23:59:59.5Z")"#,
        ),
        (
            "TIMESTAMP '9999-12-31 23:59:59-03'",
            r#"new Date("+010000-01-01T02:59:59Z")"#,
        ),
        (
            "TIMESTAMP '2026-01-31 10:30:00-03'",
            r#"ISODate("2026-01-31T13:30:00Z")"#,
        ),
        (
            "ObjectId('64b7c0ffee64b7c0ffee64b7')",
            r#"ObjectId("64b7c0ffee64b7c0ffee64b7")"#,
        ),
        ("NOW()", r#""$$NOW""#),
        ("CURRENT_TIMESTAMP", r#""$$NOW""#),
        (
            "CURRENT_DATE",
            r#"{$dateTrunc: {date: "$$NOW", unit: "day"}}"#,
        ),
    ]);
}

#[test]
fn an_operator_keeps_the_order_of_the_sql() {
    check(&[
        ("a + b + 1", r#"{$add: ["$a", "$b", 1]}"#),
        ("a - b", r#"{$subtract: ["$a", "$b"]}"#),
        (
            "a - b + c + d - e",
            r#"{$subtract: [{$add: [{$subtract: ["$a", "$b"]}, "$c", "$d"]}, "$e"]}"#,
        ),
        (
            "a - (b - c)",
            r#"{$subtract: ["$a", {$subtract: ["$b", "$c"]}]}"#,
        ),
        ("a * b * 2", r#"{$multiply: ["$a", "$b", 2]}"#),
        ("a / b / c", r#"{$divide: [{$divide: ["$a", "$b"]}, "$c"]}"#),
        ("a % 2", r#"{$mod: ["$a", 2]}"#),
        ("-a", r#"{$multiply: ["$a", -1]}"#),
        ("a + b * c", r#"{$add: ["$a", {$multiply: ["$b", "$c"]}]}"#),
        ("a || '-' || b", r#"{$concat: ["$a", "-", "$b"]}"#),
        ("CONCAT(a, b)", r#"{$concat: ["$a", "$b"]}"#),
    ]);
}

/// The ones that the server makes an empty text or an error of a `null` have a
/// guard; the others give a `null` by themselves.
#[test]
fn a_function_of_a_null_is_null() {
    check(&[
        (
            "LOWER(a)",
            r#"{$cond: [{$gt: ["$a", null]}, {$toLower: "$a"}, null]}"#,
        ),
        (
            "UPPER(a)",
            r#"{$cond: [{$gt: ["$a", null]}, {$toUpper: "$a"}, null]}"#,
        ),
        (
            "LENGTH(a)",
            r#"{$cond: [{$gt: ["$a", null]}, {$strLenCP: "$a"}, null]}"#,
        ),
        (
            "SUBSTRING(a, 1, 3)",
            r#"{$cond: [{$gt: ["$a", null]}, {$substrCP: ["$a", 0, 3]}, null]}"#,
        ),
        (
            "SUBSTRING(a, 2)",
            r#"{$cond: [{$gt: ["$a", null]}, {$substrCP: ["$a", 1, {$strLenCP: "$a"}]}, null]}"#,
        ),
        (
            "SUBSTR(a, 2)",
            r#"{$cond: [{$gt: ["$a", null]}, {$substrCP: ["$a", 1, {$strLenCP: "$a"}]}, null]}"#,
        ),
        (
            "SUBSTRING('abc', a, b)",
            r#"{$cond: [{$and: [{$gt: ["$a", null]}, {$gt: ["$b", null]}]}, {$substrCP: ["abc", {$subtract: ["$a", 1]}, "$b"]}, null]}"#,
        ),
        // No text is written twice, nor a guard where there is always a value.
        (
            "LOWER(UPPER(a))",
            r#"{$let: {vars: {v0: {$cond: [{$gt: ["$a", null]}, {$toUpper: "$a"}, null]}}, in: {$cond: [{$gt: ["$$v0", null]}, {$toLower: "$$v0"}, null]}}}"#,
        ),
        ("LOWER('X')", r#"{$toLower: "X"}"#),
        (
            "LOWER(COALESCE(a, 'X'))",
            r#"{$toLower: {$ifNull: ["$a", "X"]}}"#,
        ),
        ("TRIM(a)", r#"{$trim: {input: "$a", chars: " "}}"#),
        ("ABS(a)", r#"{$abs: "$a"}"#),
        ("ROUND(a)", r#"{$round: "$a"}"#),
        ("ROUND(a, 2)", r#"{$round: ["$a", 2]}"#),
        ("CEIL(a)", r#"{$ceil: "$a"}"#),
        ("FLOOR(a)", r#"{$floor: "$a"}"#),
        ("COALESCE(a, b, 0)", r#"{$ifNull: ["$a", "$b", 0]}"#),
        ("COALESCE(a)", r#""$a""#),
        ("IFNULL(a, 0)", r#"{$ifNull: ["$a", 0]}"#),
        ("NULLIF(a, 0)", r#"{$cond: [{$eq: ["$a", 0]}, null, "$a"]}"#),
    ]);
}

#[test]
fn a_date_is_as_in_sql() {
    check(&[
        ("YEAR(a)", r#"{$year: "$a"}"#),
        ("MONTH(a)", r#"{$month: "$a"}"#),
        ("DAY(a)", r#"{$dayOfMonth: "$a"}"#),
        ("HOUR(a)", r#"{$hour: "$a"}"#),
        ("EXTRACT(MINUTE FROM a)", r#"{$minute: "$a"}"#),
        ("EXTRACT(SECOND FROM a)", r#"{$second: "$a"}"#),
        (
            "DATE_TRUNC('month', a)",
            r#"{$dateTrunc: {date: "$a", unit: "month"}}"#,
        ),
        (
            "DATE_TRUNC('week', a)",
            r#"{$dateTrunc: {date: "$a", unit: "week", startOfWeek: "monday"}}"#,
        ),
        // Without the hour.
        (
            "DATE(a)",
            r#"{$dateTrunc: {date: {$toDate: "$a"}, unit: "day"}}"#,
        ),
        (
            "CAST(a AS DATE)",
            r#"{$dateTrunc: {date: {$toDate: "$a"}, unit: "day"}}"#,
        ),
        (
            "DATE(NOW())",
            r#"{$dateTrunc: {date: "$$NOW", unit: "day"}}"#,
        ),
        (
            "a + INTERVAL '7 days'",
            r#"{$dateAdd: {startDate: "$a", unit: "day", amount: 7}}"#,
        ),
        (
            "NOW() - INTERVAL 1 MONTH",
            r#"{$dateSubtract: {startDate: "$$NOW", unit: "month", amount: 1}}"#,
        ),
    ]);
}

#[test]
fn a_cast_converts() {
    check(&[
        ("CAST(a AS INT)", r#"{$toInt: "$a"}"#),
        ("CAST(a AS BIGINT)", r#"{$toLong: "$a"}"#),
        ("CAST(a AS DOUBLE)", r#"{$toDouble: "$a"}"#),
        ("CAST(a AS DECIMAL)", r#"{$toDecimal: "$a"}"#),
        ("CAST(a AS TEXT)", r#"{$toString: "$a"}"#),
        ("CAST(a AS TIMESTAMP)", r#"{$toDate: "$a"}"#),
    ]);
}

#[test]
fn a_case_checks_the_types_of_its_conditions() {
    check(&[
        (
            "CASE WHEN a > 5 THEN 'x' END",
            r#"{$cond: [{$and: [{$isNumber: "$a"}, {$gt: ["$a", 5]}]}, "x", null]}"#,
        ),
        (
            "CASE WHEN a LIKE 'x%' THEN 1 ELSE 0 END",
            r#"{$cond: [{$regexMatch: {input: {$cond: [{$eq: [{$type: "$a"}, "string"]}, "$a", null]}, regex: /^x/}}, 1, 0]}"#,
        ),
        (
            "CASE WHEN a = 1 THEN b WHEN a = 2 THEN c ELSE d END",
            r#"{$switch: {branches: [{case: {$eq: ["$a", 1]}, then: "$b"}, {case: {$eq: ["$a", 2]}, then: "$c"}], default: "$d"}}"#,
        ),
        (
            "CASE a WHEN 1 THEN 'x' END",
            r#"{$cond: [{$eq: ["$a", 1]}, "x", null]}"#,
        ),
        // A `NULL` is not equal to another: with one side that is none, neither is the
        // other.
        (
            "CASE a WHEN b THEN 'x' END",
            r#"{$cond: [{$and: [{$gt: ["$a", null]}, {$eq: ["$a", "$b"]}]}, "x", null]}"#,
        ),
        // The value of the `CASE` is calculated once, and the one of a `WHEN` only when
        // no other before it holds.
        (
            "CASE ABS(a) WHEN 0 THEN 'x' WHEN 12 / a THEN 'y' END",
            r#"{$let: {vars: {v0: {$abs: "$a"}}, in: {$switch: {branches: [{case: {$eq: ["$$v0", 0]}, then: "x"}, {case: {$and: [{$gt: ["$$v0", null]}, {$eq: ["$$v0", {$divide: [12, "$a"]}]}]}, then: "y"}], default: null}}}}"#,
        ),
    ]);
}

/// The deepest text has to fit in the engine.
#[test]
fn only_a_deep_when_is_calculated_before_the_others() {
    let case = |n: usize| {
        let when = format!("{}b{}", "ROUND(".repeat(n), ", a)".repeat(n));
        text(&format!("CASE a WHEN 1 THEN 2 WHEN {when} THEN 3 END")).unwrap()
    };
    assert!(case(12).starts_with("{$switch: "), "{}", case(12));
    assert!(
        case(13).starts_with("{$let: {vars: {v0: {$round: "),
        "{}",
        case(13)
    );
}

/// The server would count milliseconds.
#[test]
fn a_number_and_a_date_are_not_added() {
    for (e, number) in [
        ("NOW() - 7", "7"),
        ("7 + NOW()", "7"),
        ("DATE(a) + LENGTH(b)", "LENGTH(b)"),
        ("a + (CURRENT_DATE + 1)", "1"),
        // What goes with a date in a sum is not a date.
        ("DATE(a) + prazo", "prazo"),
        ("prazo + CURRENT_DATE", "prazo"),
        ("prazo + b + CURRENT_DATE", "prazo"),
        ("a - b + CURRENT_DATE", "a"),
        ("NOW() + INTERVAL '1 day' + prazo", "prazo"),
        ("NOW() + DATE(a)", "DATE(a)"),
        ("CURRENT_DATE - prazo + NOW()", "CURRENT_DATE"),
        (
            "CASE WHEN a = 1 THEN NOW() ELSE DATE(b) END + prazo",
            "prazo",
        ),
    ] {
        let found = text(e).map_err(|err| (err.what, err.at));
        let at = "SELECT ".len() + e.find(number).unwrap();
        let refused = SqlErrorKind::DateAndNumber(number.into());
        assert_eq!(found, Err((refused, at)), "{e}");
    }
    let err = translate("SELECT * FROM t WHERE a > NOW() - 7").unwrap_err();
    assert_eq!(err.at, 34);
    // A difference of dates is a number, and a field may be either.
    for e in [
        "NOW() - a",
        "NOW() - DATE(a) + 1",
        "a + 1",
        "a - b - NOW()",
        "NOW() + NULL",
        "NULL + NOW()",
        "NOW() - NULL",
    ] {
        assert!(text(e).is_ok(), "{e}");
    }
}

#[test]
fn a_substring_starts_at_one() {
    let start = |e: &str| text(e).map_err(|err| (err.what, err.at));
    let refused = |part: &str, at| Err((SqlErrorKind::SubstringStart(part.into()), at));
    assert_eq!(start("SUBSTRING(a, 0)"), refused("0", 20));
    assert_eq!(start("SUBSTRING(a, -2, 2)"), refused("-2", 20));
    assert_eq!(start("SUBSTR(a, 0)"), refused("0", 17));
}

/// In the same text however long it is, and with no more levels.
#[test]
fn a_long_sum_is_flat() {
    let levels = |e: &str| {
        let text = text(e).unwrap();
        let deeper = |(depth, max): (usize, usize), c| match c {
            '{' | '[' => (depth + 1, max.max(depth + 1)),
            '}' | ']' => (depth - 1, max),
            _ => (depth, max),
        };
        text.chars().fold((0, 0), deeper).1
    };
    let long = |sign: &str| vec!["a"; 5_000].join(sign);
    assert_eq!(levels(&long(" + ")), 2);
    assert!(levels(&long(" - ")) < 8);
    assert!(levels(&long(" - b + ")) < 8);
    check(&[(
        "a - b - c - d - e - f - g - h - i - j",
        r#"{$reduce: {input: ["$b", "$c", "$d", "$e", "$f", "$g", "$h", "$i", "$j"], initialValue: "$a", in: {$subtract: ["$$value", "$$this"]}}}"#,
    )]);
}
