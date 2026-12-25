//! A `SELECT` that a session of the program runs on the MongoDB servers of `compose.yaml`: its
//! columns and notes, its plan and indexes, the transaction it reads in, every function, and texts
//! that look like code. What the translation answers is in `tests/net_mongo_sql*.rs`, and what a
//! session answers next to SQLite in `tests/net_mongo_select_random.rs`.
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80 mongo80-rs`).

mod common;

use std::collections::BTreeSet;

use bson::{doc, Bson, Document};
use databasetui::db::types::*;
use databasetui::db::DbError;
use databasetui::i18n::{tr, Msg};
use databasetui::mongo::sql::{commented_script, translate};
use databasetui::plan;
use sqlx::Row;

use common::mongo::{assert_no_transaction_left, long_life, seed, targets, Scratch, DB};
use common::mongo_session::*;
use common::mongo_sql::{date, moment, on_sqlite, sqlite, text, through, Cell};
use common::net::{config, Target, MONGO_RS};

/// A collection with three documents, the first of which has no `total`.
async fn sales(t: &Target, test: &str) -> Scratch {
    let scratch = Scratch::new(t, test);
    let docs = vec![
        doc! {"_id": 1, "uf": "SP"},
        doc! {"_id": 2, "uf": "SP", "total": 10},
        doc! {"_id": 3, "uf": "RJ", "total": 2.5},
    ];
    seed(t, DB, scratch.name(), docs).await;
    scratch
}

/// The first note of `sql`, which has one.
fn note(sql: &str) -> String {
    translate(sql).unwrap().notes[0].message()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_select_answers_with_its_columns() {
    for t in targets() {
        let scratch = sales(&t, "select_columns").await;
        let c = scratch.name();
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        // Names that a script took do not get in the way.
        run(&mut s, "ObjectId = 1; ISODate = 2; Date = 3; undefined")
            .await
            .unwrap();
        let sql = format!(
            "SELECT total, uf, x FROM {c} WHERE _id < 3 AND (x IS NULL OR x < DATE '2026-01-01') \
             ORDER BY _id"
        );
        let out = run(&mut s, &sql).await.unwrap();
        assert_eq!(out.columns, ["total", "uf", "x"], "{}", t.name);
        let sp = || Value::Text("SP".into());
        let want = [
            [Value::Null, sp(), Value::Null],
            [Value::Int(10), sp(), Value::Null],
        ];
        assert_eq!(out.rows, want, "{}", t.name);
        assert!(out.log.is_empty() && out.questions.is_empty());
        let sql = format!("SELECT uf, total FROM {c} WHERE uf = '2026-01-01'");
        let out = run(&mut s, &sql).await.unwrap();
        assert_eq!(
            (out.columns, out.rows),
            (vec!["uf".into(), "total".into()], vec![])
        );
        assert_eq!(out.log, [note(&sql)], "{}", t.name);
        // The server's words, for what is wrong in the data.
        let failed = run(&mut s, &format!("SELECT LOWER(_id) + 1 FROM {c}")).await;
        let said = message(failed.unwrap_err());
        assert!(!said.starts_with(start_of(Msg::SqlNotRun)), "{said}");
    }
}

/// The JavaScript that the TUI shows of a `SELECT` is a statement with the same rows.
#[tokio::test(flavor = "multi_thread")]
async fn the_script_of_a_select_answers_as_the_select() {
    for t in targets() {
        let scratch = sales(&t, "select_script").await;
        let c = scratch.name();
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        for sql in [
            format!("SELECT _id, uf -- the state\nFROM {c}\nWHERE uf LIKE 'S%'\nORDER BY _id"),
            format!("SELECT COUNT(*) AS n, SUM(total) AS s FROM {c}"),
            format!(
                "SELECT a._id AS a, b._id AS b FROM {c} a JOIN {c} b ON b.uf = a.uf ORDER BY a, b"
            ),
        ] {
            let script = commented_script(&sql, &translate(&sql).unwrap().js);
            let of_select = run(&mut s, &sql).await.unwrap();
            let of_script = run(&mut s, &script).await.unwrap();
            assert!(!of_select.rows.is_empty(), "{}: {sql}", t.name);
            assert_eq!(of_script.rows, of_select.rows, "{}: {script}", t.name);
            assert_eq!(of_script.columns, of_select.columns, "{}", t.name);
        }
    }
}

/// A text between `"` and a date as a text, where rows come all the same: they are wrong, and the
/// note is with them. As a part of an `AND`, with what is right, there is none.
#[tokio::test(flavor = "multi_thread")]
async fn wrong_rows_have_a_note() {
    for t in targets() {
        let mut scratch = Scratch::new(&t, "select_wrong_rows");
        let c = scratch.name().to_owned();
        let people = scratch.also(format!("{c}_people")).to_owned();
        let docs = [
            ("paid", "2026-05-01"),
            ("paid", "2026-07-01"),
            ("open", "2026-07-02"),
        ];
        let docs = docs.iter().zip(1..).map(|((status, day), id)| {
            doc! {"_id": id, "status": status, "day": moment(day), "text": day, "person": 1, "total": 10}
        });
        seed(&t, DB, &c, docs.collect()).await;
        seed(&t, DB, &people, vec![doc! {"_id": 1, "name": "Ana"}]).await;
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        let case = "CASE WHEN day >= '2026-06-01' THEN 'new' ELSE 'old' END";
        let n = Value::Int;
        let old = || Value::Text("old".into());
        for (sql, wrong) in [
            (
                format!("SELECT COUNT(*) AS n FROM {c} WHERE status = 'paid' OR status = \"open\""),
                vec![n(2)],
            ),
            (
                format!("SELECT COUNT(*) AS n FROM {c} WHERE status IN ('paid', \"open\")"),
                vec![n(2)],
            ),
            (
                format!(
                    "SELECT SUM(CASE WHEN status = \"paid\" THEN total ELSE 0 END) AS paid, \
                     SUM(total) AS s FROM {c}"
                ),
                vec![n(0), n(30)],
            ),
            (
                format!("SELECT {case} AS f, COUNT(*) AS n FROM {c} GROUP BY 1"),
                vec![old(), n(3)],
            ),
            (
                format!("SELECT COUNT(*) AS n FROM {c} GROUP BY {case}"),
                vec![n(3)],
            ),
            (
                format!(
                    "SELECT p.name, COUNT(o._id) AS n FROM {people} p LEFT JOIN {c} o \
                     ON o.person = p._id AND o.day >= '2026-06-01' GROUP BY p.name"
                ),
                vec![Value::Text("Ana".into()), n(0)],
            ),
            (
                format!("SELECT COUNT(*) AS n FROM {c} WHERE total = 10 AND day <> '2026-05-01'"),
                vec![n(3)],
            ),
            (
                format!("SELECT COUNT(NULLIF(status, \"paid\")) AS n FROM {c}"),
                vec![n(3)],
            ),
        ] {
            let out = run(&mut s, &sql).await.unwrap();
            assert_eq!(out.rows, [wrong], "{}: {sql}", t.name);
            assert_eq!(out.log, [note(&sql)], "{}: {sql}", t.name);
        }
        // A field that holds the days as texts: as a part of an `AND` the rows say so.
        let of_texts = |filter: &str| format!("SELECT COUNT(*) AS n FROM {c} WHERE {filter}");
        let sql = of_texts("text >= '2026-06-01'");
        let out = run(&mut s, &sql).await.unwrap();
        assert_eq!(
            (out.rows, out.log),
            (vec![vec![n(2)]], vec![]),
            "{}",
            t.name
        );
        let sql = of_texts("text >= '2026-06-01' OR total > 10");
        let out = run(&mut s, &sql).await.unwrap();
        assert_eq!(out.rows, [[n(2)]], "{}", t.name);
        assert_eq!(out.log, [note(&sql)], "{}", t.name);
    }
}

/// The row of an aggregate is there with nothing found: the note is too, and only then.
#[tokio::test(flavor = "multi_thread")]
async fn an_aggregate_of_nothing_has_its_note() {
    for t in targets() {
        let scratch = sales(&t, "select_nothing").await;
        let c = scratch.name();
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        for column in [
            "COUNT(*)",
            "COUNT(total)",
            "COUNT(DISTINCT total)",
            "SUM(total)",
            "AVG(total)",
            "MIN(total)",
            "MAX(total)",
            "ROUND(AVG(total), 2)",
            "ROUND(SUM(total), 2)",
            "-SUM(total)",
            "ABS(SUM(total))",
            "CEIL(SUM(total))",
            "SUM(total) + COUNT(*)",
            "SUM(total) * 100",
            "MAX(total) - MIN(total)",
            "CAST(SUM(total) AS DOUBLE)",
            "CAST(SUM(total) AS DECIMAL)",
            "CAST(COUNT(*) AS BIGINT)",
            "CAST(MAX(total) AS TEXT)",
            "CONCAT('R$ ', MAX(total))",
            "COALESCE(MAX(total), 0)",
            "COALESCE(SUM(total), 7)",
            "NULLIF(COUNT(*), 0)",
            "SUM(total) / 100",
            "COUNT(*) / 2",
            "SUM(total) % 7",
        ] {
            let sql = |filter: &str| format!("SELECT {column} AS n FROM {c} WHERE {filter}");
            let nothing = sql("uf = '2026-01-01'");
            let out = run(&mut s, &nothing).await;
            let out = out.unwrap_or_else(|e| panic!("{}: {nothing}: {e}", t.name));
            assert_eq!(out.rows.len(), 1, "{}: {nothing}", t.name);
            assert_eq!(out.log, [note(&nothing)], "{}: {nothing}: {out:?}", t.name);
        }
        let some =
            format!("SELECT SUM(total) AS s, MAX(total) AS m FROM {c} WHERE uf > '2026-01-01'");
        let out = run(&mut s, &some).await.unwrap();
        assert_eq!(
            out.rows,
            [[Value::Float(12.5), Value::Int(10)]],
            "{}",
            t.name
        );
        assert!(out.log.is_empty(), "{}: {:?}", t.name, out.log);
        // Right answers that no column tells from nothing, or that are not zero.
        for column in [
            "SUM(total) / COUNT(*)",
            "ROUND(SUM(total) / COUNT(*), 2)",
            "SUM(total) / 100",
            "COUNT(*) / 2",
            "COUNT(*) + 1",
            "SUM(total) % 7",
            "CAST(COUNT(*) AS TEXT)",
            "CASE WHEN COUNT(*) > 0 THEN 'y' ELSE 'n' END",
        ] {
            let sql = format!("SELECT {column} AS n FROM {c} WHERE uf > '2026-01-01'");
            let out = run(&mut s, &sql).await;
            let out = out.unwrap_or_else(|e| panic!("{}: {sql}: {e}", t.name));
            assert!(out.log.is_empty(), "{}: {sql}: {out:?}", t.name);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_select_has_a_plan() {
    for t in targets() {
        let scratch = sales(&t, "select_plan").await;
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        let c = scratch.name();
        let sql =
            format!("-- vendas\nSELECT uf, SUM(total) AS s FROM {c} WHERE total > 1 GROUP BY uf;");
        for analyze in [false, true] {
            let raw = s.explain(&sql, analyze).await;
            let raw = raw.unwrap_or_else(|e| panic!("{}: {e}", t.name));
            assert!(raw.text.contains("COLLSCAN"), "{}: {}", t.name, raw.text);
            assert_eq!(plan::parse(raw).analyzed, analyze, "{}", t.name);
        }
        let failed = s.explain("DELETE FROM c", false).await.unwrap_err();
        assert!(message(failed).starts_with("`DELETE`"), "{}", t.name);
    }
}

/// In the transaction of a tab: it sees what nobody else does yet, and its plan is of outside.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_sees_the_writes_of_its_transaction() {
    let Some(t) = replica_set() else {
        return;
    };
    let _alone = long_life().await;
    let scratch = sales(&t, "select_tx").await;
    let c = scratch.name();
    let mut tab = open_with(&config(&t), Some(DB), &attended(), false).await;
    let mut other = open_with(&config(&t), Some(DB), &attended(), true).await;
    tab.set_tx_mode(TxMode::Manual).await.unwrap();
    let count = format!("SELECT COUNT(*) AS n FROM {c}");
    let write = format!("db.{c}.insertOne({{_id: 4, uf: 'MG'}})");
    run(&mut tab, &write).await.unwrap();
    assert_eq!(tab.tx_state(), TxState::Open);
    let inside = run(&mut tab, &count).await.unwrap();
    assert_eq!(inside.rows, [[Value::Int(4)]]);
    let outside = run(&mut other, &count).await.unwrap();
    assert_eq!(outside.rows, [[Value::Int(3)]]);
    let raw = tab.explain(&count, false).await.unwrap();
    assert_eq!(raw.notes, [plan::PlanNote::OutsideTx]);
    // An error that is not the server's leaves the transaction as it is.
    let refused = run(&mut tab, "SELECT a b c FROM x").await.unwrap_err();
    assert!(matches!(refused, DbError::Query { .. }), "{refused:?}");
    assert_eq!(tab.tx_state(), TxState::Open);
    tab.rollback().await.unwrap();
    let inside = run(&mut tab, &count).await.unwrap();
    assert_eq!(inside.rows, [[Value::Int(3)]]);
    let hint = message(run(&mut tab, "SELECT").await.unwrap_err());
    assert!(hint.ends_with(tr(Msg::SqlSelectAlone)), "{hint}");
    drop(tab);
    assert_no_transaction_left(&t, c).await;
}

/// A function of texts that gets a number: each server's codes, in a cursor and in a transaction.
#[tokio::test(flavor = "multi_thread")]
async fn a_function_of_texts_says_to_cast() {
    for t in targets() {
        let scratch = Scratch::new(&t, "select_texts");
        let c = scratch.name();
        seed(&t, DB, c, vec![doc! {"_id": 1, "s": "a", "n": 5}]).await;
        let mut tab = open_with(&config(&t), Some(DB), &attended(), false).await;
        let in_tx = t.name == MONGO_RS;
        if in_tx {
            tab.set_tx_mode(TxMode::Manual).await.unwrap();
        }
        for call in ["CONCAT(s, n)", "s || n", "LENGTH(n)", "TRIM(n)"] {
            let (one, all) = (
                format!("SELECT {call} AS x"),
                format!("SELECT MAX({call}) AS x"),
            );
            for sql in [
                format!("{one} FROM {c}"),
                format!("SELECT _id FROM {c} WHERE {call} = 'a'"),
                format!("SELECT s FROM {c} GROUP BY s HAVING MAX({call}) = 'a'"),
                format!("{all} FROM {c}"),
            ] {
                if in_tx {
                    run(&mut tab, &format!("db.{c}.insertOne({{s: 'b', n: 1}})"))
                        .await
                        .unwrap();
                }
                let said = message(run(&mut tab, &sql).await.unwrap_err());
                assert!(
                    said.ends_with(tr(Msg::SqlOnlyTexts)),
                    "{}: {sql}: {said}",
                    t.name
                );
                if in_tx {
                    tab.rollback().await.unwrap();
                }
            }
            let cast = sql_with_casts(call);
            let sql = format!("SELECT {cast} AS x FROM {c}");
            run(&mut tab, &sql).await.unwrap();
        }
        // Another error of the server has no such hint.
        let said = message(
            run(&mut tab, &format!("SELECT CAST(s AS INT) FROM {c}"))
                .await
                .unwrap_err(),
        );
        assert!(!said.contains(tr(Msg::SqlOnlyTexts)), "{said}");
        // Nor has one that is not sent, whatever failed before.
        if in_tx {
            let lengths = format!("db.{c}.aggregate([{{$project: {{x: {{$strLenCP: '$n'}}}}}}])");
            run(&mut tab, &lengths).await.unwrap_err();
            let insert = format!("db.{c}.insertOne({{_id: 50}})");
            run(&mut tab, &insert).await.unwrap();
            run(&mut tab, &insert).await.unwrap_err();
            let sql = format!("SELECT s FROM {c}");
            let said = message(run(&mut tab, &sql).await.unwrap_err());
            assert!(said.contains("E11000"), "{said}");
            assert!(!said.contains(tr(Msg::SqlOnlyTexts)), "{said}");
            tab.rollback().await.unwrap();
        }
    }
}

/// `call` with its `n` as a text.
fn sql_with_casts(call: &str) -> String {
    call.replace('n', "CAST(n AS TEXT)")
}

/// Every value called `name` in a plan.
fn all_of(plan: &serde_json::Value, name: &str, out: &mut BTreeSet<String>) {
    match plan {
        serde_json::Value::Object(fields) => {
            for (key, value) in fields {
                if let (true, Some(text)) = (key == name, value.as_str()) {
                    out.insert(text.to_string());
                }
                all_of(value, name, out);
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| all_of(item, name, out)),
        _ => {}
    }
}

/// The filter of the first collection uses its index, with a `JOIN` and without; the sort too,
/// and each `$lookup` the one of its collection.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_uses_the_index() {
    for t in targets() {
        let mut scratch = Scratch::new(&t, "select_index");
        let c = scratch.name().to_string();
        let u = scratch.also(format!("{c}_u")).to_string();
        let docs =
            |n: i32| (0..n).map(|i| doc! {"_id": i, "k": i, "n": i % 7, "s": format!("s{i}")});
        seed(&t, DB, &c, docs(2_000).collect()).await;
        seed(&t, DB, &u, docs(1_000).collect()).await;
        let mut s = open_with(&config(&t), Some(DB), &attended(), false).await;
        for (name, field) in [(&c, "k"), (&c, "s"), (&u, "k")] {
            let index =
                format!("db.{name}.createIndex({{{field}: 1}}, {{name: '{name}_{field}'}})");
            run(&mut s, &index).await.unwrap();
        }
        let (of_k, of_s, of_u) = (format!("{c}_k"), format!("{c}_s"), format!("{u}_k"));
        for (rest, rows, indexes) in [
            ("{c} a WHERE k = 5", 1, vec![&of_k]),
            (
                "{c} a WHERE k >= 5 AND k < 9 AND n + 0 >= 0",
                4,
                vec![&of_k],
            ),
            ("{c} a WHERE k IN (1, 2, 3)", 3, vec![&of_k]),
            ("{c} a WHERE NOT (k < 1990)", 10, vec![&of_k]),
            (
                "{c} a WHERE k BETWEEN 3 AND 4 OR s = 's9'",
                3,
                vec![&of_k, &of_s],
            ),
            ("{c} a WHERE s LIKE 's199_'", 10, vec![&of_s]),
            ("{c} a ORDER BY a.k DESC LIMIT 3", 3, vec![&of_k]),
            (
                "{c} a JOIN {u} b ON b.k = a.k WHERE a.k < 4",
                4,
                vec![&of_k, &of_u],
            ),
            (
                "{c} a LEFT JOIN {u} b ON a.k = b.k AND b.n >= 0 WHERE a.k > 1996 AND b.k IS NULL",
                3,
                vec![&of_k, &of_u],
            ),
            (
                "{c} a JOIN {u} b ON b.k = a.k WHERE a.k < 4 AND b.n + a.n >= 0",
                4,
                vec![&of_k, &of_u],
            ),
        ] {
            let rest = rest.replace("{c}", &c).replace("{u}", &u);
            let sql = format!("SELECT a._id AS x FROM {rest}");
            let what = format!("{}: {sql}", t.name);
            assert_eq!(through(&mut s, &sql).await.1.len(), rows, "{what}");
            let raw = s.explain(&sql, true).await;
            let raw = raw.unwrap_or_else(|e| panic!("{what}: {e}"));
            assert!(!raw.text.contains("COLLSCAN"), "{what}\n{}", raw.text);
            for index in indexes {
                assert!(
                    raw.text.contains(index.as_str()),
                    "{what}: {index}\n{}",
                    raw.text
                );
            }
            let plan = serde_json::from_str(&raw.text).unwrap();
            let mut stages = BTreeSet::new();
            all_of(&plan, "stage", &mut stages);
            assert!(stages.contains("IXSCAN"), "{what}: {stages:?}");
            assert!(!stages.contains("SORT"), "{what}: {stages:?}");
        }
    }
}

/// In the transaction of a tab, every form of a `SELECT` runs and sees what was written there:
/// the ones with a `$lookup`, and the row of an aggregate of nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_reads_inside_a_transaction() {
    let Some(t) = replica_set() else {
        return;
    };
    let _alone = long_life().await;
    let mut scratch = sales(&t, "select_in_tx").await;
    let c = scratch.name().to_string();
    let empty = scratch.also(format!("{c}_empty")).to_string();
    let mut tab = open_with(&config(&t), Some(DB), &attended(), false).await;
    let mut other = open_with(&config(&t), Some(DB), &attended(), true).await;
    tab.set_tx_mode(TxMode::Manual).await.unwrap();
    let write = format!(
        "db.{c}.insertOne({{_id: 4, uf: 'MG', total: 7}}); db.{c}.deleteOne({{_id: 3}}); \
         db.{c}.updateOne({{_id: 1}}, {{$set: {{total: 1}}}})"
    );
    run(&mut tab, &write).await.unwrap();
    let number = |n: f64| Cell::Number(n);
    let cases = [
        (
            "SELECT COUNT(*) AS n FROM {c}",
            vec![vec![number(3.0)]],
            vec![vec![number(3.0)]],
        ),
        (
            "SELECT COUNT(*) AS n, SUM(total) AS s, MAX(total) AS m FROM {c}",
            vec![vec![number(3.0), number(18.0), number(10.0)]],
            vec![vec![number(3.0), number(12.5), number(10.0)]],
        ),
        (
            "SELECT COUNT(*) AS n, MAX(total) AS m FROM {c} WHERE uf = 'MG'",
            vec![vec![number(1.0), number(7.0)]],
            vec![vec![number(0.0), Cell::Null]],
        ),
        (
            "SELECT COUNT(*) AS n, MAX(total) AS m FROM {c} WHERE uf = 'RJ'",
            vec![vec![number(0.0), Cell::Null]],
            vec![vec![number(1.0), number(2.5)]],
        ),
        (
            "SELECT uf, COUNT(*) AS n FROM {c} GROUP BY uf HAVING SUM(total) > 2 ORDER BY uf",
            vec![vec![text("MG"), number(1.0)], vec![text("SP"), number(2.0)]],
            vec![vec![text("RJ"), number(1.0)], vec![text("SP"), number(2.0)]],
        ),
        (
            "SELECT a._id AS x, b._id AS y FROM {c} a LEFT JOIN {c} b ON b.uf = a.uf \
             AND b._id <> a._id ORDER BY x",
            vec![
                vec![number(1.0), number(2.0)],
                vec![number(2.0), number(1.0)],
                vec![number(4.0), Cell::Null],
            ],
            vec![
                vec![number(1.0), number(2.0)],
                vec![number(2.0), number(1.0)],
                vec![number(3.0), Cell::Null],
            ],
        ),
        (
            "SELECT DISTINCT uf FROM {c} ORDER BY uf DESC",
            vec![vec![text("SP")], vec![text("MG")]],
            vec![vec![text("SP")], vec![text("RJ")]],
        ),
        (
            "SELECT COUNT(*) AS n FROM {empty}",
            vec![vec![number(0.0)]],
            vec![vec![number(0.0)]],
        ),
        ("SELECT _id FROM {c} LIMIT 0", vec![], vec![]),
    ];
    for (sql, inside, outside) in &cases {
        let sql = sql.replace("{c}", &c).replace("{empty}", &empty);
        assert_eq!(through(&mut tab, &sql).await.1, *inside, "inside: {sql}");
        assert_eq!(tab.tx_state(), TxState::Open, "{sql}");
        assert_eq!(
            through(&mut other, &sql).await.1,
            *outside,
            "outside: {sql}"
        );
    }
    tab.commit().await.unwrap();
    for (sql, inside, _) in &cases {
        let sql = sql.replace("{c}", &c).replace("{empty}", &empty);
        assert_eq!(through(&mut other, &sql).await.1, *inside, "after: {sql}");
    }
    drop(tab);
    assert_no_transaction_left(&t, &c).await;
}

/// A collection with nothing in it and one that does not exist: the row of an aggregate with no
/// `GROUP BY` is there, and nothing else is, but for the columns.
#[tokio::test(flavor = "multi_thread")]
async fn counts_of_nothing_are_zero() {
    for t in targets() {
        let mut scratch = Scratch::new(&t, "select_of_nothing");
        let empty = scratch.name().to_string();
        let absent = format!("{empty}_absent");
        let some = scratch.also(format!("{empty}_some")).to_string();
        seed(&t, DB, &some, vec![doc! {"_id": 1, "k": 1}]).await;
        let mut s = open_with(&config(&t), Some(DB), &attended(), false).await;
        run(&mut s, &format!("db.createCollection('{empty}')"))
            .await
            .unwrap();
        let of_nothing = vec![
            Cell::Number(0.0),
            Cell::Number(0.0),
            Cell::Number(0.0),
            Cell::Number(0.0),
            Cell::Null,
            Cell::Null,
            Cell::Null,
        ];
        let all =
            "COUNT(*) AS a, COUNT(n) AS b, COUNT(DISTINCT n) AS c, SUM(n) AS d, AVG(n) AS e, \
                   MIN(n) AS f, MAX(n) AS g";
        let of_a = all
            .replace("(n)", "(x.n)")
            .replace("DISTINCT n", "DISTINCT x.n");
        for c in [&empty, &absent] {
            for (sql, rows) in [
                (format!("SELECT {all} FROM {c}"), vec![of_nothing.clone()]),
                (
                    format!("SELECT {all} FROM {c} WHERE n > 1 ORDER BY a LIMIT 1"),
                    vec![of_nothing.clone()],
                ),
                (
                    format!("SELECT {of_a} FROM {c} x JOIN {some} y ON x.k = y.k"),
                    vec![of_nothing.clone()],
                ),
                (
                    format!("SELECT {of_a} FROM {some} x JOIN {c} y ON x.k = y.k"),
                    vec![of_nothing.clone()],
                ),
                (format!("SELECT {all} FROM {c} GROUP BY k"), vec![]),
                (format!("SELECT {all} FROM {c} HAVING COUNT(*) > 0"), vec![]),
                (
                    "SELECT a, b, k AS c, _id AS d, 1 AS e, NULL AS f, LOWER(s) AS g FROM "
                        .to_string()
                        + c,
                    vec![],
                ),
            ] {
                let (columns, got) = through(&mut s, &sql).await;
                assert_eq!(
                    columns,
                    ["a", "b", "c", "d", "e", "f", "g"],
                    "{}: {sql}",
                    t.name
                );
                assert_eq!(got, rows, "{}: {sql}", t.name);
            }
            // The one with documents keeps its row.
            let sql =
                format!("SELECT x.k AS k, y.k AS o FROM {some} x LEFT JOIN {c} y ON x.k = y.k");
            let want = [vec![Cell::Number(1.0), Cell::Null]];
            assert_eq!(through(&mut s, &sql).await.1, want, "{}: {sql}", t.name);
        }
    }
}

/// Whole numbers that a decimal of 64 bits does not hold come out with every digit, and are
/// compared by all of them.
#[tokio::test(flavor = "multi_thread")]
async fn whole_numbers_keep_every_digit() {
    let max = 1_i64 << 53;
    // As decimals, the ones of each row are the same.
    let numbers = [
        [max, max + 1],
        [-max, -max - 1],
        [i64::MAX - 1, i64::MAX],
        [i64::MIN, i64::MIN + 1],
    ];
    let numbers: Vec<_> = numbers.into_iter().flatten().collect();
    assert_ne!(max + 1, (max + 1) as f64 as i64);
    let docs: Vec<_> = (0..)
        .zip(&numbers)
        .map(|(id, n)| doc! {"_id": id, "k": id / 2, "n": *n})
        .collect();
    let mut selects = vec![
        "SELECT _id, n FROM t ORDER BY n".to_string(),
        "SELECT _id, n FROM t ORDER BY n DESC".into(),
        "SELECT MIN(n), MAX(n) FROM t".into(),
        "SELECT k, MIN(n), MAX(n), MAX(n) - MIN(n) FROM t GROUP BY k ORDER BY k".into(),
        "SELECT k, SUM(n) FROM t WHERE k < 2 GROUP BY k ORDER BY k".into(),
        "SELECT k, SUM(n) FROM t WHERE k < 2 GROUP BY k HAVING SUM(n) > 18014398509481984 \
         ORDER BY k"
            .into(),
        "SELECT SUM(n) FROM t WHERE n < 0 AND k < 2".into(),
        "SELECT n, COUNT(*) FROM t GROUP BY n ORDER BY n".into(),
        "SELECT COUNT(DISTINCT n) FROM t".into(),
        "SELECT a._id AS a, b._id AS b FROM t a JOIN t b ON a.n = b.n ORDER BY a._id, b._id".into(),
        "SELECT a._id AS a, b._id AS b FROM t a JOIN t b ON a.k = b.k AND a.n < b.n ORDER BY a._id"
            .into(),
        "SELECT _id, n - 1, n * 1, -n FROM t WHERE k < 2 ORDER BY _id".into(),
        "SELECT _id, ABS(n), COALESCE(n, 0) FROM t WHERE k < 2 ORDER BY _id".into(),
    ];
    for n in &numbers {
        for op in ["=", "<>", "<", "<=", ">", ">="] {
            selects.push(format!("SELECT _id FROM t WHERE n {op} {n} ORDER BY _id"));
            selects.push(format!(
                "SELECT _id, CASE WHEN n {op} {n} THEN 1 ELSE 0 END, {n} FROM t ORDER BY _id"
            ));
        }
        selects.push(format!(
            "SELECT _id FROM t WHERE n IN (1, {n}) ORDER BY _id"
        ));
        selects.push(format!(
            "SELECT _id FROM t WHERE n BETWEEN {n} AND {n} ORDER BY _id"
        ));
    }
    let mut lite = sqlite(&docs).await;
    for t in targets() {
        let scratch = Scratch::new(&t, "whole_numbers");
        let c = scratch.name();
        seed(&t, DB, c, docs.clone()).await;
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        for sql in &selects {
            let on_mongo = sql.replace("FROM t", &format!("FROM {c}"));
            let on_mongo = on_mongo.replace("JOIN t", &format!("JOIN {c}"));
            let out = run(&mut s, &on_mongo).await;
            let out = out.unwrap_or_else(|e| panic!("{}: {on_mongo}: {e}", t.name));
            let whole = |row: &Vec<Value>| {
                let value = |value: &Value| match value {
                    Value::Int(n) => *n,
                    other => panic!("{}: {sql}: {other:?}", t.name),
                };
                row.iter().map(value).collect::<Vec<i64>>()
            };
            let got: Vec<_> = out.rows.iter().map(whole).collect();
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql.clone())).fetch_all(&mut lite);
            let rows = rows.await.unwrap();
            let want = rows
                .iter()
                .map(|row| (0..row.len()).map(|i| row.get::<i64, _>(i)).collect());
            let want: Vec<Vec<i64>> = want.collect();
            assert_eq!(got, want, "{}: {sql}", t.name);
        }
    }
}

/// What §6 of the spec says of the databases where it is another way: a `NULL` is before every
/// value, as in SQLite, and a text is as long as its characters.
#[tokio::test(flavor = "multi_thread")]
async fn a_null_is_first_and_a_length_counts_characters() {
    let docs = vec![
        doc! {"_id": 1, "n": 5, "s": "ação"},
        doc! {"_id": 2, "n": Bson::Null, "s": "a"},
        doc! {"_id": 3, "s": ""},
        doc! {"_id": 4, "n": -5},
    ];
    let mut lite = sqlite(&docs).await;
    for t in targets() {
        let scratch = Scratch::new(&t, "null_and_length");
        let c = scratch.name();
        seed(&t, DB, c, docs.clone()).await;
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        let n = Cell::Number;
        for (sql, first) in [
            ("SELECT _id FROM t ORDER BY n, _id", [2.0, 3.0, 4.0, 1.0]),
            (
                "SELECT _id FROM t ORDER BY n DESC, _id",
                [1.0, 4.0, 2.0, 3.0],
            ),
        ] {
            let want: Vec<_> = first.map(|id| vec![n(id)]).to_vec();
            let on_mongo = sql.replace("FROM t", &format!("FROM {c}"));
            assert_eq!(through(&mut s, &on_mongo).await.1, want, "{}", t.name);
            assert_eq!(on_sqlite(&mut lite, sql).await.1, want, "{sql}");
        }
        let sql = "SELECT LENGTH(s), LENGTH('ação') FROM t ORDER BY _id";
        let on_mongo = sql.replace("FROM t", &format!("FROM {c}"));
        let want = [n(4.0), n(1.0), n(0.0), Cell::Null].map(|of| vec![of, n(4.0)]);
        assert_eq!(through(&mut s, &on_mongo).await.1, want, "{}", t.name);
        assert_eq!(on_sqlite(&mut lite, sql).await.1, want);
    }
}

/// Every function that the program knows, of a value, of a `null` and of a missing field.
#[tokio::test(flavor = "multi_thread")]
async fn every_function_of_the_list_runs() {
    let number = |n: f64| Cell::Number(n);
    let yes = || text("y");
    let is = |what: &str| format!("CASE WHEN {what} THEN 'y' END");
    // What each gives of the value, and of nothing.
    let functions = [
        ("COUNT(n)".to_string(), number(1.0), number(0.0)),
        ("COUNT(DISTINCT s)".into(), number(1.0), number(0.0)),
        ("COUNT(*)".into(), number(1.0), number(1.0)),
        ("SUM(n)".into(), number(-2.25), number(0.0)),
        ("AVG(n)".into(), number(-2.25), Cell::Null),
        ("MIN(s)".into(), text(" Ab "), Cell::Null),
        (
            "MAX(d)".into(),
            date("2026-05-17T10:30:15.000Z"),
            Cell::Null,
        ),
        ("COALESCE(n, 7)".into(), number(-2.25), number(7.0)),
        ("COALESCE(n, i, s)".into(), number(-2.25), Cell::Null),
        ("IFNULL(s, 'none')".into(), text(" Ab "), text("none")),
        ("NULLIF(i, 8)".into(), number(7.0), Cell::Null),
        ("LOWER(s)".into(), text(" ab "), Cell::Null),
        ("UPPER(s)".into(), text(" AB "), Cell::Null),
        ("LENGTH(s)".into(), number(4.0), Cell::Null),
        ("TRIM(s)".into(), text("Ab"), Cell::Null),
        ("SUBSTRING(s, 2)".into(), text("Ab "), Cell::Null),
        ("SUBSTRING(s, 2, 1)".into(), text("A"), Cell::Null),
        ("SUBSTR(s, 2, 1)".into(), text("A"), Cell::Null),
        ("CONCAT(s, '!')".into(), text(" Ab !"), Cell::Null),
        ("ABS(n)".into(), number(2.25), Cell::Null),
        ("ROUND(n)".into(), number(-2.0), Cell::Null),
        ("ROUND(n, 1)".into(), number(-2.2), Cell::Null),
        ("CEIL(n)".into(), number(-2.0), Cell::Null),
        ("FLOOR(n)".into(), number(-3.0), Cell::Null),
        ("YEAR(d)".into(), number(2026.0), Cell::Null),
        ("MONTH(d)".into(), number(5.0), Cell::Null),
        ("DAY(d)".into(), number(17.0), Cell::Null),
        ("HOUR(d)".into(), number(10.0), Cell::Null),
        ("EXTRACT(MINUTE FROM d)".into(), number(30.0), Cell::Null),
        (
            "DATE(d)".into(),
            date("2026-05-17T00:00:00.000Z"),
            Cell::Null,
        ),
        (
            "DATE_TRUNC('month', d)".into(),
            date("2026-05-01T00:00:00.000Z"),
            Cell::Null,
        ),
        (is("NOW() > d"), yes(), Cell::Null),
        (is("CURRENT_DATE > d"), yes(), Cell::Null),
        (is("CURRENT_TIMESTAMP > d"), yes(), Cell::Null),
        ("CAST(i AS TEXT)".into(), text("7"), Cell::Null),
        ("CAST('12' AS INT) + i".into(), number(19.0), Cell::Null),
        (
            is("o = ObjectId('65a1b2c3d4e5f60718293a4b')"),
            yes(),
            Cell::Null,
        ),
        (is("d < ISODate('2026-05-18')"), yes(), Cell::Null),
        (
            is("u = UUID('00112233-4455-6677-8899-aabbccddeeff')"),
            yes(),
            Cell::Null,
        ),
    ];
    // An error shows the whole list.
    let list = translate("SELECT NO_SUCH(a) FROM t").unwrap_err().message();
    let known: Vec<&str> = list.rsplit(": ").next().unwrap().split(", ").collect();
    let known: Vec<&str> = known
        .iter()
        .map(|name| name.trim_end_matches('.'))
        .collect();
    assert!(known.len() > 25 && known.contains(&"COALESCE"), "{list}");
    let written: Vec<&str> = functions.iter().map(|(of, ..)| of.as_str()).collect();
    let is_written = |word: &str| {
        written.iter().any(|of| {
            let mut words = of.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            words.any(|other| other == word)
        })
    };
    let left: Vec<_> = known.iter().filter(|word| !is_written(word)).collect();
    assert!(left.is_empty(), "{left:?} of {list}");

    let id = bson::oid::ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
    let uuid = bson::Uuid::parse_str("00112233-4455-6677-8899-aabbccddeeff").unwrap();
    let value = doc! {
        "_id": 1, "s": " Ab ", "n": -2.25, "i": 7, "o": id, "u": uuid,
        "d": moment("2026-05-17 10:30:15"),
    };
    let mut null = doc! {"_id": 2};
    let names = value.keys().filter(|name| *name != "_id");
    null.extend(names.map(|name| (name.clone(), Bson::Null)));
    for t in targets() {
        let scratch = Scratch::new(&t, "select_functions");
        let docs = vec![value.clone(), null.clone(), doc! {"_id": 3}];
        seed(&t, DB, scratch.name(), docs).await;
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        for (of, of_value, of_nothing) in &functions {
            let aggregates = ["COUNT", "SUM", "AVG", "MIN(", "MAX"];
            let group = match aggregates.iter().any(|name| of.starts_with(name)) {
                true => "GROUP BY _id",
                false => "",
            };
            let sql = format!(
                "SELECT _id, {of} AS k FROM {} {group} ORDER BY _id",
                scratch.name()
            );
            let (_, rows) = through(&mut s, &sql).await;
            let got: Vec<_> = rows.into_iter().map(|mut row| row.remove(1)).collect();
            let want = [of_value, of_nothing, of_nothing].map(Clone::clone);
            assert_eq!(got, want, "{}: {of}", t.name);
        }
    }
}

/// §5.1 of the spec: a path whose first part is the name of a column is inside the column when
/// that is a field with another name, and is the field when it is anything else. SQLite has no
/// documents: the same order, said with `t.`, is what each one must be.
#[tokio::test(flavor = "multi_thread")]
async fn a_path_in_an_order_by_is_the_one_of_its_column() {
    let docs = |n: i32| {
        let of = |k: i32| doc! {"k": k % 7};
        doc! {"_id": n, "s": format!("s{}", n * 3 % 7), "d": of(n * 2), "x": of(n * 5)}
    };
    let docs: Vec<_> = (0..7).map(docs).collect();
    for t in targets() {
        let scratch = Scratch::new(&t, "select_path_order");
        seed(&t, DB, scratch.name(), docs.clone()).await;
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        let mut ids = async |columns: &str, by: &str| {
            let sql = format!(
                "SELECT _id, {columns} FROM {} t ORDER BY {by}",
                scratch.name()
            );
            let out = run(&mut s, &sql).await;
            let out = out.unwrap_or_else(|e| panic!("{}: {sql}: {e}", t.name));
            let ids = out.rows.into_iter().map(|mut row| row.remove(0));
            ids.collect::<Vec<_>>()
        };
        let (of_d, of_x) = (ids("s", "t.d.k").await, ids("s", "t.x.k").await);
        assert_ne!(of_d, of_x);
        for (columns, by, want) in [
            ("d AS x", "x.k", &of_d),
            ("d AS x", "x.k + 1", &of_d),
            ("d AS x", "t.x.k", &of_x),
            ("d AS x", "t.x.k + 1", &of_x),
            ("d AS x, x AS d", "x.k * 2", &of_d),
            ("d AS x, x AS d", "d.k * 2", &of_x),
            ("x", "x.k + 1", &of_x),
            ("LOWER(s) AS x", "x.k", &of_x),
            ("LOWER(s) AS x", "x.k + 1", &of_x),
        ] {
            assert_eq!(ids(columns, by).await, *want, "{}: {columns}: {by}", t.name);
        }
    }
}

/// §6 of the spec: a `CONCAT` with a `NULL` is `NULL`, as `||`, and SQLite leaves the part out.
#[tokio::test(flavor = "multi_thread")]
async fn a_concat_with_a_null_is_not_the_one_of_sqlite() {
    let docs = vec![
        doc! {"_id": 1, "s": "a"},
        doc! {"_id": 2, "s": Bson::Null},
        doc! {"_id": 3},
    ];
    let mut lite = sqlite(&docs).await;
    for t in targets() {
        let scratch = Scratch::new(&t, "select_concat");
        seed(&t, DB, scratch.name(), docs.clone()).await;
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        for (of, mongo, of_lite) in [
            ("CONCAT(s, '!')", Cell::Null, text("!")),
            ("s || '!'", Cell::Null, Cell::Null),
            ("CONCAT(COALESCE(s, ''), '!')", text("!"), text("!")),
        ] {
            let sql = |table: &str| format!("SELECT {of} AS k FROM {table} ORDER BY _id");
            let rows = |of: &Cell| [text("a!"), of.clone(), of.clone()].map(|cell| vec![cell]);
            let (_, got) = through(&mut s, &sql(scratch.name())).await;
            assert_eq!(got, rows(&mongo), "{}: {of}", t.name);
            let (_, got) = on_sqlite(&mut lite, &sql("t")).await;
            assert_eq!(got, rows(&of_lite), "SQLite: {of}");
        }
    }
}

/// Texts and names that are code, or its limits, in JavaScript, in SQL or in a pipeline: into
/// the database and back.
#[tokio::test(flavor = "multi_thread")]
async fn text_that_looks_like_code_stays_text() {
    let texts = [
        "it's",
        "say \"hi\"",
        "'); db.dropDatabase(); ('",
        "\"}]); quit(); //",
        "`${1 + 1}`",
        "${s}",
        "$s",
        "$$ROOT",
        "$$NOW",
        "$",
        "{\"$gt\": null}",
        "__proto__",
        "constructor",
        "/* a */ -- b",
        "*/ // ;",
        "a;\nSELECT 1",
        "a\\",
        "\\'",
        "\\u0041\\n\\x41",
        "line\u{2028}and\u{2029}paragraph",
        "tab\tline\r\nend\n",
        "100%_[a-z]^.*(?i)|$",
        "ação \u{1f980} e\u{301}",
        "\u{feff}bom\u{200b}",
        "</script>",
        "null",
        "",
    ];
    // The fields and the columns that have them, but for what the server refuses in a name.
    let names: Vec<_> = texts
        .iter()
        .filter(|text| !text.is_empty() && !text.starts_with('$') && !text.contains('.'))
        .collect();
    let of_sql = |text: &str| format!("'{}'", text.replace('\'', "''"));
    let of_name = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    for t in targets() {
        let mut scratch = Scratch::new(&t, "select_texts");
        let c = scratch.name().to_string();
        let odd = format!("{c} it's \"a\" `b` // \\ \u{2028} __proto__");
        let odd = scratch.also(odd).to_string();
        let docs: Vec<_> = (0..)
            .zip(texts)
            .map(|(i, s)| doc! {"_id": i, "s": s})
            .collect();
        seed(&t, DB, &c, docs.clone()).await;
        seed(&t, DB, &odd, docs).await;
        let mut s = open_with(&config(&t), Some(DB), &attended(), true).await;
        for (i, one) in (0..).zip(texts) {
            let (id, value) = (Cell::Number(f64::from(i)), text(one));
            let of = of_sql(one);
            let like = one
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let like = of_sql(&like);
            for rest in [
                format!("s FROM {c} WHERE s = {of}"),
                format!("s FROM {c} WHERE s IN ({of}, 7)"),
                format!("s FROM {c} WHERE s LIKE {like}"),
                format!("s FROM {c} WHERE CASE WHEN s LIKE {like} THEN 1 END = 1"),
                format!("s FROM {c} WHERE s || 'x' = {of} || 'x'"),
                format!("CASE s WHEN {of} THEN {of} END AS s FROM {c} WHERE s = {of}"),
                format!("{of} AS s FROM {c} WHERE _id = {i}"),
                format!("COALESCE(absent, {of}) AS s FROM {c} WHERE _id = {i}"),
                format!("MAX(s) AS s FROM {c} GROUP BY _id HAVING MAX(s) = {of}"),
                format!("s FROM {} WHERE s = {of}", of_name(&odd)),
            ] {
                let sql = format!("SELECT _id, {rest}");
                let want = [vec![id.clone(), value.clone()]];
                assert_eq!(through(&mut s, &sql).await.1, want, "{}: {sql}", t.name);
            }
            let sql = format!(
                "SELECT a._id, b.s FROM {c} a JOIN {} b ON b.s = a.s AND b.s = {of}",
                of_name(&odd)
            );
            let want = [vec![id, value]];
            assert_eq!(through(&mut s, &sql).await.1, want, "{}: {sql}", t.name);
        }

        let with_names = scratch.also(format!("{c}_names")).to_string();
        let fields = names
            .iter()
            .zip(0..)
            .map(|(name, i)| (name.to_string(), Bson::Int32(i)));
        let inside: Document = fields.clone().collect();
        let mut doc: Document = fields.collect();
        doc.insert("_id", 1);
        doc.insert("in", inside);
        seed(&t, DB, &with_names, vec![doc]).await;
        for (name, i) in names.iter().zip(0..) {
            let field = of_name(name);
            let want = [vec![Cell::Number(f64::from(i))]];
            for sql in [
                format!("SELECT {field} FROM {with_names} WHERE {field} = {i} ORDER BY {field}"),
                format!("SELECT x.{field} FROM {with_names} x WHERE x.{field} + 0 = {i}"),
                format!("SELECT x.in.{field} FROM {with_names} x WHERE x.in.{field} = {i}"),
                format!("SELECT _id + {i} - 1 AS {field} FROM {with_names} ORDER BY {field}"),
                format!(
                    "SELECT {field} FROM {with_names} GROUP BY {field} HAVING MAX({field}) = {i}"
                ),
                format!("SELECT DISTINCT {field} FROM {with_names}"),
                format!(
                    "SELECT {field}.{field} FROM {with_names} {field} JOIN {with_names} o \
                     ON o.{field} = {field}.{field}"
                ),
            ] {
                let (columns, rows) = through(&mut s, &sql).await;
                assert_eq!(columns, [name.to_string()], "{}: {sql}", t.name);
                assert_eq!(rows, want, "{}: {sql}", t.name);
            }
        }
    }
}
