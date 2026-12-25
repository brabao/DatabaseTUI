//! What a `SELECT` with aggregates, `GROUP BY`, `HAVING` or `DISTINCT` answers on the MongoDB
//! servers of `compose.yaml`: the same rows as SQLite for the same documents, but for what §6 of
//! `docs/superpowers/specs/2026-12-23-sql-para-mongo-design.md` lists.
//!
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80`).

mod common;

use bson::{doc, Bson, Document};
use databasetui::mongo::sql::translate;

use common::mongo::{seed, targets, Scratch, DB};
use common::mongo_session::{open, run};
use common::mongo_sql::{
    check_rows, check_select, date, execute, moment, on_mongo, sqlite, text, Cell, Random,
};

/// Documents with few different values in the keys `k`, `l`, `j` and `e`, numbers in `n` and
/// `m`, texts in `s` and any value in `v`; and all of them `null` or missing in some.
fn documents() -> Vec<Document> {
    let text = |text: &str| Some(Bson::String(text.into()));
    let nothing = [None, Some(Bson::Null)];
    let texts = [&nothing[..], &[text("a"), text("A"), text("b")]].concat();
    let numbers = [
        &nothing[..],
        &[
            Some(Bson::Int32(1)),
            Some(Bson::Double(1.0)),
            Some(Bson::Int32(0)),
            Some(Bson::Double(2.5)),
            Some(Bson::Int32(-3)),
        ],
    ]
    .concat();
    let others = [
        text(""),
        text("10"),
        text("$n"),
        Some(Bson::Boolean(false)),
        Some(Bson::Boolean(true)),
        Some(Bson::DateTime(moment("2026-01-01"))),
        Some(Bson::DateTime(moment("2026-06-15 10:30:00"))),
    ];
    let any = [&texts[..], &numbers[2..], &others].concat();
    let mut random = Random(0x2026_1225_0004);
    let mut docs = Vec::new();
    for id in 0..150 {
        let mut doc = doc! {"_id": id};
        for (name, values) in [
            ("k", &texts[..]),
            ("l", &texts),
            ("j", &numbers[..4]),
            ("e", &any),
            ("n", &numbers),
            ("m", &numbers),
            ("s", &texts),
            ("v", &any),
        ] {
            if let Some(value) = random.of(values) {
                doc.insert(name, value.clone());
            }
        }
        docs.push(doc);
    }
    docs
}

/// Queries that mean the same in both. With no `ORDER BY`, the order of the rows does not
/// count.
const QUERIES: &[&str] = &[
    // Without a `GROUP BY`.
    "SELECT COUNT(*) FROM t",
    "SELECT COUNT(*), COUNT(v), COUNT(DISTINCT v), COUNT(1), COUNT(NULL) FROM t",
    "SELECT SUM(n) AS s, AVG(n) AS a, MIN(n), MAX(n), MIN(v), MAX(v), MIN(s), MAX(s) FROM t",
    "SELECT 'x' AS k, COUNT(*) AS n, NULL AS z, 0 AS o FROM t",
    "SELECT COUNT(*) + 1 AS n, SUM(n) * 2 - COUNT(m) AS m, COALESCE(MAX(s), 'none') AS s FROM t",
    "SELECT COUNT(*) AS n FROM t WHERE n > 1",
    "SELECT COUNT(*) AS n, MAX(v) AS m FROM t WHERE 1 = 2",
    "SELECT SUM(n) AS s, MIN(n) AS m FROM t WHERE n IS NULL",
    "SELECT COUNT(*) AS n FROM t HAVING COUNT(*) > 5",
    "SELECT COUNT(*) AS n FROM t HAVING COUNT(*) = 0",
    "SELECT COUNT(*) AS n, 1 AS x FROM t WHERE k = 'z' HAVING MAX(n) IS NULL",
    "SELECT COUNT(*) AS n, MAX(n) AS m FROM t ORDER BY m LIMIT 1",
    "SELECT COUNT(*) AS n FROM t LIMIT 0",
    "SELECT COUNT(*) AS n FROM t LIMIT 5 OFFSET 1",
    "SELECT DISTINCT COUNT(*) AS n FROM t",
    "SELECT CASE WHEN COUNT(*) > 0 THEN SUM(n) / COUNT(*) END AS m FROM t",
    "SELECT COUNT(DISTINCT n) AS a, COUNT(DISTINCT n + m) AS b, COUNT(DISTINCT LOWER(s)) AS c FROM t",
    // Groups.
    "SELECT k, COUNT(*) FROM t GROUP BY k",
    "SELECT k, COUNT(*), COUNT(v), COUNT(DISTINCT v) FROM t GROUP BY k",
    "SELECT k, l, COUNT(*) FROM t GROUP BY k, l",
    "SELECT k, l, j, COUNT(*) FROM t GROUP BY k, l, j",
    "SELECT e, COUNT(*), MIN(v), MAX(v) FROM t GROUP BY e",
    "SELECT j, MIN(n), MAX(m), AVG(n), SUM(n) FROM t GROUP BY j",
    "SELECT COUNT(*) FROM t GROUP BY k",
    "SELECT k FROM t GROUP BY k",
    "SELECT k AS l, l AS k, COUNT(*) AS n FROM t GROUP BY t.k, t.l",
    "SELECT LOWER(k), COUNT(*) FROM t GROUP BY LOWER(k)",
    "SELECT LOWER(k) AS x, COUNT(*) FROM t GROUP BY x",
    "SELECT LOWER(k) AS k, COUNT(*) FROM t GROUP BY k",
    "SELECT n + 1 AS x, k, SUM(m) AS s FROM t GROUP BY 1, 2",
    "SELECT 'x' AS x, COUNT(*) FROM t GROUP BY 1",
    "SELECT 'x' AS x, COUNT(*) FROM t GROUP BY k",
    "SELECT CASE WHEN n > 1 THEN 'g' WHEN n <= 1 THEN 'p' END AS x, COUNT(*) FROM t GROUP BY x",
    "SELECT k || '-' || l AS x, COUNT(*), LENGTH(k) AS y FROM t GROUP BY k, l",
    "SELECT k, SUM(n * m) AS a, SUM(CASE WHEN v IS NULL THEN 1 ELSE 0 END) AS b FROM t GROUP BY k",
    "SELECT k, MAX(n) - MIN(n) AS d FROM t GROUP BY k",
    "SELECT k AS _id, l AS a0, COUNT(*) AS k0, MAX(n) AS a1, MIN(n) AS r FROM t GROUP BY k, l",
    // Which groups stay.
    "SELECT k FROM t GROUP BY k HAVING COUNT(*) > 30",
    "SELECT k, l FROM t GROUP BY k, l HAVING k IS NULL AND COUNT(*) > 1",
    "SELECT k, l FROM t GROUP BY k, l HAVING NOT (k = 'a' OR l = 'b')",
    "SELECT k, l FROM t GROUP BY k, l HAVING NOT (MAX(n) > 1 AND k <> 'a')",
    "SELECT k, l FROM t GROUP BY k, l HAVING MIN(n) < MAX(m)",
    "SELECT k, l FROM t GROUP BY k, l HAVING NOT (MIN(n) < MAX(m))",
    "SELECT k, l FROM t GROUP BY k, l HAVING AVG(n) BETWEEN 0 AND 1 OR SUM(m) IN (0, 2.5)",
    "SELECT k, l FROM t GROUP BY k, l HAVING k <> l OR MAX(s) LIKE 'b%'",
    "SELECT k FROM t GROUP BY k, l HAVING COUNT(DISTINCT v) > 3 AND LOWER(l) = 'a'",
    "SELECT LOWER(k) AS x FROM t GROUP BY LOWER(k) HAVING LOWER(k) = 'a' OR LOWER(k) IS NULL",
    // In which order.
    "SELECT k, COUNT(*) AS n FROM t GROUP BY k ORDER BY n DESC, k",
    "SELECT k, COUNT(*) FROM t GROUP BY k ORDER BY COUNT(*), k DESC",
    "SELECT k FROM t GROUP BY k ORDER BY MAX(_id) DESC",
    "SELECT k, l, SUM(n) AS x FROM t GROUP BY k, l ORDER BY x * -1, l, k LIMIT 7 OFFSET 3",
    "SELECT e FROM t GROUP BY e ORDER BY e DESC",
    "SELECT LOWER(k) AS k, l FROM t GROUP BY LOWER(k), l ORDER BY LOWER(k) DESC, l",
    "SELECT -j AS j, COUNT(*) FROM t GROUP BY -j ORDER BY -j",
    "SELECT _id, -_id AS a FROM t ORDER BY -_id LIMIT 3",
    // Rows that are not the same.
    "SELECT DISTINCT k FROM t",
    "SELECT DISTINCT k, l FROM t",
    "SELECT DISTINCT e, 1 AS x, NULL AS y FROM t",
    "SELECT DISTINCT 1 AS x FROM t",
    "SELECT DISTINCT j FROM t ORDER BY j DESC",
    "SELECT DISTINCT k, l FROM t ORDER BY 2, k DESC LIMIT 5 OFFSET 2",
    "SELECT DISTINCT LOWER(k) AS k, n + m AS x FROM t ORDER BY k, x",
    "SELECT DISTINCT -j AS j FROM t ORDER BY -j",
    "SELECT DISTINCT COUNT(*) AS n FROM t GROUP BY k, l ORDER BY n",
    "SELECT DISTINCT k, MAX(j) AS m FROM t GROUP BY k, l HAVING COUNT(*) > 2 ORDER BY MAX(j), k",
    "SELECT DISTINCT k AS _id, l AS k0 FROM t WHERE n > 0 ORDER BY k0, _id",
];

/// With the documents, with a collection that is empty and with one that does not exist.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_with_groups_answers_as_in_sqlite() {
    let docs = documents();
    for t in targets() {
        let scratch = Scratch::new(&t, "group_as_sqlite");
        let empty = Scratch::new(&t, "group_as_sqlite_empty");
        seed(&t, DB, scratch.name(), docs.clone()).await;
        let mut mongo = open(&t).await;
        let create = format!("db.createCollection(\"{}\")", empty.name());
        run(&mut mongo, &create).await.unwrap();
        let (mut lite, mut nothing) = (sqlite(&docs).await, sqlite(&docs).await);
        execute(&mut nothing, "DELETE FROM t").await;
        for sql in QUERIES {
            check_select((&mut mongo, scratch.name()), &mut lite, (sql, sql), t.name).await;
            for name in [empty.name(), "no_such_collection"] {
                check_select((&mut mongo, name), &mut nothing, (sql, sql), t.name).await;
            }
        }
    }
}

/// A random `SELECT` with groups.
struct Selects(Random);

impl Selects {
    fn keys(&mut self) -> Vec<String> {
        let all = [
            "k",
            "t.l",
            "j",
            "e",
            "LOWER(k)",
            "COALESCE(l, '-')",
            "n * 2",
            "k || l",
            "CASE WHEN n > 1 THEN 'g' ELSE k END",
        ];
        let mut keys = Vec::new();
        for _ in 0..1 + self.0.below(3) {
            let key = self.0.of(&all).to_string();
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys
    }

    fn aggregate(&mut self) -> String {
        let all = [
            "COUNT(*)",
            "COUNT(v)",
            "COUNT(DISTINCT v)",
            "COUNT(DISTINCT LOWER(s))",
            "SUM(n)",
            "SUM(n * m)",
            "SUM(CASE WHEN n > 1 THEN 1 ELSE 0 END)",
            "AVG(n)",
            "MIN(n)",
            "MAX(n + m)",
            "MIN(v)",
            "MAX(v)",
            "MIN(s)",
            "MAX(COALESCE(s, k))",
        ];
        self.0.of(&all).to_string()
    }

    /// An aggregate that gives a number or `NULL`.
    fn number(&mut self) -> String {
        let all = [
            "COUNT(*)",
            "COUNT(v)",
            "COUNT(DISTINCT e)",
            "SUM(m)",
            "AVG(m)",
            "MIN(n)",
            "MAX(m)",
        ];
        self.0.of(&all).to_string()
    }

    fn having(&mut self, keys: &[String], depth: usize) -> String {
        if depth > 0 && self.0.below(2) == 0 {
            let a = self.having(keys, depth - 1);
            if self.0.below(3) == 0 {
                return format!("NOT ({a})");
            }
            let b = self.having(keys, depth - 1);
            let word = self.0.of(&["AND", "OR"]);
            return format!("({a}) {word} ({b})");
        }
        let op = *self.0.of(&["=", "<>", "<", "<=", ">", ">="]);
        let n = *self.0.of(&["0", "1", "2", "2.5", "4"]);
        let not = *self.0.of(&["", "NOT "]);
        let number = self.number();
        match self.0.below(6) {
            0 | 1 => format!("{number} {op} {n}"),
            2 => format!("{number} {op} {}", self.number()),
            3 => format!("{number} IS {not}NULL"),
            4 => {
                let op = self.0.of(&["=", "<>"]);
                let value = self.0.of(&["'a'", "'b'", "1", "MIN(s)"]);
                format!("{} {op} {value}", self.0.of(keys))
            }
            _ => format!("{} IS {not}NULL", self.0.of(keys)),
        }
    }

    fn select(&mut self) -> String {
        let is_grouped = self.0.below(6) > 0;
        let keys = if is_grouped { self.keys() } else { Vec::new() };
        let mut columns: Vec<String> = Vec::new();
        for key in &keys {
            if self.0.below(4) > 0 {
                columns.push(key.clone());
            }
        }
        for _ in 0..usize::from(columns.is_empty()) + self.0.below(3) {
            columns.push(self.aggregate());
        }
        if self.0.below(5) == 0 {
            columns.push(format!("{} + {} * 2", self.number(), self.number()));
        }
        // `c0` is a field of no document.
        let named: Vec<_> = (0..)
            .zip(&columns)
            .map(|(i, c)| format!("{c} AS c{i}"))
            .collect();
        let distinct = *self.0.of(&["", "", "DISTINCT "]);
        let filter = *self
            .0
            .of(&["", "", " WHERE n > 0", " WHERE k <> 'a'", " WHERE 1 = 2"]);
        let mut sql = format!("SELECT {distinct}{} FROM t{filter}", named.join(", "));
        let mut by = Vec::new();
        for key in &keys {
            let place = columns.iter().position(|column| column == key);
            by.push(match (self.0.below(3), place) {
                (0, Some(i)) => format!("c{i}"),
                (1, Some(i)) => (i + 1).to_string(),
                _ => key.clone(),
            });
        }
        if is_grouped {
            sql += &format!(" GROUP BY {}", by.join(", "));
        }
        if self.0.below(2) == 0 {
            let some = ["COUNT(*)".to_string()];
            let of = if is_grouped { &keys[..] } else { &some };
            sql += &format!(" HAVING {}", self.having(of, 2));
        }
        if self.0.below(2) == 0 {
            // By all the columns: two rows in any order are the same.
            let mut order: Vec<String> = Vec::new();
            for (i, column) in columns.iter().enumerate() {
                let by = match self.0.below(3) {
                    0 => column.clone(),
                    1 => (i + 1).to_string(),
                    _ => format!("c{i}"),
                };
                let direction = self.0.of(&["", " DESC"]);
                order.insert(self.0.below(i + 1), format!("{by}{direction}"));
            }
            sql += &format!(" ORDER BY {}", order.join(", "));
            sql += *self
                .0
                .of(&["", " LIMIT 5", " LIMIT 5 OFFSET 2", " LIMIT 0"]);
        }
        sql
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn random_groups_are_the_ones_of_sqlite() {
    let docs = documents();
    let seed_of_selects = 0x5eed_2026_1226;
    for t in targets() {
        let scratch = Scratch::new(&t, "random_groups");
        seed(&t, DB, scratch.name(), docs.clone()).await;
        let (mut mongo, mut lite) = (open(&t).await, sqlite(&docs).await);
        let mut selects = Selects(Random(seed_of_selects));
        let mut found = 0;
        for n in 0..2_000 {
            let sql = selects.select();
            let what = format!("{}, seed {seed_of_selects:#x}, SELECT {n}", t.name);
            let both = (sql.as_str(), sql.as_str());
            let rows = check_select((&mut mongo, scratch.name()), &mut lite, both, &what).await;
            found += usize::from(rows > 1);
        }
        // One that finds nothing says little.
        assert!(found > 800, "{found}");
    }
}

/// §6 of the spec: what the documentation says that is not as in SQL.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_aggregate_does_that_is_not_as_in_sql() {
    let decimal = |text: &str| Bson::Decimal128(text.parse().unwrap());
    let docs = vec![
        doc! {"_id": 1, "g": "mixed", "v": 1, "a": [1, 2], "i": [{"p": 1}, {"p": 2}]},
        doc! {"_id": 2, "g": "mixed", "v": 3_i64, "a": [2, 1], "i": [{"p": 5}]},
        doc! {"_id": 3, "g": "mixed", "v": 2.5, "a": [1, 2], "i": {"p": 7}},
        doc! {"_id": 4, "g": "mixed", "v": decimal("0.10"), "a": []},
        doc! {"_id": 5, "g": "text", "v": "10", "a": "x"},
        doc! {"_id": 6, "g": "text", "v": true},
        doc! {"_id": 7, "g": "text", "v": Bson::Null},
        doc! {"_id": 8, "g": "big", "v": i64::MAX},
        doc! {"_id": 9, "g": "big", "v": 1_i64},
        doc! {"_id": 10, "g": "nan", "v": f64::NAN},
        doc! {"_id": 11, "g": "nan", "v": 5},
        doc! {"_id": 12, "g": "zeros", "v": 0, "a": false},
        doc! {"_id": 13, "g": "zeros", "v": "", "a": 0},
        doc! {"_id": 14, "g": "none"},
    ];
    let n = Cell::Number;
    for t in targets() {
        let scratch = Scratch::new(&t, "not_as_in_sql_group");
        seed(&t, DB, scratch.name(), docs.clone()).await;
        let mut s = open(&t).await;
        for (columns, group, want) in [
            // Every kind of number together.
            (
                "SUM(v) AS a, AVG(v) AS b, COUNT(v) AS c",
                "mixed",
                vec![n(6.6), n(1.65), n(4.0)],
            ),
            // A text is no number, whatever its digits are, nor is a boolean.
            (
                "SUM(v) AS a, AVG(v) AS b, COUNT(v) AS c",
                "text",
                vec![n(0.0), Cell::Null, n(2.0)],
            ),
            (
                "MIN(v) AS a, MAX(v) AS b",
                "text",
                vec![text("10"), Cell::Bool(true)],
            ),
            (
                "SUM(v) AS a, AVG(v) AS b, MIN(v) AS c",
                "none",
                vec![n(0.0), Cell::Null, Cell::Null],
            ),
            // Over 64 bits.
            ("SUM(v) AS a", "big", vec![n(2f64.powi(63))]),
            // The least of the numbers.
            (
                "CASE WHEN MIN(v) < 0 THEN 1 ELSE 0 END AS a",
                "nan",
                vec![n(1.0)],
            ),
            ("COUNT(v) AS a, MAX(v) AS b", "nan", vec![n(2.0), n(5.0)]),
            (
                "COUNT(v) AS a, COUNT(a) AS b",
                "zeros",
                vec![n(2.0), n(2.0)],
            ),
            // An array is one value, and no number.
            (
                "COUNT(a) AS a, COUNT(DISTINCT a) AS b, SUM(a) AS c",
                "mixed",
                vec![n(4.0), n(3.0), n(0.0)],
            ),
            (
                "SUM(i.p) AS a, COUNT(i.p) AS b",
                "mixed",
                vec![n(7.0), n(3.0)],
            ),
        ] {
            let sql = format!("SELECT {columns} FROM t GROUP BY g HAVING g = '{group}'");
            let (_, rows) = on_mongo(&mut s, scratch.name(), &sql).await;
            check_rows(&rows, &[want], &format!("{}: {sql}", t.name));
        }
        // An array is one key.
        let sql = "SELECT COUNT(*) AS n FROM t WHERE g = 'mixed' GROUP BY a ORDER BY n DESC";
        let (_, rows) = on_mongo(&mut s, scratch.name(), sql).await;
        check_rows(&rows, &[2.0, 1.0, 1.0].map(|count| vec![n(count)]), t.name);
        // The part of a key, and a sum of nothing divided by the count of it.
        let sql = "SELECT i.p AS p, COUNT(*) AS n FROM t WHERE _id = 3 GROUP BY i";
        let (_, rows) = on_mongo(&mut s, scratch.name(), sql).await;
        check_rows(&rows, &[vec![n(7.0), n(1.0)]], t.name);
        let sql = translate("SELECT SUM(v) / COUNT(*) AS m FROM no_such_collection").unwrap();
        let err = run(&mut s, &sql.js).await.unwrap_err().to_string();
        assert!(err.contains("divide by zero"), "{err}");
    }
}

/// Dates have no functions in SQLite.
#[tokio::test(flavor = "multi_thread")]
async fn groups_of_dates() {
    let docs = vec![
        doc! {"_id": 1, "d": moment("2025-12-31 23:59:59"), "total": 10, "c": {"uf": "SP"}},
        doc! {"_id": 2, "d": moment("2026-01-01"), "total": 5, "c": {"uf": "SP"}},
        doc! {"_id": 3, "d": moment("2026-01-15 10:30:00"), "total": 7, "c": {"uf": "RJ"}},
        doc! {"_id": 4, "d": moment("2026-02-01"), "total": 1},
        doc! {"_id": 5, "total": 2, "c": Bson::Null},
    ];
    let n = Cell::Number;
    for t in targets() {
        let scratch = Scratch::new(&t, "groups_of_dates");
        seed(&t, DB, scratch.name(), docs.clone()).await;
        let mut s = open(&t).await;
        for (sql, want) in [
            (
                "SELECT YEAR(d) AS ano, MONTH(d) + 100 AS mes, SUM(total) AS s FROM t \
                 GROUP BY ano, MONTH(d) ORDER BY ano, mes",
                vec![
                    vec![Cell::Null, Cell::Null, n(2.0)],
                    vec![n(2025.0), n(112.0), n(10.0)],
                    vec![n(2026.0), n(101.0), n(12.0)],
                    vec![n(2026.0), n(102.0), n(1.0)],
                ],
            ),
            (
                "SELECT MAX(d) - INTERVAL '1 day' AS x, YEAR(MIN(d)) AS y FROM t \
                 HAVING MAX(d) >= DATE '2026-02-01'",
                vec![vec![date("2026-01-31T00:00:00.000Z"), n(2025.0)]],
            ),
            (
                "SELECT DATE_TRUNC('month', d) AS d, COUNT(*) AS n FROM t WHERE d IS NOT NULL \
                 GROUP BY DATE_TRUNC('month', d) ORDER BY DATE_TRUNC('month', d) DESC LIMIT 2",
                vec![
                    vec![date("2026-02-01T00:00:00.000Z"), n(1.0)],
                    vec![date("2026-01-01T00:00:00.000Z"), n(2.0)],
                ],
            ),
            (
                "SELECT c.uf, COUNT(*) AS n FROM t GROUP BY c ORDER BY c.uf",
                vec![
                    vec![Cell::Null, n(2.0)],
                    vec![text("RJ"), n(1.0)],
                    vec![text("SP"), n(2.0)],
                ],
            ),
        ] {
            let (_, rows) = on_mongo(&mut s, scratch.name(), sql).await;
            check_rows(&rows, &want, &format!("{}: {sql}", t.name));
        }
    }
}

/// The server has limits of its own for how deep a pipeline is.
#[tokio::test(flavor = "multi_thread")]
async fn the_deepest_group_runs_on_the_server() {
    let levels = [
        ("- (", ")"),
        ("a - (", ")"),
        ("LOWER(", ")"),
        ("SUBSTRING(", ", 2)"),
        ("NULLIF(", ", a)"),
        ("CASE WHEN a IN (1, b, ", ") THEN a WHEN b = 1 THEN a END"),
        ("CASE WHEN ", " NOT LIKE 'x%y' THEN a END"),
        ("CASE ", " WHEN a THEN a WHEN b || a THEN a END"),
    ];
    let places = [
        ("SELECT MAX(", "a", ") AS k FROM t"),
        (
            "SELECT COUNT(DISTINCT ",
            "a",
            ") AS k FROM t HAVING COUNT(*) = 1",
        ),
        ("SELECT ", "MAX(c)", " AS k FROM t GROUP BY a, b"),
        (
            "SELECT a AS k FROM t GROUP BY a, b HAVING ",
            "MAX(c)",
            " IS NULL ORDER BY MAX(c)",
        ),
        ("SELECT a AS k FROM t GROUP BY a, b ORDER BY ", "MAX(c)", ""),
        ("SELECT DISTINCT ", "a", " AS k FROM t ORDER BY k"),
    ];
    for t in targets() {
        let scratch = Scratch::new(&t, "deepest_group");
        seed(&t, DB, scratch.name(), vec![doc! {"_id": 1}]).await;
        let mut s = open(&t).await;
        for (open, close) in levels {
            for (before, core, after) in places {
                let around = |n: usize| {
                    format!("{before}{}{core}{}{after}", open.repeat(n), close.repeat(n))
                };
                let deepest = (1..40).rev().find(|n| translate(&around(*n)).is_ok());
                let n = deepest.unwrap();
                assert!(n >= 3, "{open}: {n}");
                let (_, rows) = on_mongo(&mut s, scratch.name(), &around(n)).await;
                let is_nothing = matches!(rows[..], [ref row] if matches!(row[..], [Cell::Null | Cell::Number(0.0)]));
                assert!(is_nothing, "{}: {}\n{rows:?}", t.name, around(n));
            }
        }
    }
}
