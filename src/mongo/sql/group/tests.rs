//! Tests of a `SELECT` with groups: what it becomes, what is the same key or the
//! same aggregate, the row there is without a `GROUP BY`, and what is refused.

use super::super::error::SqlErrorKind;
use super::super::translate::tests::{read, refusal};

/// The stages of `sql`, one a line.
fn stages(sql: &str) -> String {
    let js = read(sql).js;
    let start = js.find('[').unwrap();
    js[start..].to_string()
}

/// Checks that the stages of each `SELECT` have each of the texts.
fn check(cases: &[(&str, &[&str])]) {
    for (sql, all) in cases {
        let js = stages(sql);
        for want in *all {
            assert!(js.contains(want), "{sql}\n{want}\n{js}");
        }
    }
}

/// Each `SELECT` with its columns and its JavaScript, to read as a person would.
#[test]
fn what_a_select_with_groups_becomes() {
    let selects = [
        // One row for each group.
        "SELECT status, COUNT(*) FROM pedidos GROUP BY status",
        "SELECT p.status, COUNT(*) AS pedidos, SUM(p.total) AS total FROM pedidos p \
         WHERE p.criado_em >= DATE '2026-01-01' GROUP BY p.status HAVING COUNT(*) > 10 \
         ORDER BY total DESC LIMIT 20",
        "SELECT uf, cidade, AVG(total), MIN(total), MAX(total) FROM t GROUP BY uf, cidade",
        "SELECT uf, COUNT(nome) AS nomes, COUNT(DISTINCT nome) AS diferentes FROM t GROUP BY uf",
        "SELECT YEAR(criado_em) AS ano, SUM(total) / COUNT(*) AS media FROM t GROUP BY ano",
        "SELECT YEAR(d), MONTH(d), COUNT(*) FROM t GROUP BY 1, 2 ORDER BY 1 DESC, 2",
        "SELECT uf FROM t GROUP BY uf HAVING MAX(total) >= 100 AND uf <> 'SP' ORDER BY COUNT(*) DESC",
        // One row for all.
        "SELECT COUNT(*) FROM t",
        "SELECT COUNT(*), COUNT(a), COUNT(DISTINCT a), SUM(a), AVG(a), MIN(a), MAX(a) FROM t \
         WHERE b = 1",
        "SELECT SUM(a) AS s FROM t HAVING COUNT(*) > 0 ORDER BY s LIMIT 5",
        "SELECT COUNT(*) AS n FROM t LIMIT 0",
        // Rows that are not the same.
        "SELECT DISTINCT uf FROM t",
        "SELECT DISTINCT uf, cliente.cidade AS cidade FROM t WHERE a = 1 ORDER BY cidade, uf LIMIT 5",
        "SELECT DISTINCT COUNT(*) AS n FROM t GROUP BY uf ORDER BY n DESC",
    ];
    let mut all = String::new();
    for sql in selects {
        let translated = read(sql);
        let columns = translated.columns.unwrap().join(" | ");
        all.push_str(&format!("{sql}\n-- {columns}\n{}\n\n", translated.js));
    }
    insta::assert_snapshot!(all);
}

#[test]
fn each_aggregate_has_an_accumulator() {
    let accumulator = |of: &str| {
        let js = stages(&format!("SELECT {of} AS x FROM t GROUP BY b"));
        let start = js.find("a0: ").unwrap() + 4;
        js[start..].split("}},\n").next().unwrap().to_string()
    };
    for (of, want) in [
        ("COUNT(*)", "{$sum: 1}"),
        ("COUNT(a)", "{$sum: {$cond: [{$gt: [\"$a\", null]}, 1, 0]}}"),
        // What is never `NULL` counts every row.
        ("COUNT(1)", "{$sum: 1}"),
        ("COUNT('$a')", "{$sum: 1}"),
        ("COUNT(COALESCE(a, 0))", "{$sum: 1}"),
        (
            "COUNT(NULL)",
            "{$sum: {$cond: [{$gt: [null, null]}, 1, 0]}}",
        ),
        (
            "COUNT(DISTINCT a)",
            "{$addToSet: {$ifNull: [\"$a\", \"$$REMOVE\"]}}",
        ),
        ("SUM(a)", "{$sum: \"$a\"}"),
        ("SUM(a * 2)", "{$sum: {$multiply: [\"$a\", 2]}}"),
        ("AVG(a.c)", "{$avg: \"$a.c\"}"),
        (
            "MIN(LOWER(a))",
            "{$min: {$cond: [{$gt: [\"$a\", null]}, {$toLower: \"$a\"}, null]}}",
        ),
        ("MAX('$a')", "{$max: {$literal: \"$a\"}}"),
    ] {
        assert_eq!(accumulator(of), want, "{of}");
    }
    // It is counted before the first stage that may leave the rows out.
    check(&[(
        "SELECT b FROM t GROUP BY b HAVING COUNT(DISTINCT a) > 1 ORDER BY COUNT(DISTINCT a)",
        &["{$set: {a0: {$size: \"$a0\"}}},\n  {$match: {a0: {$gt: 1}}},\n  {$sort: {a0: 1}}"],
    )]);
}

/// The one that says the same is there once, wherever it is and however it is written.
#[test]
fn the_same_aggregate_is_calculated_once() {
    let js = stages(
        "SELECT SUM(p.total) AS s, SUM( total ) / COUNT(*) AS m, COUNT(1) AS n FROM t p \
         GROUP BY uf HAVING sum(total) > 5 ORDER BY SUM(p.total) DESC, COUNT(*)",
    );
    assert!(
        js.contains("{$group: {_id: {k0: {$ifNull: [\"$uf\", null]}}, a0: {$sum: \"$total\"}, a1: {$sum: 1}}}"),
        "{js}"
    );
    assert!(js.contains("{$match: {a0: {$gt: 5}}}"), "{js}");
    assert!(js.contains("{$sort: {a0: -1, a1: 1}}"), "{js}");
    assert!(
        js.contains(
            "{$project: {_id: 0, s: \"$a0\", m: {$divide: [\"$a0\", \"$a1\"]}, n: \"$a1\"}}"
        ),
        "{js}"
    );
    // The variables in it have numbers, which do not count.
    let js = stages(
        "SELECT MIN(NULLIF(a + 1, b)) AS x, NULLIF(MIN(NULLIF(a + 1, b)), 0) AS y FROM t \
         GROUP BY LOWER(TRIM(c)) HAVING LOWER(TRIM(c)) <> 'x' AND MIN(NULLIF(a + 1, b)) > 1",
    );
    assert_eq!(js.matches("$min").count(), 1, "{js}");
    assert_eq!(js.matches("$trim").count(), 1, "{js}");
    assert!(
        js.contains("{$match: {\"_id.k0\": {$nin: [\"x\", null]}, a0: {$gt: 1}}}"),
        "{js}"
    );
}

#[test]
fn two_keys_that_mean_the_same_are_one() {
    let one = "{$group: {_id: {k0: {$ifNull: [\"$uf\", null]}}, a0: {$sum: 1}}}";
    let lower =
        "k0: {$ifNull: [{$cond: [{$gt: [\"$uf\", null]}, {$toLower: \"$uf\"}, null]}, null]}}";
    check(&[
        (
            "SELECT p.uf, COUNT(*) FROM t p GROUP BY uf, p.uf",
            &[one, "uf: \"$_id.k0\""],
        ),
        (
            "SELECT uf, COUNT(*) FROM t p GROUP BY p.uf, 1",
            &[one, "uf: \"$_id.k0\""],
        ),
        (
            "SELECT LOWER( uf ) AS u, COUNT(*) AS n FROM t p GROUP BY lower(p.uf)",
            &[lower, "{$project: {_id: 0, u: \"$_id.k0\", n: \"$a0\"}}"],
        ),
        (
            "SELECT EXTRACT(YEAR FROM d) + 1 AS a FROM t GROUP BY YEAR(d)",
            &[
                "{_id: {k0: {$ifNull: [{$year: \"$d\"}, null]}}}",
                "a: {$add: [\"$_id.k0\", 1]}",
            ],
        ),
        // The start of a sum, of a product or of a text; and no other part of one.
        (
            "SELECT a - b + 1 AS x, a * b * 2 * c AS y, a || b || c AS z, c - (a - b) AS w FROM t \
             GROUP BY c, a - b, a * b * 2, a * b, a || b",
            &["{$project: {_id: 0, x: {$add: [\"$_id.k1\", 1]}, \
                 y: {$multiply: [\"$_id.k2\", \"$_id.k0\"]}, \
                 z: {$concat: [\"$_id.k4\", \"$_id.k0\"]}, \
                 w: {$subtract: [\"$_id.k0\", \"$_id.k1\"]}}}"],
        ),
        // Inside a key.
        (
            "SELECT cliente.nome, LOWER(cliente.uf) AS u FROM t GROUP BY cliente \
             HAVING cliente.nome = 'x' ORDER BY cliente.uf",
            &[
                "nome: \"$_id.k0.nome\"",
                "{$toLower: \"$_id.k0.uf\"}",
                "{$match: {\"_id.k0.nome\": \"x\"}}",
                "{$sort: {\"_id.k0.uf\": 1}}",
            ],
        ),
    ]);
}

/// The rules of `NULL` are the ones there are without groups.
#[test]
fn a_having_and_a_column_have_the_rules_of_null() {
    check(&[
        (
            "SELECT uf FROM t GROUP BY uf HAVING NOT (MAX(a) > 5 AND uf = 'x')",
            &["{$match: {$or: [{a0: {$lte: 5}}, {\"_id.k0\": {$nin: [\"x\", null]}}]}}"],
        ),
        (
            "SELECT uf FROM t GROUP BY uf HAVING MIN(a) < MAX(a)",
            &["{$match: {$expr: {$and: [{$gt: [\"$a0\", null]}, {$gt: [\"$a1\", null]}, \
               {$lt: [\"$a0\", \"$a1\"]}]}}}"],
        ),
        // A count and a sum are always a number.
        (
            "SELECT uf FROM t GROUP BY uf HAVING COUNT(*) < SUM(a)",
            &["{$match: {$expr: {$lt: [\"$a0\", \"$a1\"]}}}"],
        ),
        (
            "SELECT uf FROM t GROUP BY uf HAVING COUNT(*) BETWEEN 2 AND 5 AND uf LIKE 'S%' \
             AND MAX(b) IN (1, 2) AND AVG(b) IS NOT NULL",
            &["{$match: {a0: {$gte: 2, $lte: 5}, \"_id.k0\": /^S/, a1: {$in: [1, 2]}, a2: {$ne: null}}}"],
        ),
        (
            "SELECT LOWER(MAX(nome)) AS n FROM t GROUP BY uf",
            &["n: {$cond: [{$gt: [\"$a0\", null]}, {$toLower: \"$a0\"}, null]}"],
        ),
        (
            "SELECT CASE WHEN COUNT(*) > 5 THEN uf ELSE 'x' END AS k FROM t GROUP BY uf",
            &["k: {$cond: [{$gt: [\"$a0\", 5]}, \"$_id.k0\", \"x\"]}"],
        ),
    ]);
}

/// In a `GROUP BY` a name is the field. It is the column only where, as a field, SQL would
/// refuse the `SELECT`.
#[test]
fn a_name_in_a_group_by() {
    let field = |name: &str| format!("{{k0: {{$ifNull: [\"${name}\", null]}}}}");
    let minus = "{$ifNull: [{$multiply: [\"$a\", -1]}, null]}";
    for (sql, key) in [
        (
            "SELECT LOWER(uf) AS uf, COUNT(*) FROM t GROUP BY uf",
            field("uf"),
        ),
        (
            "SELECT cliente.nome AS cliente FROM t GROUP BY cliente",
            field("cliente"),
        ),
        (
            "SELECT SUM(total) AS total FROM t GROUP BY total",
            field("total"),
        ),
        // With the field `k` or without it, the answer is the one of SQL.
        ("SELECT 'x' AS k, COUNT(*) FROM t GROUP BY k", field("k")),
        (
            "SELECT cliente.uf, COUNT(*) FROM t GROUP BY uf",
            field("cliente.uf"),
        ),
        (
            "SELECT uf AS estado, COUNT(*) FROM t GROUP BY estado",
            field("uf"),
        ),
        (
            "SELECT a AS b, b AS c, COUNT(*) FROM t GROUP BY b, a",
            "{k0: {$ifNull: [\"$b\", null]}, k1: {$ifNull: [\"$a\", null]}}".into(),
        ),
        (
            "SELECT YEAR(d) AS ano, COUNT(*) FROM t GROUP BY ano",
            "{k0: {$ifNull: [{$year: \"$d\"}, null]}}".into(),
        ),
        (
            "SELECT 'x' AS k, COUNT(*) FROM t GROUP BY 1",
            "{k0: {$ifNull: [\"x\", null]}}".into(),
        ),
        (
            "SELECT a, COUNT(*) AS n, MAX(n) AS m FROM t GROUP BY a, n",
            "{k0: {$ifNull: [\"$a\", null]}, k1: {$ifNull: [\"$n\", null]}}".into(),
        ),
        ("SELECT COUNT(*) FROM t GROUP BY t.n", field("n")),
        // With the column of the other name there, SQL takes the field of this one.
        (
            "SELECT -a AS dobro, -a + 1 AS meta, COUNT(*) FROM t GROUP BY dobro, meta",
            format!("{{k0: {minus}, k1: {{$ifNull: [\"$meta\", null]}}}}"),
        ),
        (
            "SELECT -a AS dobro, -a + 1 AS meta, COUNT(*) FROM t GROUP BY meta, dobro",
            format!("{{k0: {{$ifNull: [\"$meta\", null]}}, k1: {minus}}}"),
        ),
        (
            "SELECT -a AS dobro, -a + 1 AS meta, COUNT(*) FROM t GROUP BY 1, meta",
            format!("{{k0: {minus}, k1: {{$ifNull: [\"$meta\", null]}}}}"),
        ),
        (
            "SELECT -a AS x, -a + 1 AS y, (-a + 1) * 2 AS z FROM t GROUP BY z, y, x",
            format!(
                "{{k0: {{$ifNull: [\"$z\", null]}}, k1: {{$ifNull: [\"$y\", null]}}, k2: {minus}}}"
            ),
        ),
        // `a * 2` is the start of `a * 2 * 3`, as `(a * 2) * 3` is what that means.
        (
            "SELECT b - a AS x, b - a + c.d + 1 AS y, c.d AS z FROM t GROUP BY x, y, z",
            "{k0: {$ifNull: [{$subtract: [\"$b\", \"$a\"]}, null]}, \
             k1: {$ifNull: [\"$y\", null]}, k2: {$ifNull: [\"$c.d\", null]}}"
                .into(),
        ),
        // The same name twice is one.
        (
            "SELECT -a AS x, COUNT(*) FROM t GROUP BY x, x",
            format!("{{k0: {minus}}}"),
        ),
        // Of two columns that are the same, the one that is qualified is a field.
        (
            "SELECT b AS x, b AS c FROM t GROUP BY c, t.x",
            "{k0: {$ifNull: [\"$b\", null]}, k1: {$ifNull: [\"$x\", null]}}".into(),
        ),
    ] {
        check(&[(sql, &[&format!("{{$group: {{_id: {key}")])]);
    }
    check(&[
        (
            "SELECT LOWER(uf) AS uf, COUNT(*) FROM t GROUP BY uf",
            &["uf: {$cond: [{$gt: [\"$_id.k0\", null]}, {$toLower: \"$_id.k0\"}, null]}"],
        ),
        (
            "SELECT YEAR(d) AS ano, MONTH(d) AS mes FROM t GROUP BY ano, mes ORDER BY mes, ano",
            &[
                "ano: \"$_id.k0\", mes: \"$_id.k1\"",
                "{$sort: {\"_id.k1\": 1, \"_id.k0\": 1}}",
            ],
        ),
    ]);
}

/// The answer is the same with the field or without it, but for a `HAVING` that reads the
/// name: of a field that is not there it would find nothing, and not say why.
#[test]
fn a_having_does_not_read_a_name_that_may_be_a_column() {
    use SqlErrorKind::ColumnInHaving;
    for (sql, name) in [
        (
            "SELECT YEAR(d) AS ano, MONTH(d) AS mes, YEAR(d) * 100 + MONTH(d) AS periodo, \
             COUNT(*) AS n FROM t GROUP BY ano, mes, periodo HAVING ^periodo >= 202601",
            "periodo",
        ),
        (
            "SELECT UPPER(uf) AS estado, UPPER(uf) || '-BR' AS sigla, COUNT(*) AS n FROM t \
             GROUP BY estado, sigla HAVING ^sigla = 'SP-BR'",
            "sigla",
        ),
        (
            "SELECT YEAR(d) AS ano, YEAR(d) + 1 AS prox FROM t GROUP BY ano, prox \
             HAVING ^prox > 2000",
            "prox",
        ),
        (
            "SELECT n, n * 2 AS dobro, COUNT(*) FROM t GROUP BY n, dobro HAVING ^dobro > 0",
            "dobro",
        ),
        (
            "SELECT 'x' AS tipo, uf FROM t GROUP BY tipo, uf HAVING ^tipo = 'x'",
            "tipo",
        ),
        // Wherever it is, also in what is a key.
        (
            "SELECT 'x' AS tipo, uf FROM t GROUP BY tipo, uf \
             HAVING COUNT(*) > 1 AND NOT (uf IS NULL OR 1 + LENGTH(^tipo) > 1)",
            "tipo",
        ),
        (
            "SELECT uf, UPPER(uf) AS estado FROM t GROUP BY uf, LOWER(estado) \
             HAVING LOWER(^estado) = 'sp'",
            "estado",
        ),
        // Inside a column that is another field.
        (
            "SELECT endereco AS e FROM t GROUP BY endereco, e HAVING ^e.uf = 'SP'",
            "e.uf",
        ),
    ] {
        let at = sql.find('^').unwrap();
        let sql = sql.replace('^', "");
        let what = ColumnInHaving(name.into(), format!("t.{name}"));
        assert_eq!(refusal(&sql), (what, &sql[at..]));
    }
    check(&[
        // A qualified name is the field, and so is one in an aggregate.
        (
            "SELECT n, n * 2 AS dobro FROM t GROUP BY n, dobro HAVING t.dobro > 0",
            &["{$match: {\"_id.k1\": {$gt: 0}}}"],
        ),
        (
            "SELECT n, n * 2 AS dobro FROM t GROUP BY n, dobro HAVING MAX(dobro) > 0",
            &["{$max: \"$dobro\"}", "{$match: {a0: {$gt: 0}}}"],
        ),
        // A column that has the field in it says that there is one.
        (
            "SELECT LOWER(uf) AS uf FROM t GROUP BY uf HAVING uf = 'SP'",
            &["{$match: {\"_id.k0\": \"SP\"}}"],
        ),
        (
            "SELECT LOWER(uf) AS sigla FROM t GROUP BY uf HAVING uf = 'SP'",
            &["{$match: {\"_id.k0\": \"SP\"}}"],
        ),
        (
            "SELECT LOWER(cliente.uf) AS cliente FROM t GROUP BY cliente HAVING cliente.uf = 'SP'",
            &["{$match: {\"_id.k0.uf\": \"SP\"}}"],
        ),
    ]);
}

/// What comes after the groups has the column for such a name, and not the key.
#[test]
fn the_rest_reads_a_name_that_may_be_a_column_as_the_column() {
    let select = "a, a * 2 AS b FROM t GROUP BY a, b";
    let twice = "{$multiply: [\"$_id.k0\", 2]}";
    let column = format!("{{$project: {{_id: 0, a: \"$_id.k0\", b: {twice}}}}}");
    for (sql, parts) in [
        (format!("SELECT {select}"), vec![column.clone()]),
        (
            format!("SELECT {select} ORDER BY b"),
            vec![format!("k0: {twice}}}"), column.clone()],
        ),
        (
            format!("SELECT {select} ORDER BY ABS(b)"),
            vec![format!("vars: {{v0: {twice}}}"), column],
        ),
        (
            format!("SELECT DISTINCT {select} ORDER BY b"),
            vec![
                format!("k1: {{$ifNull: [{twice}, null]}}"),
                "{$sort: {\"_id.k1\": 1}}".into(),
            ],
        ),
    ] {
        let parts: Vec<_> = parts.iter().map(String::as_str).collect();
        check(&[(&sql, &parts)]);
    }
}

#[test]
fn no_name_of_a_person_is_a_name_of_the_translation() {
    let js = stages(
        "SELECT a0 AS _id, a1 AS a0, SUM(k0) AS k0, MAX(_id) AS a1, COUNT(*) AS r, \
         MIN(d) AS \"1\", MIN(a0) AS \"ação\", MIN(r) AS \"__proto__\" FROM t GROUP BY a0, a1 \
         ORDER BY _id, a0, k0",
    );
    assert!(
        js.contains("_id: {k0: {$ifNull: [\"$a0\", null]}, k1: {$ifNull: [\"$a1\", null]}}"),
        "{js}"
    );
    assert!(
        js.contains("a0: {$sum: \"$k0\"}, a1: {$max: \"$_id\"}, a2: {$sum: 1}"),
        "{js}"
    );
    assert!(
        js.contains("{$sort: {\"_id.k0\": 1, \"_id.k1\": 1, a0: 1}}"),
        "{js}"
    );
    assert!(
        js.contains(
            "{$project: {_id: \"$_id.k0\", a0: \"$_id.k1\", k0: \"$a0\", a1: 1, r: \"$a2\", \
             \"1\": \"$a3\", \"ação\": \"$a4\", [\"__proto__\"]: \"$a5\"}}"
        ),
        "{js}"
    );
    let js = stages("SELECT DISTINCT a AS k0, b AS _id FROM t ORDER BY k0, _id");
    assert!(
        js.contains("{$sort: {\"_id.k0\": 1, \"_id.k1\": 1}}"),
        "{js}"
    );
    assert!(
        js.contains("{$project: {k0: \"$_id.k0\", _id: \"$_id.k1\"}}"),
        "{js}"
    );
}

/// With no wrap around the documents, which would hold them all in memory.
#[test]
fn an_order_by_a_key_or_an_aggregate_is_by_a_field() {
    for (sql, sort) in [
        (
            "SELECT uf, COUNT(*) FROM t GROUP BY uf ORDER BY COUNT(*) DESC, uf",
            "{a0: -1, \"_id.k0\": 1}",
        ),
        (
            "SELECT uf, COUNT(*) AS n FROM t GROUP BY uf ORDER BY n DESC, 1",
            "{a0: -1, \"_id.k0\": 1}",
        ),
        ("SELECT uf FROM t GROUP BY uf ORDER BY MAX(a)", "{a0: 1}"),
        (
            "SELECT YEAR(d) FROM t GROUP BY YEAR(d) ORDER BY YEAR(d)",
            "{\"_id.k0\": 1}",
        ),
        // The name of a column is a field inside an aggregate, and is the column out of it.
        (
            "SELECT SUM(a) + 1 AS a FROM t GROUP BY b ORDER BY SUM(a)",
            "{a0: 1}",
        ),
        (
            "SELECT cliente AS x FROM t GROUP BY cliente ORDER BY x.nome",
            "{\"_id.k0.nome\": 1}",
        ),
        // The expression of a column, or of a key, is that one.
        (
            "SELECT -a AS a FROM t GROUP BY -a ORDER BY -a",
            "{\"_id.k0\": 1}",
        ),
        (
            "SELECT DISTINCT -a AS a FROM t ORDER BY -a",
            "{\"_id.k0\": 1}",
        ),
        (
            "SELECT DISTINCT LOWER(a) AS b, a AS c FROM t ORDER BY 2, LOWER(a)",
            "{\"_id.k1\": 1, \"_id.k0\": 1}",
        ),
        (
            "SELECT DISTINCT uf, COUNT(*) FROM t GROUP BY uf ORDER BY COUNT(*)",
            "{\"_id.k1\": 1}",
        ),
    ] {
        check(&[(sql, &[&format!("{{$sort: {sort}}}")])]);
    }
    check(&[
        (
            "SELECT uf, COUNT(*) AS n FROM t GROUP BY uf ORDER BY n * 2, uf",
            &["{$replaceWith: {d: \"$$ROOT\", k0: {$multiply: [\"$a0\", 2]}, k1: \"$_id.k0\"}}"],
        ),
        (
            "SELECT DISTINCT a FROM t ORDER BY LENGTH(a)",
            &["{$replaceWith: {d: \"$$ROOT\", k0: {$cond: [{$gt: [\"$_id.k0\", null]}, {$strLenCP: \"$_id.k0\"}, null]}}}"],
        ),
        // A value is a position, also when a column is that value.
        ("SELECT a, 1 AS x FROM t ORDER BY 1", &["{$sort: {a: 1}}"]),
        // The same without groups: the order is by `-a`, and not by its opposite.
        ("SELECT -a AS a FROM t ORDER BY -a", &["k0: {$multiply: [\"$a\", -1]}}"]),
    ]);
}

#[test]
fn without_a_group_by_there_is_one_row() {
    check(&[
        (
            "SELECT COUNT(*) AS n, MAX(a) AS m, SUM(a) AS s, COUNT(DISTINCT a) AS d, AVG(a) AS v, \
             MIN(a) AS i FROM t WHERE a = 1",
            &["[\n  {$match: {a: 1}},\n  {$group: {_id: null, a0:",
              "{$set: {a3: {$size: \"$a3\"}}},\n  {$facet: {r: [{$limit: 1}]}},\n  \
               {$replaceWith: {$ifNull: [{$first: \"$r\"}, \
               {a0: 0, a1: null, a2: 0, a3: 0, a4: null, a5: null}]}},\n  {$project:"],
        ),
        (
            "SELECT 1 AS x FROM t HAVING COUNT(*) = 0 ORDER BY MAX(a) LIMIT 1",
            &["{a0: 0, a1: null}]}},\n  {$match: {a0: 0}},\n  {$sort: {a1: 1}},\n  {$limit: 1},\n  \
               {$project: {_id: 0, x: {$literal: 1}}}\n]"],
        ),
        ("SELECT 1 AS x FROM t HAVING 1 = 1", &["{$group: {_id: null}}", "{$ifNull: [{$first: \"$r\"}, {}]}"]),
        // Nothing is read for no rows, and the row there would be is left out.
        (
            "SELECT COUNT(*) AS n FROM t WHERE a = 1 LIMIT 0",
            &["[\n  {$match: {_id: {$in: []}}},\n  {$match: {a: 1}},\n  {$group:",
              "{$match: {_id: {$in: []}}},\n  {$project:"],
        ),
        ("SELECT DISTINCT uf FROM t LIMIT 0", &["[\n  {$match: {_id: {$in: []}}},\n  {$group:"]),
        ("SELECT uf FROM t GROUP BY uf LIMIT 0", &["[\n  {$match: {_id: {$in: []}}},\n  {$group:"]),
    ]);
    let js = stages("SELECT COUNT(*) FROM t GROUP BY a");
    assert!(!js.contains("$facet"), "{js}");
}

/// `single_row` is for the notes: a row that says nothing was found.
#[test]
fn a_single_row_comes_whatever_the_documents_are() {
    for sql in [
        "SELECT COUNT(*) FROM t",
        "SELECT MAX(a) FROM t WHERE b = 1 ORDER BY 1 LIMIT 5 OFFSET 0",
        "SELECT DISTINCT COUNT(*) FROM t",
        "SELECT 'x' AS k, COUNT(*) FROM t",
        "SELECT 1 FROM t ORDER BY COUNT(*)",
    ] {
        assert!(read(sql).single_row, "{sql}");
    }
    for sql in [
        "SELECT COUNT(*) FROM t GROUP BY a",
        "SELECT DISTINCT a FROM t",
        "SELECT a FROM t LIMIT 1",
        "SELECT COUNT(*) FROM t HAVING COUNT(*) > 0",
        "SELECT COUNT(*) FROM t LIMIT 0",
        "SELECT COUNT(*) FROM t OFFSET 1",
    ] {
        assert!(!read(sql).single_row, "{sql}");
    }
}

#[test]
fn what_a_select_with_groups_may_not_have() {
    use SqlErrorKind::{
        AggregateInGroupBy, AggregateInWhere, AllWithGroup, ArrayIndex, ColumnInHaving,
        ColumnOrField, DistinctAggregate, DistinctAll, DistinctOrder, NestedAggregate, NoGroup,
        NoOrder, NotANumber, NotGrouped, Qualifier, QuotedInHaving,
    };
    type Refusal = fn(String) -> SqlErrorKind;
    let of = |what: Refusal, part: &str| what(part.into());
    // `^` is where the refusal is.
    for (sql, what) in [
        ("SELECT ^nome, COUNT(*) FROM t", of(NotGrouped, "nome")),
        (
            "SELECT uf, ^cliente.nome FROM t GROUP BY uf",
            of(NotGrouped, "cliente.nome"),
        ),
        (
            "SELECT uf, LOWER(^nome) AS n FROM t GROUP BY uf",
            of(NotGrouped, "nome"),
        ),
        (
            "SELECT LOWER(^uf) FROM t GROUP BY UPPER(uf)",
            of(NotGrouped, "uf"),
        ),
        (
            "SELECT ^c + a + b FROM t GROUP BY a + b",
            of(NotGrouped, "c"),
        ),
        (
            "SELECT ^cliente FROM t GROUP BY cliente.uf",
            of(NotGrouped, "cliente"),
        ),
        ("SELECT ^a FROM t HAVING a > 5", of(NotGrouped, "a")),
        ("SELECT ^a FROM t ORDER BY COUNT(*)", of(NotGrouped, "a")),
        (
            "SELECT uf FROM t GROUP BY uf HAVING ^nome = 'x'",
            of(NotGrouped, "nome"),
        ),
        (
            "SELECT uf FROM t GROUP BY uf ORDER BY ^nome",
            of(NotGrouped, "nome"),
        ),
        (
            "SELECT uf FROM t GROUP BY uf ORDER BY LOWER(^nome)",
            of(NotGrouped, "nome"),
        ),
        (
            "SELECT cliente.nome AS cliente FROM t GROUP BY cliente.nome ORDER BY ^cliente.uf",
            of(NotGrouped, "cliente.uf"),
        ),
        (
            "SELECT ^a + uf AS uf FROM t GROUP BY uf",
            of(NotGrouped, "a"),
        ),
        (
            "SELECT DISTINCT uf FROM t GROUP BY uf ORDER BY ^nome",
            of(NotGrouped, "nome"),
        ),
        (
            "SELECT uf, COUNT(*) AS n FROM t GROUP BY uf HAVING ^n > 5",
            ColumnInHaving("n".into(), "t.n".into()),
        ),
        (
            "SELECT uf, COUNT(*) AS \"n x\" FROM t GROUP BY uf HAVING ^\"n x\" > 5",
            ColumnInHaving("\"n x\"".into(), "t.\"n x\"".into()),
        ),
        (
            "SELECT * FROM t WHERE ^COUNT(*) > 5",
            of(AggregateInWhere, "COUNT(*)"),
        ),
        (
            "SELECT uf FROM t WHERE a = 1 AND 1 + ^SUM(a) > 5 GROUP BY uf",
            of(AggregateInWhere, "SUM(a)"),
        ),
        (
            "SELECT uf FROM t GROUP BY uf, ^COUNT(*)",
            of(AggregateInGroupBy, "COUNT(*)"),
        ),
        (
            "SELECT uf, SUM(a) FROM t GROUP BY uf, ^2",
            of(AggregateInGroupBy, "SUM(a)"),
        ),
        (
            "SELECT uf, 1 + COUNT(*) AS n FROM t GROUP BY uf, ^n",
            of(AggregateInGroupBy, "1 + COUNT(*)"),
        ),
        (
            "SELECT SUM(^COUNT(*)) FROM t",
            of(NestedAggregate, "COUNT(*)"),
        ),
        (
            "SELECT uf FROM t GROUP BY uf HAVING MAX(1 + ^SUM(a)) > 1",
            of(NestedAggregate, "SUM(a)"),
        ),
        // The one inside, before what is around it.
        (
            "SELECT SUM(^MAX(LOWER(uf))) FROM t",
            of(NestedAggregate, "MAX(LOWER(uf))"),
        ),
        (
            "SELECT AVG(LOWER(^MIN(uf))) FROM t",
            of(NestedAggregate, "MIN(uf)"),
        ),
        ("SELECT SUM(^LOWER(a)) FROM t", of(NotANumber, "LOWER(a)")),
        // Each one could be the field, and not both.
        (
            "SELECT b AS x, b AS c, COUNT(*) FROM t GROUP BY c, ^x",
            ColumnOrField("x".into(), "t.x".into()),
        ),
        (
            "SELECT -a AS \"x y\", b, -a AS z FROM app.t p GROUP BY z, b, ^\"x y\"",
            ColumnOrField("\"x y\"".into(), "p.\"x y\"".into()),
        ),
        (
            "SELECT b AS x, b AS c FROM \"a'b\" GROUP BY c, ^x",
            ColumnOrField("x".into(), "\"a'b\".x".into()),
        ),
        // A text between the quotes of a name.
        (
            "SELECT uf FROM t GROUP BY uf HAVING uf = ^\"SP\"",
            of(QuotedInHaving, "\"SP\""),
        ),
        (
            "SELECT uf FROM t GROUP BY uf HAVING LOWER(^\"d'x\") = uf",
            of(QuotedInHaving, "\"d'x\""),
        ),
        (
            "SELECT ^\"SP\" FROM t GROUP BY uf",
            of(NotGrouped, "\"SP\""),
        ),
        ("SELECT AVG(^DATE(a)) FROM t", of(NotANumber, "DATE(a)")),
        (
            "SELECT SUM(^CASE WHEN a > 5 THEN TRUE END) FROM t",
            of(NotANumber, "CASE WHEN a > 5 THEN TRUE END"),
        ),
        ("SELECT ^* FROM t GROUP BY uf", of(AllWithGroup, "*")),
        (
            "SELECT uf, ^p.* FROM t p GROUP BY uf",
            of(AllWithGroup, "p.*"),
        ),
        ("SELECT ^*, COUNT(*) FROM t", of(AllWithGroup, "*")),
        ("SELECT ^* FROM t ORDER BY COUNT(*)", of(AllWithGroup, "*")),
        ("SELECT uf FROM t GROUP BY ^2", of(NoGroup, "2")),
        ("SELECT uf FROM t GROUP BY ^0", of(NoGroup, "0")),
        ("SELECT uf FROM t GROUP BY uf, ^'x'", of(NoGroup, "'x'")),
        ("SELECT COUNT(*) FROM t GROUP BY ^NULL", of(NoGroup, "NULL")),
        ("SELECT uf FROM t GROUP BY uf ORDER BY ^2", of(NoOrder, "2")),
        (
            "SELECT DISTINCT uf FROM t ORDER BY ^nome",
            of(DistinctOrder, "nome"),
        ),
        (
            "SELECT DISTINCT LOWER(uf) AS x FROM t ORDER BY ^uf",
            of(DistinctOrder, "uf"),
        ),
        (
            "SELECT DISTINCT uf FROM t GROUP BY uf ORDER BY ^COUNT(*)",
            of(DistinctOrder, "COUNT(*)"),
        ),
        (
            "SELECT DISTINCT uf FROM t GROUP BY uf, nome ORDER BY ^nome",
            of(DistinctOrder, "nome"),
        ),
        ("SELECT DISTINCT ^* FROM t", of(DistinctAll, "*")),
        (
            "SELECT ^SUM(DISTINCT a) FROM t",
            of(DistinctAggregate, "SUM(DISTINCT a)"),
        ),
        (
            "SELECT COUNT(*) FROM t GROUP BY ^a.\"0\"",
            of(ArrayIndex, "a.0"),
        ),
        (
            "SELECT SUM(^P.a) FROM t p",
            Qualifier("P".into(), "p".into()),
        ),
        (
            "SELECT COUNT(*) FROM t p GROUP BY LOWER(^P.a)",
            Qualifier("P".into(), "p".into()),
        ),
    ] {
        let at = sql.find('^').unwrap();
        let sql = sql.replace('^', "");
        assert_eq!(refusal(&sql), (what, &sql[at..]), "{sql}");
    }
}

/// Each part is looked for among the keys, and there may be many of both.
#[test]
fn a_long_select_with_groups_takes_no_longer() {
    let many = |of: fn(usize) -> String| (0..3_000).map(of).collect::<Vec<_>>().join(", ");
    let start = std::time::Instant::now();
    let sql = format!(
        "SELECT {} FROM t GROUP BY {} HAVING k IN ({})",
        many(|n| format!("SUM(a{n}) + LOWER(k{n}) AS c{n}")),
        many(|n| format!("LOWER(k{n})")) + ", k",
        many(|n| format!("k || 'x{n}'")),
    );
    read(&sql);
    // Names that may be a field or a column, half of them each.
    read(&format!(
        "SELECT {}, {} FROM t GROUP BY {} ORDER BY {}",
        many(|n| format!("-a{n} AS x{n}")),
        many(|n| format!("-a{n} * 2 AS y{n}")),
        many(|n| format!("x{n}, y{n}")),
        many(|n| format!("ABS(-a{n} * 2)")),
    ));
    let took = start.elapsed();
    assert!(took < std::time::Duration::from_secs(5), "{took:?}");
}
