//! Keeps the guide of SQL on MongoDB (`docs/*/guides/mongodb-sql.md`) honest: each `SELECT` in it
//! is one that the program translates, the JavaScript below one is what the program writes, and
//! what it says is not accepted is not. `tests/net_mongo_guide.rs` runs the examples.

mod common;

use common::docs::{code_blocks, read, repo};
use databasetui::mongo::split_statements;
use databasetui::mongo::sql::{kind, translate, Kind, SqlErrorKind};

const LANGUAGES: [&str; 2] = ["en", "pt-BR"];

fn guide(lang: &str) -> String {
    let page = format!("docs/{lang}/guides/mongodb-sql.md");
    read(&repo().join(page))
}

/// The texts are in the language of the page, and the code is the same.
#[test]
fn both_languages_have_the_same_code() {
    let [en, pt] = LANGUAGES.map(|lang| code_blocks(&guide(lang)));
    assert!(en.len() > 10, "{en:?}");
    assert_eq!(en, pt);
}

#[test]
fn every_example_is_translated() {
    let mut selects = 0;
    for (language, code) in code_blocks(&guide("en")) {
        for range in split_statements(&code) {
            let statement = &code[range];
            match (language.as_str(), kind(statement)) {
                ("sql" | "js", Kind::Select) => {
                    selects += 1;
                    if let Err(e) = translate(statement) {
                        panic!("{statement}\n{}", e.message());
                    }
                }
                ("js", Kind::Script) | ("sh", _) => {}
                (_, kind) => panic!("{kind:?} in {language}: {statement}"),
            }
        }
    }
    assert!(selects > 10, "{selects}");
}

/// The JavaScript right below a `SELECT` is what the program writes for it today, but for the one
/// that shows what SQL cannot do.
#[test]
fn the_javascript_of_a_select_is_the_one_of_the_program() {
    let blocks = code_blocks(&guide("en"));
    let mut shown = 0;
    for pair in blocks.windows(2) {
        let [(first, sql), (second, js)] = pair else {
            unreachable!()
        };
        let by_hand = js.contains("$unwind");
        if (first.as_str(), second.as_str()) == ("sql", "js") && !js.contains("SELECT") && !by_hand
        {
            assert_eq!(*js, translate(sql).unwrap().js, "{sql}");
            shown += 1;
        }
    }
    assert_eq!(shown, 1);
}

/// The list of the guide has every function that there is: an error shows them all.
#[test]
fn the_guide_has_every_function() {
    let said = translate("SELECT NO_SUCH(a) FROM t").unwrap_err().message();
    let names = said.rsplit(": ").next().unwrap().trim_end_matches('.');
    let names: Vec<_> = names.split(", ").collect();
    assert!(names.len() > 25, "{said}");
    for lang in LANGUAGES {
        let guide = guide(lang);
        for name in &names {
            // Written with its argument, or as the other name of `TIMESTAMP`.
            let found = [format!("`{name}`"), format!("`{name}(")];
            assert!(
                *name == "ISODate" || found.iter().any(|f| guide.contains(f)),
                "{lang}: {name}"
            );
        }
    }
}

/// The pieces of SQL among the text: each is in the guide, and works in the `SELECT` around it.
#[test]
fn the_pieces_in_the_text_are_accepted() {
    let pieces = [
        ("FROM app.logs", "SELECT * {}"),
        ("tags <> 'gift'", "SELECT * FROM orders WHERE {}"),
        ("items.price < 10", "SELECT * FROM orders WHERE {}"),
        ("NOT (items.price < 10)", "SELECT * FROM orders WHERE {}"),
        ("DATE '2026-01-31'", "SELECT * FROM orders WHERE a = {}"),
        (
            "TIMESTAMP '2026-01-31 10:30:00'",
            "SELECT * FROM orders WHERE a = {}",
        ),
        (
            "NOW() - INTERVAL '7 days'",
            "SELECT * FROM orders WHERE a > {}",
        ),
        (
            "customer_id = '65a1b2c3d4e5f60718293a4b'",
            "SELECT * FROM orders WHERE {}",
        ),
        ("WHERE carrier = \"mail\"", "SELECT * FROM shipments {}"),
        ("ILIKE", "SELECT * FROM customers WHERE name {} 'a%'"),
        ("NOT LIKE", "SELECT * FROM customers WHERE name {} 'a%'"),
        (
            "SELECT o.*, c.name",
            "{} FROM orders o JOIN customers c ON c._id = o.customer_id",
        ),
        ("status <> 'paid'", "SELECT * FROM orders WHERE {}"),
        ("total < 5", "SELECT * FROM orders WHERE {}"),
        ("NOT (total < 5)", "SELECT * FROM orders WHERE {}"),
        (
            "CAST(19.9 AS DECIMAL)",
            "SELECT * FROM orders WHERE total = {}",
        ),
        ("ROUND(2.5)", "SELECT {} FROM orders"),
        ("CAST(3.7 AS INT)", "SELECT {} FROM orders"),
        ("LENGTH('ação')", "SELECT {} FROM orders"),
        ("CAST(x AS TEXT)", "SELECT {} FROM orders"),
        (
            "CONCAT(status, CAST(total AS TEXT))",
            "SELECT {} FROM orders",
        ),
        ("tags = LOWER('GIFT')", "SELECT * FROM orders WHERE {}"),
        ("EXTRACT(SECOND FROM x)", "SELECT {} FROM orders"),
        ("COUNT(DISTINCT x)", "SELECT {} FROM orders"),
        ("SELECT *, LOWER(name) AS name", "{} FROM customers"),
        (
            "ORDER BY total * 2",
            "SELECT -total AS total FROM orders {}",
        ),
        (
            "ORDER BY o.total * 2",
            "SELECT -total AS total FROM orders o {}",
        ),
        // What to write instead of what is not accepted.
        ("WHERE active = TRUE", "SELECT * FROM customers {}"),
        ("WHERE total IS NULL", "SELECT * FROM orders {}"),
        (
            "CASE WHEN total > 100 THEN TRUE ELSE FALSE END",
            "SELECT {} FROM orders",
        ),
        ("CAST(total AS TEXT)", "SELECT {} FROM orders"),
        ("ROUND(total, 2)", "SELECT {} FROM orders"),
        ("LIMIT 10 OFFSET 20", "SELECT * FROM orders {}"),
        ("LIMIT 20, 10", "SELECT * FROM orders {}"),
    ];
    for lang in LANGUAGES {
        let guide = guide(lang);
        for (piece, _) in pieces {
            assert!(guide.contains(&format!("`{piece}`")), "{lang}: {piece}");
        }
    }
    for (piece, around) in pieces {
        let sql = around.replace("{}", piece);
        if let Err(e) = translate(&sql) {
            panic!("{sql}\n{}", e.message());
        }
    }
}

/// The table of what is not accepted.
#[test]
fn what_the_guide_refuses_is_refused() {
    use SqlErrorKind as E;
    let guides = LANGUAGES.map(guide);
    for (piece, sql) in [
        ("WITH", "WITH x AS (SELECT * FROM orders) SELECT * FROM x"),
        ("UNION", "SELECT a FROM b UNION SELECT a FROM c"),
        (
            "RIGHT JOIN",
            "SELECT o.a FROM orders o RIGHT JOIN customers c ON c.a = o.a",
        ),
        (
            "FULL JOIN",
            "SELECT o.a FROM orders o FULL JOIN customers c ON c.a = o.a",
        ),
        (
            "CROSS JOIN",
            "SELECT o.a FROM orders o CROSS JOIN customers c",
        ),
        (
            "NATURAL JOIN",
            "SELECT o.a FROM orders o NATURAL JOIN customers c",
        ),
        (
            "USING",
            "SELECT o.a FROM orders o JOIN customers c USING (a)",
        ),
        ("SUM(x) OVER (…)", "SELECT SUM(x) OVER (ORDER BY a) FROM b"),
        ("WHERE active", "SELECT * FROM customers WHERE active"),
        (
            "WHERE total = NULL",
            "SELECT * FROM orders WHERE total = NULL",
        ),
        (
            "SELECT total > 100 FROM orders",
            "SELECT total > 100 FROM orders",
        ),
        ("items[0]", "SELECT items[0] FROM orders"),
        ("total::text", "SELECT total::text FROM orders"),
        (
            "CAST(total AS DECIMAL(10,2))",
            "SELECT CAST(total AS DECIMAL(10,2)) FROM orders",
        ),
        ("NULLS LAST", "SELECT a FROM b ORDER BY a ASC NULLS LAST"),
        ("NULLS FIRST", "SELECT a FROM b ORDER BY a DESC NULLS FIRST"),
        ("SELECT 1", "SELECT 1"),
        ("FROM a, b", "SELECT * FROM a, b"),
        (
            "HAVING n > 1",
            "SELECT a, COUNT(*) AS n FROM b GROUP BY a HAVING n > 1",
        ),
        ("SELECT DISTINCT *", "SELECT DISTINCT * FROM a"),
        ("SUM(DISTINCT x)", "SELECT SUM(DISTINCT x) FROM a"),
        ("COUNT(DISTINCT x, y)", "SELECT COUNT(DISTINCT x, y) FROM a"),
        ("SELECT TOP 10 *", "SELECT TOP 10 * FROM a"),
        ("REGEXP", "SELECT * FROM a WHERE b REGEXP 'x'"),
        ("~", "SELECT * FROM a WHERE b ~ 'x'"),
        ("ISNULL", "SELECT ISNULL(a, b) FROM c"),
        ("LEFT", "SELECT LEFT(a, 2) FROM c"),
        ("DATE_ADD", "SELECT DATE_ADD(a, INTERVAL 1 DAY) FROM c"),
        (":name", "SELECT a FROM b WHERE a = :name"),
    ] {
        for guide in &guides {
            assert!(guide.contains(&format!("`{piece}`")), "{piece}");
        }
        let e = translate(sql).expect_err(sql);
        assert!(!matches!(e.what, E::Unexpected(..)), "{sql}: {:?}", e.what);
    }
    // A name alone with a JOIN, and a SELECT inside another.
    let sql = "SELECT total FROM orders o JOIN customers c ON c._id = o.customer_id";
    let what = translate(sql).unwrap_err().what;
    assert!(matches!(what, E::NoQualifier(..)), "{what:?}");
    let sql = "SELECT a FROM b WHERE c IN (SELECT c FROM d)";
    let what = translate(sql).unwrap_err().what;
    assert!(matches!(what, E::Subquery), "{what:?}");
    for other in [
        "INSERT INTO a VALUES (1)",
        "UPDATE a SET b = 1",
        "DELETE FROM a",
        "CREATE TABLE a (b INT)",
        "EXPLAIN SELECT * FROM a",
    ] {
        assert!(matches!(kind(other), Kind::OtherSql(_)), "{other}");
    }
    assert_eq!(kind("SELECT(total)"), Kind::Script);
}
