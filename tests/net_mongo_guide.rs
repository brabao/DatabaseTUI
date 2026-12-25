//! The guide of SQL on MongoDB (`docs/en/guides/mongodb-sql.md`) on the servers of
//! `compose.yaml`: every example runs, and answers what the text around it says.
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80 mongo80-rs`).

mod common;

use bson::oid::ObjectId;
use bson::{doc, Bson, Document};
use databasetui::mongo::split_statements;
use databasetui::mongo::sql::{commented_script, translate};

use common::docs::{code_blocks, read, repo};
use common::mongo::{seed, targets, Scratch};
use common::mongo_session::{attended, open_with, run};
use common::mongo_sql::{moment, text, through, Cell};
use common::net::config;

/// The id of the customer Ana, which the guide has.
const ANA: &str = "65a1b2c3d4e5f60718293a4b";

/// The collections of the guide: orders 1 to 5, customers, shipments and logs.
fn collections() -> [(&'static str, Vec<Document>); 4] {
    let ana = ObjectId::parse_str(ANA).unwrap();
    let bia = ObjectId::parse_str("65a1b2c3d4e5f60718293a4c").unwrap();
    [
        (
            "orders",
            vec![
                doc! {"_id": 1, "status": "paid", "total": 120, "created_at": moment("2026-01-10"),
                "customer_id": ana, "tags": ["gift", "express"],
                "items": [{"price": 110, "quantity": 1}, {"price": 5, "quantity": 2}]},
                doc! {"_id": 2, "status": "paid", "total": 25, "created_at": moment("2026-01-20"),
                "customer_id": ana,
                "items": [{"price": 10, "quantity": 2}, {"price": 5, "quantity": 1}]},
                doc! {"_id": 3, "status": Bson::Null, "total": 50,
                "created_at": moment("2026-02-05"), "customer_id": bia, "tags": ["gift"],
                "items": [{"price": 50, "quantity": 1}]},
                doc! {"_id": 4, "total": 8, "created_at": moment("2026-01-15"), "customer_id": bia,
                "items": [{"price": 8, "quantity": 1}]},
                doc! {"_id": 5, "status": "new", "total": 500, "created_at": moment("2025-12-31")},
            ],
        ),
        (
            "customers",
            vec![
                doc! {"_id": ana, "name": "Ana", "surname": "Lima",
                "address": {"city": "Recife", "state": "PE"}},
                doc! {"_id": bia, "name": "Bia", "address": {"city": "Natal", "state": "RN"}},
                doc! {"_id": 3, "name": "Aldo", "address": {"city": "Natal", "state": "RN"}},
            ],
        ),
        (
            "shipments",
            vec![
                doc! {"_id": 1, "order": 1, "delivery note": "at the door", "carrier": "mail"},
                doc! {"_id": 2, "order": 2, "delivery note": "", "carrier": "road"},
            ],
        ),
        (
            "logs",
            vec![
                doc! {"_id": 1, "created_at": moment("2026-01-31"), "message": "a timeout: retry"},
                doc! {"_id": 2, "created_at": moment("2026-01-31"), "message": "retry: a timeout"},
                doc! {"_id": 3, "created_at": moment("2026-01-30"), "message": "a timeout: retry"},
            ],
        ),
    ]
}

fn n(n: impl Into<f64>) -> Cell {
    Cell::Number(n.into())
}

/// Each block of code of the guide, in order, with the rows of its last statement.
#[tokio::test(flavor = "multi_thread")]
async fn every_example_of_the_guide_runs() {
    let page = read(&repo().join("docs/en/guides/mongodb-sql.md"));
    let of_status = || {
        vec![
            vec![text("paid"), n(2), n(145)],
            vec![Cell::Null, n(2), n(58)],
        ]
    };
    let one = |cell: Cell| vec![vec![cell]];
    // `None` for what is not as simple as a cell.
    let answers = [
        // A first query, and its JavaScript.
        Some(of_status()),
        Some(of_status()),
        // A path.
        Some(vec![
            vec![text("Aldo"), text("Natal"), text("RN")],
            vec![text("Ana"), text("Recife"), text("PE")],
        ]),
        // Arrays.
        Some(one(n(0))),
        None,
        Some(one(n(1))),
        // Dates: with `DATE`, and with a text.
        None,
        Some(vec![]),
        Some(vec![vec![text("old"), n(5)]]),
        // ObjectId.
        None,
        // Quotes.
        Some(vec![vec![n(1), text("at the door")]]),
        // LIKE.
        Some(one(n(1))),
        // JOIN.
        None,
        // An aggregate of nothing.
        Some(vec![vec![n(0), n(0), Cell::Null]]),
        // With JavaScript.
        None,
        // CONCAT.
        Some(vec![
            vec![text("Ana Lima")],
            vec![text("Bia ")],
            vec![text("Aldo ")],
        ]),
    ];
    let blocks: Vec<_> = code_blocks(&page)
        .into_iter()
        .filter(|(language, _)| language != "sh")
        .collect();
    assert_eq!(blocks.len(), answers.len());
    for t in targets() {
        let scratch = Scratch::database(&t, "guide");
        for (name, docs) in collections() {
            seed(&t, scratch.db(), name, docs).await;
        }
        let mut s = open_with(&config(&t), Some(scratch.db()), &attended(), true).await;
        for ((_, code), want) in blocks.iter().zip(&answers) {
            let mut last = None;
            for range in split_statements(code) {
                let statement = &code[range];
                let out = run(&mut s, statement).await;
                last = Some(out.unwrap_or_else(|e| panic!("{}: {statement}: {e}", t.name)));
            }
            assert!(last.is_some(), "{code}");
            if let Some(want) = want {
                let sql = code.trim_start();
                let is_select = sql.starts_with("SELECT");
                let got = match is_select {
                    true => through(&mut s, sql).await.1,
                    // The script of the first query, which the test of the translator compares.
                    false => through(&mut s, code).await.1,
                };
                let (mut got, mut want) = (got, want.clone());
                if !code.contains("ORDER BY") {
                    let key = |row: &Vec<Cell>| format!("{row:?}");
                    got.sort_by_key(key);
                    want.sort_by_key(key);
                }
                assert_eq!(got, want, "{}: {code}", t.name);
            }
        }
    }
}

/// What the text says of the examples, and of what is a little different from them.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_guide_says_is_so() {
    for t in targets() {
        let scratch = Scratch::database(&t, "guide_text");
        for (name, docs) in collections() {
            seed(&t, scratch.db(), name, docs).await;
        }
        let mut s = open_with(&config(&t), Some(scratch.db()), &attended(), true).await;
        // The ids of `rest`, in its order.
        for (rest, want) in [
            // Arrays.
            ("orders WHERE tags = 'gift' ORDER BY _id", &[1, 3][..]),
            ("orders WHERE items.price < 10 ORDER BY _id", &[1, 2, 4]),
            (
                "orders WHERE NOT (items.price < 10) ORDER BY _id",
                &[1, 2, 3],
            ),
            // One month from a date, and with a text.
            (
                "orders WHERE created_at >= DATE '2026-01-01' \
                 AND created_at < DATE '2026-01-01' + INTERVAL '1 month' ORDER BY _id",
                &[1, 2, 4],
            ),
            ("orders WHERE created_at < '2026-02-01'", &[]),
            // ObjectId.
            (
                "orders WHERE customer_id = ObjectId('65a1b2c3d4e5f60718293a4b') ORDER BY _id",
                &[1, 2],
            ),
            ("orders WHERE customer_id = '65a1b2c3d4e5f60718293a4b'", &[]),
            // Quotes, names and the case of letters.
            ("shipments WHERE carrier = \"mail\"", &[]),
            ("shipments WHERE Carrier = 'mail'", &[]),
            ("shipments WHERE Carrier IS NULL ORDER BY _id", &[1, 2]),
            ("no_such_collection", &[]),
            ("customers WHERE name LIKE 'al%'", &[]),
            ("customers WHERE name ILIKE 'al%'", &[3]),
            // `NULL`.
            ("orders WHERE status <> 'paid'", &[5]),
            ("orders ORDER BY status, _id", &[3, 4, 5, 1, 2]),
            ("orders ORDER BY status DESC, _id", &[1, 2, 5, 3, 4]),
        ] {
            let sql = format!("SELECT _id FROM {rest}");
            let (_, rows) = through(&mut s, &sql).await;
            let want: Vec<_> = want.iter().map(|id| vec![n(*id)]).collect();
            assert_eq!(rows, want, "{}: {sql}", t.name);
        }
        // What an expression gives, for the order 1.
        for (expression, want) in [
            ("ROUND(2.5)", n(2)),
            ("CAST(3.7 AS INT)", n(3)),
            ("LENGTH('ação')", n(4)),
            ("5 / 2", n(2.5)),
            ("LOWER('AÇÃO')", text("aÇÃo")),
            (
                "CAST(DATE '2026-01-31' AS TEXT)",
                text("2026-01-31T00:00:00.000Z"),
            ),
            ("CAST(5.0 AS TEXT)", text("5")),
            ("CONCAT('a', NULL)", Cell::Null),
            ("CONCAT(status, CAST(total AS TEXT))", text("paid120")),
            ("LOWER(total)", text("120")),
            ("SUBSTRING(created_at, 1, 4)", text("2026")),
            ("DATE '2026-01-02' - DATE '2026-01-01'", n(86_400_000)),
            ("CASE WHEN 'Z' < 'a' AND 'é' > 'z' THEN 1 ELSE 0 END", n(1)),
            ("CASE WHEN 'a%b' LIKE 'a\\%b' THEN 1 ELSE 0 END", n(1)),
            ("CASE WHEN 'axb' LIKE 'a\\%b' THEN 1 ELSE 0 END", n(0)),
        ] {
            let sql = format!("SELECT {expression} AS a FROM orders WHERE _id = 1");
            let (_, rows) = through(&mut s, &sql).await;
            assert_eq!(rows, [[want]], "{}: {sql}", t.name);
        }
        // The orders of a customer, with the name of the last one first.
        let sql = "SELECT o._id, c.name FROM orders o JOIN customers c ON c._id = o.customer_id \
                   WHERE c.address.state = 'PE' ORDER BY o.created_at DESC LIMIT 20";
        let want = [2, 1].map(|id| vec![n(id), text("Ana")]);
        assert_eq!(through(&mut s, sql).await.1, want, "{}", t.name);
        let sql = "SELECT * FROM orders o JOIN customers c ON c._id = o.customer_id";
        let out = run(&mut s, sql).await.unwrap();
        assert_eq!((out.columns.len(), out.rows.len()), (2, 4), "{}", t.name);
        // A name in an expression of an `ORDER BY`.
        for (by, first) in [("total * 2", 5), ("o.total * 2", 4)] {
            let sql = format!("SELECT -total AS total, _id FROM orders o ORDER BY {by} LIMIT 1");
            assert_eq!(through(&mut s, &sql).await.1[0][1], n(first), "{sql}");
        }
        // The stages that the table gives for what SQL does not do here.
        for stage in [
            "{$setWindowFields: {sortBy: {_id: 1}, output: {sum: {$sum: '$total', \
             window: {documents: ['unbounded', 'current']}}}}}",
            "{$project: {first: {$arrayElemAt: ['$items', 0]}}}",
        ] {
            let js = format!("db.orders.aggregate([{stage}])");
            assert_eq!(run(&mut s, &js).await.unwrap().rows.len(), 5, "{js}");
        }
        // The price of every item.
        let js = "db.orders.aggregate([{$unwind: '$items'}, \
                  {$group: {_id: null, total: {$sum: '$items.price'}}}])";
        let out = run(&mut s, js).await.unwrap();
        assert_eq!(out.columns, ["_id", "total"], "{}", t.name);
        assert_eq!(format!("{:?}", out.rows[0][1]), "Int(188)", "{}", t.name);

        // When a note shows.
        for (sql, notes) in [
            (
                "SELECT _id FROM orders WHERE created_at >= '2026-01-01'",
                true,
            ),
            (
                "SELECT COUNT(*) AS n, SUM(total) AS s, MAX(total) AS m FROM orders \
                 WHERE created_at >= '2026-01-01'",
                true,
            ),
            // Rows that may be wrong.
            (
                "SELECT CASE WHEN created_at >= '2026-01-01' THEN 'new' ELSE 'old' END AS age, \
                 COUNT(*) AS orders FROM orders GROUP BY 1",
                true,
            ),
            // Documents that add up to 0: only the count tells.
            (
                "SELECT SUM(total - total) AS s FROM orders WHERE status <> '2026-01-01'",
                true,
            ),
            (
                "SELECT COUNT(*) AS n, SUM(total - total) AS s FROM orders \
                 WHERE status <> '2026-01-01'",
                false,
            ),
        ] {
            let out = run(&mut s, sql).await.unwrap();
            assert_eq!(out.log.len(), usize::from(notes), "{}: {sql}", t.name);
        }
        let sql = "SELECT _id FROM orders WHERE created_at >= '2026-01-01'";
        let out = run(&mut s, sql).await.unwrap();
        let note = translate(sql).unwrap().notes[0].message();
        assert!(note.contains("`DATE '…'`"), "{note}");
        assert_eq!(out.log, [note], "{}", t.name);

        // The JavaScript shown is run as any other: a missing field is missing.
        let sql = "SELECT _id, status FROM orders WHERE _id = 4";
        let script = commented_script(sql, &translate(sql).unwrap().js);
        let of_select = run(&mut s, sql).await.unwrap();
        let of_script = run(&mut s, &script).await.unwrap();
        assert_eq!(of_select.columns, ["_id", "status"], "{}", t.name);
        assert_eq!(of_script.columns, ["_id"], "{}", t.name);

        // What fails the whole query.
        for sql in [
            "SELECT LENGTH(total) AS a FROM orders",
            "SELECT CONCAT(status, total) AS a FROM orders",
            "SELECT total / 0 AS a FROM orders",
            "SELECT total % 0 AS a FROM orders",
            "SELECT CASE WHEN total > 0 THEN 1 ELSE 1 / 0 END AS a FROM orders",
        ] {
            assert!(run(&mut s, sql).await.is_err(), "{}: {sql}", t.name);
        }
    }
}
