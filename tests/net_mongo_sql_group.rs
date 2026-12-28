//! What a `SELECT` with aggregates, `GROUP BY`, `HAVING` or `DISTINCT` answers on the MongoDB
//! servers of `compose.yaml`: the same rows as SQLite for the same documents, but for what §6 of
//! `docs/superpowers/specs/2026-12-23-sql-para-mongo-design.md` lists.
//!
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80`).

mod common;

use bson::{doc, Bson, Document};
use databasetui::mongo::sql::{translate, SqlErrorKind};

use common::mongo::{seed, targets, Scratch, DB};
use common::mongo_session::{open, run};
use common::mongo_sql::{
    check_rows, check_select, date, execute, moment, on_mongo, sqlite, text, Cell, Random,
};

/// Documents with few different values in the keys `k`, `l`, `j` and `e`, numbers in `n`, `m`
/// and `w`, texts in `s` and `u` and any value in `v`; and all of them `null` or missing in some.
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
            ("u", &texts),
            ("w", &numbers),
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
    // Names of columns that are fields too, or not: with one of them the column, SQL takes the
    // field of the other.
    "SELECT UPPER(k) AS c, UPPER(k) || '-x' AS u, COUNT(*) AS n FROM t GROUP BY c, u",
    "SELECT UPPER(k) AS c, UPPER(k) || '-x' AS u, COUNT(*) AS n FROM t GROUP BY u, c",
    "SELECT UPPER(k) AS c, UPPER(k) || '-x' AS u, COUNT(*) AS n FROM t GROUP BY 1, u",
    "SELECT UPPER(k) AS c, UPPER(k) || '-x' AS d, COUNT(*) AS n FROM t GROUP BY c, d",
    "SELECT n * 2 AS c, n * 2 + 1 AS w, COUNT(*) AS q FROM t GROUP BY c, w",
    "SELECT n * 2 AS c, m AS d, n * 2 * 100 + m AS w, COUNT(*) AS q FROM t GROUP BY c, d, w",
    "SELECT UPPER(k) AS c, UPPER(k) || '-x' AS u, COUNT(*) AS n FROM t GROUP BY c, u HAVING t.u = 'a'",
    "SELECT UPPER(k) AS c, UPPER(k) || '-x' AS d FROM t GROUP BY c, d HAVING UPPER(k) || '-x' = 'A-x'",
    "SELECT UPPER(k) AS c, UPPER(k) || '-x' AS d FROM t GROUP BY c, d ORDER BY d DESC",
    "SELECT DISTINCT UPPER(k) AS c, UPPER(k) || '-x' AS d FROM t GROUP BY c, d ORDER BY LOWER(d) DESC",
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
    // The expression of a column inside another.
    "SELECT _id, n - m AS n FROM t ORDER BY ABS(n - m) DESC, _id LIMIT 5",
    "SELECT -_id AS _id FROM t ORDER BY -_id * 1 LIMIT 3",
    "SELECT -n AS n, COUNT(*) FROM t GROUP BY n ORDER BY -n * 1",
    "SELECT -n AS n, COUNT(*) FROM t GROUP BY -n ORDER BY -n * 1",
    "SELECT DISTINCT n - m AS n FROM t ORDER BY ABS(n - m), 1",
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

/// The fields of the documents, all of one letter.
const FIELDS: [&str; 10] = ["k", "l", "j", "e", "n", "m", "s", "v", "u", "w"];

/// Whether `sql` is the name of a field alone.
fn is_field(sql: &str) -> bool {
    FIELDS.contains(&sql)
}

/// The fields in `sql`, out of its texts.
fn fields_of(sql: &str) -> Vec<&str> {
    words(sql).filter(|word| is_field(word)).collect()
}

/// The words in `sql`, out of its texts.
fn words(sql: &str) -> impl Iterator<Item = &str> {
    let out_of_texts = sql.split('\'').step_by(2);
    out_of_texts.flat_map(|part| part.split(|c: char| !c.is_alphanumeric()))
}

/// Whether a group by `keys` has the value of `sql`, which has no aggregate: each field is
/// in a key that is written in it.
fn is_of_keys(sql: &str, keys: &[String]) -> bool {
    let plain = |sql: &str| sql.replace("t.", "");
    let mut keys: Vec<_> = keys.iter().map(|key| plain(key)).collect();
    keys.sort_by_key(|key| std::cmp::Reverse(key.len()));
    let mut rest = plain(sql);
    for key in keys.iter().filter(|key| !is_field(key)) {
        rest = rest.replace(key.as_str(), "0");
    }
    let fields = fields_of(&rest);
    fields
        .iter()
        .all(|field| keys.iter().any(|key| key == field))
}

/// A random `SELECT` with groups, in its parts.
struct Select {
    /// The expression and the name of each column.
    columns: Vec<(String, String)>,
    /// What is between `SELECT` and the columns, and between them and the `GROUP BY`.
    around: (&'static str, String),
    by: Vec<String>,
    /// The keys and the names of columns in the `HAVING`, out of its aggregates.
    in_having: Vec<String>,
    /// The `HAVING`, and what comes after it.
    rest: String,
}

/// What SQL says of a [`Select`], when nobody knows which fields there are.
enum Meaning {
    /// It is refused, whatever the fields are.
    Refused,
    /// Two fields of a `GROUP BY` may be there, and not both.
    Ambiguous,
    /// The name of a column is in the `HAVING`, which reads the field if there is one.
    NameInHaving,
    /// Its answer is the one of this `GROUP BY`.
    By(Vec<String>),
}

impl Select {
    fn sql(&self, by: &[String]) -> String {
        let named = self
            .columns
            .iter()
            .map(|(sql, name)| format!("{sql} AS {name}"));
        let named: Vec<_> = named.collect();
        let mut sql = format!(
            "SELECT {}{} FROM t{}",
            self.around.0,
            named.join(", "),
            self.around.1
        );
        if !by.is_empty() {
            sql += &format!(" GROUP BY {}", by.join(", "));
        }
        sql + &self.rest
    }

    /// Whether SQL takes the columns with these keys.
    fn has_columns(&self, by: &[String]) -> bool {
        let mut columns = self.columns.iter().filter(|(sql, _)| !is_aggregate(sql));
        columns.all(|(sql, _)| is_of_keys(sql, by))
    }

    /// Whether a column uses the field called `name`, which is then there.
    fn uses(&self, name: &str) -> bool {
        let mut columns = self.columns.iter();
        columns.any(|(sql, _)| fields_of(sql).contains(&name))
    }

    /// Whether the `HAVING` has a name that is of a column and of no field that is known.
    fn has_name_in_having(&self) -> bool {
        let mut columns = self.columns.iter().filter(|(_, name)| !self.uses(name));
        columns.any(|(_, name)| {
            let mut texts = self.in_having.iter().map(|sql| sql.replace("t.l", ""));
            texts.any(|sql| words(&sql).any(|word| word == name))
        })
    }

    /// The rule of a name in a `GROUP BY`, tried with each set of fields that there may be:
    /// it is the field if there is one, and the column if not. A field that a column uses is
    /// there.
    fn meaning(&self) -> Meaning {
        let mut keys = Vec::new();
        for (i, by) in self.by.iter().enumerate() {
            // The same name again is the same key.
            if self.by[..i].contains(by) {
                continue;
            }
            let position = by.parse::<usize>().ok().map(|n| &self.columns[n - 1].0);
            let is_used = self.uses(by);
            let column = self.columns.iter().find(|(_, name)| name == by && !is_used);
            keys.push(match (position, column) {
                (Some(sql), _) => (sql.clone(), None),
                (_, Some((sql, _))) if is_aggregate(sql) => return Meaning::Refused,
                (_, Some((sql, name))) => (format!("t.{name}"), Some(sql.clone())),
                _ => (by.clone(), None),
            });
        }
        // The keys where the names that are a field are the ones of the bits of `fields`.
        let read = |fields: usize| -> Vec<String> {
            let is_column = |i: usize| fields & (1 << i) == 0;
            let key = |(i, (field, column)): (usize, &(String, Option<String>))| match column {
                Some(column) if is_column(i) => column.clone(),
                _ => field.clone(),
            };
            keys.iter().enumerate().map(key).collect()
        };
        // Of a name that no field of the documents has, the key is `t.c0`, which has none.
        let works = |fields: &usize| self.has_columns(&read(*fields));
        let working: Vec<usize> = (0..1 << keys.len()).filter(works).collect();
        let all = working.iter().fold(0, |all, fields| all | fields);
        match () {
            () if working.is_empty() => Meaning::Refused,
            () if !works(&all) => Meaning::Ambiguous,
            () if self.has_name_in_having() => Meaning::NameInHaving,
            () if !self.in_having.iter().all(|key| is_of_keys(key, &read(all))) => Meaning::Refused,
            () => {
                // SQLite has the fields it has.
                let is_there = |i: &usize| is_field(keys[*i].0.trim_start_matches("t."));
                let there = (0..keys.len()).filter(is_there).map(|i| 1 << i);
                Meaning::By(read(all & there.sum::<usize>()))
            }
        }
    }
}

fn is_aggregate(sql: &str) -> bool {
    ["COUNT(", "SUM(", "AVG(", "MIN(", "MAX("]
        .iter()
        .any(|name| sql.contains(name))
}

/// Random `SELECT`s with groups.
struct Selects(Random);

impl Selects {
    fn keys(&mut self) -> Vec<String> {
        let all = [
            "k",
            "t.l",
            "j",
            "e",
            "LOWER(k)",
            "LOWER(k) || '-x'",
            "COALESCE(l, '-')",
            "n * 2",
            "n * 2 + 1",
            "n * 2 * m",
            "k || l",
            "k || l || 'y'",
            "CASE WHEN n > 1 THEN 'g' ELSE k END",
        ];
        let mut keys = Vec::new();
        for _ in 0..1 + self.0.below(3) {
            // The same one again, which two columns may be.
            let last = keys.last().cloned().filter(|_| self.0.below(3) == 0);
            keys.push(last.unwrap_or_else(|| self.0.of(&all).to_string()));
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

    /// A condition of groups, with the ones of `keys` it has in `used`.
    fn having(&mut self, keys: &[String], depth: usize, used: &mut Vec<String>) -> String {
        if depth > 0 && self.0.below(2) == 0 {
            let a = self.having(keys, depth - 1, used);
            if self.0.below(3) == 0 {
                return format!("NOT ({a})");
            }
            let b = self.having(keys, depth - 1, used);
            let word = self.0.of(&["AND", "OR"]);
            return format!("({a}) {word} ({b})");
        }
        let op = *self.0.of(&["=", "<>", "<", "<=", ">", ">="]);
        let n = *self.0.of(&["0", "1", "2", "2.5", "4"]);
        let not = *self.0.of(&["", "NOT "]);
        let number = self.number();
        match self.0.below(6) {
            0 | 1 => return format!("{number} {op} {n}"),
            2 => return format!("{number} {op} {}", self.number()),
            3 => return format!("{number} IS {not}NULL"),
            _ => {}
        }
        let Some(key) = keys.get(self.0.below(keys.len().max(1))) else {
            return format!("COUNT(*) {op} {n}");
        };
        used.push(key.clone());
        if self.0.below(2) == 0 {
            return format!("{key} IS {not}NULL");
        }
        let op = self.0.of(&["=", "<>"]);
        let value = self.0.of(&["'a'", "'b'", "1", "MIN(s)"]);
        format!("{key} {op} {value}")
    }

    /// A name that no column in `columns` has: of a field, or of none.
    fn name(&mut self, columns: &[(String, String)]) -> String {
        let field = self.0.of(&FIELDS).to_string();
        let is_new = columns.iter().all(|(_, name)| *name != field);
        match is_new && self.0.below(2) == 0 {
            true => field,
            false => format!("c{}", columns.len()),
        }
    }

    fn select(&mut self) -> Select {
        let is_grouped = self.0.below(6) > 0;
        let keys = if is_grouped { self.keys() } else { Vec::new() };
        let mut of_columns: Vec<String> = Vec::new();
        for key in &keys {
            // Some of them twice.
            let times = *self.0.of(&[0, 1, 1, 1, 1, 1, 2, 2]);
            of_columns.extend(std::iter::repeat_n(key.clone(), times));
        }
        for _ in 0..usize::from(of_columns.is_empty()) + self.0.below(3) {
            of_columns.push(self.aggregate());
        }
        if self.0.below(5) == 0 {
            of_columns.push(format!("{} + {} * 2", self.number(), self.number()));
        }
        let mut columns = Vec::new();
        for sql in of_columns {
            let name = self.name(&columns);
            columns.push((sql, name));
        }
        let filters = ["", "", " WHERE n > 0", " WHERE k <> 'a'", " WHERE 1 = 2"];
        let around = (
            *self.0.of(&["", "", "DISTINCT "]),
            self.0.of(&filters).to_string(),
        );
        let mut by = Vec::new();
        for key in &keys {
            let mut places = (0..columns.len()).filter(|i| columns[*i].0 == *key);
            let place = match self.0.below(2) {
                0 => places.next(),
                _ => places.next_back(),
            };
            by.push(match (self.0.below(4), place) {
                (0 | 1, Some(i)) => columns[i].1.clone(),
                (2, Some(i)) => (i + 1).to_string(),
                _ => key.clone(),
            });
        }
        let (mut in_having, mut rest) = (Vec::new(), String::new());
        if self.0.below(2) == 0 {
            // Sometimes with the name of a column.
            let mut keys = keys.clone();
            if self.0.below(4) == 0 {
                keys.push(self.0.of(&columns).1.clone());
            }
            rest += &format!(" HAVING {}", self.having(&keys, 2, &mut in_having));
        }
        if self.0.below(2) == 0 {
            // By all the columns: two rows in any order are the same.
            let mut order: Vec<String> = Vec::new();
            for (i, (sql, name)) in columns.iter().enumerate() {
                let by = match self.0.below(3) {
                    // A name alone is first the one of a column.
                    0 if !is_field(sql) => sql.clone(),
                    1 => name.clone(),
                    _ => (i + 1).to_string(),
                };
                let direction = self.0.of(&["", " DESC"]);
                order.insert(self.0.below(i + 1), format!("{by}{direction}"));
            }
            // The expression of a column inside another.
            let (sql, _) = self.0.of(&columns);
            if self.0.below(3) == 0 && !is_field(sql) {
                order.insert(0, format!("COALESCE({sql}, 'M')"));
            }
            rest += &format!(" ORDER BY {}", order.join(", "));
            rest += *self
                .0
                .of(&["", " LIMIT 5", " LIMIT 5 OFFSET 2", " LIMIT 0"]);
        }
        Select {
            columns,
            around,
            by,
            in_having,
            rest,
        }
    }
}

/// Half of the columns have the name of a field. None is left out: SQLite answers with the
/// `GROUP BY` that SQL reads, [written](Select::meaning) with no name that may be two things,
/// for it would take also a column that is not in the groups, where PostgreSQL has an error.
/// Where SQL refuses the `SELECT`, or two readings of it differ, so does the translation.
#[tokio::test(flavor = "multi_thread")]
async fn random_groups_are_the_ones_of_sqlite() {
    let docs = documents();
    let seed_of_selects = 0x5eed_2026_1226;
    for t in targets() {
        let scratch = Scratch::new(&t, "random_groups");
        seed(&t, DB, scratch.name(), docs.clone()).await;
        let (mut mongo, mut lite) = (open(&t).await, sqlite(&docs).await);
        let mut selects = Selects(Random(seed_of_selects));
        let (mut found, mut ambiguous, mut in_having) = (0, 0, 0);
        for n in 0..3_000 {
            let select = selects.select();
            let sql = select.sql(&select.by);
            let what = format!("{}, seed {seed_of_selects:#x}, SELECT {n}", t.name);
            let other = match select.meaning() {
                Meaning::By(by) => select.sql(&by),
                Meaning::Refused => {
                    assert!(translate(&sql).is_err(), "{what}: {sql}");
                    continue;
                }
                Meaning::Ambiguous => {
                    let err = translate(&sql).map_err(|err| err.what);
                    let is_meant = matches!(err, Err(SqlErrorKind::ColumnOrField(..)));
                    assert!(is_meant, "{what}: {sql}\n{err:?}");
                    ambiguous += 1;
                    continue;
                }
                Meaning::NameInHaving => {
                    let err = translate(&sql).map_err(|err| err.what);
                    let is_meant = matches!(err, Err(SqlErrorKind::ColumnInHaving(..)));
                    assert!(is_meant, "{what}: {sql}\n{err:?}");
                    in_having += 1;
                    continue;
                }
            };
            let both = (sql.as_str(), other.as_str());
            let rows = check_select((&mut mongo, scratch.name()), &mut lite, both, &what).await;
            found += usize::from(rows > 1);
        }
        // One that finds nothing says little.
        assert!(found > 1_000, "{found}");
        assert!(ambiguous > 10, "{ambiguous}");
        assert!(in_having > 50, "{in_having}");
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
