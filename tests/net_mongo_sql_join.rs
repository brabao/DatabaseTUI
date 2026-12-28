//! What a `SELECT` with `JOIN` answers on the MongoDB servers of `compose.yaml`: the same rows
//! as SQLite for the same documents, but for what §6 of
//! `docs/superpowers/specs/2026-12-23-sql-para-mongo-design.md` lists.
//!
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80`).

mod common;

use std::collections::HashMap;

use bson::{doc, Bson, Document};
use databasetui::mongo::sql::translate;
use sqlx::SqliteConnection;

use common::mongo::{seed, targets, Scratch, DB};
use common::mongo_session::{open, run};
use common::mongo_sql::{
    add_table, answer, check_rows, check_same, execute, moment, sqlite, text, Cell, Random,
};
use common::net::Target;

/// The collections of the tests, in SQLite with these names.
const TABLES: [&str; 3] = ["t", "u", "w"];

/// Documents for each one of [`TABLES`]: keys in `k` (numbers) and `l` (texts), with few
/// different values, numbers in `n` and `m`, texts in `s` and any value in `v`; and all of them
/// `null` or missing in some.
fn documents() -> [Vec<Document>; 3] {
    let text = |text: &str| Some(Bson::String(text.into()));
    let nothing = [None, Some(Bson::Null)];
    let texts = [&nothing[..], &[text("a"), text("A"), text("b"), text("ab")]].concat();
    let keys = [
        &nothing[..],
        &[
            Some(Bson::Int32(1)),
            Some(Bson::Double(2.0)),
            Some(Bson::Int32(3)),
            Some(Bson::Int32(7)),
            Some(Bson::Double(2.5)),
        ],
    ]
    .concat();
    let others = [
        text("1"),
        text("$n"),
        Some(Bson::Boolean(true)),
        Some(Bson::DateTime(moment("2026-01-01"))),
    ];
    let any = [&texts[..], &keys[2..5], &others].concat();
    let mut random = Random(0x2026_1225_0005);
    [36, 28, 20].map(|count| {
        let mut docs = Vec::new();
        for id in 0..count {
            let mut doc = doc! {"_id": id};
            for (name, values) in [
                ("k", &keys),
                ("l", &texts),
                ("n", &keys),
                ("m", &keys),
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
    })
}

/// SQLite with `docs` in [`TABLES`].
async fn on_lite(docs: &[Vec<Document>; 3]) -> SqliteConnection {
    let mut lite = sqlite(&docs[0]).await;
    add_table(&mut lite, TABLES[1], &docs[1]).await;
    add_table(&mut lite, TABLES[2], &docs[2]).await;
    lite
}

/// The collections of a test on a MongoDB server.
struct Collections {
    /// What each one of [`TABLES`] is called there.
    names: [String; 3],
    _scratch: Scratch,
}

impl Collections {
    async fn new(t: &Target, test: &str, docs: &[Vec<Document>; 3]) -> Collections {
        let mut scratch = Scratch::new(t, test);
        let first = scratch.name().to_string();
        let names = [first.clone(), format!("{first}_u"), format!("{first}_w")];
        for (name, docs) in names.iter().zip(docs) {
            scratch.also(name.clone());
            // Without documents there is no collection.
            if !docs.is_empty() {
                seed(t, DB, name, docs.clone()).await;
            }
        }
        Collections {
            names,
            _scratch: scratch,
        }
    }

    /// `sql` with the names of the collections. Each one has an alias in it.
    fn select(&self, sql: &str) -> String {
        let mut sql = sql.to_string();
        for (table, name) in TABLES.iter().zip(&self.names) {
            for word in ["FROM", "JOIN"] {
                sql = sql.replace(&format!("{word} {table} "), &format!("{word} {name} "));
            }
        }
        sql
    }
}

/// Queries that mean the same in both. With no `ORDER BY`, the order of the rows does not
/// count.
const QUERIES: &[&str] = &[
    // What matches: a `NULL` and a missing field, on either side, do not.
    "SELECT a._id AS x, b._id AS y FROM t a JOIN u b ON a.k = b.k",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT OUTER JOIN u b ON b.l = a.l",
    "SELECT a._id AS x, b._id AS y FROM t a INNER JOIN u b ON b._id = a.k",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON b._id = a.k",
    "SELECT a._id AS x, b._id AS y FROM t a JOIN u b ON a.v = b.v",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.l = b.k",
    // More conditions of the match.
    "SELECT a._id AS x, b._id AS y FROM t a JOIN u b ON a.k = b.k AND a.l = b.l",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k AND a.l = b.l",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k AND b.n > 1",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON b.n > 1 AND NOT (b.s = 'a') AND a.k = b.k",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k AND a.s = 'a'",
    "SELECT a._id AS x, b._id AS y FROM t a JOIN u b ON a.k = b.k AND a.s = 'a'",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k AND a.n IS NULL",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k AND NOT (a.n > b.n)",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k AND (a.n = b.n OR b.s LIKE 'a%')",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k AND a.n + b.m IN (3, 4.5, a.m)",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k AND b.k IN (1, 7)",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k AND 1 = 2",
    "SELECT a._id AS x, b._id AS y FROM t a JOIN u b ON a.k = b.k AND LOWER(a.l) = LOWER(b.l)",
    // The same in a `WHERE`, which is of the result.
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k WHERE a.s = 'a'",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k WHERE b.n > 1",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k WHERE b._id IS NULL",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k WHERE b.n IS NULL AND a.n > 1",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k WHERE NOT (b.n = 1)",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k WHERE b.n <> 1",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k WHERE b.s LIKE '%'",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k WHERE NOT (b.s LIKE 'a%')",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k WHERE b.n = 1 OR a.n = 1",
    "SELECT a._id AS x, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k WHERE a.n < b.n AND a.m IS NOT NULL",
    "SELECT a._id AS x, b._id AS y FROM t a JOIN u b ON a.k = b.k WHERE 1 = 2 AND a.n = 1",
    // Functions of the side that is not there.
    "SELECT a._id AS x, LOWER(b.s) AS y, COALESCE(b.n, -1) AS z, b.s || a.s AS w FROM t a \
     LEFT JOIN u b ON a.k = b.k AND b.n > 2",
    "SELECT a._id AS x, CASE WHEN b._id IS NULL THEN 'none' WHEN b.n > 1 THEN 'many' ELSE 'few' END \
     AS y, CASE b.n WHEN 1 THEN 'one' ELSE 'other' END AS z FROM t a LEFT JOIN u b ON a.k = b.k",
    // Three collections, and the same one again.
    "SELECT a._id AS x, b._id AS y, c._id AS z FROM t a JOIN u b ON a.k = b.k JOIN w c ON c.l = b.l",
    "SELECT a._id AS x, b._id AS y, c._id AS z FROM t a LEFT JOIN u b ON a.k = b.k LEFT JOIN w c ON c.l = b.l",
    "SELECT a._id AS x, b._id AS y, c._id AS z FROM t a LEFT JOIN u b ON a.k = b._id JOIN w c ON b.l = c.l",
    "SELECT a._id AS x, b._id AS y, c._id AS z FROM t a LEFT JOIN u b ON a.k = b._id LEFT JOIN w c \
     ON a.l = c.l AND (b.n = c.n OR b._id IS NULL)",
    "SELECT a._id AS x, b._id AS y, c._id AS z FROM t a LEFT JOIN u b ON a.k = b._id LEFT JOIN w c \
     ON a.l = c.l AND b.n = c.n AND a.m < c.m WHERE c._id IS NULL OR b.s = 'a'",
    "SELECT a._id AS x, b._id AS y, c._id AS z FROM t a JOIN t b ON a.k = b._id LEFT JOIN t c ON b.k = c._id",
    "SELECT a._id AS x, b.s AS y FROM t b JOIN t a ON b._id = a.k WHERE b.s <> a.s",
    // In which order.
    "SELECT a._id AS x, a.n FROM t a JOIN u b ON a.k = b.k ORDER BY a.n DESC, a._id LIMIT 9",
    "SELECT a.s AS k, a._id FROM t a LEFT JOIN u b ON a.k = b.k ORDER BY k, a._id DESC LIMIT 20 OFFSET 5",
    "SELECT b.s AS x, a._id, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k ORDER BY x DESC, 2, y",
    "SELECT b.s AS a, a._id, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k ORDER BY a, a._id, b._id",
    "SELECT a.n + b.n AS x, a._id, b._id AS y FROM t a LEFT JOIN u b ON a.k = b.k \
     ORDER BY ABS(a.n + b.n) DESC, a._id, y LIMIT 15",
    "SELECT a._id FROM t a LEFT JOIN u b ON a.k = b.k ORDER BY a.n + b.n, a._id, b._id",
    // Groups of both sides.
    "SELECT COUNT(*) AS x, COUNT(b._id) AS y, COUNT(DISTINCT b.s) AS z FROM t a LEFT JOIN u b ON a.k = b.k",
    "SELECT COUNT(*) AS x, SUM(b.n) AS y, MAX(b.n) AS z FROM t a JOIN u b ON a.k = b.k WHERE a.n = 99",
    "SELECT b.s, COUNT(*) AS x, SUM(a.n) AS y, MIN(b.n) AS z FROM t a LEFT JOIN u b ON a.k = b.k GROUP BY b.s",
    "SELECT a.s, b.s AS x, COUNT(*) AS n FROM t a LEFT JOIN u b ON a.k = b.k GROUP BY a.s, b.s \
     HAVING COUNT(*) > 1 AND NOT (b.s = 'a') ORDER BY n DESC, a.s, x",
    "SELECT a.s || b.s AS x, AVG(a.n + b.n) AS y FROM t a LEFT JOIN u b ON a.k = b.k GROUP BY x ORDER BY x",
    "SELECT a._id, COUNT(b._id) AS n FROM t a LEFT JOIN u b ON a.k = b.k GROUP BY a._id \
     HAVING COUNT(b._id) = 0",
    "SELECT DISTINCT a.s, b.s AS x FROM t a LEFT JOIN u b ON a.k = b.k ORDER BY x, a.s DESC",
    "SELECT DISTINCT COALESCE(b.n, a.n) AS x FROM t a LEFT JOIN u b ON a.k = b.k ORDER BY x LIMIT 3",
    "SELECT a.s, COUNT(*) AS n FROM t a JOIN u b ON a.k = b.k JOIN w c ON c.k = b.k GROUP BY a.s",
    "SELECT a._id FROM t a JOIN u b ON a.k = b.k LIMIT 0",
];

#[tokio::test(flavor = "multi_thread")]
async fn a_select_with_joins_answers_as_in_sqlite() {
    for t in targets() {
        let mut mongo = open(&t).await;
        let docs = documents();
        let all = Collections::new(&t, "join_as_sqlite", &docs).await;
        let mut lite = on_lite(&docs).await;
        // The same with nothing that matches.
        let first = [docs[0].clone(), Vec::new(), Vec::new()];
        let only_first = Collections::new(&t, "join_no_match", &first).await;
        let mut lite_of_first = on_lite(&docs).await;
        for table in ["u", "w"] {
            execute(&mut lite_of_first, &format!("DELETE FROM {table}")).await;
        }
        let mut found = 0;
        for sql in QUERIES {
            for (collections, lite) in [(&all, &mut lite), (&only_first, &mut lite_of_first)] {
                let on_mongo = collections.select(sql);
                found += check_same(&mut mongo, lite, (&on_mongo, sql), t.name).await;
            }
        }
        assert!(found > 2_000, "{found}");
    }
}

/// Random `SELECT`s with one `JOIN` or two.
struct Joins(Random);

/// A name of a column in the place of its expression.
struct ByName {
    name: String,
    column: String,
    /// Why it is refused, if it is.
    refused: Option<Refused>,
}

/// Why the name of a column is refused, and what the message says to write.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Refused {
    /// In a `HAVING`, where no column is seen: its expression.
    InHaving,
    /// In a `GROUP BY`, where it is a field of a column: that field.
    IsField,
    /// In a `GROUP BY`, where the column can be calculated from the other keys, and the name may
    /// be a field: the field, of any collection.
    MayBeField,
}

/// A `SELECT` with a `{0}`, a `{1}`… in the place of each name of a column.
struct Groups {
    sql: String,
    names: Vec<ByName>,
}

impl Groups {
    /// The statement with `texts` in the place of the names, and where each one is.
    fn with(&self, texts: &[&str]) -> (String, Vec<usize>) {
        let (mut sql, mut places) = (String::new(), Vec::new());
        let mut rest = self.sql.as_str();
        for (i, text) in texts.iter().enumerate() {
            let (before, after) = rest.split_once(&format!("{{{i}}}")).unwrap();
            sql += before;
            places.push(sql.len());
            sql += text;
            rest = after;
        }
        (sql + rest, places)
    }
}

/// The aliases that have the field `name` in `sql`: those of `a.name`.
fn aliases_with<'a>(sql: &str, name: &str, all: &[&'a str]) -> Vec<&'a str> {
    let has = |alias: &&&str| {
        let field = regex::Regex::new(&format!(r"\b{alias}\.{name}\b")).unwrap();
        field.is_match(sql)
    };
    all.iter().filter(has).copied().collect()
}

/// The alias of each collection.
const ALIASES: [&str; 3] = ["a", "b", "c"];

impl Joins {
    fn field(&mut self, of: &[&str], names: &[&str]) -> String {
        format!("{}.{}", self.0.of(of), self.0.of(names))
    }

    /// A number, or `NULL`, of the collections `of`.
    fn number(&mut self, of: &[&str]) -> String {
        let field = self.field(of, &["_id", "k", "n", "m"]);
        match self.0.below(10) {
            0 => format!("{field} + {}", self.field(of, &["n", "m"])),
            1 => format!("ABS({field} - 2)"),
            2 => format!("COALESCE({field}, {})", self.field(of, &["_id", "n"])),
            3 => format!("CASE WHEN {} THEN {field} ELSE 0 END", self.test(of)),
            4 => format!("LENGTH({})", self.field(of, &["l", "s"])),
            5 => format!("COALESCE(ABS({field}), LENGTH({}))", self.field(of, &["s"])),
            _ => field,
        }
    }

    /// A text, or `NULL`.
    fn text(&mut self, of: &[&str]) -> String {
        let field = self.field(of, &["l", "s"]);
        match self.0.below(7) {
            0 => format!("{field} || {}", self.field(of, &["l", "s"])),
            1 => format!("LOWER({field})"),
            2 => format!("COALESCE({field}, '-')"),
            3 => format!("SUBSTRING({field}, 2)"),
            _ => field,
        }
    }

    /// A condition with no other inside it.
    fn test(&mut self, of: &[&str]) -> String {
        let op = *self.0.of(&["=", "<>", "<", "<=", ">", ">="]);
        let not = *self.0.of(&["", "NOT "]);
        match self.0.below(9) {
            0 | 1 => {
                let field = self.field(of, &["_id", "k", "n", "m"]);
                format!("{field} {op} {}", self.0.of(&["1", "2", "2.5", "3"]))
            }
            2 => format!("{} {op} {}", self.number(of), self.number(of)),
            3 => format!("{} {op} {}", self.text(of), self.text(of)),
            4 => {
                let field = self.field(of, &["_id", "k", "l", "n", "s", "v"]);
                format!("{field} IS {not}NULL")
            }
            5 => {
                let pattern = self.0.of(&["'a%'", "'%'", "'%b'", "'_'"]);
                format!("{} {not}LIKE {pattern}", self.field(of, &["l", "s"]))
            }
            6 => {
                let last = self.field(of, &["n", "k"]);
                format!("{} {not}IN (1, 2.5, {last})", self.field(of, &["n", "k"]))
            }
            7 => format!("{} {not}BETWEEN 1 AND {}", self.number(of), self.number(of)),
            _ => format!(
                "{} = {}",
                self.field(of, &["v"]),
                self.field(of, &["v", "l"])
            ),
        }
    }

    fn condition(&mut self, of: &[&str], depth: usize) -> String {
        if depth == 0 || self.0.below(2) == 0 {
            return self.test(of);
        }
        let a = self.condition(of, depth - 1);
        if self.0.below(3) == 0 {
            return format!("NOT ({a})");
        }
        let b = self.condition(of, depth - 1);
        format!("({a}) {} ({b})", self.0.of(&["AND", "OR"]))
    }

    /// Some of the collections `of`: one or all.
    fn some<'a>(&mut self, of: &[&'a str]) -> Vec<&'a str> {
        match self.0.below(3) {
            0 => of.to_vec(),
            _ => vec![*self.0.of(of)],
        }
    }

    /// The `FROM` with its `JOIN`s, and the aliases in it.
    fn from(&mut self) -> (String, &'static [&'static str]) {
        let mut from = format!("FROM {} a", self.0.of(&TABLES));
        let count = 2 + self.0.below(2);
        for i in 1..count {
            let (new, before) = (ALIASES[i], &ALIASES[..i]);
            let kinds = [&["_id", "k", "n"][..], &["l", "s"], &["v"]];
            let fields = kinds[*self.0.of(&[0, 0, 0, 0, 1, 1, 2])];
            let mut sides = [self.field(before, fields), self.field(&[new], fields)];
            if self.0.below(2) == 0 {
                sides.reverse();
            }
            let mut on = vec![sides.join(" = ")];
            for _ in 0..self.0.below(3) {
                let of = self.some(&ALIASES[..=i]);
                let place = self.0.below(on.len() + 1);
                on.insert(place, format!("({})", self.condition(&of, 2)));
            }
            let kind = self.0.of(&["JOIN", "LEFT JOIN"]);
            let table = self.0.of(&TABLES);
            from += &format!(" {kind} {table} {new} ON {}", on.join(" AND "));
        }
        if self.0.below(2) == 0 {
            let mut parts = Vec::new();
            for _ in 0..1 + self.0.below(3) {
                let of = self.some(&ALIASES[..count]);
                parts.push(format!("({})", self.condition(&of, 2)));
            }
            from += &format!(" WHERE {}", parts.join(" AND "));
        }
        (from, &ALIASES[..count])
    }

    fn value(&mut self, of: &[&str]) -> String {
        match self.0.below(5) {
            0 => self.field(of, &["v"]),
            1 | 2 => self.text(of),
            _ => self.number(of),
        }
    }

    /// The names of `count` columns: half of them are the ones of fields or of a collection.
    fn names(&mut self, count: usize) -> Vec<String> {
        let mut names = Vec::new();
        for i in 0..count {
            let name = *self.0.of(&["k", "l", "n", "s", "v", "m", "b"]);
            let is_new = !names.iter().any(|other| other == name);
            names.push(match is_new && self.0.below(2) == 0 {
                true => name.to_string(),
                false => format!("c{i}"),
            });
        }
        names
    }

    /// Rows of values, in the order of all the documents or of the ones of `a`.
    fn rows(&mut self) -> String {
        let (from, all) = self.from();
        let is_of_first = self.0.below(3) == 0;
        let of = if is_of_first { &all[..1] } else { all };
        let count = 1 + self.0.below(3);
        let names = self.names(count);
        let columns = names
            .iter()
            .map(|name| format!("{} AS {name}", self.value(of)));
        let columns: Vec<_> = columns.collect();
        let mut sql = format!("SELECT {} {from}", columns.join(", "));
        let direction = *self.0.of(&["", " DESC"]);
        if is_of_first {
            // The rows of one `a` are the same.
            sql += &format!(" ORDER BY a.n{direction}, a._id");
        } else if self.0.below(2) == 0 {
            let first = match self.0.below(3) {
                0 => format!("{}{direction}, ", names[0]),
                1 => format!("{}{direction}, ", self.number(all)),
                _ => String::new(),
            };
            let ids: Vec<_> = all.iter().map(|alias| format!("{alias}._id")).collect();
            sql += &format!(" ORDER BY {first}{}", ids.join(", "));
        }
        if sql.contains("ORDER BY") {
            sql += *self.0.of(&["", "", " LIMIT 7", " LIMIT 7 OFFSET 3"]);
        }
        sql
    }

    /// Groups, some by the name of a column.
    fn groups(&mut self) -> Groups {
        let (from, all) = self.from();
        let mut keys: Vec<String> = Vec::new();
        for _ in 0..self.0.below(4) {
            let key = match (self.0.below(4), keys.last()) {
                // One that is calculated from another.
                (0, Some(last)) => format!("COALESCE({last}, 0)"),
                (0 | 1, _) => self.field(all, &["k", "l", "s", "v"]),
                _ => self.value(all),
            };
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let mut aggregates = Vec::new();
        for _ in 0..1 + self.0.below(3) {
            let (number, value) = (self.number(all), self.value(all));
            aggregates.push(match self.0.below(7) {
                0 => "COUNT(*)".to_string(),
                1 => format!("COUNT({value})"),
                2 => format!("COUNT(DISTINCT {value})"),
                3 => format!("SUM({number})"),
                4 => format!("AVG({number})"),
                5 => format!("MIN({number})"),
                _ => format!("MAX({number})"),
            });
        }
        let columns: Vec<_> = keys.iter().chain(&aggregates).cloned().collect();
        let names = self.names(columns.len());
        let named = columns.iter().zip(&names);
        let named: Vec<_> = named
            .map(|(sql, name)| format!("{sql} AS {name}"))
            .collect();
        let named = named.join(", ");
        let mut by_name = Vec::new();
        let mut by = Vec::new();
        for (i, (key, name)) in keys.iter().zip(&names).enumerate() {
            if self.0.below(2) == 0 {
                by.push(key.clone());
                continue;
            }
            let others = keys.iter().enumerate().filter(|(n, _)| *n != i);
            let others: Vec<_> = others.map(|(_, key)| key.as_str()).collect();
            let is_only_field = all.iter().any(|alias| *key == format!("{alias}.{name}"));
            let refused = if is_only_field {
                None
            } else if !aliases_with(&named, name, all).is_empty() {
                Some(Refused::IsField)
            } else {
                is_calculated(key, &others).then_some(Refused::MayBeField)
            };
            by.push(format!("{{{}}}", by_name.len()));
            by_name.push(ByName {
                name: name.clone(),
                column: key.clone(),
                refused,
            });
        }
        let by = match by.is_empty() {
            true => String::new(),
            false => format!(" GROUP BY {}", by.join(", ")),
        };
        let having = match self.0.below(4) {
            0 => {
                let aggregate = self.0.of(&aggregates);
                format!(" HAVING {aggregate} > 1 OR {aggregate} IS NULL")
            }
            1 => {
                let i = self.0.below(columns.len());
                let place = by_name.len();
                by_name.push(ByName {
                    name: names[i].clone(),
                    column: columns[i].clone(),
                    refused: Some(Refused::InHaving),
                });
                let aggregate = self.0.of(&aggregates);
                format!(" HAVING {{{place}}} IS NOT NULL OR {aggregate} > 1")
            }
            _ => String::new(),
        };
        // By all of them: two rows in any order are the same.
        let order: Vec<_> = (1..=columns.len()).rev().map(|n| n.to_string()).collect();
        let distinct = self.0.of(&["", "", "DISTINCT "]);
        let order = order.join(", ");
        Groups {
            sql: format!("SELECT {distinct}{named} {from}{by}{having} ORDER BY {order}"),
            names: by_name,
        }
    }
}

/// Whether `key` is an expression of the `others`: with a number in the place of each of them,
/// it has no field left.
fn is_calculated(key: &str, others: &[&str]) -> bool {
    let mut others = others.to_vec();
    others.sort_by_key(|other| std::cmp::Reverse(other.len()));
    let mut left = key.to_string();
    for other in others {
        // No name of a field is the start of another.
        left = left.replace(other, "1");
    }
    aliases_with(&left, r"\w+", &ALIASES).is_empty()
}

/// `groups` as they are taken: each name that the rule refuses is refused, with the message
/// that the rule says, and no other is. Then the name has the expression of its column.
fn as_taken(groups: &Groups, refusals: &mut HashMap<Refused, usize>, what: &str) -> String {
    let mut texts: Vec<&str> = groups.names.iter().map(|by| by.name.as_str()).collect();
    let mut left: Vec<Option<Refused>> = groups.names.iter().map(|by| by.refused).collect();
    let columns = groups.sql.split_once(" FROM ").unwrap().0;
    loop {
        let (sql, places) = groups.with(&texts);
        let Err(err) = translate(&sql) else {
            assert!(left.iter().all(Option::is_none), "{what}: {sql}\n{left:?}");
            return sql;
        };
        let message = err.what.message();
        let name = places.iter().position(|place| *place == err.at);
        let refused = name.and_then(|i| Some((i, left[i].take()?)));
        let Some((i, refused)) = refused else {
            panic!("{what}: {sql}\n{} {message}", err.at);
        };
        *refusals.entry(refused).or_default() += 1;
        let said = message.split('`').skip(1).step_by(2);
        let said: Vec<&str> = said.skip(1).collect();
        let ByName { name, column, .. } = &groups.names[i];
        // A long one is cut, and one with an operator is in parentheses.
        let is_column = |text: &&str| {
            let whole = format!("({column})");
            let start = text.trim_end_matches('…');
            column.starts_with(start) || whole.starts_with(start)
        };
        let is_field_of = |text: &str, aliases: &[&str]| {
            aliases
                .iter()
                .any(|alias| *text == format!("{alias}.{name}"))
        };
        let is_right = match refused {
            Refused::InHaving => said.iter().any(is_column),
            Refused::MayBeField => said.iter().all(|text| is_field_of(text, &ALIASES)),
            Refused::IsField => {
                let of_columns = aliases_with(columns, name, &ALIASES);
                let is_field = said.iter().all(|text| is_field_of(text, &of_columns));
                // Only in an aggregate it would not give the column.
                is_field || said.iter().all(is_column)
            }
        };
        assert!(
            is_right && !said.is_empty(),
            "{what}: {sql}\n{refused:?} {message}"
        );
        texts[i] = column;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn random_joins_are_the_ones_of_sqlite() {
    let seed_of_selects = 0x5eed_2026_1227;
    for t in targets() {
        let mut mongo = open(&t).await;
        let docs = documents();
        let collections = Collections::new(&t, "random_joins", &docs).await;
        let mut lite = on_lite(&docs).await;
        let mut joins = Joins(Random(seed_of_selects));
        let (mut found, mut by_name, mut refusals) = (0, 0, HashMap::new());
        for n in 0..4_000 {
            let what = format!("{}, seed {seed_of_selects:#x}, SELECT {n}", t.name);
            let (sql, other) = match n % 3 {
                0 => {
                    let groups = joins.groups();
                    let sql = as_taken(&groups, &mut refusals, &what);
                    let of_columns: Vec<_> = groups.names.iter().map(|by| &*by.column).collect();
                    let (other, _) = groups.with(&of_columns);
                    by_name += usize::from(sql != other);
                    (sql, other)
                }
                _ => {
                    let sql = joins.rows();
                    (sql.clone(), sql)
                }
            };
            let on_mongo = collections.select(&sql);
            let sqls = (on_mongo.as_str(), other.as_str());
            let rows = check_same(&mut mongo, &mut lite, sqls, &what).await;
            found += usize::from(rows > 1);
        }
        // One that finds nothing says little.
        assert!(found > 1_500, "{found}");
        assert!(by_name > 200, "{by_name}");
        for refused in [Refused::InHaving, Refused::IsField, Refused::MayBeField] {
            assert!(refusals.get(&refused) > Some(&20), "{refusals:?}");
        }
    }
}

/// The documents that match one are more than a document may have: they are never together
/// in an array.
#[tokio::test(flavor = "multi_thread")]
async fn one_row_may_match_more_than_a_document_holds() {
    let size = 20_000;
    let pad = "x".repeat(size);
    let many = (0..1_000).map(|n| doc! {"_id": n, "k": 1, "n": n, "pad": &pad});
    let docs = [vec![doc! {"_id": 1, "k": 1}], many.collect(), Vec::new()];
    let n = Cell::Number;
    for t in targets() {
        let mut scratch = Scratch::new(&t, "join_16mb");
        let first = scratch.name().to_string();
        let second = scratch.also(format!("{first}_u")).to_string();
        seed(&t, DB, &first, docs[0].clone()).await;
        for docs in docs[1].chunks(500) {
            seed(&t, DB, &second, docs.to_vec()).await;
        }
        let mut s = open(&t).await;
        for kind in ["JOIN", "LEFT JOIN"] {
            for (columns, rest, want) in [
                (
                    "COUNT(*) AS n, SUM(LENGTH(b.pad)) AS size",
                    "",
                    vec![vec![n(1_000.0), n(1_000.0 * size as f64)]],
                ),
                (
                    "b.n",
                    " AND b.n >= a.k WHERE b.n < 3 OR b.n = 999 ORDER BY b.n DESC",
                    vec![vec![n(999.0)], vec![n(2.0)], vec![n(1.0)]],
                ),
                (
                    "a._id, LENGTH(b.pad) AS size",
                    " ORDER BY a._id LIMIT 2",
                    vec![vec![n(1.0), n(size as f64)]; 2],
                ),
            ] {
                let sql =
                    format!("SELECT {columns} FROM {first} a {kind} {second} b ON a.k = b.k{rest}");
                let (_, rows) = answer(&mut s, &sql).await;
                check_rows(&rows, &want, &format!("{}: {sql}", t.name));
            }
        }
    }
}

/// What the documents are with each `*`.
#[tokio::test(flavor = "multi_thread")]
async fn all_the_fields_of_a_join() {
    let first = vec![
        doc! {"_id": 1, "k": 1, "nome": "um", "x": 5},
        doc! {"_id": 2, "k": 9, "nome": "dois"},
    ];
    let second = vec![doc! {"_id": 1, "nome": "par"}];
    for t in targets() {
        let docs = [first.clone(), second.clone(), Vec::new()];
        let collections = Collections::new(&t, "join_all", &docs).await;
        let mut s = open(&t).await;
        for (columns, shown, want) in [
            // One document for each collection.
            (
                "*",
                Some(&["a", "b"][..]),
                "{\"_id\":1,\"k\":1,\"nome\":\"um\",\"x\":5} {\"_id\":1,\"nome\":\"par\"} | \
                 {\"_id\":2,\"k\":9,\"nome\":\"dois\"} -",
            ),
            (
                "b.nome, *",
                Some(&["nome", "a", "b"]),
                "par {\"_id\":1,\"k\":1,\"nome\":\"um\",\"x\":5} {\"_id\":1,\"nome\":\"par\"} | \
                 - {\"_id\":2,\"k\":9,\"nome\":\"dois\"} -",
            ),
            // The name of `a` is not the one of the pair that is not there.
            ("a.*, b.nome", None, "1 1 par 5 | 2 9 - -"),
            ("a.*", None, "1 1 um 5 | 2 9 dois -"),
            ("b.*, a.x AS y", None, "1 par 5 | - - -"),
            ("b.*", None, "1 par | - -"),
        ] {
            let sql =
                format!("SELECT {columns} FROM t a LEFT JOIN u b ON b._id = a.k ORDER BY a._id");
            let sql = collections.select(&sql);
            let translated = translate(&sql).unwrap();
            let known = translated.columns.clone();
            let known = known
                .as_ref()
                .map(|names| names.iter().map(String::as_str).collect());
            assert_eq!(known, shown.map(<[&str]>::to_vec), "{sql}");
            let out = run(&mut s, &translated.js).await.unwrap();
            let names = translated.columns.unwrap_or(out.columns.clone());
            let cell = |row: &Vec<databasetui::db::types::Value>, name: &String| {
                use databasetui::db::types::Value;
                let place = out.columns.iter().position(|column| column == name);
                match place.and_then(|i| row.get(i)) {
                    None | Some(Value::Missing | Value::Null) => "-".to_string(),
                    Some(Value::Int(n)) => n.to_string(),
                    Some(Value::Text(text)) => text.clone(),
                    Some(Value::Json(text)) => text.replace([' ', '\n'], ""),
                    Some(other) => panic!("{other:?}"),
                }
            };
            let row = |row| {
                names
                    .iter()
                    .map(|name| cell(row, name))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let rows: Vec<_> = out.rows.iter().map(row).collect();
            assert_eq!(rows.join(" | "), want, "{}: {sql}", t.name);
        }
    }
}

/// An alias goes to the server as the name of a field and of a variable, whatever it is.
#[tokio::test(flavor = "multi_thread")]
async fn an_alias_may_be_any_name() {
    let docs = [
        vec![doc! {"_id": 1, "k": 1, "n": 5}, doc! {"_id": 2, "k": 3}],
        vec![doc! {"_id": 1, "k": 1, "n": 4, "s": "x"}],
        Vec::new(),
    ];
    let n = Cell::Number;
    for t in targets() {
        let collections = Collections::new(&t, "join_aliases", &docs).await;
        let mut s = open(&t).await;
        for alias in [
            "_id",
            "d",
            "k0",
            "v0",
            "root",
            "\"__proto__\"",
            "ação",
            "\"a b\"",
            "\"1\"",
            "\"a\"\"b\"",
            "\"a$b\"",
            "\"let\"",
        ] {
            for (a, b) in [(alias, "z"), ("z", alias)] {
                let from = format!(
                    "FROM t {a} LEFT JOIN u {b} ON {a}.k = {b}._id AND {a}.n > {b}.n AND {b}.k = 1"
                );
                for (sql, want) in [
                    (
                        format!("SELECT {a}._id, {b}.s {from} ORDER BY {a}._id"),
                        vec![vec![n(1.0), text("x")], vec![n(2.0), Cell::Null]],
                    ),
                    (
                        format!("SELECT {a}._id AS x {from} WHERE {b}.s IS NULL ORDER BY {b}.s, x"),
                        vec![vec![n(2.0)]],
                    ),
                    (
                        format!("SELECT {a}.n + {b}.n AS x {from} ORDER BY {a}.n - {b}.n DESC"),
                        vec![vec![n(9.0)], vec![Cell::Null]],
                    ),
                    (
                        format!(
                            "SELECT {b}.s, COUNT({b}._id) AS x {from} GROUP BY s ORDER BY {b}.s DESC"
                        ),
                        vec![vec![text("x"), n(1.0)], vec![Cell::Null, n(0.0)]],
                    ),
                ] {
                    let sql = collections.select(&sql);
                    let (_, rows) = answer(&mut s, &sql).await;
                    check_rows(&rows, &want, &format!("{}: {sql}", t.name));
                }
            }
        }
    }
}

/// §6 of the spec: what the documentation says that is not as in SQL.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_join_does_with_arrays() {
    let docs = [
        vec![
            doc! {"_id": 1, "k": [1, 2]},
            doc! {"_id": 2, "k": []},
            doc! {"_id": 3, "k": [1, Bson::Null]},
            doc! {"_id": 4, "i": [{"p": 2}, {"q": 1}]},
            doc! {"_id": 5, "k": 1, "g": ["x"]},
        ],
        vec![
            doc! {"_id": 1, "k": 1, "s": "x"},
            doc! {"_id": 2, "k": 2},
            doc! {"_id": 3, "k": [1, 7]},
            doc! {"_id": 4, "k": [1, Bson::Null]},
            doc! {"_id": 5, "i": [{"p": 2}, {"p": 3}]},
            doc! {"_id": 6, "i": [{"p": 2}, {"q": 1}]},
            doc! {"_id": 7},
        ],
        Vec::new(),
    ];
    for t in targets() {
        let collections = Collections::new(&t, "join_arrays", &docs).await;
        let mut s = open(&t).await;
        for (on, want) in [
            // Any element, but for a side of the new collection where one is `null` or has no
            // such field.
            ("a.k = b.k", "1-1 1-2 1-3 3-1 3-3 5-1 5-3"),
            ("a.i.p = b.i.p", "4-5"),
            ("a.i.p = b.k", "4-2"),
            // A condition that cites a collection before is an expression: of the whole array.
            ("a.k = b.k AND a.g = 'x'", ""),
            ("a.k = b.k AND a.g = b.s", ""),
            ("a.k = b.k AND b.k = 7", "1-3 3-3 5-3"),
        ] {
            let sql = format!("SELECT a._id, b._id AS x FROM t a JOIN u b ON {on} ORDER BY 1, 2");
            let (_, rows) = answer(&mut s, &collections.select(&sql)).await;
            let pair = |row: &Vec<Cell>| match row[..] {
                [Cell::Number(a), Cell::Number(b)] => format!("{a}-{b}"),
                _ => panic!("{row:?}"),
            };
            let pairs: Vec<_> = rows.iter().map(pair).collect();
            assert_eq!(pairs.join(" "), want, "{}: {on}", t.name);
        }
    }
}

/// §6 of the spec: what is calculated though SQL would not need it.
#[tokio::test(flavor = "multi_thread")]
async fn what_fails_in_a_row_that_has_no_pair() {
    let docs = [
        vec![
            doc! {"_id": 1, "k": 1, "s": "ab"},
            doc! {"_id": 2, "k": 9, "s": 5},
        ],
        vec![doc! {"_id": 1, "k": 1}],
        Vec::new(),
    ];
    for t in targets() {
        let collections = Collections::new(&t, "join_fails", &docs).await;
        let mut s = open(&t).await;
        let from = "SELECT a._id FROM t a JOIN u b ON a.k = b.k";
        // The second document has no pair. In the `ON` nothing is calculated of it.
        let rows = answer(
            &mut s,
            &collections.select(&format!("{from} AND LENGTH(a.s) = 2")),
        )
        .await;
        check_rows(&rows.1, &[vec![Cell::Number(1.0)]], t.name);
        for (rest, why) in [
            (
                "WHERE LENGTH(a.s) = 2",
                "$strLenCP requires a string argument",
            ),
            // Constants, in a branch that is never reached.
            (
                "WHERE CASE WHEN 1 = 2 THEN 1 / 0 ELSE 1 END = 1",
                "divide by zero",
            ),
            (
                "AND CASE WHEN 1 = 2 THEN 1 / 0 ELSE 1 END = 1",
                "divide by zero",
            ),
        ] {
            let sql = collections.select(&format!("{from} {rest}"));
            let err = run(&mut s, &translate(&sql).unwrap().js).await.unwrap_err();
            assert!(err.to_string().contains(why), "{}: {sql}\n{err}", t.name);
        }
    }
}

/// The server has limits of its own for how deep a pipeline is, and one inside another counts.
#[tokio::test(flavor = "multi_thread")]
async fn the_deepest_join_runs_on_the_server() {
    let levels = [
        ("- (", ")"),
        ("a.a - (", ")"),
        ("LOWER(", ")"),
        ("SUBSTRING(", ", 2)"),
        (
            "CASE WHEN b.a IN (1, a.b, ",
            ") THEN a.a WHEN b.b = 1 THEN b.a END",
        ),
        ("CASE WHEN ", " NOT LIKE 'x%y' THEN a.a END"),
        ("CASE ", " WHEN a.a THEN b.a WHEN b.b || a.a THEN a.a END"),
    ];
    let before = "SELECT a._id AS x FROM t a LEFT JOIN u b ON a.k = b.k AND (b.n = 1 OR b.n < a.n \
                  AND NOT (b.n = 1 AND a.n IN (2, ";
    let after = ")))";
    for t in targets() {
        let docs = [
            vec![doc! {"_id": 1, "k": 1}],
            vec![doc! {"_id": 1, "k": 1}],
            Vec::new(),
        ];
        let collections = Collections::new(&t, "deepest_join", &docs).await;
        let mut s = open(&t).await;
        for (open, close) in levels {
            for core in ["a.a", "b.a"] {
                let around = |n: usize| {
                    format!("{before}{}{core}{}{after}", open.repeat(n), close.repeat(n))
                };
                let deepest = (1..40)
                    .rev()
                    .find(|n| translate(&around(*n)).is_ok())
                    .unwrap();
                assert!(deepest >= 3, "{open}: {deepest}");
                let (_, rows) = answer(&mut s, &collections.select(&around(deepest))).await;
                check_rows(&rows, &[vec![Cell::Number(1.0)]], &around(deepest));
            }
        }
    }
}
