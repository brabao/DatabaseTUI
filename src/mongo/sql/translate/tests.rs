//! Tests of whole statements: their stages, their columns, what is refused and
//! the notes.

use super::*;
use crate::i18n::{trf, Msg};

fn read(sql: &str) -> Translation {
    translate(sql).unwrap_or_else(|e| panic!("{sql}: {}", e.message()))
}

/// What refuses `sql`, and the text from there on.
fn refusal(sql: &str) -> (SqlErrorKind, &str) {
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
            single_row,
        } = read(sql);
        assert!(notes.is_empty() && !single_row, "{sql}: {notes:?}");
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
    use SqlErrorKind::{
        ColumnName, DuplicateColumn, NoOrder, NotYet, Qualifier, SecondAll, SubstringStart,
    };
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
        (
            "SELECT p.total * 1.5 FROM t p",
            ColumnName("p.total * 1.5".into()),
            "p.total * 1.5 FROM t p",
        ),
        ("SELECT 1.5 FROM t", ColumnName("1.5".into()), "1.5 FROM t"),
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
        // For the next tasks.
        (
            "SELECT DISTINCT a FROM t",
            NotYet("DISTINCT".into()),
            "SELECT DISTINCT a FROM t",
        ),
        ("SELECT a FROM t GROUP BY a", NotYet("GROUP BY".into()), "a"),
        (
            "SELECT COUNT(*) FROM t",
            NotYet("COUNT(*)".into()),
            "COUNT(*) FROM t",
        ),
    ] {
        assert_eq!(refusal(sql), (what, at), "{sql}");
    }
    assert!(matches!(
        refusal("SELECT * FROM t JOIN u ON t.a = u.a").0,
        NotYet(part) if part == "JOIN"
    ));
}

/// The names of §5.1 of the spec: none of them becomes an operator.
#[test]
fn no_name_is_an_operator() {
    for sql in [
        "SELECT * FROM t WHERE \"$expr\" = 5",
        "SELECT * FROM t WHERE \"$comment\" = 'x'",
        "SELECT a AS \"$b\" FROM t",
        "SELECT a AS \"b.c\" FROM t",
        "SELECT \"\" FROM t",
        "SELECT * FROM t ORDER BY \"$natural\"",
    ] {
        assert!(translate(sql).is_err(), "{sql}");
    }
    let sql = "SELECT \"__proto__\" FROM t ORDER BY \"__proto__\"";
    let js = read(sql).js;
    assert!(js.contains("{$sort: {[\"__proto__\"]: 1}}"), "{js}");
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
            trf(Msg::SqlQuotedName, &[("name", &"a_id")]),
        ),
    ] {
        assert_eq!(note.message(), want);
        assert!(
            want.contains("a_id") && want.chars().count() <= 110,
            "{want}"
        );
    }
}
