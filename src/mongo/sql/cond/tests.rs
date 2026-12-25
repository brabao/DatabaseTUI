//! Tests of the text of each condition, as a filter and as an expression, for
//! when it is true and for when it is false.

use super::super::ast::Select;
use super::super::parse::parse;
use super::*;

/// The condition `c`, given to `read` with the names of its `SELECT`.
fn with<T>(c: &str, read: impl FnOnce(&Cond, &Names<'_>) -> T) -> T {
    let text = format!("SELECT * FROM t WHERE {c}");
    let select: Select = parse(&text).unwrap_or_else(|e| panic!("{c}: {e:?}"));
    let names = Names::new(&text, &select).unwrap();
    read(select.filter.as_ref().unwrap(), &names)
}

/// The document of query for when `c` is true, or false.
fn query(c: &str, truth: bool) -> String {
    with(c, |c, names| filter(c, truth, names).unwrap().to_string())
}

/// The expression for the same.
fn expression(c: &str, truth: bool) -> String {
    with(c, |c, names| boolean(c, truth, names).unwrap().to_string())
}

/// Checks the filter of each condition, of when it is true and of when it is false; and
/// that a `NOT` before the condition is the other form.
fn check_filters(cases: &[(&str, &str, &str)]) {
    for (c, is_true, is_false) in cases {
        assert_eq!(query(c, true), *is_true, "{c}");
        assert_eq!(query(c, false), *is_false, "NOT {c}");
        let not = format!("NOT ({c})");
        assert_eq!(query(&not, true), *is_false, "{not}");
        assert_eq!(query(&not, false), *is_true, "NOT ({not})");
    }
}

/// The same, of the expressions.
fn check_expressions(cases: &[(&str, &str, &str)]) {
    for (c, is_true, is_false) in cases {
        assert_eq!(expression(c, true), *is_true, "{c}");
        assert_eq!(expression(c, false), *is_false, "NOT {c}");
        let not = format!("NOT ({c})");
        assert_eq!(expression(&not, true), *is_false, "{not}");
        assert_eq!(expression(&not, false), *is_true, "NOT ({not})");
    }
}

/// The table of §5.3 of the spec, and the rest of its operators.
#[test]
fn a_field_with_a_value_is_a_test_of_the_field() {
    check_filters(&[
        ("a = 5", "{a: 5}", "{a: {$nin: [5, null]}}"),
        ("a <> 5", "{a: {$nin: [5, null]}}", "{a: 5}"),
        ("a < 5", "{a: {$lt: 5}}", "{a: {$gte: 5}}"),
        ("a <= 5", "{a: {$lte: 5}}", "{a: {$gt: 5}}"),
        ("a > 5", "{a: {$gt: 5}}", "{a: {$lte: 5}}"),
        ("a >= 5", "{a: {$gte: 5}}", "{a: {$lt: 5}}"),
        (
            "a IN (1, 2)",
            "{a: {$in: [1, 2]}}",
            "{a: {$nin: [1, 2, null]}}",
        ),
        (
            "a BETWEEN 1 AND 5",
            "{a: {$gte: 1, $lte: 5}}",
            "{$or: [{a: {$lt: 1}}, {a: {$gt: 5}}]}",
        ),
        ("a IS NULL", "{a: null}", "{a: {$ne: null}}"),
        ("a IS NOT NULL", "{a: {$ne: null}}", "{a: null}"),
        ("a LIKE 'x%'", "{a: /^x/}", "{a: {$not: /^x/, $ne: null}}"),
        (
            "a LIKE 'x%y'",
            r"{$and: [{a: /y(?![\s\S])/}, {a: /^x[\s\S]*y(?![\s\S])/}]}",
            r"{$or: [{a: {$not: /y(?![\s\S])/, $ne: null}}, {a: {$not: /^x[\s\S]*y(?![\s\S])/, $ne: null}}]}",
        ),
        // The value first.
        ("5 < a", "{a: {$gt: 5}}", "{a: {$lte: 5}}"),
        ("5 >= a", "{a: {$lte: 5}}", "{a: {$gt: 5}}"),
        ("5 = a", "{a: 5}", "{a: {$nin: [5, null]}}"),
        // Names and values of every kind.
        (
            "t.a.b = 'x'",
            r#"{"a.b": "x"}"#,
            r#"{"a.b": {$nin: ["x", null]}}"#,
        ),
        ("a = '$b'", r#"{a: "$b"}"#, r#"{a: {$nin: ["$b", null]}}"#),
        ("a = TRUE", "{a: true}", "{a: {$nin: [true, null]}}"),
        ("a = -2.5", "{a: -2.5}", "{a: {$nin: [-2.5, null]}}"),
        (
            "a >= DATE '2026-01-31'",
            r#"{a: {$gte: ISODate("2026-01-31T00:00:00Z")}}"#,
            r#"{a: {$lt: ISODate("2026-01-31T00:00:00Z")}}"#,
        ),
        (
            "a > 9007199254740993",
            r#"{a: {$gt: NumberLong("9007199254740993")}}"#,
            r#"{a: {$lte: NumberLong("9007199254740993")}}"#,
        ),
    ]);
}

#[test]
fn a_not_goes_down_to_the_comparisons() {
    check_filters(&[
        (
            "a > 1 AND b IS NULL",
            "{a: {$gt: 1}, b: null}",
            "{$or: [{a: {$lte: 1}}, {b: {$ne: null}}]}",
        ),
        (
            "a > 1 OR NOT b = 2",
            "{$or: [{a: {$gt: 1}}, {b: {$nin: [2, null]}}]}",
            "{a: {$lte: 1}, b: 2}",
        ),
        (
            "(a = 1 OR b = 2) AND (a = 3 OR b = 4)",
            "{$and: [{$or: [{a: 1}, {b: 2}]}, {$or: [{a: 3}, {b: 4}]}]}",
            "{$or: [{a: {$nin: [1, null]}, b: {$nin: [2, null]}}, \
             {a: {$nin: [3, null]}, b: {$nin: [4, null]}}]}",
        ),
    ]);
    // No text has an operator that says "not true" of a comparison with `NULL`.
    for c in [
        "NOT (a > b)",
        "NOT (a IN (b, 1))",
        "NOT (a + 1 BETWEEN b AND 2)",
    ] {
        assert!(
            !query(c, true).contains("$not: [{$gt"),
            "{}",
            query(c, true)
        );
    }
}

/// An object with a key twice would lose the first one.
#[test]
fn a_key_is_never_twice_in_a_document() {
    check_filters(&[
        (
            "a > 1 AND a < 5 AND a <> 3",
            "{$and: [{a: {$gt: 1}}, {a: {$lt: 5}}, {a: {$nin: [3, null]}}]}",
            "{$or: [{a: {$lte: 1}}, {a: {$gte: 5}}, {a: 3}]}",
        ),
        (
            "t.a = 1 AND a = 2",
            "{$and: [{a: 1}, {a: 2}]}",
            "{$or: [{a: {$nin: [1, null]}}, {a: {$nin: [2, null]}}]}",
        ),
    ]);
    assert_eq!(query("a = 1 AND a = 1", true), "{a: 1}");
}

#[test]
fn what_can_use_an_index_stays_out_of_the_expression() {
    let less = "{$and: [{$gt: [\"$b\", null]}, {$gt: [\"$c\", null]}, {$lt: [\"$b\", \"$c\"]}]}";
    assert_eq!(
        query("a = 1 AND b < c", true),
        format!("{{a: 1, $expr: {less}}}")
    );
    assert_eq!(
        query("b < c AND a = 1 AND LOWER(d) = 'x'", true),
        format!(
            "{{a: 1, $expr: {}, {{$eq: [{{$cond: [{{$gt: [\"$d\", null]}}, \
             {{$toLower: \"$d\"}}, null]}}, \"x\"]}}]}}}}",
            less.strip_suffix("]}").unwrap()
        )
    );
    assert_eq!(
        query("a = 1 OR b < c", true),
        format!("{{$or: [{{a: 1}}, {{$expr: {less}}}]}}")
    );
}

#[test]
fn a_null_in_a_list_is_equal_to_nothing() {
    assert_eq!(query("a IN (1, NULL)", true), "{a: {$in: [1]}}");
    assert_eq!(query("a IN (NULL)", true), "{a: {$in: []}}");
    assert_eq!(expression("a IN (1, NULL)", true), "{$in: [\"$a\", [1]]}");
    assert_eq!(expression("a IN (NULL)", true), "{$in: [\"$a\", []]}");
    // Its value is `NULL`, which is not a written one.
    assert_eq!(
        query("a = -NULL", true),
        r#"{$expr: {$let: {vars: {v0: {$multiply: [null, -1]}}, in: {$and: [{$gt: ["$a", null]}, {$gt: ["$$v0", null]}, {$eq: ["$a", "$$v0"]}]}}}}"#
    );
}

/// The conditions of `LIKE 'pattern'` on a field: `$and` of the end and the whole, or the
/// whole alone.
fn check_like(pattern: &str, regexes: &[&str]) {
    let written = |words: &str, truth: bool, flags: &str| {
        let conditions = regexes.iter().map(|regex| match truth {
            true => format!("{{a: {regex}{flags}}}"),
            false => format!("{{a: {{$not: {regex}{flags}, $ne: null}}}}"),
        });
        let conditions = conditions.collect::<Vec<_>>().join(", ");
        let op = if truth { "$and" } else { "$or" };
        let want = match regexes.len() {
            1 => conditions,
            _ => format!("{{{op}: [{conditions}]}}"),
        };
        let c = format!("a {words} '{pattern}'");
        assert_eq!(query(&c, truth), want, "{c}, {truth}");
        let not = format!("a NOT {words} '{pattern}'");
        assert_eq!(query(&not, !truth), want, "{not}, {}", !truth);
    };
    for truth in [true, false] {
        written("LIKE", truth, "");
        written("ILIKE", truth, "i");
    }
}

#[test]
fn a_like_is_a_pattern_of_the_whole_text() {
    for (pattern, regex) in [
        ("x", r"/^x(?![\s\S])/"),
        ("x%", "/^x/"),
        ("%x", r"/x(?![\s\S])/"),
        ("%x%", "/x/"),
        ("%%x%%", "/x/"),
        // A `%` between two parts takes as little as it can.
        ("x%y%", r"/^x[\s\S]*?y/"),
        ("%x%y%", r"/x[\s\S]*?y/"),
        ("x%y%z%", r"/^x[\s\S]*?y[\s\S]*?z/"),
        ("x_y", r"/^x[\s\S]y(?![\s\S])/"),
        ("_", r"/^[\s\S](?![\s\S])/"),
        ("%_%", r"/[\s\S]/"),
        ("%", "/^/"),
        ("", r"/^(?![\s\S])/"),
        (r"10\%", r"/^10%(?![\s\S])/"),
        (r"a\_b%", "/^a_b/"),
        (r"a\\%", r"/^a\\/"),
        (r"a\b%", r"/^a\\b/"),
        ("a.b*c%", r"/^a\.b\*c/"),
        ("(a|b)[c]{1}^$+?%", r"/^\(a\|b\)\[c\]\{1\}\^\$\+\?/"),
        ("a/b%", r"/^a\/b/"),
        ("ação%", "/^ação/"),
    ] {
        check_like(pattern, &[regex]);
    }
}

/// A pattern with a `%` in the middle that does not end in one looks at the end of the text
/// first, which is cheap and leaves out most of the others. Before the last part the `%`
/// takes all it can, as the text has that end.
#[test]
fn a_like_with_an_end_looks_at_it_first() {
    for (pattern, end, whole) in [
        ("x%y", r"/y(?![\s\S])/", r"/^x[\s\S]*y(?![\s\S])/"),
        ("%x%y", r"/y(?![\s\S])/", r"/x[\s\S]*y(?![\s\S])/"),
        (
            "x%y%z",
            r"/z(?![\s\S])/",
            r"/^x[\s\S]*?y[\s\S]*z(?![\s\S])/",
        ),
        (
            "x%%_y",
            r"/[\s\S]y(?![\s\S])/",
            r"/^x[\s\S]*[\s\S]y(?![\s\S])/",
        ),
        ("x%_", r"/[\s\S](?![\s\S])/", r"/^x[\s\S]*[\s\S](?![\s\S])/"),
        (r"x%\%", r"/%(?![\s\S])/", r"/^x[\s\S]*%(?![\s\S])/"),
        (r"\%%\_\\", r"/_\\(?![\s\S])/", r"/^%[\s\S]*_\\(?![\s\S])/"),
        (
            "<p>%</p>",
            r"/<\/p>(?![\s\S])/",
            r"/^<p>[\s\S]*<\/p>(?![\s\S])/",
        ),
        ("é%.é", r"/\.é(?![\s\S])/", r"/^é[\s\S]*\.é(?![\s\S])/"),
    ] {
        check_like(pattern, &[end, whole]);
    }
    // With other conditions, they are all in one list.
    assert_eq!(
        query("a LIKE 'x%y' AND b = 1", true),
        r"{$and: [{a: /y(?![\s\S])/}, {a: /^x[\s\S]*y(?![\s\S])/}, {b: 1}]}"
    );
}

/// What the patterns take, read as the server does. No flag says that `.` is a line break
/// too, as the shell drops it.
#[test]
fn a_like_takes_what_it_should() {
    let cases: &[(&str, &[&str], &[&str])] = &[
        ("x", &["x"], &["x\n", "\nx", "xx", "X", ""]),
        ("x%", &["x", "x\n", "xy"], &["\nx", "yx"]),
        ("%x", &["x", "\nx"], &["x\n"]),
        ("a%z", &["az", "a\nz", "azz"], &["a", "z", "az\n", "bz"]),
        ("a%a", &["aa", "a\na"], &["a", ""]),
        ("a%b%c", &["abc", "a b\nb c c"], &["abcd", "acb"]),
        ("a%b%", &["ab", "a\nxbb"], &["ba", "xab"]),
        ("a%_", &["ab", "a\n", "a\n🚀"], &["a", "ba"]),
        ("_", &["é", "\n", "🚀"], &["", "xx"]),
        ("%", &["", "\n"], &[]),
        ("", &[""], &["\n", "x"]),
        (r"%\%", &["10%"], &["10", r"10\"]),
    ];
    for (pattern, taken, left) in cases {
        let js = query(&format!("a LIKE '{pattern}'"), true);
        let regexes = js.split("{a: /").skip(1).map(|rest| {
            let (source, _) = rest.rsplit_once('/').unwrap();
            // The crate has no "not followed by": `\z` says the same.
            let source = source.replace(r"(?![\s\S])", r"\z").replace(r"\/", "/");
            regex::Regex::new(&source).unwrap()
        });
        let regexes: Vec<_> = regexes.collect();
        assert!(!regexes.is_empty(), "{js}");
        let takes = |text: &str| regexes.iter().all(|regex| regex.is_match(text));
        for text in *taken {
            assert!(takes(text), "{pattern} of {text:?}");
        }
        for text in *left {
            assert!(!takes(text), "{pattern} of {text:?}");
        }
    }
}

/// The type is checked only against a value whose type is known, and the guard
/// `{$gt: [value, null]}` is of each side, not of the fields inside it.
#[test]
fn an_expression_has_a_guard_for_each_side() {
    let two = r#"{$gt: ["$a", null]}, {$gt: ["$b", null]}"#;
    let cases: &[(&str, String, String)] = &[
        (
            "a = b",
            format!(r#"{{$and: [{two}, {{$eq: ["$a", "$b"]}}]}}"#),
            format!(r#"{{$and: [{two}, {{$ne: ["$a", "$b"]}}]}}"#),
        ),
        (
            "a < b",
            format!(r#"{{$and: [{two}, {{$lt: ["$a", "$b"]}}]}}"#),
            format!(r#"{{$and: [{two}, {{$gte: ["$a", "$b"]}}]}}"#),
        ),
        (
            "a < b + 1",
            r#"{$let: {vars: {v0: {$add: ["$b", 1]}}, in: {$and: [{$gt: ["$a", null]}, {$gt: ["$$v0", null]}, {$lt: ["$a", "$$v0"]}]}}}"#.into(),
            r#"{$let: {vars: {v0: {$add: ["$b", 1]}}, in: {$and: [{$gt: ["$a", null]}, {$gt: ["$$v0", null]}, {$gte: ["$a", "$$v0"]}]}}}"#.into(),
        ),
        // A `NULL` is not equal to a value: only the other form needs to say it.
        (
            "LOWER(a) = 'x'",
            r#"{$eq: [{$cond: [{$gt: ["$a", null]}, {$toLower: "$a"}, null]}, "x"]}"#.into(),
            r#"{$let: {vars: {v0: {$cond: [{$gt: ["$a", null]}, {$toLower: "$a"}, null]}}, in: {$and: [{$gt: ["$$v0", null]}, {$ne: ["$$v0", "x"]}]}}}"#.into(),
        ),
        // What is missing counts as the zero: no guard of `a` leaves it out.
        (
            "COALESCE(a, 0) > 1",
            r#"{$let: {vars: {v0: {$ifNull: ["$a", 0]}}, in: {$and: [{$isNumber: "$$v0"}, {$gt: ["$$v0", 1]}]}}}"#.into(),
            r#"{$let: {vars: {v0: {$ifNull: ["$a", 0]}}, in: {$and: [{$isNumber: "$$v0"}, {$lte: ["$$v0", 1]}]}}}"#.into(),
        ),
        (
            "LENGTH(a) IS NULL",
            r#"{$lte: [{$cond: [{$gt: ["$a", null]}, {$strLenCP: "$a"}, null]}, null]}"#.into(),
            r#"{$gt: [{$cond: [{$gt: ["$a", null]}, {$strLenCP: "$a"}, null]}, null]}"#.into(),
        ),
    ];
    for (c, is_true, is_false) in cases {
        check_expressions(&[(c, is_true, is_false)]);
        let (is_true, is_false) = (
            format!("{{$expr: {is_true}}}"),
            format!("{{$expr: {is_false}}}"),
        );
        check_filters(&[(c, &is_true, &is_false)]);
    }
}

/// Each part of a `BETWEEN` and of an `IN` has its own guard: a `NULL` in one does
/// not take the others with it.
#[test]
fn a_null_in_one_part_does_not_decide_for_the_others() {
    check_filters(&[
        (
            "5 BETWEEN a AND 3",
            "{a: {$lte: 5}, $expr: {$lte: [5, 3]}}",
            "{$or: [{a: {$gt: 5}}, {$expr: {$gt: [5, 3]}}]}",
        ),
        (
            "a BETWEEN 1 AND b",
            r#"{a: {$gte: 1}, $expr: {$and: [{$gt: ["$a", null]}, {$gt: ["$b", null]}, {$lte: ["$a", "$b"]}]}}"#,
            r#"{$or: [{a: {$lt: 1}}, {$expr: {$and: [{$gt: ["$a", null]}, {$gt: ["$b", null]}, {$gt: ["$a", "$b"]}]}}]}"#,
        ),
        (
            "3 IN (a, b)",
            "{$or: [{a: 3}, {b: 3}]}",
            "{a: {$nin: [3, null]}, b: {$nin: [3, null]}}",
        ),
        (
            "a IN (1, b, 2)",
            r#"{$or: [{a: {$in: [1, 2]}}, {$expr: {$and: [{$gt: ["$a", null]}, {$gt: ["$b", null]}, {$eq: ["$a", "$b"]}]}}]}"#,
            r#"{a: {$nin: [1, 2, null]}, $expr: {$and: [{$gt: ["$a", null]}, {$gt: ["$b", null]}, {$ne: ["$a", "$b"]}]}}"#,
        ),
    ]);
}

/// In a `CASE` there is no document of query to look at the types.
#[test]
fn an_expression_checks_the_types() {
    check_expressions(&[
        (
            "a > 5",
            r#"{$and: [{$isNumber: "$a"}, {$gt: ["$a", 5]}]}"#,
            r#"{$and: [{$isNumber: "$a"}, {$lte: ["$a", 5]}]}"#,
        ),
        (
            "a >= 'x'",
            r#"{$and: [{$eq: [{$type: "$a"}, "string"]}, {$gte: ["$a", "x"]}]}"#,
            r#"{$and: [{$eq: [{$type: "$a"}, "string"]}, {$lt: ["$a", "x"]}]}"#,
        ),
        (
            "a < DATE '2026-01-01'",
            r#"{$and: [{$eq: [{$type: "$a"}, "date"]}, {$lt: ["$a", ISODate("2026-01-01T00:00:00Z")]}]}"#,
            r#"{$and: [{$eq: [{$type: "$a"}, "date"]}, {$gte: ["$a", ISODate("2026-01-01T00:00:00Z")]}]}"#,
        ),
        // An equality is of the same type by itself, and the opposite is true of
        // another type, as in the table.
        (
            "a = 5",
            r#"{$eq: ["$a", 5]}"#,
            r#"{$and: [{$gt: ["$a", null]}, {$ne: ["$a", 5]}]}"#,
        ),
        // A text that is not one would end the query.
        (
            "a LIKE 'x%'",
            r#"{$regexMatch: {input: {$cond: [{$eq: [{$type: "$a"}, "string"]}, "$a", null]}, regex: /^x/}}"#,
            r#"{$and: [{$gt: ["$a", null]}, {$not: {$regexMatch: {input: {$cond: [{$eq: [{$type: "$a"}, "string"]}, "$a", null]}, regex: /^x/}}}]}"#,
        ),
        // The type once for the two patterns, and the value calculated once.
        (
            "a LIKE 'x%y'",
            r#"{$and: [{$eq: [{$type: "$a"}, "string"]}, {$regexMatch: {input: "$a", regex: /y(?![\s\S])/}}, {$regexMatch: {input: "$a", regex: /^x[\s\S]*y(?![\s\S])/}}]}"#,
            r#"{$and: [{$gt: ["$a", null]}, {$not: {$and: [{$eq: [{$type: "$a"}, "string"]}, {$regexMatch: {input: "$a", regex: /y(?![\s\S])/}}, {$regexMatch: {input: "$a", regex: /^x[\s\S]*y(?![\s\S])/}}]}}]}"#,
        ),
        (
            "LOWER(a) ILIKE 'x%y'",
            r#"{$let: {vars: {v0: {$cond: [{$gt: ["$a", null]}, {$toLower: "$a"}, null]}}, in: {$and: [{$regexMatch: {input: "$$v0", regex: /y(?![\s\S])/i}}, {$regexMatch: {input: "$$v0", regex: /^x[\s\S]*y(?![\s\S])/i}}]}}}"#,
            r#"{$let: {vars: {v0: {$cond: [{$gt: ["$a", null]}, {$toLower: "$a"}, null]}}, in: {$and: [{$gt: ["$$v0", null]}, {$not: {$and: [{$regexMatch: {input: "$$v0", regex: /y(?![\s\S])/i}}, {$regexMatch: {input: "$$v0", regex: /^x[\s\S]*y(?![\s\S])/i}}]}}]}}}"#,
        ),
        (
            "a BETWEEN 1 AND 5",
            r#"{$and: [{$isNumber: "$a"}, {$gte: ["$a", 1]}, {$lte: ["$a", 5]}]}"#,
            r#"{$or: [{$and: [{$isNumber: "$a"}, {$lt: ["$a", 1]}]}, {$and: [{$isNumber: "$a"}, {$gt: ["$a", 5]}]}]}"#,
        ),
        (
            "a IN (1, 'x')",
            r#"{$in: ["$a", [1, "x"]]}"#,
            r#"{$and: [{$gt: ["$a", null]}, {$not: {$in: ["$a", [1, "x"]]}}]}"#,
        ),
        (
            "a IS NULL",
            r#"{$lte: ["$a", null]}"#,
            r#"{$gt: ["$a", null]}"#,
        ),
        // `$b` here would be a field.
        (
            "a = '$b'",
            r#"{$eq: ["$a", {$literal: "$b"}]}"#,
            r#"{$and: [{$gt: ["$a", null]}, {$ne: ["$a", {$literal: "$b"}]}]}"#,
        ),
        (
            "a = 1 AND (b = 2 OR c = 3)",
            r#"{$and: [{$eq: ["$a", 1]}, {$or: [{$eq: ["$b", 2]}, {$eq: ["$c", 3]}]}]}"#,
            r#"{$or: [{$and: [{$gt: ["$a", null]}, {$ne: ["$a", 1]}]}, {$and: [{$gt: ["$b", null]}, {$ne: ["$b", 2]}, {$gt: ["$c", null]}, {$ne: ["$c", 3]}]}]}"#,
        ),
    ]);
}
