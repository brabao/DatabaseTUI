//! A `SELECT` that a session of the program runs on the MongoDB servers of `compose.yaml`: its
//! columns and notes, its plan, and the transaction it reads in. What the translation answers is
//! in `tests/net_mongo_sql*.rs`.
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80 mongo80-rs`).

mod common;

use bson::doc;
use databasetui::db::types::*;
use databasetui::db::DbError;
use databasetui::i18n::{tr, Msg};
use databasetui::mongo::sql::{commented_script, translate};
use databasetui::plan;

use common::mongo::{assert_no_transaction_left, long_life, seed, targets, Scratch, DB};
use common::mongo_session::*;
use common::net::{config, Target};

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
            format!("SELECT SUM(total) AS s, MAX(total) AS m FROM {c} WHERE uf <> '2026-01-01'");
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
            let sql = format!("SELECT {column} AS n FROM {c} WHERE uf <> '2026-01-01'");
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
    let end = tr(Msg::SqlSelectAlone).trim_start_matches("{error}");
    assert!(hint.ends_with(end), "{hint}");
    drop(tab);
    assert_no_transaction_left(&t, c).await;
}
