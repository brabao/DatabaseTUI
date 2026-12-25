//! Tests of whole statements: their stages, their columns, what is refused and
//! the notes.

use super::*;
use crate::i18n::{trf, Msg};

pub(in crate::mongo::sql) fn read(sql: &str) -> Translation {
    translate(sql).unwrap_or_else(|e| panic!("{sql}: {}", e.message()))
}

/// What refuses `sql`, and the text from there on.
pub(in crate::mongo::sql) fn refusal(sql: &str) -> (SqlErrorKind, &str) {
    match translate(sql) {
        Err(e) => (e.what, &sql[e.at..]),
        Ok(t) => panic!("{sql}: {}", t.js),
    }
}

/// Each `SELECT` with its columns and its JavaScript, to read as a person would.
#[test]
fn what_a_select_becomes() {
    let selects = [
        "SELECT * FROM pedidos",
        "SELECT * FROM app.logs",
        "SELECT * FROM \"meus pedidos\"",
        // Columns.
        "SELECT a, b.c AS d FROM t",
        "SELECT _id, a FROM t",
        "SELECT _id AS id FROM t",
        "SELECT p.a, p.b.c FROM t p",
        "SELECT *, a + 1 AS b FROM t",
        "SELECT p.*, LOWER(nome) AS nome, 0 AS zero FROM x p",
        "SELECT 1, 0 AS zero, TRUE AS sim, 'x' AS x, '$x' AS y, NULL AS n FROM t",
        "SELECT a AS \"10\", b AS \"2\" FROM t",
        "SELECT LOWER( nome ), a  +\n 1 FROM t",
        "SELECT CASE WHEN total > 100 THEN 'alto' ELSE 'baixo' END AS faixa FROM t",
        // Conditions.
        "SELECT * FROM t WHERE uf = 'SP' AND total >= 100 ORDER BY criado_em DESC LIMIT 20",
        "SELECT nome FROM t WHERE uf IN ('SP', 'RJ') AND nome LIKE 'A%' AND apagado IS NULL",
        "SELECT * FROM t WHERE criado_em >= NOW() - INTERVAL '7 days'",
        "SELECT * FROM t WHERE pago_em > criado_em + INTERVAL '30 days' AND NOT cancelado = TRUE",
        // Order.
        "SELECT a FROM t ORDER BY b DESC, c.d",
        "SELECT a AS x FROM t ORDER BY x",
        "SELECT a, b FROM t ORDER BY 2 DESC, 1",
        "SELECT a AS b, b AS c FROM t ORDER BY b",
        "SELECT a FROM t ORDER BY a DESC, a, t.a",
        "SELECT k0, LOWER(nome) AS nome FROM t ORDER BY nome, k0",
        "SELECT a FROM t ORDER BY a + b",
        "SELECT a + b AS soma FROM t ORDER BY soma * 2, soma",
        // Pages.
        "SELECT * FROM t LIMIT 0",
        "SELECT * FROM t OFFSET 20",
        "SELECT * FROM t OFFSET 0",
        "SELECT * FROM t LIMIT 5, 10",
        "SELECT a FROM t WHERE a = 1 ORDER BY a LIMIT 10 OFFSET 20",
    ];
    let mut all = String::new();
    for sql in selects {
        let Translation {
            js,
            columns,
            notes,
            notes_with_rows,
            single_row,
            nothing,
        } = read(sql);
        assert!(notes.is_empty() && !single_row, "{sql}: {notes:?}");
        assert!(notes_with_rows.is_empty(), "{sql}: {notes_with_rows:?}");
        assert!(nothing.is_empty(), "{sql}: {nothing:?}");
        let columns = columns.map_or("*".into(), |names| names.join(" | "));
        all.push_str(&format!("{sql}\n-- {columns}\n{js}\n\n"));
    }
    insta::assert_snapshot!(all);
}

#[test]
fn the_columns_are_in_the_order_of_the_select() {
    let columns = |sql| read(sql).columns;
    let names = |names: &[&str]| Some(names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
    assert_eq!(
        columns("SELECT b, a.c, a.c AS \"2\", 1, _id FROM t"),
        names(&["b", "c", "2", "1", "_id"])
    );
    assert_eq!(columns("SELECT * FROM t"), None);
    assert_eq!(columns("SELECT *, 1 AS a FROM t"), None);
    assert_eq!(columns("SELECT t.* FROM t"), None);
}

/// A whole-number key goes first in an object, whatever the order: with two keys,
/// the sort would change.
#[test]
fn no_sort_has_a_key_that_is_a_number() {
    let sorted = "SELECT a AS \"2\", b AS \"1\" FROM t ORDER BY \"2\", \"1\"";
    assert!(read(sorted).js.contains("{$sort: {a: 1, b: 1}}"));
    let expression = "SELECT a + 1 AS \"2\", b AS \"1\" FROM t ORDER BY \"2\", \"1\"";
    assert!(read(expression).js.contains("{$sort: {k0: 1, k1: 1}}"));
    // As a field, it is refused: even one inside another, which is a position.
    for (sql, at) in [
        ("SELECT * FROM t ORDER BY \"2\", \"1\"", "\"2\", \"1\""),
        ("SELECT * FROM t ORDER BY a.\"1\"", "a.\"1\""),
        ("SELECT a.\"0\" FROM t", "a.\"0\" FROM t"),
        (
            "SELECT LOWER(a.\"0\".b) AS k FROM t",
            "a.\"0\".b) AS k FROM t",
        ),
        ("SELECT * FROM t WHERE a.\"0\" = 1", "a.\"0\" = 1"),
        ("SELECT * FROM t WHERE a.\"0\" IS NULL", "a.\"0\" IS NULL"),
        ("SELECT * FROM t WHERE 1 IN (b, a.\"0\")", "a.\"0\")"),
        ("SELECT * FROM t WHERE a.\"0\" LIKE 'x'", "a.\"0\" LIKE 'x'"),
    ] {
        let (what, rest) = refusal(sql);
        assert!(
            matches!(what, SqlErrorKind::ArrayIndex(_)),
            "{sql}: {what:?}"
        );
        assert_eq!(rest, at, "{sql}");
    }
}

#[test]
fn what_has_no_safe_translation_is_refused_with_its_place() {
    use SqlErrorKind::{DuplicateColumn, NoOrder, Qualifier, SecondAll, SubstringStart};
    let two = |a: &str, b: &str| Qualifier(a.into(), b.into());
    for (sql, what, at) in [
        (
            "SELECT a, b.a FROM t",
            DuplicateColumn("a".into()),
            "b.a FROM t",
        ),
        (
            "SELECT a, b AS a FROM t",
            DuplicateColumn("a".into()),
            "b AS a FROM t",
        ),
        // The same name, whatever they were written with.
        (
            "SELECT LOWER(p.nome), LOWER(cliente.nome) FROM t p",
            DuplicateColumn("LOWER(nome)".into()),
            "LOWER(cliente.nome) FROM t p",
        ),
        (
            "SELECT total * 1.5, total*2, p.total * 1.5 FROM t p",
            DuplicateColumn("total * 1_5".into()),
            "p.total * 1.5 FROM t p",
        ),
        ("SELECT *, * FROM t", SecondAll("*".into()), "* FROM t"),
        ("SELECT t.*, * FROM t", SecondAll("*".into()), "* FROM t"),
        ("SELECT x.* FROM t", two("x", "t"), "x.* FROM t"),
        // As a field these would find nothing and say nothing.
        ("SELECT P.a FROM t p", two("P", "p"), "P.a FROM t p"),
        (
            "SELECT * FROM pedidos p WHERE pedidos.a = 1",
            two("pedidos", "p"),
            "pedidos.a = 1",
        ),
        ("SELECT a FROM t ORDER BY 2", NoOrder("2".into()), "2"),
        ("SELECT a FROM t ORDER BY 0", NoOrder("0".into()), "0"),
        ("SELECT * FROM t ORDER BY 1", NoOrder("1".into()), "1"),
        ("SELECT a FROM t ORDER BY 'a'", NoOrder("'a'".into()), "'a'"),
        (
            "SELECT a FROM t ORDER BY NULL",
            NoOrder("NULL".into()),
            "NULL",
        ),
        (
            "SELECT a FROM t WHERE SUBSTRING(a, 0) = 'x'",
            SubstringStart("0".into()),
            "0) = 'x'",
        ),
    ] {
        assert_eq!(refusal(sql), (what, at), "{sql}");
    }
}

/// The names of §5.1 of the spec: none of them becomes an operator.
#[test]
fn no_name_is_an_operator() {
    for sql in [
        "SELECT * FROM t WHERE \"$expr\" = 5",
        "SELECT * FROM t WHERE \"$comment\" = 'x'",
        "SELECT a AS \"$b\" FROM t",
        "SELECT a AS \"b.c\" FROM t",
        "SELECT a + 1 AS \"1.5\" FROM t",
        "SELECT \"\" FROM t",
        "SELECT * FROM t ORDER BY \"$natural\"",
    ] {
        assert!(translate(sql).is_err(), "{sql}");
    }
    let sql = "SELECT \"__proto__\" FROM t ORDER BY \"__proto__\"";
    let js = read(sql).js;
    assert!(js.contains("{$sort: {[\"__proto__\"]: 1}}"), "{js}");
}

/// A column with no alias has a name that a document can have.
#[test]
fn an_expression_needs_no_alias() {
    for (column, name) in [
        ("p.a.b", "b"),
        ("(p.a)", "a"),
        ("LOWER(p.nome)", "LOWER(nome)"),
        ("ROUND(p.itens.total) - (p.x)", "ROUND(total) - (x)"),
        ("p . a + a", "a + a"),
        ("LOWER(p.\"Nome do cliente\")", "LOWER(Nome do cliente)"),
        ("LOWER(`Nome`)", "LOWER(Nome)"),
        ("total * 1.1", "total * 1_1"),
        ("1.5", "1_5"),
        ("'a.b'", "'a_b'"),
        ("'R$ 1.5'", "'R$ 1_5'"),
        ("'$a'", "'$a'"),
        ("'a\0b'", "'a_b'"),
        ("a  +\n 1", "a + 1"),
        ("a + /* 1.0 */ 1", "a + 1"),
        (
            "CASE WHEN p.a > 1.5 THEN p.b ELSE 'x.y' END",
            "CASE WHEN a > 1_5 THEN b ELSE 'x_y' END",
        ),
        ("DATE '2026-01-31'", "DATE '2026-01-31'"),
    ] {
        let sql = format!("SELECT {column} FROM t p");
        assert_eq!(read(&sql).columns, Some(vec![name.to_string()]), "{sql}");
    }
    // The order by the same expression, and by the name it has.
    let sorted = |by| read(&format!("SELECT p.a * 1.5 FROM t p ORDER BY {by}")).js;
    assert!(sorted("p.a * 1.5").contains("k0: {$multiply: [\"$a\", 1.5]}"));
    assert_eq!(sorted("\"a * 1_5\""), sorted("p.a * 1.5"));
}

/// `cliente.uf` is of the document, whatever the column `cliente` is: only a column that
/// is another field is one more name for what is inside it.
#[test]
fn a_path_in_an_order_is_of_the_document() {
    for (sql, sorted) in [
        (
            "SELECT LOWER(cliente.nome) AS cliente FROM t ORDER BY cliente.uf",
            "{$sort: {\"cliente.uf\": 1}}",
        ),
        (
            "SELECT cliente.nome AS cliente FROM t ORDER BY cliente.uf DESC",
            "{$sort: {\"cliente.uf\": -1}}",
        ),
        (
            "SELECT t.cliente FROM t ORDER BY cliente.uf",
            "{$sort: {\"cliente.uf\": 1}}",
        ),
        (
            "SELECT cliente AS x FROM t ORDER BY x.nome",
            "{$sort: {\"cliente.nome\": 1}}",
        ),
        (
            "SELECT LOWER(cliente.nome) AS cliente FROM t ORDER BY LOWER(cliente.uf)",
            "{d: \"$$ROOT\", k0: {$cond: [{$gt: [\"$cliente.uf\", null]}, \
             {$toLower: \"$cliente.uf\"}, null]}}",
        ),
        (
            "SELECT a + 1 AS a FROM t ORDER BY a * a.b",
            "k0: {$let: {vars: {v0: {$add: [\"$a\", 1]}}, in: {$multiply: [\"$$v0\", \"$a.b\"]}}}",
        ),
    ] {
        let js = read(sql).js;
        assert!(js.contains(sorted), "{sql}\n{js}");
    }
}

/// The expression of a column, written again inside another, is that column, and the names
/// in it are the ones it has there. With all the fields, groups and a `DISTINCT` too.
#[test]
fn the_expression_of_a_column_in_an_order_is_the_column() {
    let minus = "{$subtract: [\"$a\", \"$b\"]}";
    let abs = format!("k0: {{$abs: {minus}}}}}}}");
    for (sql, sorted) in [
        ("SELECT a - b AS a FROM t ORDER BY ABS(a - b)", abs.clone()),
        (
            "SELECT *, a - b AS a FROM t ORDER BY ABS(a - b)",
            abs.clone(),
        ),
        // However it is written, and at any level.
        (
            "SELECT p.a - p.b AS a FROM t p ORDER BY ABS( a-b ) DESC",
            abs.clone(),
        ),
        (
            "SELECT a - b AS a FROM t ORDER BY CASE WHEN a - b > 5 THEN 1 END",
            format!("k0: {{$cond: [{{$let: {{vars: {{v0: {minus}}}, in: "),
        ),
        // `a - b + a` is `(a - b) + a`, and `a * 2 * a` likewise.
        (
            "SELECT a - b AS x, c AS a FROM t ORDER BY a - b + 1",
            format!("k0: {{$add: [{minus}, 1]}}}}}}"),
        ),
        (
            "SELECT -a AS b, a * 2 AS a FROM t ORDER BY a * 2 * b * 3",
            "k0: {$let: {vars: {v0: {$multiply: [\"$a\", -1]}}, \
             in: {$multiply: [{$multiply: [\"$a\", 2]}, \"$$v0\", 3]}}}}}"
                .into(),
        ),
        // A name out of it is the column.
        (
            "SELECT -a AS a FROM t ORDER BY -a * a",
            "k0: {$let: {vars: {v0: {$multiply: [\"$a\", -1]}}, \
             in: {$multiply: [{$multiply: [\"$a\", -1]}, \"$$v0\"]}}}}}"
                .into(),
        ),
        // A path is an expression too: the column `cliente` is another field.
        (
            "SELECT cliente.nome AS n, x AS cliente FROM t ORDER BY cliente.nome",
            "{$sort: {\"cliente.nome\": 1}}".into(),
        ),
        (
            "SELECT -a AS a, COUNT(*) FROM t GROUP BY a ORDER BY ABS(-a)",
            "k0: {$abs: {$multiply: [\"$_id.k0\", -1]}}}}".into(),
        ),
        (
            "SELECT -a AS a, COUNT(*) FROM t GROUP BY -a ORDER BY ABS(-a)",
            "k0: {$abs: \"$_id.k0\"}}}".into(),
        ),
        (
            "SELECT SUM(a) + 1 AS a FROM t GROUP BY b ORDER BY ABS(SUM(a) + 1)",
            "k0: {$abs: {$add: [\"$a0\", 1]}}}}".into(),
        ),
        (
            "SELECT DISTINCT -a AS a FROM t ORDER BY ABS(-a)",
            "k0: {$abs: \"$_id.k0\"}}}".into(),
        ),
        (
            "SELECT DISTINCT -a AS a, COUNT(*) AS n FROM t GROUP BY a ORDER BY ABS(-a)",
            "k0: {$abs: \"$_id.k0\"}}}".into(),
        ),
    ] {
        let js = read(sql).js;
        assert!(js.contains(&sorted), "{sql}\n{sorted}\n{js}");
    }
}

fn notes(sql: &str) -> Vec<Note> {
    read(sql).notes
}

#[test]
fn a_text_like_an_id_has_a_note() {
    let id = "64b7c0ffee64b7c0ffee64b7";
    let of = |field: &str| {
        vec![Note::TextForObjectId {
            field: field.into(),
        }]
    };
    let found = |c: &str| notes(&format!("SELECT * FROM t WHERE {c}"));
    assert_eq!(found(&format!("_id = '{id}'")), of("_id"));
    assert_eq!(found(&format!("'{id}' = _id")), of("_id"));
    assert_eq!(
        found(&format!("cliente_id IN ('x', '{id}', '{id}')")),
        of("cliente_id")
    );
    assert_eq!(found(&format!("t.a.b_id <> '{id}'")), of("t.a.b_id"));
    assert_eq!(found(&format!("NOT (a = 1 OR _id = '{id}')")), of("_id"));
    // Not 24 digits, a field that is no id, and what is one already.
    assert_eq!(found(&format!("_id = '{}'", &id[1..])), []);
    assert_eq!(found(&format!("_id = '{}g'", &id[1..])), []);
    assert_eq!(found(&format!("codigo = '{id}'")), []);
    assert_eq!(found(&format!("_id = ObjectId('{id}')")), []);
}

#[test]
fn a_text_like_a_date_has_a_note() {
    let of = |field: &str| {
        vec![Note::TextForDate {
            field: field.into(),
        }]
    };
    let found = |c: &str| notes(&format!("SELECT * FROM t WHERE {c}"));
    assert_eq!(found("criado_em >= '2026-01-01'"), of("criado_em"));
    assert_eq!(found("criado_em >= '2026-01-01 10:30:00'"), of("criado_em"));
    assert_eq!(
        found("criado_em >= '2026-01-01T10:30:00Z'"),
        of("criado_em")
    );
    assert_eq!(
        found("criado_em BETWEEN '2026-01-01' AND '2026-01-31'"),
        of("criado_em")
    );
    assert_eq!(found("DATE(a) = '2026-01-01'"), of("DATE(a)"));
    assert_eq!(found("criado_em >= '2026'"), []);
    assert_eq!(found("criado_em >= 'ontem'"), []);
    assert_eq!(found("criado_em >= DATE '2026-01-01'"), []);
    assert_eq!(found("LOWER(a) = '2026-01-01'"), []);
}

#[test]
fn an_alias_and_a_quoted_name_have_a_note() {
    let alias = |alias: &str| Note::AliasInWhere {
        alias: alias.into(),
    };
    assert_eq!(
        notes("SELECT a + 1 AS soma FROM t WHERE soma > 2 AND soma < 5"),
        [alias("soma")]
    );
    assert_eq!(
        notes("SELECT a AS b FROM t WHERE LOWER(b.c) = 'x'"),
        [alias("b")]
    );
    // In an aggregate too, wherever it is.
    for sql in [
        "SELECT uf AS e, COUNT(*) FROM t GROUP BY uf HAVING MAX(e) = 'SP'",
        "SELECT uf AS e, COUNT(*) FROM t GROUP BY uf HAVING NOT (1 + MAX(LOWER(e)) = 2)",
        "SELECT uf AS e, MAX(e) AS m FROM t WHERE a = 1 GROUP BY uf",
        "SELECT uf AS e FROM t GROUP BY uf ORDER BY COUNT(e)",
        "SELECT cliente AS e FROM t GROUP BY cliente HAVING MAX(e.uf) = 'SP'",
    ] {
        assert_eq!(notes(sql), [alias("e")], "{sql}");
    }
    // Not when the column is of that field, which is then there, nor when it is qualified.
    for sql in [
        "SELECT SUM(total) AS total FROM t HAVING SUM(total) > 5",
        "SELECT ROUND(AVG(a), 2) AS a FROM t GROUP BY b HAVING MAX(a) > 5",
        "SELECT uf AS e FROM t GROUP BY uf HAVING MAX(t.e) = 'SP'",
        "SELECT uf AS e FROM t GROUP BY uf ORDER BY e",
    ] {
        assert_eq!(notes(sql), [], "{sql}");
    }
    // The same field, a qualified one and an order.
    assert_eq!(notes("SELECT a AS a FROM t WHERE a = 1"), []);
    assert_eq!(notes("SELECT a AS b FROM t WHERE t.b = 1"), []);
    assert_eq!(notes("SELECT a AS b FROM t WHERE a = 1 ORDER BY b"), []);
    let quoted = |name: &str| Note::QuotedName { name: name.into() };
    let found = |c: &str| notes(&format!("SELECT * FROM t WHERE {c}"));
    assert_eq!(found("uf = \"SP\""), [quoted("SP")]);
    assert_eq!(
        found("uf IN (\"SP\", \"RJ\", 'MG')"),
        [quoted("SP"), quoted("RJ")]
    );
    assert_eq!(
        found("LOWER(\"UF\") = 'sp' AND `uf` = 'SP' AND t.\"uf\" = 'SP'"),
        []
    );
}

/// The catalogs of other databases are collections here, which are not there.
#[test]
fn a_catalog_of_another_database_has_a_note() {
    let catalog = |name: &str| Note::Catalog { name: name.into() };
    for (sql, name) in [
        (
            "SELECT * FROM information_schema.tables WHERE a = 'x'",
            "information_schema.tables",
        ),
        (
            "SELECT tablename FROM PG_CATALOG.pg_tables",
            "PG_CATALOG.pg_tables",
        ),
        (
            "SELECT t.a FROM t JOIN pg_catalog.pg_class c ON c.a = t.a",
            "pg_catalog.pg_class",
        ),
    ] {
        assert_eq!(notes(sql), [catalog(name)], "{sql}");
        // The collection may be there.
        assert_eq!(read(sql).notes_with_rows, [], "{sql}");
    }
    assert_eq!(notes("SELECT * FROM information_schemas"), []);
}

/// `"SP"` is a mistake where a field is compared with it, and a field where a value is.
#[test]
fn a_quoted_name_compared_with_a_value_has_no_note() {
    let found = |c: &str| notes(&format!("SELECT * FROM t WHERE {c}"));
    let quoted = |name: &str| Note::QuotedName { name: name.into() };
    for right in [
        "\"status\" = 'pago' AND _id = 99",
        "10 < \"Preço\"",
        "\"criado em\" > NOW() - INTERVAL '7 days'",
        "\"status\" BETWEEN 1 AND 5",
        "\"status\" IN ('a', 'b')",
        "5 IN (\"a\", \"b\")",
    ] {
        assert_eq!(found(right), [], "{right}");
    }
    assert_eq!(found("LOWER(uf) = \"sp\""), [quoted("sp")]);
    assert_eq!(
        found("uf BETWEEN \"A\" AND \"C\""),
        [quoted("A"), quoted("C")]
    );
    // What to write instead is a text of SQL.
    let note = Note::QuotedName {
        name: "d'água \"boa\"".into(),
    };
    let said = note.message();
    assert!(said.contains("'d''água \"boa\"'"), "{said}");
    assert!(said.contains("\"d'água \"\"boa\"\"\""), "{said}");
}

/// A row found proves that the parts of an `AND` were read as they were meant. Anywhere else,
/// the rows may be wrong ones, and the note goes with them.
#[test]
fn a_note_goes_with_rows_when_they_prove_nothing() {
    let date = |field: &str| Note::TextForDate {
        field: field.into(),
    };
    let quoted = |name: &str| Note::QuotedName { name: name.into() };
    let day = "'2026-06-01'";
    let case = format!("CASE WHEN d >= {day} THEN 'novo' ELSE 'velho' END");
    for (sql, note) in [
        (
            "SELECT a FROM t WHERE s = 'x' OR s = \"y\"".into(),
            quoted("y"),
        ),
        (
            "SELECT a FROM t WHERE s IN ('x', \"y\")".into(),
            quoted("y"),
        ),
        ("SELECT a FROM t WHERE NOT s = \"y\"".into(), quoted("y")),
        ("SELECT a FROM t WHERE s NOT IN (\"y\")".into(), quoted("y")),
        // The rows found for "different" may be there because it was misread.
        ("SELECT a FROM t WHERE s <> \"y\"".into(), quoted("y")),
        (
            "SELECT a FROM t WHERE a = 1 AND \"y\" != s".into(),
            quoted("y"),
        ),
        (
            format!("SELECT a FROM t WHERE a = 1 AND d <> {day}"),
            date("d"),
        ),
        (format!("SELECT a FROM t WHERE {day} != d"), date("d")),
        (
            format!("SELECT a.k FROM a JOIN b ON a.x = b.x AND b.d <> {day}"),
            date("b.d"),
        ),
        (
            format!("SELECT a FROM t WHERE a = 1 AND (b = 2 OR d < {day})"),
            date("d"),
        ),
        (
            format!("SELECT a FROM t WHERE d IN ({day}, NOW())"),
            date("d"),
        ),
        (format!("SELECT a FROM t WHERE {case} = 'novo'"), date("d")),
        (
            "SELECT SUM(CASE WHEN s = \"y\" THEN b ELSE 0 END) AS a FROM t".into(),
            quoted("y"),
        ),
        (
            "SELECT CASE s WHEN 'x' THEN 1 WHEN \"y\" THEN 2 END AS a FROM t".into(),
            quoted("y"),
        ),
        (
            "SELECT COUNT(NULLIF(s, \"paid\")) AS n FROM t".into(),
            quoted("paid"),
        ),
        (format!("SELECT NULLIF(d, {day}) AS n FROM t"), date("d")),
        (
            format!("SELECT a FROM t WHERE NULLIF(d, {day}) IS NULL"),
            date("d"),
        ),
        (
            format!("SELECT {case} AS f, COUNT(*) FROM t GROUP BY 1"),
            date("d"),
        ),
        (format!("SELECT COUNT(*) FROM t GROUP BY {case}"), date("d")),
        (format!("SELECT a FROM t ORDER BY {case}"), date("d")),
        (
            format!("SELECT d, COUNT(*) FROM t GROUP BY d HAVING d >= {day}"),
            date("d"),
        ),
        (
            format!("SELECT s FROM t GROUP BY s HAVING MAX(d) >= {day}"),
            date("MAX(d)"),
        ),
        (
            format!("SELECT a.k FROM a LEFT JOIN b ON a.x = b.x AND b.d >= {day}"),
            date("b.d"),
        ),
        (
            format!("SELECT a.k FROM a JOIN b ON a.x = b.x AND (b.d >= {day} OR b.k = 1)"),
            date("b.d"),
        ),
    ] {
        let found = read(&sql);
        assert_eq!(found.notes, found.notes_with_rows, "{sql}");
        assert_eq!(found.notes_with_rows, [note], "{sql}");
    }
    for sql in [
        format!("SELECT a FROM t WHERE a = 1 AND (b = 2 AND d >= {day})"),
        format!("SELECT a FROM t WHERE d BETWEEN {day} AND '2026-06-30'"),
        format!("SELECT a FROM t WHERE d IN ({day}, '2026-06-30')"),
        "SELECT a FROM t WHERE s IN (\"x\", \"y\")".into(),
        "SELECT a FROM t WHERE s = \"y\"".into(),
        format!("SELECT a.k FROM a JOIN b ON a.x = b.x AND b.d >= {day}"),
        // The other two are of a `WHERE` that finds nothing.
        "SELECT a + 1 AS n FROM t WHERE n = 2 OR a = 1".into(),
        "SELECT a FROM t WHERE _id = '64b7c0ffee64b7c0ffee64b7' OR a = 1".into(),
    ] {
        let found = read(&sql);
        assert!(!found.notes.is_empty(), "{sql}");
        assert_eq!(found.notes_with_rows, [], "{sql}");
    }
    // The same one in both places, and a field compared with a value.
    let both = read(&format!(
        "SELECT a FROM t WHERE d >= {day} AND (a = 1 OR d < {day})"
    ));
    assert_eq!(both.notes, [date("d")]);
    assert_eq!(both.notes_with_rows, [date("d")]);
    let field = "SELECT CASE WHEN \"s\" = 'y' THEN 1 END AS n FROM t WHERE \"s\" = 'x' OR a = 1";
    assert_eq!(read(field).notes, []);
}

/// A few of them say all there is to say, and a long list takes no longer.
#[test]
fn the_notes_are_a_few() {
    let names: Vec<String> = (0..50_000).map(|n| format!("\"a{n}\"")).collect();
    let sql = format!("SELECT * FROM t WHERE uf IN ({})", names.join(", "));
    let start = std::time::Instant::now();
    let notes = notes(&sql);
    let took = start.elapsed();
    let name = |n: usize| Note::QuotedName {
        name: format!("a{n}"),
    };
    assert_eq!(notes, (0..5).map(name).collect::<Vec<_>>());
    // The ones that go with rows are there, whatever is before them.
    let mixed = read(&format!("{sql} AND (a = 1 OR uf = \"b\")"));
    assert_eq!(mixed.notes, notes);
    let last = Note::QuotedName { name: "b".into() };
    assert_eq!(mixed.notes_with_rows, [last]);
    assert!(took < std::time::Duration::from_secs(5), "{took:?}");
}

#[test]
fn a_note_is_in_the_language_of_the_interface() {
    let field = || "a_id".to_string();
    for (note, want) in [
        (
            Note::TextForObjectId { field: field() },
            trf(Msg::SqlTextForObjectId, &[("field", &"a_id")]),
        ),
        (
            Note::TextForDate { field: field() },
            trf(Msg::SqlTextForDate, &[("field", &"a_id")]),
        ),
        (
            Note::AliasInWhere { alias: field() },
            trf(Msg::SqlAliasInWhere, &[("alias", &"a_id")]),
        ),
        (
            Note::QuotedName { name: field() },
            trf(
                Msg::SqlQuotedName,
                &[("name", &"\"a_id\""), ("text", &"'a_id'")],
            ),
        ),
        (
            Note::Catalog { name: field() },
            trf(Msg::SqlCatalog, &[("name", &"a_id")]),
        ),
    ] {
        assert_eq!(note.message(), want);
        assert!(
            want.contains("a_id") && want.chars().count() <= 110,
            "{want}"
        );
    }
}
