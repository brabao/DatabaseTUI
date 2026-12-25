//! A `SELECT` on a MongoDB server and on SQLite, for the tests that compare the two
//! (`tests/net_mongo_sql*.rs`): the same documents in both, and the answers in the same form.

use bson::{Bson, DateTime, Document};
use databasetui::db::types::Value;
use databasetui::db::Session;
use databasetui::mongo::sql::translate;
use sqlx::{AssertSqlSafe, Column, Connection, Row, SqliteConnection, TypeInfo, ValueRef};

use super::mongo_session::{run, Output};

/// A value, as both databases are compared.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    /// A boolean. SQLite has numbers for them: there it is a blob of one byte, which goes
    /// between the texts and the dates as in MongoDB.
    Bool(bool),
    Number(f64),
    Text(String),
    /// A date. SQLite has none: there it is a blob with this text, which it also puts after
    /// the numbers and the texts, as MongoDB does with dates.
    Date(String),
}

pub fn text(of: &str) -> Cell {
    Cell::Text(of.into())
}

pub fn date(of: &str) -> Cell {
    Cell::Date(of.into())
}

/// The columns and the rows of an answer.
pub type Answer = (Vec<String>, Vec<Vec<Cell>>);

/// The milliseconds of `day` (`2026-01-31`, or with a time).
pub fn moment(day: &str) -> DateTime {
    let whole = if day.len() == 10 {
        format!("{day}T00:00:00Z")
    } else {
        format!("{}Z", day.replace(' ', "T"))
    };
    DateTime::parse_rfc3339_str(whole).unwrap()
}

/// How the program shows `date`.
pub fn shown(date: DateTime) -> String {
    let text = date.try_to_rfc3339_string().unwrap();
    match text.contains('.') {
        true => text,
        false => text.replace('Z', ".000Z"),
    }
}

/// What `sql`, a `SELECT` from `t`, answers on MongoDB, where `t` is the collection `name`.
pub async fn on_mongo(s: &mut Box<dyn Session>, name: &str, sql: &str) -> Answer {
    answer(s, &sql.replace("FROM t", &format!("FROM {name} t"))).await
}

/// What `sql` answers on MongoDB.
pub async fn answer(s: &mut Box<dyn Session>, sql: &str) -> Answer {
    let translated = translate(sql).unwrap_or_else(|e| panic!("{sql}: {}", e.message()));
    let out = run(s, &translated.js).await;
    let out = out.unwrap_or_else(|e| panic!("{sql}\n{}\n{e}", translated.js));
    let columns = translated.columns.unwrap_or_else(|| out.columns.clone());
    let rows = cells(sql, &out, &columns);
    (columns, rows)
}

/// What the session, and not only the translation, answers to `sql`.
pub async fn through(s: &mut Box<dyn Session>, sql: &str) -> Answer {
    let out = run(s, sql).await;
    let out = out.unwrap_or_else(|e| {
        let js = translate(sql).map(|t| t.js);
        panic!("{sql}\n{}\n{e}", js.unwrap_or_else(|e| e.message()))
    });
    // The notes say why there is nothing.
    assert!(out.rows.len() < 2 || out.log.is_empty(), "{sql}: {out:?}");
    let rows = cells(sql, &out, &out.columns);
    (out.columns, rows)
}

/// The values of `columns` in what `sql` answered.
fn cells(sql: &str, out: &Output, columns: &[String]) -> Vec<Vec<Cell>> {
    // The documents say in which order their fields are, and leave out some.
    let index = |name: &String| out.columns.iter().position(|c| c == name);
    let places: Vec<_> = columns.iter().map(index).collect();
    let cell = |row: &Vec<Value>, place: &Option<usize>| match place.and_then(|i| row.get(i)) {
        None | Some(Value::Missing | Value::Null) => Cell::Null,
        Some(Value::Int(n)) => Cell::Number(*n as f64),
        Some(Value::Float(n)) => Cell::Number(*n),
        Some(Value::Decimal(n)) => Cell::Number(n.parse().unwrap()),
        Some(Value::Bool(b)) => Cell::Bool(*b),
        Some(Value::Text(text)) => Cell::Text(text.clone()),
        Some(Value::Timestamp(text) | Value::Date(text)) => Cell::Date(text.clone()),
        Some(other) => panic!("{sql}: {other:?}"),
    };
    let rows = out.rows.iter();
    let rows = rows.map(|row| places.iter().map(|place| cell(row, place)).collect());
    rows.collect()
}

/// `sql` for SQLite: with its dates and booleans as the blobs that they are there, and `TOTAL`
/// for `SUM`, which of no numbers is 0 as in MongoDB (§6 of the spec).
pub fn for_sqlite(sql: &str) -> String {
    let mut out = String::new();
    let mut rest = sql;
    while let Some(at) = rest.find("DATE '") {
        let (before, after) = rest.split_at(at);
        let (day, after) = after["DATE '".len()..].split_once('\'').unwrap();
        out.push_str(before);
        out.push_str(&blob(&shown(moment(day))));
        rest = after;
    }
    (out + rest)
        .replace("TRUE", boolean(true))
        .replace("FALSE", boolean(false))
        .replace("SUM(", "TOTAL(")
}

fn boolean(b: bool) -> &'static str {
    if b {
        "x'01'"
    } else {
        "x'00'"
    }
}

pub fn blob(text: &str) -> String {
    let digits: String = text.bytes().map(|b| format!("{b:02x}")).collect();
    format!("x'{digits}'")
}

/// SQLite in memory with `docs` in the table `t`, whose columns have no type.
pub async fn sqlite(docs: &[Document]) -> SqliteConnection {
    let mut c = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    // As in the standard, and in MongoDB.
    execute(&mut c, "PRAGMA case_sensitive_like = ON").await;
    add_table(&mut c, "t", docs).await;
    c
}

/// Adds `docs` to `c` as the table `table`, whose columns have no type.
pub async fn add_table(c: &mut SqliteConnection, table: &str, docs: &[Document]) {
    let mut columns: Vec<&String> = Vec::new();
    for doc in docs {
        columns.extend(
            doc.keys()
                .filter(|key| !columns.contains(key))
                .collect::<Vec<_>>(),
        );
    }
    let names: Vec<_> = columns.iter().map(|name| format!("\"{name}\"")).collect();
    execute(c, &format!("CREATE TABLE {table} ({})", names.join(", "))).await;
    for doc in docs {
        let value = |name: &&String| match doc.get(name.as_str()) {
            None | Some(Bson::Null) => "NULL".into(),
            Some(Bson::Boolean(b)) => boolean(*b).into(),
            Some(Bson::Int32(n)) => n.to_string(),
            Some(Bson::Int64(n)) => n.to_string(),
            Some(Bson::Double(n)) => format!("{n:?}"),
            Some(Bson::String(text)) => format!("'{}'", text.replace('\'', "''")),
            Some(Bson::DateTime(date)) => blob(&shown(*date)),
            Some(other) => panic!("{other:?}"),
        };
        let values: Vec<String> = columns.iter().map(value).collect();
        let values = values.join(", ");
        execute(c, &format!("INSERT INTO {table} VALUES ({values})")).await;
    }
}

pub async fn execute(c: &mut SqliteConnection, sql: &str) {
    let done = sqlx::raw_sql(AssertSqlSafe(sql)).execute(c).await;
    done.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

pub async fn on_sqlite(c: &mut SqliteConnection, sql: &str) -> Answer {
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
            "BLOB" => match row.get_unchecked::<Vec<u8>, _>(i) {
                bytes if bytes.len() == 1 => Cell::Bool(bytes[0] == 1),
                bytes => Cell::Date(String::from_utf8(bytes).unwrap()),
            },
            other => panic!("{sql}: {other}"),
        }
    };
    let row = |row: &sqlx::sqlite::SqliteRow| (0..row.len()).map(|i| cell(row, i)).collect();
    (names.unwrap_or_default(), rows.iter().map(row).collect())
}

/// Numbers that are the same in every run (xorshift).
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 16) % n as u64) as usize
    }

    pub fn of<'v, T>(&mut self, values: &'v [T]) -> &'v T {
        &values[self.below(values.len())]
    }
}

/// Checks that `got` is `want`, and shows only the first row that is not.
pub fn check_rows(got: &[Vec<Cell>], want: &[Vec<Cell>], what: &str) {
    let differs = |i: &usize| got.get(*i) != want.get(*i);
    if let Some(i) = (0..got.len().max(want.len())).find(differs) {
        let (got, want) = (got.get(i), want.get(i));
        panic!("{what}\nrow {i}\nMongoDB: {got:?}\n SQLite: {want:?}");
    }
}

/// Checks that `sql` answers on MongoDB, where `t` is the collection `name`, what `other`
/// answers on SQLite: the same columns and rows, and in the same order with an `ORDER BY`.
/// Gives how many rows there are.
pub async fn check_select(
    (mongo, name): (&mut Box<dyn Session>, &str),
    lite: &mut SqliteConnection,
    (sql, other): (&str, &str),
    what: &str,
) -> usize {
    let sql = sql.replace("FROM t", &format!("FROM {name} t"));
    check_same(mongo, lite, (&sql, other), what).await
}

/// Checks that `sql` answers on MongoDB what `other` answers on SQLite, as [`check_select`]
/// does.
pub async fn check_same(
    mongo: &mut Box<dyn Session>,
    lite: &mut SqliteConnection,
    (sql, other): (&str, &str),
    what: &str,
) -> usize {
    // SQLite has no `OFFSET` alone.
    let got = answer(mongo, &sql.replace("LIMIT -1 ", "")).await;
    check_answer(got, lite, (sql, other), what).await
}

/// Checks that `answer`, which MongoDB gave to `sql`, is what `other` answers on SQLite, as
/// [`check_select`] does.
pub async fn check_answer(
    (columns, mut got): Answer,
    lite: &mut SqliteConnection,
    (sql, other): (&str, &str),
    what: &str,
) -> usize {
    let other = for_sqlite(other);
    let (names, mut want) = on_sqlite(lite, &other).await;
    if !want.is_empty() {
        let names: Vec<_> = names.iter().map(|n| n.replace("TOTAL(", "SUM(")).collect();
        assert_eq!(columns, names, "{what}: {sql}");
    }
    if !sql.contains("ORDER BY") {
        got.sort_by_key(|row| format!("{row:?}"));
        want.sort_by_key(|row| format!("{row:?}"));
    }
    check_rows(&got, &want, &format!("{what}: {sql}\n{other}"));
    got.len()
}

/// The `_id`s that `SELECT _id FROM t WHERE condition` gives.
pub async fn ids(s: &mut Box<dyn Session>, name: &str, condition: &str) -> Vec<i64> {
    let sql = format!("SELECT _id FROM t WHERE {condition} ORDER BY _id");
    let (_, rows) = on_mongo(s, name, &sql).await;
    let id = |row: Vec<Cell>| match row[0] {
        Cell::Number(id) => id as i64,
        ref other => panic!("{sql}: {other:?}"),
    };
    rows.into_iter().map(id).collect()
}
