//! Tests of the reading: trees, and texts that try to break it.

use super::super::ast::{CondKind, ExprKind, Node};
use super::super::{kind, Kind};
use super::*;

/// The tree of `text`, which has to be accepted.
pub(super) fn read(text: &str) -> Select {
    parse(text).unwrap_or_else(|e| panic!("{text:?}: {e:?}"))
}

/// The refusal of `text`.
pub(super) fn refused(text: &str) -> SqlError {
    match parse(text) {
        Ok(tree) => panic!("{text:?} was accepted: {tree:?}"),
        Err(e) => e,
    }
}

/// The expression `text`, as `Debug` shows it.
fn expr(text: &str) -> String {
    match read(&format!("SELECT {text} FROM t")).items.as_slice() {
        [Item::Value(e, None)] => format!("{e:?}"),
        other => panic!("{text:?}: {other:?}"),
    }
}

/// The condition `text`, as `Debug` shows it.
fn cond(text: &str) -> String {
    let filter = read(&format!("SELECT * FROM t WHERE {text}")).filter;
    format!("{:?}", filter.unwrap())
}

/// Checks the `Debug` text that `read` gives for each text of `cases`.
#[track_caller]
fn check(read: fn(&str) -> String, cases: &[(&str, &str)]) {
    for (text, want) in cases {
        assert_eq!(read(text), *want, "{text}");
    }
}

const QUERY: &str = "\
SELECT p.status, COUNT(*) AS pedidos, SUM(p.total) AS total
FROM pedidos p
JOIN clientes c ON c._id = p.cliente_id
WHERE c.uf = 'SP' AND p.criado_em >= DATE '2026-01-01'
GROUP BY p.status
HAVING COUNT(*) > 10
ORDER BY total DESC
LIMIT 20";

#[test]
fn a_whole_query() {
    let want = concat!(
        r#"Select { distinct: false, items: ["#,
        r#"Value(Field(["p", "status"]), None), "#,
        r#"Value(Aggregate(CountRows), Some("pedidos")), "#,
        r#"Value(Aggregate(Sum(Field(["p", "total"]))), Some("total"))], "#,
        r#"from: Source { collection: "pedidos", name: "p", at: _, name_at: _ }, "#,
        r#"joins: [Join { kind: Inner, source: Source { collection: "clientes", name: "c", at: _, name_at: _ }, "#,
        r#"on: Compare(Field(["c", "_id"]), Equal, Field(["p", "cliente_id"])) }], "#,
        r#"filter: Some(And([Compare(Field(["c", "uf"]), Equal, Text("SP")), "#,
        r#"Compare(Field(["p", "criado_em"]), GreaterOrEqual, Date(2026-01-01T00:00:00Z))])), "#,
        r#"group: [Field(["p", "status"])], "#,
        r#"having: Some(Compare(Aggregate(CountRows), Greater, Int(10))), "#,
        r#"order: [Order { by: Field(["total"]), descending: true }], "#,
        r#"limit: Some(20), offset: None }"#,
    );
    assert_eq!(format!("{:?}", read(QUERY)), want);
    assert_eq!(read(&format!("{QUERY};")), read(QUERY));
    assert_eq!(
        read(&QUERY.to_lowercase().replace("'sp'", "'SP'")),
        read(QUERY)
    );
}

#[test]
fn comments_go_anywhere() {
    let tokens = sql::tokenize(QUERY, Dialect::Mongodb);
    for comment in ["/* ' ; \" */", "-- it's; \"\n", "\t\r\n"] {
        let words = tokens.iter().filter(|t| t.kind != TokenKind::Whitespace);
        let mut text = comment.to_string();
        for t in words {
            text.push_str(&QUERY[t.start..t.end]);
            text.push_str(comment);
        }
        // An alias stays on the line of what it names.
        let text = match comment.contains('\n') {
            true => text
                .replace(&format!("pedidos{comment}p{comment}"), "pedidos p\n")
                .replace(&format!("clientes{comment}c{comment}"), "clientes c\n"),
            false => text,
        };
        assert_eq!(read(&text), read(QUERY), "{text}");
    }
    // Before the statement, the comments of JavaScript too.
    for before in ["// it's\n", "--- section\n\n", "/* a */ -- b\n"] {
        let text = format!("{before}SELECT a[0] FROM t");
        assert_eq!(refused(&text).at, before.len() + 8, "{text}");
        read(&format!("{before}SELECT a FROM t -- end"));
    }
}

#[test]
fn paths_and_names() {
    check(
        expr,
        &[
            ("a.b.c", r#"Field(["a", "b", "c"])"#),
            ("a . b", r#"Field(["a", "b"])"#),
            (r#""a"."b""#, r#"Field(["a", "b"])"#),
            (r#""a b".c"#, r#"Field(["a b", "c"])"#),
            (r#""a""b""#, r#"Field(["a\"b"])"#),
            ("`order`", r#"Field(["order"])"#),
            ("a.order.from", r#"Field(["a", "order", "from"])"#),
            (r#"a."0""#, r#"Field(["a", "0"])"#),
            ("_id", r#"Field(["_id"])"#),
            ("ação", r#"Field(["ação"])"#),
            ("a$b", r#"Field(["a$b"])"#),
            ("Total", r#"Field(["Total"])"#),
        ],
    );
    let plain = "date key name count sum year timestamp interval desc first end_date now \
        current user value type status index extract cast objectid";
    for word in plain.split_whitespace() {
        assert_eq!(expr(word), format!("Field([{word:?}])"));
        let named = read(&format!("SELECT a AS {word}, b {word} FROM t {word}"));
        assert_eq!(named.from.name.as_str(), word);
        for item in named.items {
            let alias = matches!(&item, Item::Value(_, Some(a)) if a.name.as_str() == word);
            assert!(alias, "{item:?}");
        }
    }
    assert_eq!(expr("current_date.a"), r#"Field(["current_date", "a"])"#);
    for word in words::RESERVED {
        assert_eq!(
            expr(&format!("a.{word}")),
            format!("Field([\"a\", {word:?}])")
        );
        read(&format!(
            "SELECT \"{word}\" AS `{word}` FROM \"{word}\" AS \"{word}\""
        ));
        assert!(parse(&format!("SELECT a FROM {word}")).is_err(), "{word}");
        assert!(
            parse(&format!("SELECT a AS {word} FROM t")).is_err(),
            "{word}"
        );
    }
}

#[test]
fn collections() {
    for (text, collection, name) in [
        ("a", "a", "a"),
        ("a x", "a", "x"),
        ("a AS x", "a", "x"),
        ("app.logs", "app.logs", "logs"),
        (r#""app.logs""#, "app.logs", "logs"),
        (r#""app.logs".old o"#, "app.logs.old", "o"),
        ("logs.2024", "logs.2024", "2024"),
        ("logs.2024.01_a.b x", "logs.2024.01_a.b", "x"),
        ("app.order", "app.order", "order"),
        (r#""a b""#, "a b", "a b"),
        (r#""a$b""#, "a$b", "a$b"),
        ("system.profile", "system.profile", "profile"),
    ] {
        let from = read(&format!("SELECT * FROM {text}")).from;
        assert_eq!((&*from.collection, from.name.as_str()), (collection, name));
        assert_eq!(from.at.0, 14);
    }
    let joins = read(
        "SELECT a.*, * FROM a LEFT JOIN b ON a.x = b.x AND b.y > 1 \
         INNER JOIN c.d AS e ON a.x = e.x LEFT OUTER JOIN f ON f.x = 1",
    );
    assert_eq!(format!("{:?}", joins.items), r#"[AllOf("a", _), All(_)]"#);
    let kinds: Vec<_> = joins.joins.iter().map(|j| j.kind).collect();
    assert_eq!(kinds, [JoinKind::Left, JoinKind::Inner, JoinKind::Left]);
    let CondKind::And(on) = &joins.joins[0].on.kind else {
        panic!("{joins:?}");
    };
    assert_eq!(on.len(), 2);
}

#[test]
fn conditions() {
    check(
        cond,
        &[
            (
                "a = 1 OR b = 2 AND NOT c = 3",
                r#"Or([Compare(Field(["a"]), Equal, Int(1)), And([Compare(Field(["b"]), Equal, Int(2)), Not(Compare(Field(["c"]), Equal, Int(3)))])])"#,
            ),
            (
                "(a = 1 OR b = 2) AND c = 3",
                r#"And([Or([Compare(Field(["a"]), Equal, Int(1)), Compare(Field(["b"]), Equal, Int(2))]), Compare(Field(["c"]), Equal, Int(3))])"#,
            ),
            (
                "a BETWEEN 1 AND 2 AND b = 3",
                r#"And([Between { of: Field(["a"]), low: Int(1), high: Int(2) }, Compare(Field(["b"]), Equal, Int(3))])"#,
            ),
            (
                "a NOT BETWEEN 1 AND 2",
                r#"Not(Between { of: Field(["a"]), low: Int(1), high: Int(2) })"#,
            ),
            (
                "a IN (1, 'x', NULL)",
                r#"In(Field(["a"]), [Int(1), Text("x"), Null])"#,
            ),
            ("a NOT IN (1)", r#"Not(In(Field(["a"]), [Int(1)]))"#),
            (
                "NOT a NOT IN (1, NULL)",
                r#"Not(Not(In(Field(["a"]), [Int(1), Null])))"#,
            ),
            (
                "a LIKE 'x%'",
                r#"Like { of: Field(["a"]), pattern: "x%", ignore_case: false }"#,
            ),
            (
                r"a NOT ILIKE '\%'",
                r#"Not(Like { of: Field(["a"]), pattern: "\\%", ignore_case: true })"#,
            ),
            ("a IS NULL", r#"IsNull(Field(["a"]))"#),
            ("a IS NOT NULL", r#"Not(IsNull(Field(["a"])))"#),
            ("NULL IS NULL", "IsNull(Null)"),
            ("a != 1", r#"Compare(Field(["a"]), NotEqual, Int(1))"#),
            ("a <> 1", r#"Compare(Field(["a"]), NotEqual, Int(1))"#),
            ("1 < a", r#"Compare(Int(1), Less, Field(["a"]))"#),
            ("a<=-1", r#"Compare(Field(["a"]), LessOrEqual, Int(-1))"#),
            (
                "(a + 1) * 2 > b",
                r#"Compare(Mul([Add([Plus(Field(["a"])), Plus(Int(1))]), Int(2)]), Greater, Field(["b"]))"#,
            ),
            (
                "(a = 1 AND b = 2) AND (c = 3 AND (d = 4))",
                r#"And([Compare(Field(["a"]), Equal, Int(1)), Compare(Field(["b"]), Equal, Int(2)), Compare(Field(["c"]), Equal, Int(3)), Compare(Field(["d"]), Equal, Int(4))])"#,
            ),
            (
                "a = 1 OR (b = 2 OR c = 3)",
                r#"Or([Compare(Field(["a"]), Equal, Int(1)), Compare(Field(["b"]), Equal, Int(2)), Compare(Field(["c"]), Equal, Int(3))])"#,
            ),
            (
                "((a = TRUE))",
                r#"Compare(Field(["a"]), Equal, Bool(true))"#,
            ),
            ("a = ''", r#"Compare(Field(["a"]), Equal, Text(""))"#),
            (
                "a = 'it''s'",
                r#"Compare(Field(["a"]), Equal, Text("it's"))"#,
            ),
        ],
    );
}

#[test]
fn expressions() {
    check(
        expr,
        &[
            (
                "1 + 2 * 3",
                "Add([Plus(Int(1)), Plus(Mul([Int(2), Int(3)]))])",
            ),
            (
                "(1 + 2) * 3",
                "Mul([Add([Plus(Int(1)), Plus(Int(2))]), Int(3)])",
            ),
            (
                "1 - 2 - 3",
                "Add([Plus(Int(1)), Minus(Int(2)), Minus(Int(3))])",
            ),
            (
                "1 - 2 + 3 + 4",
                "Add([Plus(Int(1)), Minus(Int(2)), Plus(Int(3)), Plus(Int(4))])",
            ),
            (
                "1 + (2 + 3)",
                "Add([Plus(Int(1)), Plus(Add([Plus(Int(2)), Plus(Int(3))]))])",
            ),
            (
                "(1 + 2) + 3",
                "Add([Plus(Int(1)), Plus(Int(2)), Plus(Int(3))])",
            ),
            (
                "8 / 4 * 2 % 3",
                "Rem(Mul([Div(Int(8), Int(4)), Int(2)]), Int(3))",
            ),
            ("-a", r#"Neg(Field(["a"]))"#),
            ("-a * b", r#"Mul([Neg(Field(["a"])), Field(["b"])])"#),
            ("1 - -2", "Add([Plus(Int(1)), Minus(Int(-2))])"),
            ("-(-5)", "Int(5)"),
            (
                "a - (b - 1)",
                r#"Add([Plus(Field(["a"])), Minus(Add([Plus(Field(["b"])), Minus(Int(1))]))])"#,
            ),
            (
                "a + INTERVAL '1 day' - b",
                r#"Add([Plus(Shift { date: Field(["a"]), back: false, count: 1, unit: Day }), Minus(Field(["b"]))])"#,
            ),
            (
                "(a * b) * c",
                r#"Mul([Field(["a"]), Field(["b"]), Field(["c"])])"#,
            ),
            (
                "(a || b) || c",
                r#"Concat([Field(["a"]), Field(["b"]), Field(["c"])])"#,
            ),
            ("+1", "Int(1)"),
            ("+a", r#"Field(["a"])"#),
            ("+ + a * + 2", r#"Mul([Field(["a"]), Int(2)])"#),
            ("1 + +2", "Add([Plus(Int(1)), Plus(Int(2))])"),
            ("+-1", "Int(-1)"),
            ("- +1", "Int(-1)"),
            (
                "TIMESTAMP '2026-01-01 10:30:00.123000'",
                "Date(2026-01-01T10:30:00.123Z)",
            ),
            ("- 1.5", "Double(-1.5)"),
            ("a || b", r#"Concat([Field(["a"]), Field(["b"])])"#),
            (
                "'n' || a + 1 || b",
                r#"Concat([Text("n"), Add([Plus(Field(["a"])), Plus(Int(1))]), Field(["b"])])"#,
            ),
            ("CONCAT(a, 'x')", r#"Concat([Field(["a"]), Text("x")])"#),
            ("1", "Int(1)"),
            ("1.5", "Double(1.5)"),
            (".5", "Double(0.5)"),
            ("1e3", "Double(1000.0)"),
            ("1.5E-3", "Double(0.0015)"),
            ("010", "Int(10)"),
            ("9223372036854775807", "Int(9223372036854775807)"),
            ("-9223372036854775808", "Int(-9223372036854775808)"),
            ("NULL", "Null"),
            ("true", "Bool(true)"),
            ("'a;--b'", r#"Text("a;--b")"#),
            (r"'\'", r#"Text("\\")"#),
            ("COUNT(*)", "Aggregate(CountRows)"),
            ("count ( a )", r#"Aggregate(Count(Field(["a"])))"#),
            (
                "COUNT(DISTINCT a)",
                r#"Aggregate(CountDistinct(Field(["a"])))"#,
            ),
            (
                "AVG(a) + 1",
                r#"Add([Plus(Aggregate(Avg(Field(["a"])))), Plus(Int(1))])"#,
            ),
            (
                "CASE WHEN a = 1 THEN 'x' WHEN b IS NULL THEN 'y' ELSE 'z' END",
                r#"Case { branches: [(Compare(Field(["a"]), Equal, Int(1)), Text("x")), (IsNull(Field(["b"])), Text("y"))], otherwise: Some(Text("z")) }"#,
            ),
            (
                "CASE a WHEN 1 THEN 'x' END",
                r#"CaseOf { of: Field(["a"]), branches: [(Int(1), Text("x"))], otherwise: None }"#,
            ),
            ("CAST(a AS INT)", r#"Cast(Field(["a"]), Int)"#),
            (
                "CAST(a AS double precision)",
                r#"Cast(Field(["a"]), Double)"#,
            ),
            ("CAST(a AS varchar)", r#"Cast(Field(["a"]), Text)"#),
            ("DATE '2026-01-01'", "Date(2026-01-01T00:00:00Z)"),
            (
                "TIMESTAMP '2026-01-01 10:30:00'",
                "Date(2026-01-01T10:30:00Z)",
            ),
            (
                "ISODate('2026-01-01T10:30:00-03:00')",
                "Date(2026-01-01T13:30:00Z)",
            ),
            ("DATE(a)", r#"Cast(Field(["a"]), Date)"#),
            (
                "ObjectId('65A1B2C3D4E5F60718293A4B')",
                r#"ObjectId("65a1b2c3d4e5f60718293a4b")"#,
            ),
            (
                "a + INTERVAL '7 days'",
                r#"Shift { date: Field(["a"]), back: false, count: 7, unit: Day }"#,
            ),
            (
                "a - INTERVAL 7 DAY + INTERVAL '1' month",
                r#"Shift { date: Shift { date: Field(["a"]), back: true, count: 7, unit: Day }, back: false, count: 1, unit: Month }"#,
            ),
            (
                "a + interval - 7",
                r#"Add([Plus(Field(["a"])), Plus(Field(["interval"])), Minus(Int(7))])"#,
            ),
            ("EXTRACT(YEAR FROM a)", r#"Extract(Year, Field(["a"]))"#),
            ("YEAR(a)", r#"Extract(Year, Field(["a"]))"#),
            (
                "DATE_TRUNC('month', a)",
                r#"DateTrunc(Month, Field(["a"]))"#,
            ),
            ("CURRENT_DATE", "Call(CurrentDate, [])"),
            ("CURRENT_TIMESTAMP()", "Call(Now, [])"),
            ("NOW()", "Call(Now, [])"),
            (
                "COALESCE(a, IFNULL(b, 0))",
                r#"Call(Coalesce, [Field(["a"]), Call(Coalesce, [Field(["b"]), Int(0)])])"#,
            ),
            (
                "SUBSTRING(a, 1, 2)",
                r#"Call(Substring, [Field(["a"]), Int(1), Int(2)])"#,
            ),
        ],
    );
}

#[test]
fn the_last_clauses() {
    let of = |text: &str| {
        let s = read(&format!("SELECT * FROM t {text}"));
        let order: Vec<_> = s.order.iter().map(|o| o.descending).collect();
        (order, s.limit, s.offset)
    };
    assert_eq!(of("LIMIT 5"), (vec![], Some(5), None));
    assert_eq!(of("LIMIT 5, 10"), (vec![], Some(10), Some(5)));
    assert_eq!(of("LIMIT 10 OFFSET 5"), (vec![], Some(10), Some(5)));
    assert_eq!(of("OFFSET 5"), (vec![], None, Some(5)));
    assert_eq!(of("OFFSET 5 LIMIT 10"), (vec![], Some(10), Some(5)));
    assert_eq!(of("LIMIT 0"), (vec![], Some(0), None));
    let top = i64::MAX.unsigned_abs();
    assert_eq!(of(&format!("LIMIT {top}")), (vec![], Some(top), None));
    let nulls = "ORDER BY a NULLS FIRST, b ASC NULLS FIRST, c DESC NULLS LAST, desc desc";
    assert_eq!(of(nulls).0, [false, false, true, true]);
    let s = read("SELECT DISTINCT a, b + 1 AS c FROM t GROUP BY a, YEAR(b) HAVING MAX(c) > 1");
    assert!(s.distinct && s.having.is_some());
    assert_eq!((s.items.len(), s.group.len()), (2, 2));
}

/// Every part knows where it is, with the parentheses around it.
#[test]
fn positions() {
    let text = "SELECT (a) + b * 'é', p.* FROM t WHERE NOT (a = 1) AND c IN (1, 2)";
    let tree = read(text);
    let at = |span: Span| &text[span.start..span.end];
    let [Item::Value(sum, None), Item::AllOf(_, all)] = tree.items.as_slice() else {
        panic!("{tree:?}");
    };
    assert_eq!(at(sum.span), "(a) + b * 'é'");
    assert!(text[all.0..].starts_with("p.*"));
    let ExprKind::Add(parts) = &sum.kind else {
        panic!("{sum:?}");
    };
    assert_eq!(
        (at(parts[0].of().span), at(parts[1].of().span)),
        ("(a)", "b * 'é'")
    );
    let filter = tree.filter.unwrap();
    assert_eq!(at(filter.span), "NOT (a = 1) AND c IN (1, 2)");
    let CondKind::And(both) = filter.kind else {
        panic!("{filter:?}");
    };
    assert_eq!(
        (at(both[0].span), at(both[1].span)),
        ("NOT (a = 1)", "c IN (1, 2)")
    );
}

/// Numbers with no pattern, the same in every run (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

const PIECES: &[&str] = &[
    "* EXCEPT (",
    "ONLY",
    "ANTI JOIN",
    "SQL_NO_CACHE",
    "–",
    "€",
    "SELECT",
    "DISTINCT",
    "*",
    "FROM",
    "WHERE",
    "GROUP BY",
    "HAVING",
    "ORDER BY",
    "LIMIT",
    "OFFSET",
    "JOIN",
    "LEFT JOIN",
    "ON",
    "USING",
    "AS",
    "AND",
    "OR",
    "NOT",
    "IN",
    "IS",
    "NULL",
    "LIKE",
    "ESCAPE",
    "BETWEEN",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "CAST(",
    "EXTRACT(",
    "COUNT(",
    "SUM(",
    "DATE",
    "INTERVAL",
    "DATE_TRUNC(",
    "OVER",
    "UNION",
    "WITH",
    "FOR",
    "UPDATE",
    "DESC",
    "NULLS LAST",
    "a",
    "b.c",
    "p.*",
    "t",
    "ação",
    "emoji🎉",
    "\"q",
    "\"a b\"",
    "`",
    "'x'",
    "'",
    "'é",
    "1",
    "1.5",
    ".0",
    "1e9999",
    "0x",
    "99999999999999999999",
    "(",
    ")",
    "((",
    "))",
    "[",
    "]",
    "{",
    "}",
    ",",
    ".",
    ";",
    ":",
    "::",
    ":x",
    "?",
    "@",
    "$",
    "$x",
    "${",
    "=",
    "==",
    "=:x",
    "<>",
    "<",
    "||",
    "+",
    "-",
    "--",
    "--\n",
    "/",
    "/*",
    "*/",
    "//",
    "%",
    "!",
    "\\",
    "\n",
    "\r",
    "\0",
    "\u{a0}",
    "\u{2028}",
    "‘",
    "#",
    "db.b.find()",
    "const x",
];

/// A text that is nearly always a value or a condition, as `is_value` says.
fn random_part(random: &mut Random, is_value: bool, levels: usize) -> String {
    let mut part = |is_value| random_part(random, is_value, levels.saturating_sub(1));
    if levels == 0 {
        let simple = ["a", "b.ç", "'x'", "1", "-.5", "NULL", "\"é\"", "NOW()"];
        let tests = ["a = 1", "b.ç IS NULL", "a LIKE '%'"];
        return match is_value {
            true => simple[random.below(simple.len())].into(),
            false => tests[random.below(tests.len())].into(),
        };
    }
    let (a, b) = (part(is_value), part(is_value));
    let (x, y) = (part(true), part(true));
    let forms = match is_value {
        true => [
            format!("{a} + {b}"),
            format!("({a} || {b}) * {x}"),
            format!("COALESCE({a}, {b})"),
            format!("SUM({a})"),
            format!("CASE {a} WHEN {b} THEN {x} END"),
            format!("CAST({a} AS TEXT)"),
        ],
        false => [
            format!("{a} AND {b}"),
            format!("({a} OR {b})"),
            format!("NOT {a}"),
            format!("{x} < {y}"),
            format!("{x} NOT IN ({y}, 1)"),
            format!("{x} BETWEEN {y} AND 2"),
        ],
    };
    forms[random.below(forms.len())].clone()
}

/// Reads `text` and drops the tree; whether it is accepted. The position of a
/// refusal can cut the text, and its message can be shown.
pub(super) fn survives(text: &str) -> bool {
    let read = parse(text).map(drop);
    if let Err(e) = &read {
        assert!(text.is_char_boundary(e.at), "{} in {text:?}", e.at);
        assert!(!e.message().is_empty());
    }
    read.is_ok()
}

#[test]
fn no_text_breaks_the_parser() {
    let mut random = Random(0x2026_1223);
    let mut accepted = 0;
    // With the ones after these, 50,000 texts.
    for i in 0..36_000 {
        let mut text = String::new();
        if i % 4 == 0 {
            let value = random_part(&mut random, true, 2);
            let test = random_part(&mut random, false, 2);
            text = format!("SELECT {value} FROM t WHERE {test} ORDER BY a");
            accepted += usize::from(survives(&text));
            // And with a piece in any place of it.
            let mut at = random.below(text.len());
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            text.insert_str(at, PIECES[random.below(PIECES.len())]);
        } else {
            for _ in 0..=random.below(14) {
                text.push_str(PIECES[random.below(PIECES.len())]);
                text.push_str(["", " ", " "][random.below(3)]);
            }
        }
        survives(&text);
    }
    assert!(accepted > 2_000, "only {accepted} were accepted");
    let valid = [
        QUERY,
        "SELECT CASE a WHEN 1 THEN 'é' ELSE CAST(b AS INT) END \"x y\", `ç` FROM a.b.2024 -- é\n\
         LEFT JOIN u ON a = b OR NOT c IN (1, 2) /* 🎉 */ LIMIT 5, 10;",
        "SELECT EXTRACT(YEAR FROM a - INTERVAL '7 days') || ObjectId('65a1b2c3d4e5f60718293a4b') \
         FROM t WHERE a NOT LIKE '%\\%' AND b BETWEEN -1 AND .5e3 ORDER BY a DESC NULLS LAST",
    ];
    for text in valid {
        read(text);
        for (cut, _) in text.char_indices() {
            survives(&text[..cut]);
            survives(&text[cut..]);
            survives(&format!("SELECT {}", &text[cut..]));
            for piece in ["(", "'", "\"", "é", "\0", "/*", "."] {
                survives(&format!("{}{piece}{}", &text[..cut], &text[cut..]));
            }
        }
    }
}

#[test]
fn a_source_and_a_name_say_how_they_were_written() {
    let text = "SELECT \"a\", `b`, c.\"d\" FROM x.t AS y JOIN u ON a = \"SP\" JOIN v w ON a = 1";
    let tree = read(text);
    let at = |source: &Source| (source.at.0, source.name_at.0);
    assert_eq!(
        at(&tree.from),
        (text.find("x.t").unwrap(), text.find('y').unwrap())
    );
    let u = text.find("u ON").unwrap();
    assert_eq!(at(&tree.joins[0].source), (u, u));
    let v = text.find("v w").unwrap();
    assert_eq!(at(&tree.joins[1].source), (v, v + 2));
    let quoted = |node: Node<'_>| match node {
        Node::Expr(Expr {
            kind: ExprKind::Field(path),
            ..
        }) => path.iter().map(Name::is_in_double_quotes).collect(),
        _ => Vec::new(),
    };
    let items = tree.items.iter().map(|item| match item {
        Item::Value(value, _) => quoted(Node::Expr(value)),
        _ => Vec::new(),
    });
    let items: Vec<_> = items.collect();
    assert_eq!(items, [vec![true], vec![false], vec![false, true]]);
    let sides = Node::Cond(&tree.joins[0].on).children();
    assert_eq!(
        (quoted(sides[0]), quoted(sides[1])),
        (vec![false], vec![true])
    );
    // It is the same name either way.
    assert_eq!(read("SELECT \"a\" FROM t"), read("SELECT a FROM t"));
}

/// How many nodes of the tree of `node` are fields.
fn fields(node: Node<'_>) -> usize {
    let is_field = matches!(node, Node::Expr(e) if matches!(e.kind, ExprKind::Field(_)));
    let below: usize = node.children().into_iter().map(fields).sum();
    usize::from(is_field) + below
}

/// The children of a node are all of them, in the order of the text.
#[test]
fn a_walk_finds_every_node() {
    for text in [
        "a = b",
        "a BETWEEN b AND c",
        "a IN (b, c)",
        "a IS NOT NULL",
        "a LIKE 'x'",
        "a = 1 AND (b = 1 OR NOT c = 1)",
        "a + b - c > d * e / f % -g",
        "a || b = CONCAT(c, d)",
        "a + INTERVAL '1 day' > b",
        "CASE WHEN a = b THEN c WHEN d = 1 THEN e ELSE f END = g",
        "CASE a WHEN b THEN c ELSE d END = 1",
        "CAST(a AS INT) = EXTRACT(YEAR FROM b)",
        "DATE_TRUNC('day', a) = COALESCE(b, c)",
        "COUNT(a) + COUNT(DISTINCT b) + SUM(c) + AVG(d) + MIN(e) + MAX(f) + COUNT(*) = 1",
    ] {
        let tree = read(&format!("SELECT 1 FROM t WHERE {text}"))
            .filter
            .unwrap();
        let shown = format!("{tree:?}").matches("Field(").count();
        assert_eq!(fields(Node::Cond(&tree)), shown, "{text}");
        let mut starts = Vec::new();
        Node::Cond(&tree).any(&mut |node| {
            if let Node::Expr(e) = node {
                starts.push(e.span.start);
            }
            false
        });
        assert!(starts.is_sorted(), "{text}: {starts:?}");
    }
    let tree = read("SELECT 1 + LOWER(MAX(a)) FROM t");
    let Item::Value(value, _) = &tree.items[0] else {
        panic!("{tree:?}");
    };
    let is_aggregate =
        |node: Node<'_>| matches!(node, Node::Expr(e) if matches!(e.kind, ExprKind::Aggregate(_)));
    assert!(Node::Expr(value).any(&mut { is_aggregate }));
}

/// What the splitter takes for SQL is what is read here.
#[test]
fn a_statement_starts_as_the_splitter_says() {
    for text in ["SELECT * FROM t", "-- a\nselect a from t"] {
        assert_eq!(kind(text), Kind::Select, "{text}");
        read(text);
    }
}
