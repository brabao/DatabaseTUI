//! What a `SELECT` of a MongoDB tab answers, on the servers of `compose.yaml`: the same
//! rows as SQLite for the same documents, but for what §6 of
//! `docs/superpowers/specs/2026-12-23-sql-para-mongo-design.md` lists. A difference is a defect or a
//! line of that list.
//!
//! The documents have `null`s, missing fields, numbers, texts and dates, and no arrays: what
//! those do is in the list, and has a test of its own.
//!
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80`).

mod common;

use std::collections::BTreeMap;

use bson::{doc, Bson, DateTime, Document};
use databasetui::db::types::Value;
use databasetui::db::Session;
use databasetui::mongo::sql::translate;
use sqlx::{AssertSqlSafe, Column, Connection, Row, SqliteConnection, TypeInfo, ValueRef};

use common::mongo::{seed, targets, Scratch, DB};
use common::mongo_session::{open, run};

/// A value, as both databases are compared.
#[derive(Debug, Clone, PartialEq)]
enum Cell {
    Null,
    Number(f64),
    Text(String),
    /// A date. SQLite has none: there it is a blob with this text, which it also puts after
    /// the numbers and the texts, as MongoDB does with dates.
    Date(String),
}

fn text(of: &str) -> Cell {
    Cell::Text(of.into())
}

fn date(of: &str) -> Cell {
    Cell::Date(of.into())
}

/// The columns and the rows of an answer.
type Answer = (Vec<String>, Vec<Vec<Cell>>);

/// The milliseconds of `day` (`2026-01-31`, or with a time).
fn moment(day: &str) -> DateTime {
    let whole = if day.len() == 10 {
        format!("{day}T00:00:00Z")
    } else {
        format!("{}Z", day.replace(' ', "T"))
    };
    DateTime::parse_rfc3339_str(whole).unwrap()
}

/// How the program shows `date`.
fn shown(date: DateTime) -> String {
    let text = date.try_to_rfc3339_string().unwrap();
    match text.contains('.') {
        true => text,
        false => text.replace('Z', ".000Z"),
    }
}

/// What `sql`, a `SELECT` from `t`, answers on MongoDB, where `t` is the collection `name`.
async fn on_mongo(s: &mut Box<dyn Session>, name: &str, sql: &str) -> Answer {
    let sql = sql.replace("FROM t", &format!("FROM {name} t"));
    let translated = translate(&sql).unwrap_or_else(|e| panic!("{sql}: {}", e.message()));
    let out = run(s, &translated.js).await;
    let out = out.unwrap_or_else(|e| panic!("{sql}\n{}\n{e}", translated.js));
    let columns = translated.columns.unwrap_or_else(|| out.columns.clone());
    // The documents say in which order their fields are, and leave out some.
    let index = |name: &String| out.columns.iter().position(|c| c == name);
    let places: Vec<_> = columns.iter().map(index).collect();
    let cell = |row: &Vec<Value>, place: &Option<usize>| match place.and_then(|i| row.get(i)) {
        None | Some(Value::Missing | Value::Null) => Cell::Null,
        Some(Value::Int(n)) => Cell::Number(*n as f64),
        Some(Value::Float(n)) => Cell::Number(*n),
        Some(Value::Decimal(n)) => Cell::Number(n.parse().unwrap()),
        Some(Value::Bool(b)) => Cell::Number(f64::from(u8::from(*b))),
        Some(Value::Text(text)) => Cell::Text(text.clone()),
        Some(Value::Timestamp(text) | Value::Date(text)) => Cell::Date(text.clone()),
        Some(other) => panic!("{sql}: {other:?}"),
    };
    let rows = out.rows.iter();
    let rows = rows.map(|row| places.iter().map(|place| cell(row, place)).collect());
    (columns, rows.collect())
}

/// `sql` for SQLite: with its dates as the blobs that they are there.
fn for_sqlite(sql: &str) -> String {
    let mut out = String::new();
    let mut rest = sql;
    while let Some(at) = rest.find("DATE '") {
        let (before, after) = rest.split_at(at);
        let (day, after) = after["DATE '".len()..].split_once('\'').unwrap();
        out.push_str(before);
        out.push_str(&blob(&shown(moment(day))));
        rest = after;
    }
    out + rest
}

fn blob(text: &str) -> String {
    let digits: String = text.bytes().map(|b| format!("{b:02x}")).collect();
    format!("x'{digits}'")
}

/// SQLite in memory with `docs` in the table `t`, whose columns have no type.
async fn sqlite(docs: &[Document]) -> SqliteConnection {
    let mut c = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    // As in the standard, and in MongoDB.
    execute(&mut c, "PRAGMA case_sensitive_like = ON").await;
    let mut columns: Vec<&String> = Vec::new();
    for doc in docs {
        columns.extend(
            doc.keys()
                .filter(|key| !columns.contains(key))
                .collect::<Vec<_>>(),
        );
    }
    let names: Vec<_> = columns.iter().map(|name| format!("\"{name}\"")).collect();
    execute(&mut c, &format!("CREATE TABLE t ({})", names.join(", "))).await;
    for doc in docs {
        let value = |name: &&String| match doc.get(name.as_str()) {
            None | Some(Bson::Null) => "NULL".into(),
            Some(Bson::Int32(n)) => n.to_string(),
            Some(Bson::Double(n)) => format!("{n:?}"),
            Some(Bson::String(text)) => format!("'{}'", text.replace('\'', "''")),
            Some(Bson::DateTime(date)) => blob(&shown(*date)),
            Some(other) => panic!("{other:?}"),
        };
        let values: Vec<String> = columns.iter().map(value).collect();
        execute(
            &mut c,
            &format!("INSERT INTO t VALUES ({})", values.join(", ")),
        )
        .await;
    }
    c
}

async fn execute(c: &mut SqliteConnection, sql: &str) {
    let done = sqlx::raw_sql(AssertSqlSafe(sql)).execute(c).await;
    done.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn on_sqlite(c: &mut SqliteConnection, sql: &str) -> Answer {
    let rows = sqlx::query(AssertSqlSafe(sql)).fetch_all(c).await;
    let rows = rows.unwrap_or_else(|e| panic!("{sql}: {e}"));
    let first = rows.first();
    let names = first.map(|row| row.columns().iter().map(|c| c.name().into()).collect());
    let cell = |row: &sqlx::sqlite::SqliteRow, i: usize| {
        let raw = row.try_get_raw(i).unwrap();
        let kind = raw.type_info().name().to_string();
        match kind.as_str() {
            _ if raw.is_null() => Cell::Null,
            "INTEGER" => Cell::Number(row.get_unchecked::<i64, _>(i) as f64),
            "REAL" => Cell::Number(row.get_unchecked(i)),
            "TEXT" => Cell::Text(row.get_unchecked(i)),
            "BLOB" => Cell::Date(String::from_utf8(row.get_unchecked(i)).unwrap()),
            other => panic!("{sql}: {other}"),
        }
    };
    let row = |row: &sqlx::sqlite::SqliteRow| (0..row.len()).map(|i| cell(row, i)).collect();
    (names.unwrap_or_default(), rows.iter().map(row).collect())
}

/// Documents with every kind of value in `a`, `b` and `c`; numbers in `n` and `m`; texts in
/// `s`; and all of them `null` or missing in some.
fn documents() -> Vec<Document> {
    let values = [
        None,
        Some(Bson::Null),
        Some(Bson::Int32(0)),
        Some(Bson::Int32(1)),
        Some(Bson::Int32(5)),
        Some(Bson::Double(2.5)),
        Some(Bson::Int32(10)),
        Some(Bson::Int32(-3)),
        Some(Bson::String("x".into())),
        Some(Bson::String("X".into())),
        Some(Bson::String("xy".into())),
        Some(Bson::String("10".into())),
        Some(Bson::String(String::new())),
        Some(Bson::String("$b".into())),
        Some(Bson::String("x\n".into())),
        Some(Bson::String("ação 100%".into())),
        Some(Bson::DateTime(moment("2026-01-01"))),
        Some(Bson::DateTime(moment("2026-06-15 10:30:00"))),
    ];
    let numbers = &values[..8];
    let texts = [&values[..2], &values[8..16]].concat();
    let mut random = Random(0x2026_1225);
    let mut docs = Vec::new();
    for id in 0..160 {
        let mut doc = doc! {"_id": id};
        for (name, values) in [
            ("a", &values[..]),
            ("b", &values),
            ("c", &values),
            ("n", numbers),
            ("m", numbers),
            ("s", &texts),
        ] {
            if let Some(value) = random.of(values) {
                doc.insert(name, value.clone());
            }
        }
        docs.push(doc);
    }
    docs
}

/// Numbers that are the same in every run (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 16) % n as u64) as usize
    }

    fn of<'v, T>(&mut self, values: &'v [T]) -> &'v T {
        &values[self.below(values.len())]
    }
}

/// Queries that mean the same in both. With no `ORDER BY`, the order of the rows does not
/// count.
const QUERIES: &[&str] = &[
    "SELECT _id, a, b FROM t",
    "SELECT _id AS id, a AS b, b AS a FROM t",
    "SELECT NULL AS _id, 0 AS z FROM t",
    "SELECT 0 AS _id, NULL AS z FROM t",
    "SELECT '$a' AS _id, n AS z FROM t",
    "SELECT n AS _id FROM t ORDER BY _id, t._id",
    "SELECT t._id, t.n FROM t WHERE t.n > 1",
    "SELECT _id FROM t WHERE a = 5",
    "SELECT _id FROM t WHERE a <> 5",
    "SELECT _id FROM t WHERE NOT (a = 5)",
    "SELECT _id FROM t WHERE NOT (a <> 5)",
    "SELECT _id FROM t WHERE a = 'x' OR a = 10 OR a = '10'",
    "SELECT _id FROM t WHERE a = DATE '2026-01-01'",
    "SELECT _id FROM t WHERE a = '$b' AND b IS NOT NULL",
    "SELECT _id FROM t WHERE n > 1 AND n < 5 AND n <> 2.5",
    "SELECT _id FROM t WHERE NOT (n > 1 AND m IS NULL)",
    "SELECT _id FROM t WHERE NOT (n > 1 OR m < 5)",
    "SELECT _id FROM t WHERE 5 < n",
    "SELECT _id FROM t WHERE a IN (1, 'x', DATE '2026-01-01', NULL)",
    "SELECT _id FROM t WHERE a IN (NULL)",
    "SELECT _id FROM t WHERE a NOT IN (1, 'x')",
    "SELECT _id FROM t WHERE NOT (a NOT IN (1, 'x', NULL))",
    "SELECT _id FROM t WHERE 5 IN (a, b)",
    "SELECT _id FROM t WHERE 5 NOT IN (a, b)",
    "SELECT _id FROM t WHERE a IN (1, b, c)",
    "SELECT _id FROM t WHERE a NOT IN (1, b, c)",
    "SELECT _id FROM t WHERE LOWER(s) IN ('x', 'xy')",
    "SELECT _id FROM t WHERE LOWER(s) NOT IN ('x', a)",
    "SELECT _id FROM t WHERE n BETWEEN 1 AND 5",
    "SELECT _id FROM t WHERE n NOT BETWEEN 1 AND 5",
    "SELECT _id FROM t WHERE 5 BETWEEN n AND m",
    "SELECT _id FROM t WHERE 5 NOT BETWEEN n AND 3",
    "SELECT _id FROM t WHERE 5 NOT BETWEEN n AND m",
    "SELECT _id FROM t WHERE n + 1 BETWEEN m AND 5",
    "SELECT _id FROM t WHERE n + 1 NOT BETWEEN m AND 5",
    "SELECT _id FROM t WHERE a IS NULL AND b IS NOT NULL",
    "SELECT _id FROM t WHERE NOT (a IS NULL) AND NOT (b IS NOT NULL)",
    "SELECT _id FROM t WHERE LOWER(s) IS NULL",
    "SELECT _id FROM t WHERE LENGTH(s) IS NOT NULL",
    "SELECT _id FROM t WHERE s LIKE 'x%'",
    "SELECT _id FROM t WHERE s LIKE 'x'",
    "SELECT _id FROM t WHERE s LIKE '%y'",
    "SELECT _id FROM t WHERE s LIKE '%'",
    "SELECT _id FROM t WHERE s LIKE ''",
    "SELECT _id FROM t WHERE s LIKE '_'",
    "SELECT _id FROM t WHERE s LIKE 'x_'",
    "SELECT _id FROM t WHERE s LIKE '%ã%'",
    "SELECT _id FROM t WHERE s LIKE 'a%o%0_'",
    "SELECT _id FROM t WHERE s LIKE '$%'",
    "SELECT _id FROM t WHERE s NOT LIKE 'x%'",
    "SELECT _id FROM t WHERE LOWER(s) LIKE 'x%' OR UPPER(s) NOT LIKE 'X%'",
    "SELECT _id FROM t WHERE a = b",
    "SELECT _id FROM t WHERE a <> b",
    "SELECT _id FROM t WHERE NOT (a = b)",
    "SELECT _id FROM t WHERE n < m + 1",
    "SELECT _id FROM t WHERE NOT (n < m + 1)",
    "SELECT _id FROM t WHERE a < b",
    "SELECT _id FROM t WHERE LOWER(s) = 'x'",
    "SELECT _id FROM t WHERE LOWER(s) = ''",
    "SELECT _id FROM t WHERE LOWER(s) <> 'x'",
    "SELECT _id FROM t WHERE COALESCE(n, 0) > 1",
    "SELECT _id FROM t WHERE COALESCE(n, 2) > 1",
    "SELECT _id FROM t WHERE COALESCE(n, m) IS NULL",
    "SELECT _id FROM t WHERE NULLIF(a, b) IS NULL",
    "SELECT _id FROM t WHERE n > -NULL OR NOT (n > -NULL)",
    "SELECT _id FROM t WHERE 1 = 1 AND n = 5",
    "SELECT _id FROM t WHERE 1 = 2 OR n = 5",
    "SELECT _id FROM t WHERE CASE WHEN n > 1 THEN 'g' WHEN s LIKE 'x%' THEN 'x' END = 'x'",
    "SELECT _id, CASE WHEN n > 1 THEN 'g' WHEN n <= 1 THEN 'p' ELSE '?' END AS k FROM t",
    "SELECT _id, CASE WHEN n > 1 THEN 'g' END AS k FROM t",
    "SELECT _id, CASE a WHEN 5 THEN 'five' WHEN 'x' THEN b WHEN b THEN 1 END AS k FROM t",
    "SELECT _id, CASE LOWER(s) WHEN 'x' THEN 1 ELSE 0 END AS k FROM t",
    "SELECT _id, CASE LOWER(s) WHEN 'x' THEN 1 WHEN 'xy' THEN 2 END AS k FROM t",
    "SELECT _id, n + m, n - m, n * m, -n, n + m - 1 + n - m AS x FROM t",
    "SELECT _id, n - m - 1 - n - 2 - m AS x, 1 - (n - m) AS y FROM t",
    "SELECT _id, 1, 0 AS z, 'x' AS w, '$b' AS d, NULL AS n FROM t",
    "SELECT _id, s || '-' || s AS k, s || NULL AS n FROM t",
    "SELECT _id, a FROM t ORDER BY a, _id",
    "SELECT _id, a FROM t ORDER BY a DESC, _id",
    "SELECT _id FROM t ORDER BY a DESC, a, b, _id DESC",
    "SELECT _id, n AS k FROM t ORDER BY k DESC, _id LIMIT 10",
    "SELECT n, _id FROM t ORDER BY 1, 2 LIMIT 7 OFFSET 5",
    "SELECT _id FROM t ORDER BY _id LIMIT 5, 10",
    "SELECT _id, LOWER(s) AS s FROM t ORDER BY s, _id",
    "SELECT _id FROM t ORDER BY n + m DESC, _id",
    "SELECT _id, LENGTH(s) AS k FROM t ORDER BY k + 1 DESC, n, _id",
    "SELECT _id FROM t ORDER BY CASE WHEN n > 1 THEN 1 ELSE 0 END, _id DESC",
    "SELECT _id FROM t ORDER BY _id LIMIT -1 OFFSET 155",
    "SELECT _id, a FROM t ORDER BY _id LIMIT 0",
];

/// Queries that SQLite needs other words for.
const IN_OTHER_WORDS: &[(&str, &str)] = &[
    (
        r"SELECT _id FROM t WHERE s LIKE '%\%'",
        r"SELECT _id FROM t WHERE s LIKE '%\%' ESCAPE '\'",
    ),
    (
        "SELECT _id FROM t WHERE s ILIKE 'x%'",
        "SELECT _id FROM t WHERE LOWER(s) LIKE 'x%'",
    ),
];

#[tokio::test(flavor = "multi_thread")]
async fn a_select_answers_as_in_sqlite() {
    let docs = documents();
    for t in targets() {
        let scratch = Scratch::new(&t, "select_as_sqlite");
        seed(&t, DB, scratch.name(), docs.clone()).await;
        let (mut mongo, mut lite) = (open(&t).await, sqlite(&docs).await);
        let same = QUERIES.iter().map(|sql| (*sql, *sql));
        for (sql, other) in same.chain(IN_OTHER_WORDS.iter().copied()) {
            // SQLite has no `OFFSET` alone.
            let mongo_sql = sql.replace("LIMIT -1 ", "");
            let (columns, mut got) = on_mongo(&mut mongo, scratch.name(), &mongo_sql).await;
            let (names, mut want) = on_sqlite(&mut lite, &for_sqlite(other)).await;
            if !want.is_empty() {
                assert_eq!(columns, names, "{}: {sql}", t.name);
            }
            if !sql.contains("ORDER BY") {
                let by_text = |rows: &mut Vec<Vec<Cell>>| rows.sort_by_key(|r| format!("{r:?}"));
                by_text(&mut got);
                by_text(&mut want);
            }
            check_rows(&got, &want, &format!("{}: {sql}", t.name));
        }
    }
}

/// Checks that `got` is `want`, and shows only the first row that is not.
fn check_rows(got: &[Vec<Cell>], want: &[Vec<Cell>], what: &str) {
    let differs = |i: &usize| got.get(*i) != want.get(*i);
    if let Some(i) = (0..got.len().max(want.len())).find(differs) {
        let (got, want) = (got.get(i), want.get(i));
        panic!("{what}\nrow {i}\nMongoDB: {got:?}\n SQLite: {want:?}");
    }
}

/// An operand of a random condition: its text for both, and the type it is known to have
/// (`typeof` of SQLite), as only a comparison with one of those looks at types.
type Operand = (String, Option<&'static str>);

const NUMBER: Option<&str> = Some("'integer', 'real'");
const TEXT: Option<&str> = Some("'text'");
const DATE: Option<&str> = Some("'blob'");

/// A random condition, for MongoDB and for SQLite.
struct Conditions(Random);

impl Conditions {
    fn written(&mut self) -> Operand {
        let written = [
            ("0", NUMBER),
            ("1", NUMBER),
            ("5", NUMBER),
            ("2.5", NUMBER),
            ("-3", NUMBER),
            ("'x'", TEXT),
            ("'10'", TEXT),
            ("''", TEXT),
            ("'$b'", TEXT),
            ("DATE '2026-01-01'", DATE),
            ("DATE '2026-03-01'", DATE),
        ];
        let (text, kind) = *self.0.of(&written);
        (text.into(), kind)
    }

    fn field(&mut self) -> Operand {
        (
            self.0.of(&["a", "b", "c", "a", "b", "n", "s"]).to_string(),
            None,
        )
    }

    fn computed(&mut self) -> Operand {
        let computed = [
            ("n + 1", None),
            ("n - m", None),
            ("n * 2", NUMBER),
            ("-m", NUMBER),
            ("COALESCE(a, 1)", None),
            ("COALESCE(a, b, 'x')", None),
            ("COALESCE(n, m)", None),
            ("LOWER(s)", TEXT),
            ("LENGTH(s)", NUMBER),
            ("NULLIF(a, b)", None),
            ("s || 'y'", TEXT),
            ("CASE WHEN n > 1 THEN a ELSE b END", None),
            ("CASE a WHEN b THEN 1 WHEN 5 THEN 2 END", NUMBER),
        ];
        let (text, kind) = *self.0.of(&computed);
        (text.into(), kind)
    }

    fn operand(&mut self) -> Operand {
        match self.0.below(4) {
            0 | 1 => self.field(),
            2 => self.written(),
            _ => self.computed(),
        }
    }

    /// `a op b` in SQLite, where the order of two types counts as in §6: a value of one type
    /// is never smaller nor greater than one known to be of another, nor is it not.
    fn compared((a, of_a): &Operand, op: &str, (b, of_b): &Operand) -> String {
        let is_order = op.contains(['<', '>']) && op != "<>";
        let mut types = Vec::new();
        if let (true, Some(kinds)) = (is_order && of_a != of_b, of_b) {
            types.push(format!("typeof({a}) IN ({kinds})"));
        }
        if let (true, Some(kinds)) = (is_order && of_a != of_b, of_a) {
            types.push(format!("typeof({b}) IN ({kinds})"));
        }
        match types.is_empty() {
            true => format!("({a}) {op} ({b})"),
            false => format!(
                "CASE WHEN {} THEN ({a}) {op} ({b}) END",
                types.join(" AND ")
            ),
        }
    }

    fn condition(&mut self, depth: usize) -> (String, String) {
        if depth > 0 && self.0.below(3) > 0 {
            let (a, lite_a) = self.condition(depth - 1);
            if self.0.below(3) == 0 {
                return (format!("NOT ({a})"), format!("NOT ({lite_a})"));
            }
            let (b, lite_b) = self.condition(depth - 1);
            let word = self.0.of(&["AND", "OR"]);
            return (
                format!("({a}) {word} ({b})"),
                format!("({lite_a}) {word} ({lite_b})"),
            );
        }
        let not = *self.0.of(&["", "NOT "]);
        match self.0.below(9) {
            0..=3 => {
                let (a, b) = (self.operand(), self.operand());
                let op = *self.0.of(&["=", "<>", "<", "<=", ">", ">="]);
                (format!("{} {op} {}", a.0, b.0), Self::compared(&a, op, &b))
            }
            4 => {
                let (of, low, high) = (self.operand(), self.operand(), self.operand());
                let above = Self::compared(&of, ">=", &low);
                let below = Self::compared(&of, "<=", &high);
                let between = format!("{} {not}BETWEEN {} AND {}", of.0, low.0, high.0);
                (between, format!("{not}(({above}) AND ({below}))"))
            }
            5 | 6 => {
                let of = self.operand();
                let list: Vec<_> = (0..1 + self.0.below(4)).map(|_| self.operand().0).collect();
                let both = format!("{} {not}IN ({})", of.0, list.join(", "));
                (both.clone(), both)
            }
            7 => {
                let (of, _) = self.operand();
                let not = not.trim_end();
                let both = format!("{of} IS {not} NULL");
                (both.clone(), both)
            }
            _ => {
                let (of, _) = self.operand();
                let patterns = ["x%", "%x", "x", "%1%", "_", "%", "", "%ç%o%", "$%", "1_"];
                let pattern = self.0.of(&patterns);
                // For SQLite a number is its text: here only a text is like a pattern.
                let lite = format!(
                    "CASE WHEN typeof({of}) = 'text' THEN {of} {not}LIKE '{pattern}' \
                     WHEN ({of}) IS NOT NULL THEN {} END",
                    u8::from(!not.is_empty())
                );
                (format!("{of} {not}LIKE '{pattern}'"), lite)
            }
        }
    }
}

/// 500 random conditions, as a filter and as an expression, and the opposite of each: the
/// same documents as in SQLite.
#[tokio::test(flavor = "multi_thread")]
async fn random_conditions_choose_the_same_documents_as_in_sqlite() {
    let docs = documents();
    let seed_of_conditions = 0x5eed_2026_1225;
    for t in targets() {
        let scratch = Scratch::new(&t, "random_conditions");
        seed(&t, DB, scratch.name(), docs.clone()).await;
        let (mut mongo, mut lite) = (open(&t).await, sqlite(&docs).await);
        let mut conditions = Conditions(Random(seed_of_conditions));
        let mut found = BTreeMap::new();
        for n in 0..500 {
            let (condition, for_lite) = conditions.condition(3);
            for (not, lite_not) in [("", ""), ("NOT ", "NOT ")] {
                let condition = format!("{not}({condition})");
                let for_lite = for_sqlite(&format!("{lite_not}({for_lite})"));
                let sql = format!("SELECT _id FROM t WHERE {for_lite} ORDER BY _id");
                let (_, want) = on_sqlite(&mut lite, &sql).await;
                let what = format!(
                    "{}, seed {seed_of_conditions:#x}, condition {n}\n{condition}\n{for_lite}",
                    t.name
                );
                let sql = format!("SELECT _id FROM t WHERE {condition} ORDER BY _id");
                let (_, got) = on_mongo(&mut mongo, scratch.name(), &sql).await;
                check_rows(&got, &want, &format!("as a filter: {what}"));
                let sql = format!(
                    "SELECT _id, CASE WHEN {condition} THEN 1 ELSE 0 END AS k FROM t ORDER BY _id"
                );
                let (_, all) = on_mongo(&mut mongo, scratch.name(), &sql).await;
                let is_chosen = |row: &Vec<Cell>| row[1] == Cell::Number(1.0);
                let chosen = all.into_iter().filter(is_chosen);
                let got: Vec<_> = chosen.map(|row| vec![row[0].clone()]).collect();
                check_rows(&got, &want, &format!("as an expression: {what}"));
                *found.entry(want.len().min(1)).or_insert(0) += 1;
            }
        }
        // Most of them find something: one that finds nothing says little.
        assert!(found[&1] > 700, "{found:?}");
    }
}

/// An expression over the fields of the document of [`functions`], its value there, and
/// whether SQLite has it too, with the same meaning.
type Function = (&'static str, Cell, bool);

/// Every function and operator. Of a `null` and of a missing field, each one is `NULL`.
fn functions() -> Vec<Function> {
    let n = Cell::Number;
    vec![
        ("LOWER(s)", text(" ab é "), true),
        ("UPPER(s)", text(" AB é "), true),
        ("LENGTH(s)", n(6.0), true),
        ("TRIM(s)", text("Ab é"), true),
        ("TRIM(w)", text("\tx\n"), true),
        ("SUBSTRING(s, 2)", text("Ab é "), true),
        ("SUBSTRING(s, 2, 2)", text("Ab"), true),
        ("SUBSTRING(s, 5, 10)", text("é "), true),
        ("SUBSTRING(s, 50)", text(""), true),
        ("SUBSTRING(LOWER(s), i - 5, i - 6)", text("a"), true),
        ("SUBSTRING('abc', i - 5)", text("bc"), true),
        ("SUBSTRING('abc', 1, i - 5)", text("ab"), true),
        ("s || '.'", text(" Ab é ."), true),
        ("CONCAT(s, '.', s)", text(" Ab é . Ab é "), false),
        ("LOWER(TRIM(s)) || UPPER(w)", text("ab é\tX\n"), true),
        ("ABS(x)", n(2.345), true),
        ("-x", n(2.345), true),
        ("-(-i)", n(7.0), true),
        ("ROUND(x)", n(-2.0), true),
        ("ROUND(x, 2)", n(-2.35), true),
        ("ROUND(i, 2)", n(7.0), true),
        ("CEIL(x)", n(-2.0), false),
        ("FLOOR(x)", n(-3.0), false),
        ("i + 1", n(8.0), true),
        ("i - x", n(9.345), true),
        ("i * 2 * x", n(-32.83), true),
        ("i / 2", n(3.5), false),
        ("i % 4", n(3.0), true),
        ("-i % 4", n(-3.0), true),
        ("NULLIF(i, 1)", n(7.0), true),
        ("NULLIF(i, 7)", Cell::Null, true),
        ("COALESCE(i)", n(7.0), false),
        ("CAST(x AS INT)", n(-2.0), true),
        ("CAST(x AS BIGINT)", n(-2.0), true),
        ("CAST(i AS DOUBLE)", n(7.0), true),
        ("CAST('12' AS INT) + i", n(19.0), true),
        ("CAST('1.5' AS DOUBLE) + i", n(8.5), true),
        ("CAST(x AS DECIMAL)", n(-2.345), false),
        ("CAST(i AS TEXT)", text("7"), true),
        ("CAST(x AS TEXT)", text("-2.345"), true),
        ("CAST(d AS TEXT)", text("2026-05-17T10:30:15.250Z"), false),
        ("CAST(d AS DATE)", date("2026-05-17T00:00:00.000Z"), false),
        ("CAST(t AS DATE)", date("2026-01-31T00:00:00.000Z"), false),
        (
            "CAST(t AS TIMESTAMP)",
            date("2026-01-31T23:59:00.000Z"),
            false,
        ),
        (
            "CAST(d AS TIMESTAMP)",
            date("2026-05-17T10:30:15.250Z"),
            false,
        ),
        ("DATE(d)", date("2026-05-17T00:00:00.000Z"), false),
        (
            "DATE(d + INTERVAL '1 day')",
            date("2026-05-18T00:00:00.000Z"),
            false,
        ),
        ("YEAR(d)", n(2026.0), false),
        ("MONTH(d)", n(5.0), false),
        ("DAY(d)", n(17.0), false),
        ("HOUR(d)", n(10.0), false),
        ("EXTRACT(YEAR FROM d)", n(2026.0), false),
        ("EXTRACT(MONTH FROM d)", n(5.0), false),
        ("EXTRACT(DAY FROM d)", n(17.0), false),
        ("EXTRACT(HOUR FROM d)", n(10.0), false),
        ("EXTRACT(MINUTE FROM d)", n(30.0), false),
        ("EXTRACT(SECOND FROM d)", n(15.0), false),
        (
            "DATE_TRUNC('year', d)",
            date("2026-01-01T00:00:00.000Z"),
            false,
        ),
        (
            "DATE_TRUNC('quarter', d)",
            date("2026-04-01T00:00:00.000Z"),
            false,
        ),
        (
            "DATE_TRUNC('month', d)",
            date("2026-05-01T00:00:00.000Z"),
            false,
        ),
        // A Sunday, the last day of its week.
        (
            "DATE_TRUNC('week', d)",
            date("2026-05-11T00:00:00.000Z"),
            false,
        ),
        (
            "DATE_TRUNC('day', d)",
            date("2026-05-17T00:00:00.000Z"),
            false,
        ),
        (
            "DATE_TRUNC('hour', d)",
            date("2026-05-17T10:00:00.000Z"),
            false,
        ),
        (
            "DATE_TRUNC('minute', d)",
            date("2026-05-17T10:30:00.000Z"),
            false,
        ),
        (
            "DATE_TRUNC('second', d)",
            date("2026-05-17T10:30:15.000Z"),
            false,
        ),
        (
            "d + INTERVAL '7 days'",
            date("2026-05-24T10:30:15.250Z"),
            false,
        ),
        (
            "d - INTERVAL 30 SECOND",
            date("2026-05-17T10:29:45.250Z"),
            false,
        ),
        (
            "d + INTERVAL '1 week'",
            date("2026-05-24T10:30:15.250Z"),
            false,
        ),
        (
            "d - INTERVAL '2 hours'",
            date("2026-05-17T08:30:15.250Z"),
            false,
        ),
        (
            "d + INTERVAL '10 minutes'",
            date("2026-05-17T10:40:15.250Z"),
            false,
        ),
        (
            "d - INTERVAL '3 months'",
            date("2026-02-17T10:30:15.250Z"),
            false,
        ),
        (
            "d + INTERVAL '1 year'",
            date("2027-05-17T10:30:15.250Z"),
            false,
        ),
        // The last day of a shorter month.
        (
            "DATE_TRUNC('month', d) + INTERVAL '30 days' + INTERVAL '1 month'",
            date("2026-06-30T00:00:00.000Z"),
            false,
        ),
        ("CASE WHEN i > 5 THEN i END", n(7.0), true),
        (
            "CASE WHEN s LIKE '%b%' THEN s ELSE NULL END",
            text(" Ab é "),
            true,
        ),
        ("CASE i WHEN 7 THEN 'seven' END", text("seven"), true),
        // Never of the wrong type, which would be an error of the whole query.
        ("CASE WHEN i LIKE '7' THEN 1 END", Cell::Null, false),
        ("CASE WHEN s > 5 THEN 1 END", Cell::Null, false),
        ("CASE WHEN NOT (s > 5) THEN 1 END", Cell::Null, true),
    ]
}

/// What does not end in `NULL` when the fields do.
fn of_no_field() -> Vec<Function> {
    let n = Cell::Number;
    vec![
        ("COALESCE(absent, 0)", n(0.0), true),
        ("COALESCE(absent, absent, 'x')", text("x"), true),
        ("IFNULL(absent, 2)", n(2.0), true),
        ("CASE WHEN absent IS NULL THEN 1 END", n(1.0), true),
        ("CASE WHEN absent LIKE '%' THEN 1 ELSE 0 END", n(0.0), true),
        (
            "CASE WHEN absent NOT LIKE 'x' THEN 1 ELSE 0 END",
            n(0.0),
            true,
        ),
        ("CASE WHEN absent = absent THEN 1 ELSE 0 END", n(0.0), true),
        ("CASE absent WHEN absent THEN 1 ELSE 0 END", n(0.0), true),
        (
            "CASE WHEN NOW() > DATE '2026-01-01' THEN 1 END",
            n(1.0),
            false,
        ),
        (
            "CASE WHEN CURRENT_TIMESTAMP >= CURRENT_DATE THEN 1 END",
            n(1.0),
            false,
        ),
        (
            "CASE WHEN CURRENT_DATE = DATE(NOW()) THEN 1 END",
            n(1.0),
            false,
        ),
        (
            "CASE WHEN NOW() - INTERVAL '1 day' < CURRENT_DATE THEN 1 END",
            n(1.0),
            false,
        ),
        ("TRUE", n(1.0), true),
        ("DATE '2026-01-31'", date("2026-01-31T00:00:00.000Z"), true),
        (
            "TIMESTAMP '2026-01-31 10:30:00-03'",
            date("2026-01-31T13:30:00.000Z"),
            false,
        ),
        (
            "ISODate('2026-01-31T10:30:00.5Z')",
            date("2026-01-31T10:30:00.500Z"),
            false,
        ),
        (
            "CASE WHEN UUID('123e4567-e89b-12d3-a456-426614174000') IS NULL THEN 1 ELSE 0 END",
            n(0.0),
            false,
        ),
        (
            "CASE WHEN ObjectId('64b7c0ffee64b7c0ffee64b7') < 5 THEN 1 ELSE 0 END",
            n(0.0),
            false,
        ),
        ("9007199254740993 - 9007199254740992", n(1.0), true),
        ("3000000000 + 1", n(3000000001.0), true),
        ("COALESCE(3000000000)", n(3000000000.0), false),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn every_function_of_a_value_of_null_and_of_nothing() {
    let names = ["s", "w", "x", "i", "d", "t"];
    let mut nulls = doc! {"_id": 2};
    nulls.extend(names.map(|name| (name.to_string(), Bson::Null)));
    let docs = vec![
        doc! {
            "_id": 1, "s": " Ab é ", "w": "\tx\n", "x": -2.345, "i": 7,
            "d": moment("2026-05-17 10:30:15.25"), "t": "2026-01-31T23:59:00Z",
        },
        nulls,
        doc! {"_id": 3},
    ];
    // SQLite has no missing fields: a column that no document has would be an error.
    let mut with_nothing = docs.clone();
    with_nothing[1].insert("absent", Bson::Null);
    for t in targets() {
        let scratch = Scratch::new(&t, "every_function");
        seed(&t, DB, scratch.name(), with_nothing.clone()).await;
        let (mut mongo, mut lite) = (open(&t).await, sqlite(&with_nothing).await);
        let of_fields = functions().into_iter().map(|f| (f, true));
        for ((of, want, in_sqlite), is_null) in
            of_fields.chain(of_no_field().into_iter().map(|f| (f, false)))
        {
            let sql = format!("SELECT _id, {of} AS k FROM t ORDER BY _id");
            let (_, got) = on_mongo(&mut mongo, scratch.name(), &sql).await;
            // The arguments of a constant part are not `NULL` anywhere.
            let without = if is_null { Cell::Null } else { want.clone() };
            let want = [want, without.clone(), without];
            let ids = (1..).map(|id| Cell::Number(f64::from(id)));
            let want: Vec<_> = ids.zip(want).map(|(id, k)| vec![id, k]).collect();
            let near = |a: &Cell, b: &Cell| match (a, b) {
                (Cell::Number(a), Cell::Number(b)) => (a - b).abs() < 1e-9,
                (a, b) => a == b,
            };
            let same = got.len() == 3 && got.iter().zip(&want).all(|(a, b)| near(&a[1], &b[1]));
            assert!(same, "{}: {of}\n{got:?}\n{want:?}", t.name);
            if in_sqlite {
                let (_, lite) = on_sqlite(&mut lite, &for_sqlite(&sql)).await;
                check_rows(&got, &lite, &format!("{}: {of}", t.name));
            }
        }
    }
}

/// The `_id`s that `SELECT _id FROM t WHERE condition` gives.
async fn ids(s: &mut Box<dyn Session>, name: &str, condition: &str) -> Vec<i64> {
    let sql = format!("SELECT _id FROM t WHERE {condition} ORDER BY _id");
    let (_, rows) = on_mongo(s, name, &sql).await;
    let id = |row: Vec<Cell>| match row[0] {
        Cell::Number(id) => id as i64,
        ref other => panic!("{sql}: {other:?}"),
    };
    rows.into_iter().map(id).collect()
}

/// §6 of the spec: what the documentation says that is not as in SQL.
#[tokio::test(flavor = "multi_thread")]
async fn what_stays_different_from_sql() {
    let decimal = |text: &str| Bson::Decimal128(text.parse().unwrap());
    let docs = vec![
        doc! {"_id": 1, "a": [1, 9], "b": [1, 9], "tags": ["x", "y"], "i": [{"p": 1}, {"p": 20}]},
        doc! {"_id": 2, "a": [], "b": 5, "tags": "x", "i": []},
        doc! {"_id": 3, "a": 3, "b": "3", "tags": [Bson::Null, "z"], "i": {"p": 20}},
        doc! {"_id": 4, "v": decimal("19.9"), "f": 19.9},
        doc! {"_id": 5, "v": f64::NAN, "f": 2.5},
        doc! {"_id": 6, "v": true, "f": -3.7},
        doc! {"_id": 7, "tags": ["z"]},
    ];
    for t in targets() {
        let scratch = Scratch::new(&t, "not_as_in_sql");
        seed(&t, DB, scratch.name(), docs.clone()).await;
        let mut s = open(&t).await;
        for (condition, want) in [
            // Arrays: any element will do, and for `<>` none may be equal.
            ("tags = 'x'", &[1, 2][..]),
            // A `null` in the array counts as the `NULL` of the whole of it.
            ("tags <> 'x'", &[7]),
            ("tags LIKE 'y%'", &[1]),
            ("tags IS NULL", &[3, 4, 5, 6]),
            ("a < 5", &[1, 3]),
            ("NOT (a < 5)", &[1]),
            ("i.p > 10", &[1, 3]),
            // Each limit may be of another element.
            ("a BETWEEN 4 AND 5", &[1]),
            // Between two fields and in a function, the whole of it.
            ("a = b", &[1]),
            ("COALESCE(a, 0) < 5", &[3, 4, 5, 6, 7]),
            ("CASE WHEN tags = 'x' THEN 1 END = 1", &[2]),
            // Types: a value of another one is in neither.
            ("b < 5 OR NOT (b < 5)", &[1, 2]),
            ("b = '3'", &[3]),
            ("b = 3", &[]),
            ("v > FALSE", &[6]),
            // Two fields of unlike types are in the order of the types.
            ("a < b", &[3]),
            ("v = 19.9", &[]),
            ("v = CAST(19.9 AS DECIMAL)", &[4]),
            // Not a number: less than any other in an expression only.
            ("v < 5", &[]),
            ("v < f", &[5]),
        ] {
            assert_eq!(
                ids(&mut s, scratch.name(), condition).await,
                want,
                "{}: {condition}",
                t.name
            );
        }
        let columns = "SELECT _id, ROUND(f) AS r, CAST(f AS INT) AS i, f / 2 AS d, \
                       CAST(CAST(5 AS DOUBLE) AS TEXT) AS x, 9223372036854775807 + 1 AS big \
                       FROM t WHERE f IS NOT NULL ORDER BY _id";
        let (_, rows) = on_mongo(&mut s, scratch.name(), columns).await;
        let n = Cell::Number;
        let row = |id, r, i, d| vec![n(id), n(r), n(i), n(d), text("5"), n(2f64.powi(63))];
        let want = [
            row(4.0, 20.0, 19.0, 9.95),
            row(5.0, 2.0, 2.0, 1.25),
            row(6.0, -4.0, -3.0, -1.85),
        ];
        check_rows(&rows, &want, t.name);
        // By an array, the least of its elements goes up and the greatest goes down.
        for (order, want) in [("a", [2.0, 1.0, 3.0]), ("a DESC", [1.0, 3.0, 2.0])] {
            let sql = format!("SELECT _id FROM t WHERE i IS NOT NULL ORDER BY {order}, _id");
            let (_, rows) = on_mongo(&mut s, scratch.name(), &sql).await;
            check_rows(&rows, &want.map(|id| vec![n(id)]), &sql);
        }
    }
}

/// The server has limits of its own for how deep a pipeline is.
#[tokio::test(flavor = "multi_thread")]
async fn the_deepest_select_runs_on_the_server() {
    let levels = [
        ("- (", ")"),
        ("a - (", ")"),
        ("(", ") - a + a - a"),
        ("a / (", ")"),
        ("LOWER(", ")"),
        ("SUBSTRING(", ", 2)"),
        ("COALESCE(a, ", ")"),
        ("NULLIF(", ", a)"),
        ("DATE_TRUNC('week', ", ")"),
        ("CASE WHEN a = 1 THEN b WHEN a = 2 THEN ", " END"),
        ("CASE WHEN a IN (1, b, ", ") THEN a WHEN b = 1 THEN a END"),
        ("CASE WHEN ", " NOT BETWEEN b AND c THEN a END"),
        ("CASE WHEN ", " NOT LIKE 'x' THEN a END"),
        ("CASE ", " WHEN a THEN a WHEN b || a THEN a END"),
    ];
    for t in targets() {
        let scratch = Scratch::new(&t, "deepest_select");
        seed(&t, DB, scratch.name(), vec![doc! {"_id": 1}]).await;
        let mut s = open(&t).await;
        for (open, close) in levels {
            let around = |n: usize| format!("{}a{}", open.repeat(n), close.repeat(n));
            let column = |n| format!("SELECT _id, {} AS k FROM t", around(n));
            let n = (1..40)
                .rev()
                .find(|n| translate(&column(*n)).is_ok())
                .unwrap();
            assert!(n >= 4, "{open}: {n}");
            let (_, rows) = on_mongo(&mut s, scratch.name(), &column(n)).await;
            let null = [vec![Cell::Number(1.0), Cell::Null]];
            check_rows(&rows, &null, &format!("{}: {open}", t.name));
            let sql = format!(
                "SELECT _id FROM t WHERE {} IS NULL ORDER BY {0}",
                around(n - 1)
            );
            let (_, rows) = on_mongo(&mut s, scratch.name(), &sql).await;
            assert_eq!(rows.len(), 1, "{}: {open}", t.name);
        }
        // A long sum, which is flat, keeps the rounding of one done in order.
        let sum = vec!["0.1 - 0.7 + 0.2"; 200].join(" - ");
        let sql = format!("SELECT _id, {sum} AS k FROM t");
        let mut want = 0.0;
        for i in 0..200 {
            let first = if i == 0 { 0.1 } else { -0.1 };
            want = want + first - 0.7 + 0.2;
        }
        let (_, rows) = on_mongo(&mut s, scratch.name(), &sql).await;
        assert_eq!(rows[0][1], Cell::Number(want), "{}", t.name);
    }
}
