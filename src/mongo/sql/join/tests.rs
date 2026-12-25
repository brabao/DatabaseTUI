//! Tests of a `SELECT` with `JOIN`: what it becomes, in which stage each part of it
//! is, what each name is, and what is refused.

use super::super::error::SqlErrorKind;
use super::super::notes::Note;
use super::super::translate::tests::{read, refusal};

/// The stages of `sql`, one a line.
fn stages(sql: &str) -> String {
    let js = read(sql).js;
    let start = js.find('[').unwrap();
    js[start..].to_string()
}

/// Checks that the stages of each `SELECT` have each of the texts, in this order.
fn check(cases: &[(&str, &[&str])]) {
    for (sql, all) in cases {
        let js = stages(sql);
        let mut from = 0;
        for want in *all {
            let at = js[from..].find(want);
            let at = at.unwrap_or_else(|| panic!("{sql}\n{want}\n{js}"));
            from += at + want.len();
        }
    }
}

/// Each `SELECT` with its columns and its JavaScript, to read as a person would.
#[test]
fn what_a_select_with_joins_becomes() {
    let selects = [
        "SELECT p.status, COUNT(*) AS pedidos, SUM(p.total) AS total FROM pedidos p \
         JOIN clientes c ON c._id = p.cliente_id \
         WHERE c.uf = 'SP' AND p.criado_em >= DATE '2026-01-01' \
         GROUP BY p.status HAVING COUNT(*) > 10 ORDER BY total DESC LIMIT 20",
        "SELECT p.total, c.nome FROM pedidos p LEFT JOIN clientes c ON p.cliente_id = c._id",
        // The second one is of the first one.
        "SELECT p._id, c.nome, r.nome AS regiao FROM pedidos p \
         JOIN clientes c ON c._id = p.cliente_id LEFT OUTER JOIN regioes r ON c.regiao.id = r._id",
        // More conditions of the match.
        "SELECT p._id, c.nome FROM pedidos p \
         JOIN clientes c ON c._id = p.cliente_id AND c.ativo = TRUE AND c.uf IN ('SP', 'RJ')",
        "SELECT p._id, c.nome FROM pedidos p \
         LEFT JOIN clientes c ON c._id = p.cliente_id AND p.status = 'pago' AND c.uf = p.uf",
        "SELECT e.nome, g.nome AS gerente FROM pessoas e LEFT JOIN pessoas g ON g._id = e.gerente_id \
         WHERE e.ativo = TRUE AND g._id IS NULL",
        // All the fields.
        "SELECT * FROM pedidos p JOIN clientes c ON c._id = p.cliente_id",
        "SELECT p.*, c.nome FROM pedidos p LEFT JOIN clientes c ON c._id = p.cliente_id",
        // Order.
        "SELECT p.data, p.total, c.nome FROM pedidos p LEFT JOIN clientes c ON c._id = p.cliente_id \
         ORDER BY p.data DESC LIMIT 20",
        "SELECT p.data, c.nome FROM pedidos p JOIN clientes c ON c._id = p.cliente_id \
         ORDER BY c.nome, p.data DESC LIMIT 20",
        "SELECT DISTINCT c.uf FROM app.pedidos JOIN clientes c ON c._id = pedidos.cliente_id \
         ORDER BY c.uf",
    ];
    let mut all = String::new();
    for sql in selects {
        let translated = read(sql);
        assert!(translated.notes.is_empty(), "{sql}");
        let columns = translated
            .columns
            .map_or("*".into(), |names| names.join(" | "));
        all.push_str(&format!("{sql}\n-- {columns}\n{}\n\n", translated.js));
    }
    insta::assert_snapshot!(all);
}

/// The first equality of a field of each side, wherever it is and in either order.
#[test]
fn the_equality_of_an_on_is_the_fields_of_the_lookup() {
    for on in [
        "a.x.y = b.z",
        "b.z = a.x.y",
        "(b.z = (a.x.y))",
        "b.w > 1 AND a.x.y = b.z",
        "(b.w > 1 AND (b.v = 2 AND b.z = a.x.y))",
        "b.w = b.v AND a.x.y = b.z AND a.k = b.k",
    ] {
        let sql = format!("SELECT * FROM a JOIN b ON {on}");
        let start = "[\n  {$replaceWith: {a: \"$$ROOT\"}},\n  {$lookup: {from: \"b\", ";
        let fields = "localField: \"a.x.y\", foreignField: \"z\", ";
        check(&[(
            &sql,
            &[start, fields, "pipeline: [{$match: {z: {$ne: null}"],
        )]);
    }
}

/// The server puts the value of a variable of a `$lookup` in its place, and then calculates
/// what has only constants even where a `$cond` would not get to. What may fail with it is in
/// a `$let`, and the rest is as it was, for the indexes.
#[test]
fn what_may_fail_is_not_calculated_ahead() {
    let bound = "$expr: {$let: {vars: {v0: \"$$v0\"}, in: ";
    check(&[
        (
            "SELECT * FROM a JOIN b ON a.x = b.x AND LENGTH(a.s) = 2 AND a.k = b.k",
            &[
                "{$match: {x: {$ne: null}, $expr: {$and: [{$let: {vars: {v0: \"$$v0\"}, in: ",
                "{$strLenCP: \"$$v0.s\"}",
                "}}, {$gt: [\"$$v0.k\", null]}, {$gt: [\"$k\", null]}, {$eq: [\"$$v0.k\", \"$k\"]}]}}}]",
            ],
        ),
        (
            "SELECT * FROM a JOIN b ON a.x = b.x AND (b.k = 1 OR LENGTH(a.s) = b.k)",
            &["$or: [{k: 1}, {", bound, "{$strLenCP: \"$$v0.s\"}"],
        ),
        // Only the ones that it has.
        (
            "SELECT * FROM a JOIN b ON a.x = b.x JOIN c ON c.x = a.x AND a.k = 1 \
             AND 1 / b.k > 2 AND b.k / a.k = c.k",
            &[
                "let: {v0: \"$a\", v1: \"$b\"}",
                "{$let: {vars: {v1: \"$$v1\"}, in: ",
                "{$let: {vars: {v0: \"$$v0\", v1: \"$$v1\"}, in: ",
            ],
        ),
    ]);
    // Nothing of a collection before.
    let js = stages("SELECT * FROM a JOIN b ON a.x = b.x AND LENGTH(b.s) = 2");
    assert!(!js.contains("$let"), "{js}");
}

/// The rest of an `ON` is in the `pipeline`, whatever it is about and for both kinds.
#[test]
fn the_other_conditions_of_an_on_are_of_the_match() {
    for (on, test) in [
        ("b.k = 5", "z: {$ne: null}, k: 5"),
        ("(b.k = 5 AND b.w IS NULL)", "z: {$ne: null}, k: 5, w: null"),
        (
            "NOT (b.k > 5 OR b.k IS NULL)",
            "$and: [{z: {$ne: null}}, {k: {$lte: 5}}, {k: {$ne: null}}]",
        ),
        ("b.z > 5", "$and: [{z: {$ne: null}}, {z: {$gt: 5}}]"),
        ("1 = 2", "z: {$ne: null}, $expr: {$eq: [1, 2]}"),
        ("a.k = 5", "z: {$ne: null}, $expr: {$eq: [\"$$v0.k\", 5]}"),
        (
            "a.k IS NULL",
            "z: {$ne: null}, $expr: {$lte: [\"$$v0.k\", null]}",
        ),
        // A second equality, where a `NULL` joins nothing either.
        (
            "a.k = b.k",
            "z: {$ne: null}, $expr: {$and: [{$gt: [\"$$v0.k\", null]}, {$gt: [\"$k\", null]}, \
             {$eq: [\"$$v0.k\", \"$k\"]}]}",
        ),
        // The variables of a condition have other numbers.
        (
            "a.k > LOWER(b.k)",
            "z: {$ne: null}, $expr: {$let: {vars: {v0: \"$$v0\"}, in: {$let: {vars: {v1: \
             {$cond: [{$gt: [\"$k\", null]}, {$toLower: \"$k\"}, null]}}, in: \
             {$and: [{$eq: [{$type: \"$$v0.k\"}, \"string\"]}, {$gt: [\"$$v1\", null]}, \
             {$gt: [\"$$v0.k\", \"$$v1\"]}]}}}}}",
        ),
    ] {
        for (kind, unwind) in [
            ("JOIN", "{$unwind: \"$b\"}"),
            (
                "LEFT JOIN",
                "{$unwind: {path: \"$b\", preserveNullAndEmptyArrays: true}}",
            ),
        ] {
            let sql = format!("SELECT * FROM a {kind} b ON a.x = b.z AND {on}");
            let variables = match on.contains("a.") {
                true => "let: {v0: \"$a\"}, ",
                false => "",
            };
            let rest = format!(
                "foreignField: \"z\", {variables}pipeline: [{{$match: {{{test}}}}}], as: \"b\"}}}},\n  \
                 {unwind}\n])"
            );
            check(&[(&sql, &[&rest])]);
        }
    }
    // One variable for each collection that is cited, however many times.
    check(&[(
        "SELECT * FROM a JOIN b ON a.x = b.x LEFT JOIN c ON c.x = a.x AND b.k = c.k AND a.k > 1 \
         AND b.w < a.w",
        &[
            "as: \"b\"}},\n  {$unwind: \"$b\"},\n  ",
            "localField: \"a.x\", foreignField: \"x\", let: {v0: \"$b\", v1: \"$a\"}, ",
            "[\"$$v0.k\", \"$k\"]",
            "[\"$$v1.k\", 1]",
            "[\"$$v0.w\", \"$$v1.w\"]",
            "as: \"c\"}}",
        ],
    )]);
}

/// Only the parts that are about the first collection run before the `JOIN`, where an
/// index may be used.
#[test]
fn a_where_is_split() {
    let start = "[\n  {$match: ";
    let root = "}},\n  {$replaceWith: {a: \"$$ROOT\"}},\n";
    let from = "FROM a LEFT JOIN b ON b.x = a.x WHERE";
    let of = |c: &str| format!("SELECT * {from} {c}");
    for (c, first, rest) in [
        ("a.k = 1", "k: 1", ""),
        ("a.k = 1 AND b.k = 2", "k: 1", "{\"b.k\": 2}"),
        (
            "b.k = 2 AND (a.k = 1 AND a.w = 3)",
            "k: 1, w: 3",
            "{\"b.k\": 2}",
        ),
        (
            "a.k = 1 AND (b.k = 2 OR a.w = 3)",
            "k: 1",
            "{$or: [{\"b.k\": 2}, {\"a.w\": 3}]}",
        ),
        ("b.k IS NULL", "", "{\"b.k\": null}"),
        ("NOT (b.k = 2)", "", "{\"b.k\": {$nin: [2, null]}}"),
        ("NOT (b.k <> 2 OR a.k <> 1)", "", "{\"b.k\": 2, \"a.k\": 1}"),
        ("a.k = b.k", "", "[\"$a.k\", \"$b.k\"]"),
        ("a.k > a.w AND b.k < 5", "$expr", "{\"b.k\": {$lt: 5}}"),
    ] {
        let js = stages(&of(c));
        let (before, after) = js.split_once("{$replaceWith").unwrap();
        assert_eq!(before.starts_with(start), !first.is_empty(), "{c}\n{js}");
        assert!(
            before.contains(first) && !before.contains("b."),
            "{c}\n{js}"
        );
        if first.starts_with('k') {
            assert!(
                js.starts_with(&format!("{start}{{{first}{root}")),
                "{c}\n{js}"
            );
        }
        let after = after.split_once("$unwind").unwrap().1;
        assert_eq!(after.contains("{$match: "), !rest.is_empty(), "{c}\n{js}");
        assert!(after.contains(rest), "{c}\n{js}");
    }
    // Nothing is read for no rows.
    check(&[(
        "SELECT * FROM a JOIN b ON a.x = b.x WHERE a.k = 1 LIMIT 0",
        &["[\n  {$match: {_id: {$in: []}}},\n  {$match: {k: 1}},\n  {$replaceWith"],
    )]);
}

#[test]
fn an_order_by_the_first_collection_is_before_the_join() {
    let early = |sort: &str| format!("[\n  {{$sort: {sort}}},\n  {{$replaceWith: {{a: ");
    let late = |sort: &str| format!("\"$b\"}},\n  {{$sort: {sort}}}");
    let of = |columns: &str, by: &str| {
        format!("SELECT {columns} FROM a JOIN b ON b.x = a.x ORDER BY {by}")
    };
    for (columns, by, sort) in [
        ("*", "a.k DESC, a.w.z", early("{k: -1, \"w.z\": 1}")),
        ("a.k AS n, b.k", "n", early("{k: 1}")),
        ("a.k, b.w", "1, a._id", early("{k: 1, _id: 1}")),
        ("a.k AS n, b.w", "n.z", early("{\"k.z\": 1}")),
        ("a.k, b.w", "k DESC, a.k", early("{k: -1}")),
        ("b.k AS n", "n", late("{\"b.k\": 1}")),
        ("b.k AS n, a.k", "a.k, n", late("{\"a.k\": 1, \"b.k\": 1}")),
        // A column goes before a collection only when it is a name alone.
        ("b.k AS a, a.k", "a", late("{\"b.k\": 1}")),
        ("b.k AS a, a.k", "a.k", early("{k: 1}")),
        ("b.k AS a, a.k AS b", "b", early("{k: 1}")),
    ] {
        check(&[(&of(columns, by), &[&sort])]);
    }
    // An expression is of the whole row, and so are groups and a `DISTINCT`.
    check(&[
        (
            &of("a.k", "a.k + b.k, a.w"),
            &["{$replaceWith: {d: \"$$ROOT\", k0: {$add: [\"$a.k\", \"$b.k\"]}, k1: \"$a.w\"}}"],
        ),
        (
            &of("a.k + b.k AS n", "n * 2 DESC"),
            &["{$let: {vars: {v0: {$add: [\"$a.k\", \"$b.k\"]}}, in: "],
        ),
        (
            "SELECT DISTINCT _id.k FROM a _id JOIN b ON b.x = _id.x ORDER BY _id.k",
            &["{$group: {_id: {k0: {$ifNull: [\"$_id.k\", null]}}}},\n  {$sort: {\"_id.k0\": 1}}"],
        ),
    ]);
    let js = stages("SELECT DISTINCT a.k FROM a JOIN b ON b.x = a.x ORDER BY a.k");
    assert!(js.starts_with("[\n  {$replaceWith"), "{js}");
}

#[test]
fn all_the_fields_with_a_join() {
    let from = "FROM a LEFT JOIN b ON b.x = a.x";
    let of = |columns: &str| format!("SELECT {columns} {from}");
    let names = |columns: &str| read(&of(columns)).columns.map(|names| names.join(" | "));
    assert_eq!(names("*"), Some("a | b".into()));
    assert_eq!(names("*, b.k"), Some("a | b | k".into()));
    assert_eq!(names("b.k AS n, *, 1 AS o"), Some("n | a | b | o".into()));
    assert_eq!(names("a.*"), None);
    assert_eq!(names("a.*, b.k"), None);
    let last = |columns: &str| {
        let js = stages(&of(columns));
        js.rsplit_once(",\n  ")
            .unwrap()
            .1
            .trim_end_matches("\n])")
            .to_string()
    };
    assert!(last("*").starts_with("{$unwind"));
    assert_eq!(last("*, b.k"), "{$set: {k: {$ifNull: [\"$b.k\", null]}}}");
    assert_eq!(last("a.*"), "{$replaceWith: \"$a\"}");
    // A row with no pair is a row with nothing.
    assert_eq!(last("b.*"), "{$replaceWith: {$ifNull: [\"$b\", {}]}}");
    assert_eq!(
        last("a.*, b.k, 0 AS z, b.w AS _id"),
        "{$replaceWith: {$mergeObjects: [\"$a\", {k: {$ifNull: [\"$b.k\", null]}, z: 0, \
         _id: {$ifNull: [\"$b.w\", null]}}]}}"
    );
}

/// With groups, each side is a field as any other.
#[test]
fn groups_of_a_join() {
    check(&[
        (
            "SELECT b.uf, COUNT(*) AS n, COUNT(b._id) AS m, MAX(a.k) - MIN(b.k) AS d FROM a \
             LEFT JOIN b ON b.x = a.x GROUP BY b.uf HAVING b.uf <> 'SP' AND SUM(b.k) > 1 \
             ORDER BY LOWER(b.uf), n",
            &[
                "{$group: {_id: {k0: {$ifNull: [\"$b.uf\", null]}}, a0: {$sum: 1}, \
                 a1: {$sum: {$cond: [{$gt: [\"$b._id\", null]}, 1, 0]}}, a2: {$max: \"$a.k\"}, \
                 a3: {$min: \"$b.k\"}, a4: {$sum: \"$b.k\"}}}",
                "{$match: {\"_id.k0\": {$nin: [\"SP\", null]}, a4: {$gt: 1}}}",
                "{$toLower: \"$_id.k0\"}",
                "{$project: {_id: 0, uf: \"$_id.k0\", n: \"$a0\", m: \"$a1\", ",
            ],
        ),
        // The name of a column that is that field, and one of a column that is not a field.
        (
            "SELECT b.uf, YEAR(a.d) AS ano FROM a JOIN b ON b.x = a.x GROUP BY uf, ano \
             ORDER BY ano, uf",
            &[
                "{k0: {$ifNull: [\"$b.uf\", null]}, k1: {$ifNull: [{$year: \"$a.d\"}, null]}}",
                "{$sort: {\"_id.k1\": 1, \"_id.k0\": 1}}",
            ],
        ),
        (
            "SELECT a.e.uf FROM a JOIN b ON b.x = a.x GROUP BY uf",
            &["{k0: {$ifNull: [\"$a.e.uf\", null]}}"],
        ),
        (
            "SELECT a.e.uf, b.k AS n FROM a JOIN b ON b.x = a.x GROUP BY a.e, 2",
            &[
                "k1: {$ifNull: [\"$b.k\", null]}",
                "uf: \"$_id.k0.uf\", n: \"$_id.k1\"",
            ],
        ),
        (
            "SELECT COUNT(*) FROM a JOIN b ON b.x = a.x WHERE a.k = 1 LIMIT 0",
            &[
                "[\n  {$match: {_id: {$in: []}}},\n  {$match: {k: 1}},\n  {$replaceWith",
                "$group",
            ],
        ),
    ]);
    assert!(read("SELECT COUNT(*) FROM a JOIN b ON a.x = b.x").single_row);
}

/// An alias may be any name: none is one of the translation, an operator or a key that
/// JavaScript reads in its own way.
#[test]
fn an_alias_is_any_name() {
    for (alias, key, text) in [
        ("_id", "_id", "_id"),
        ("d", "d", "d"),
        ("k0", "k0", "k0"),
        ("v0", "v0", "v0"),
        ("\"__proto__\"", "[\"__proto__\"]", "__proto__"),
        ("\"ação\"", "\"ação\"", "ação"),
        ("\"a \"\"b\"", "\"a \\\"b\"", "a \\\"b"),
        ("\"1\"", "\"1\"", "1"),
    ] {
        let sql = format!(
            "SELECT {alias}.n, z.n AS m FROM t {alias} JOIN u z ON z.x = {alias}.x AND \
             {alias}.k > LOWER(z.k) AND {alias}.w = 1 WHERE {alias}.k = z.k ORDER BY z.n + {alias}.n"
        );
        check(&[(
            &sql,
            &[
                &format!("{{$replaceWith: {{{key}: \"$$ROOT\"}}}}"),
                &format!("localField: \"{text}.x\""),
                &format!("let: {{v0: \"${text}\"}}"),
                "\"$$v0.k\"",
                &format!("\"${text}.k\""),
                "{d: \"$$ROOT\", k0: {$add: [\"$z.n\"",
                &format!("n: \"${text}.n\""),
            ],
        )]);
        let sql = format!(
            "SELECT z.n, {alias}.n AS m FROM t z LEFT JOIN u {alias} ON z.x = {alias}.x AND \
             z.k = {alias}.k WHERE {alias}.k IS NULL ORDER BY {alias}.n"
        );
        check(&[(
            &sql,
            &[
                "foreignField: \"x\"",
                &format!("as: \"{text}\""),
                &format!("path: \"${text}\""),
                &format!("{{$match: {{\"{text}.k\": null}}}}"),
                &format!("{{$sort: {{\"{text}.n\": 1}}}}"),
            ],
        )]);
    }
    // Two that differ only in the case of a letter, and one collection three times.
    check(&[
        (
            "SELECT c.n, C.n AS m FROM t c JOIN t C ON c.x = C.y",
            &[
                "{c: \"$$ROOT\"}",
                "localField: \"c.x\"",
                "as: \"C\"",
                "n: \"$c.n\", m: \"$C.n\"",
            ],
        ),
        (
            "SELECT a.n, b.n AS m, c.n AS o FROM t a JOIN t b ON a.x = b._id LEFT JOIN t c \
             ON c._id = b.x",
            &[
                "localField: \"a.x\"",
                "as: \"b\"",
                "localField: \"b.x\"",
                "as: \"c\"",
            ],
        ),
        // The name of a collection is not a part of a path.
        (
            "SELECT l.n, logs.n AS m FROM app.pedidos l JOIN \"app\".logs ON logs.x = l.x",
            &[
                "from: \"app.logs\"",
                "as: \"logs\"",
                "n: \"$l.n\", m: \"$logs.n\"",
            ],
        ),
        // The name of one collection may be the alias of another.
        (
            "SELECT b.n, a.n AS m FROM a b JOIN b a ON a.x = b.x",
            &["from: \"b\"", "as: \"a\"", "n: \"$b.n\", m: \"$a.n\""],
        ),
    ]);
}

#[test]
fn what_a_select_with_joins_may_not_have() {
    use SqlErrorKind::{
        AggregateInOn, ArrayIndex, CollectionAsField, ColumnNotSeen, ColumnOrField, DistinctOrder,
        DuplicateAlias, DuplicateColumn, LaterCollection, NoJoinEquality, NoOrder, NoQualifier,
        NotACollection, NotGrouped, Qualifier, QuotedNoQualifier, SecondAll,
    };
    let two = |what: fn(String, String) -> SqlErrorKind, a: &str, b: &str| what(a.into(), b.into());
    let none_of = |name: &str, list: &str, field: &str| {
        NotACollection(name.into(), list.into(), field.into())
    };
    let on = "a.x = b.x";
    // `^` is where the refusal is, and `{on}` a good `ON`.
    for (sql, what) in [
        // A field with no collection, in every clause.
        (
            "SELECT ^k FROM a JOIN b ON {on}",
            two(NoQualifier, "k", "a.k`, `b.k"),
        ),
        (
            "SELECT SUM(^k) FROM a JOIN b ON {on}",
            two(NoQualifier, "k", "a.k`, `b.k"),
        ),
        (
            "SELECT ^b FROM a JOIN b ON {on}",
            two(CollectionAsField, "b", "b._id"),
        ),
        (
            "SELECT * FROM a JOIN b ON a.x = ^x",
            two(NoQualifier, "x", "a.x`, `b.x"),
        ),
        (
            "SELECT * FROM a JOIN b ON {on} WHERE ^k = 1",
            two(NoQualifier, "k", "a.k`, `b.k"),
        ),
        (
            "SELECT a.k AS n FROM a JOIN b ON {on} WHERE a.k = 1 AND ^n = 1",
            ColumnNotSeen("n".into(), Some("a.k".into())),
        ),
        (
            "SELECT a.k FROM a JOIN b ON {on} GROUP BY a.k, ^w",
            two(NoQualifier, "w", "a.w`, `b.w"),
        ),
        // A column has the field in it, so that there is one.
        (
            "SELECT LOWER(a.uf) AS uf FROM a JOIN b ON {on} GROUP BY ^uf",
            two(NoQualifier, "uf", "a.uf"),
        ),
        (
            "SELECT b.uf FROM a JOIN b ON {on} GROUP BY uf HAVING ^uf = 'SP'",
            two(NoQualifier, "uf", "b.uf"),
        ),
        (
            "SELECT b.uf, SUM(a.k) AS n FROM a JOIN b ON {on} GROUP BY uf ORDER BY SUM(^k)",
            two(NoQualifier, "k", "a.k`, `b.k"),
        ),
        (
            "SELECT a.k FROM a JOIN b ON {on} ORDER BY ^w",
            two(NoQualifier, "w", "a.w`, `b.w"),
        ),
        (
            "SELECT a.* FROM a JOIN b ON {on} ORDER BY LOWER(^k)",
            two(NoQualifier, "k", "a.k`, `b.k"),
        ),
        (
            "SELECT * FROM a JOIN b ON {on} JOIN c ON b.x = c.x JOIN d ON c.x = d.x WHERE ^k = 1",
            two(NoQualifier, "k", "a.k`, `b.k`, `c.k`, `…"),
        ),
        (
            "SELECT * FROM a JOIN b ON {on} WHERE b.uf = ^\"SP\"",
            two(QuotedNoQualifier, "\"SP\"", "a.SP`, `b.SP"),
        ),
        // Of a column that may be a field too.
        (
            "SELECT a.d, YEAR(a.d) AS ano FROM a JOIN b ON {on} GROUP BY a.d, ^ano",
            two(ColumnOrField, "ano", "a.ano`, `b.ano"),
        ),
        (
            "SELECT b.uf, UPPER(b.uf) AS estado FROM a JOIN b ON {on} GROUP BY uf, ^estado",
            two(ColumnOrField, "estado", "a.estado`, `b.estado"),
        ),
        (
            "SELECT a.k + 1 AS n, a.k + 1 AS m FROM a JOIN b ON {on} GROUP BY ^n, m",
            two(ColumnOrField, "n", "a.n`, `b.n"),
        ),
        (
            "SELECT b.uf, COUNT(*) AS n FROM a JOIN b ON {on} GROUP BY uf HAVING ^n > 1",
            ColumnNotSeen("n".into(), Some("COUNT(*)".into())),
        ),
        // What is before the first dot is not a collection.
        (
            "SELECT ^c.k FROM a JOIN b ON {on}",
            none_of("c", "a, b", "a.c.k"),
        ),
        (
            "SELECT a.k, ^c.* FROM a JOIN b ON {on}",
            none_of("c", "a, b", "a.*"),
        ),
        (
            "SELECT a.k FROM a JOIN b ON {on} WHERE ^e.uf = 'SP'",
            none_of("e", "a, b", "a.e.uf"),
        ),
        // Only the ones up to it are there for an `ON`.
        (
            "SELECT * FROM a JOIN b ON {on} AND ^c.x = 1 JOIN c ON c.x = b.x",
            LaterCollection("c".into()),
        ),
        (
            "SELECT * FROM a JOIN b ON ^c.x = b.x JOIN c ON c.x = b.x",
            LaterCollection("c".into()),
        ),
        (
            "SELECT LOWER(a.e) AS e FROM a JOIN b ON {on} ORDER BY ^e.uf",
            none_of("e", "a, b", "a.e.uf"),
        ),
        // The one that is meant is shown.
        (
            "SELECT ^A.k FROM a JOIN b ON {on}",
            two(Qualifier, "A", "a"),
        ),
        (
            "SELECT p.k FROM t p JOIN b ON p.x = b.x AND ^P.k = 1",
            two(Qualifier, "P", "p"),
        ),
        (
            "SELECT ^app.t.k FROM app.t p JOIN b ON p.x = b.x",
            two(Qualifier, "app.t", "p"),
        ),
        (
            "SELECT ^t.k FROM app.t p JOIN b ON p.x = b.x",
            two(Qualifier, "t", "p"),
        ),
        (
            "SELECT ^t.* FROM app.t p JOIN b ON p.x = b.x",
            two(Qualifier, "t", "p"),
        ),
        (
            "SELECT ^t.k FROM t p JOIN t q ON p.x = q.x",
            none_of("t", "p, q", "p.t.k"),
        ),
        // Aliases.
        (
            "SELECT * FROM a JOIN ^a ON a.x = a.y",
            DuplicateAlias("a".into()),
        ),
        (
            "SELECT * FROM a JOIN b ^a ON a.x = a.y",
            DuplicateAlias("a".into()),
        ),
        (
            "SELECT * FROM app.t JOIN ^web.t ON t.x = t.y",
            DuplicateAlias("t".into()),
        ),
        (
            "SELECT * FROM a JOIN b ON {on} LEFT JOIN c AS ^b ON a.x = b.y",
            DuplicateAlias("b".into()),
        ),
        // An `ON` with no equality of a field of each side.
        (
            "SELECT * FROM a JOIN b ON ^a.x > b.x",
            two(NoJoinEquality, "a.x > b.x", "b.x = a.y"),
        ),
        (
            "SELECT * FROM a JOIN b ON ^a.x = b.x OR a.k = 1",
            two(NoJoinEquality, "a.x = b.x OR a.k = 1", "b.x = a.y"),
        ),
        (
            "SELECT * FROM a JOIN b ON ^LOWER(a.x) = b.x",
            two(NoJoinEquality, "LOWER(a.x) = b.x", "b.x = a.y"),
        ),
        (
            "SELECT * FROM a JOIN b ON ^1 = 1",
            two(NoJoinEquality, "1 = 1", "b.x = a.y"),
        ),
        (
            "SELECT * FROM a JOIN b ON ^b.x = b.y",
            two(NoJoinEquality, "b.x = b.y", "b.x = a.y"),
        ),
        (
            "SELECT * FROM a JOIN b ON ^b.x = 1",
            two(NoJoinEquality, "b.x = 1", "b.x = a.y"),
        ),
        (
            "SELECT * FROM a JOIN b ON {on} JOIN c ON ^a.x = b.y AND c.k = 1",
            two(NoJoinEquality, "a.x = b.y AND c.k = 1", "c.x = a.y"),
        ),
        (
            "SELECT * FROM a JOIN b ON {on} AND ^COUNT(*) > 1",
            AggregateInOn("COUNT(*)".into()),
        ),
        (
            "SELECT * FROM a JOIN b ON a.x = ^b.x.\"0\"",
            ArrayIndex("b.x.0".into()),
        ),
        // Columns.
        (
            "SELECT a.*, ^b.* FROM a JOIN b ON {on}",
            SecondAll("b.*".into()),
        ),
        (
            "SELECT *, ^a.* FROM a JOIN b ON {on}",
            SecondAll("a.*".into()),
        ),
        (
            "SELECT a.k, ^b.k FROM a JOIN b ON {on}",
            DuplicateColumn("k".into()),
        ),
        (
            "SELECT *, ^a.k AS b FROM a JOIN b ON {on}",
            DuplicateColumn("b".into()),
        ),
        (
            "SELECT ^a.k AS b, * FROM a JOIN b ON {on}",
            DuplicateColumn("b".into()),
        ),
        (
            "SELECT * FROM a JOIN b ON {on} ORDER BY ^1",
            NoOrder("1".into()),
        ),
        (
            "SELECT a.k, ^b.k AS w FROM a JOIN b ON {on} GROUP BY a.k",
            NotGrouped("b.k".into()),
        ),
        (
            "SELECT DISTINCT a.k FROM a JOIN b ON {on} ORDER BY ^b.k",
            DistinctOrder("b.k".into()),
        ),
    ] {
        let sql = sql.replace("{on}", on);
        let at = sql.find('^').unwrap();
        let sql = sql.replace('^', "");
        assert_eq!(refusal(&sql), (what, &sql[at..]), "{sql}");
    }
}

/// The mistakes that give no rows may be in an `ON` too.
#[test]
fn an_on_has_notes() {
    let id = "64b7c0ffee64b7c0ffee64b7";
    let field = |field: &str| field.to_string();
    let notes = |c: &str| read(&format!("SELECT a.k FROM a JOIN b ON a.x = b.x AND {c}")).notes;
    assert_eq!(
        notes(&format!("b.tipo_id = '{id}'")),
        [Note::TextForObjectId {
            field: field("b.tipo_id")
        }]
    );
    assert_eq!(
        notes("a.d > '2026-01-31'"),
        [Note::TextForDate {
            field: field("a.d")
        }]
    );
    assert_eq!(notes("b.k = 1"), []);
}

#[test]
fn a_long_select_with_joins_takes_no_longer() {
    let start = std::time::Instant::now();
    let many = |of: fn(usize) -> String| (1..1_500).map(of).collect::<Vec<_>>();
    let joins = many(|n| format!("JOIN c t{n} ON t{n}.x = t{}.x AND t0.k = t{n}.k", n - 1));
    let columns = many(|n| format!("t{n}.k AS k{n}")).join(", ");
    read(&format!("SELECT {columns} FROM c t0 {}", joins.join(" ")));
    let took = start.elapsed();
    assert!(took < std::time::Duration::from_secs(5), "{took:?}");
}
