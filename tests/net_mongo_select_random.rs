//! Random `SELECT`s with everything at once (`JOIN`, `WHERE`, `GROUP BY`, `HAVING`, `DISTINCT`,
//! `ORDER BY`, `LIMIT`), run by a session of the program on the MongoDB servers of
//! `compose.yaml` and by SQLite, for the same documents. The columns have the names of fields
//! and of collections, and each clause names the fields and the columns in every way in which
//! §5.1 of `docs/superpowers/specs/2026-12-23-sql-para-mongo-design.md` says what they are.
//! What it refuses is in `tests/net_mongo_sql_group.rs` and `tests/net_mongo_sql_join.rs`.
//!
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80 mongo80-rs`).

mod common;

use std::time::{Duration, Instant};

use bson::{doc, Bson, Document};
use databasetui::db::types::TxMode;
use sqlx::SqliteConnection;

use common::mongo::{long_life, seed, targets, Scratch, DB};
use common::mongo_session::{attended, open_with};
use common::mongo_sql::{add_table, check_answer, moment, sqlite, through, Random};
use common::net::{config, Target, MONGO_RS};

/// How long each server is asked. They are asked at the same time.
const LIMIT: Duration = Duration::from_secs(20);

/// How many conditions each one answers at least, however slow it is.
const CONDITIONS: usize = 2_000;

/// The collections, in SQLite with these names.
const TABLES: [&str; 3] = ["t", "u", "w"];

/// The fields of the documents that are numbers, the ones that are texts and the ones that may
/// be anything. Two of them are inside another document.
const NUMBERS: [&str; 5] = ["_id", "k", "n", "m", "d.k"];
const TEXTS: [&str; 3] = ["l", "s", "d.s"];
const ANY: [&str; 1] = ["v"];

/// Documents for each one of [`TABLES`], with `null`s, and with fields that are missing, also
/// the whole of `d`.
fn documents() -> [Vec<Document>; 3] {
    let text = |text: &str| Some(Bson::String(text.into()));
    let nothing = [None, Some(Bson::Null)];
    let texts = ["a", "A", "b", "ab", "$n", "ção"].map(text);
    let texts = [&nothing[..], &texts].concat();
    let numbers = [
        Some(Bson::Int32(1)),
        Some(Bson::Double(2.0)),
        Some(Bson::Int32(3)),
        Some(Bson::Int32(-7)),
        Some(Bson::Double(2.5)),
        Some(Bson::Int32(0)),
    ];
    let numbers = [&nothing[..], &numbers].concat();
    let others = [
        text("1"),
        Some(Bson::Boolean(true)),
        Some(Bson::Boolean(false)),
        Some(Bson::DateTime(moment("2026-01-01"))),
        Some(Bson::DateTime(moment("2026-06-15 10:30:00"))),
    ];
    let any = [&texts[..5], &numbers[2..5], &others].concat();
    let mut random = Random(0x2026_1225_0009);
    [34, 26, 18].map(|count| {
        let mut docs = Vec::new();
        for id in 0..count {
            let mut fill = |doc: &mut Document, fields: &[(&str, &[Option<Bson>])]| {
                for (name, values) in fields {
                    if let Some(value) = random.of(values) {
                        doc.insert(*name, value.clone());
                    }
                }
            };
            let mut doc = doc! {"_id": id};
            fill(
                &mut doc,
                &[
                    ("k", &numbers),
                    ("n", &numbers),
                    ("l", &texts),
                    ("s", &texts),
                    ("v", &any),
                ],
            );
            let mut inside = Document::new();
            fill(&mut inside, &[("k", &numbers), ("s", &texts)]);
            fill(&mut doc, &[("d", &[None, Some(Bson::Null)])]);
            if id % 5 > 0 {
                doc.insert("d", inside);
            }
            fill(&mut doc, &[("m", &numbers)]);
            docs.push(doc);
        }
        docs
    })
}

/// `doc` with the fields of `d` as fields of its own, called `d.k` and `d.s`.
fn flat(doc: &Document) -> Document {
    let mut out = Document::new();
    for (name, value) in doc {
        match value {
            Bson::Document(inside) => {
                out.extend(
                    inside
                        .iter()
                        .map(|(n, v)| (format!("{name}.{n}"), v.clone())),
                );
            }
            Bson::Null if name == "d" => {}
            _ => {
                out.insert(name, value.clone());
            }
        }
    }
    out
}

/// SQLite with `docs` in [`TABLES`].
async fn on_lite(docs: &[Vec<Document>; 3]) -> SqliteConnection {
    let [t, u, w] = docs.each_ref().map(|docs| docs.iter().map(flat).collect());
    let (t, u, w): (Vec<_>, Vec<_>, Vec<_>) = (t, u, w);
    let mut lite = sqlite(&t).await;
    add_table(&mut lite, TABLES[1], &u).await;
    add_table(&mut lite, TABLES[2], &w).await;
    lite
}

// A part of a `SELECT` is written once, for both. A field is `{a.d.k}`, or `{a:d.k}` where the
// text for MongoDB does not say its collection; `{#1}` is the name of the second column and
// `{=1}` its expression, as it is in the list of columns.

/// `text` with what `each` makes of what is in each pair of braces.
fn render(text: &str, each: &dyn Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('{') {
        let (inside, after) = after.split_once('}').unwrap();
        out.push_str(before);
        out.push_str(&each(inside));
        rest = after;
    }
    out + rest
}

/// The fields in `text`, each with its collection and its path.
fn fields(text: &str) -> Vec<(&str, &str)> {
    let braces = text.split('{').skip(1);
    let inside = braces.map(|rest| rest.split_once('}').unwrap().0);
    inside
        .filter(|inside| !inside.starts_with(['#', '=']))
        .map(|inside| inside.split_once(['.', ':']).unwrap())
        .collect()
}

/// The first part of `path`.
fn first(path: &str) -> &str {
    path.split('.').next().unwrap()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Number,
    Text,
    Any,
    /// A value that is written.
    Constant,
}

/// An expression.
#[derive(Debug, Clone)]
struct Value {
    text: String,
    kind: Kind,
}

#[derive(Debug)]
struct Column {
    value: Value,
    name: String,
    /// Whether it says its name.
    has_as: bool,
}

impl Column {
    /// The field that it is, if it is one alone.
    fn field(&self) -> Option<&str> {
        let inside = self.value.text.strip_prefix('{')?.strip_suffix('}')?;
        (!inside.contains('{')).then(|| inside.split_once(['.', ':']).unwrap().1)
    }
}

/// The columns of a `SELECT`.
struct Columns(Vec<Column>);

impl Columns {
    /// Whether there is a column called `name`.
    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|column| column.name == name)
    }

    /// Whether a column uses a field that starts with `name`.
    fn use_field(&self, name: &str) -> bool {
        let mut texts = self.0.iter().map(|column| column.value.text.as_str());
        texts.any(|text| fields(text).iter().any(|(_, path)| first(path) == name))
    }

    /// `text` for SQLite, where each name says what it is.
    fn for_sqlite(&self, text: &str) -> String {
        render(text, &|inside| {
            if let Some(i) = inside.strip_prefix(['#', '=']) {
                let column = &self.0[i.parse::<usize>().unwrap()];
                let sql = self.for_sqlite(&column.value.text);
                return match column.value.kind {
                    // A number that is written would be the position of a column.
                    Kind::Constant => format!("COALESCE({sql}, NULL)"),
                    _ => format!("({sql})"),
                };
            }
            let (alias, path) = inside.split_once(['.', ':']).unwrap();
            format!("\"{alias}\".\"{path}\"")
        })
    }

    /// `text` for MongoDB.
    fn for_mongo(&self, text: &str) -> String {
        render(text, &|inside| {
            if let Some(i) = inside.strip_prefix('#') {
                return self.0[i.parse::<usize>().unwrap()].name.clone();
            }
            if let Some(i) = inside.strip_prefix('=') {
                return self.for_mongo(&self.0[i.parse::<usize>().unwrap()].value.text);
            }
            match inside.split_once(':') {
                Some((_, path)) => path.to_string(),
                None => inside.to_string(),
            }
        })
    }
}

/// `text` with every field with its collection.
fn qualified(text: &str) -> String {
    render(text, &|inside| {
        format!("{{{}}}", inside.replacen(':', ".", 1))
    })
}

/// Whether the value of `text` can be calculated from `keys` alone.
fn is_calculated(text: &str, keys: &[&str]) -> bool {
    let mut keys: Vec<_> = keys.iter().map(|key| qualified(key)).collect();
    keys.sort_by_key(|key| std::cmp::Reverse(key.len()));
    let mut left = qualified(text);
    for key in keys {
        left = left.replace(&key, "1");
    }
    !left.contains('{')
}

/// A random `SELECT`.
struct Written {
    mongo: String,
    lite: String,
    names: Vec<String>,
}

/// Random `SELECT`s.
struct Selects {
    random: Random,
    /// What qualifies the fields of each collection of the `SELECT` that is being written.
    aliases: Vec<&'static str>,
    /// How many conditions were written, each `AND`, `OR` and `NOT` with the ones inside it.
    conditions: usize,
}

impl Selects {
    fn one_of(&mut self, values: &[&'static str]) -> &'static str {
        // The type is said because Rust 1.94 does not find it.
        self.random.of::<&'static str>(values)
    }

    fn is(&mut self, one_in: usize) -> bool {
        self.random.below(one_in) == 0
    }

    /// Whether the fields need no qualifier.
    fn is_single(&self) -> bool {
        self.aliases.len() == 1
    }

    /// `text` with some of its fields without their collection: the ones whose path `allowed`
    /// takes, when there is only one collection.
    fn bare(&mut self, text: &str, allowed: &dyn Fn(&str) -> bool) -> String {
        if !self.is_single() || self.is(4) {
            return text.to_string();
        }
        let alias = self.aliases[0];
        let mut out = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('{') {
            let (inside, after) = after.split_once('}').unwrap();
            let path = inside
                .split_once('.')
                .filter(|_| !inside.starts_with(['#', '=']));
            // A path that starts with the name of the collection would be qualified by it.
            let may_be = path.filter(|(_, path)| {
                let is_alias = path.contains('.') && first(path) == alias;
                !is_alias && allowed(path)
            });
            let inside = match may_be {
                Some((alias, path)) if self.random.below(3) > 0 => format!("{alias}:{path}"),
                _ => inside.to_string(),
            };
            out += &format!("{before}{{{inside}}}");
            rest = after;
        }
        out + rest
    }

    /// `text` where every name alone is a field: anywhere but in a `GROUP BY`, a `HAVING` and an
    /// `ORDER BY`, and in the aggregates of those.
    fn bare_field(&mut self, text: &str) -> String {
        self.bare(text, &|_| true)
    }

    fn field(&mut self, of: &[&'static str], names: &[&'static str]) -> String {
        format!("{{{}.{}}}", self.one_of(of), self.one_of(names))
    }

    /// Numbers with two operators and no parentheses: which one is first is for the two to say.
    fn sum(&mut self, of: &[&'static str]) -> String {
        let [a, b, c] = [(); 3].map(|()| self.field(of, &NUMBERS));
        match self.random.below(7) {
            0 => format!("{a} + {b} * {c}"),
            1 => format!("{a} * 2 - {b}"),
            2 => format!("{a} - {b} + {c}"),
            3 => format!("{a} - {b} / 2.0"),
            4 => format!("-{a} + {b} * 3"),
            5 => format!("{a} * {b} / 4.0 - {c}"),
            _ => format!("{} % 7 * 2 + {b}", self.field(of, &["_id"])),
        }
    }

    /// A number, or `NULL`, of the collections `of`.
    fn number(&mut self, of: &[&'static str]) -> String {
        let field = self.field(of, &NUMBERS);
        match self.random.below(14) {
            12 | 13 => self.sum(of),
            0 => format!("({field} + {})", self.field(of, &NUMBERS)),
            1 => format!("({field} - {} - 1)", self.field(of, &NUMBERS)),
            2 => format!("ABS({field})"),
            3 => format!("COALESCE({field}, {})", self.field(of, &NUMBERS)),
            4 => format!("({field} / 2.0)"),
            5 => format!("LENGTH({})", self.field(of, &TEXTS)),
            6 => format!("CASE WHEN {} THEN {field} ELSE 0 END", self.test(of)),
            7 => format!("(-{field})"),
            _ => field,
        }
    }

    /// A text, or `NULL`.
    fn text(&mut self, of: &[&'static str]) -> String {
        let field = self.field(of, &TEXTS);
        match self.random.below(9) {
            0 => format!("({field} || {})", self.field(of, &TEXTS)),
            1 => format!("LOWER({field})"),
            2 => format!("COALESCE({field}, '-')"),
            3 => format!("SUBSTRING({field}, 2, 1)"),
            4 => format!("CASE {field} WHEN 'a' THEN 'x' WHEN 'b' THEN {field} END"),
            _ => field,
        }
    }

    fn value(&mut self, of: &[&'static str]) -> Value {
        let (text, kind) = match self.random.below(9) {
            0 => (self.field(of, &ANY), Kind::Any),
            1 => (
                format!("COALESCE({}, {})", self.field(of, &ANY), self.text(of)),
                Kind::Any,
            ),
            2..=4 => (self.text(of), Kind::Text),
            _ => (self.number(of), Kind::Number),
        };
        Value { text, kind }
    }

    fn constant(&mut self) -> Value {
        let text = self.one_of(&["'x'", "7", "NULL", "TRUE", "DATE '2026-01-31'", "'$n'"]);
        Value {
            text: text.into(),
            kind: Kind::Constant,
        }
    }

    /// A condition with no other inside it, but for the ones of its `CASE`s.
    fn test(&mut self, of: &[&'static str]) -> String {
        self.conditions += 1;
        let op = self.one_of(&["=", "<>", "<", "<=", ">", ">="]);
        let not = self.one_of(&["", "NOT "]);
        match self.random.below(11) {
            0 | 1 => {
                let field = self.field(of, &NUMBERS);
                let n = self.one_of(&["1", "2", "2.5", "0", "-7"]);
                match self.is(3) {
                    true => format!("{n} {op} {field}"),
                    false => format!("{field} {op} {n}"),
                }
            }
            2 => {
                let (a, b) = (self.field(of, &NUMBERS), self.field(of, &NUMBERS));
                format!("{a} {op} {b}")
            }
            3 => format!("COALESCE({}, 1) {op} 2", self.field(of, &NUMBERS)),
            4 => {
                let (a, b) = (self.text(of), self.text(of));
                format!("{a} {op} {b}")
            }
            5 => {
                let all = [&NUMBERS[..], &TEXTS, &ANY].concat();
                format!("{} IS {not}NULL", self.field(of, &all))
            }
            6 => {
                let pattern = self.one_of(&["'a%'", "'%'", "'%b'", "'_'", "'%o'", "'a%b'"]);
                format!("{} {not}LIKE {pattern}", self.field(of, &TEXTS))
            }
            7 => {
                let list = self.one_of(&["1, 2.5", "0", "'a', 3, TRUE", "-7, 1, 3"]);
                let last = self.field(of, &NUMBERS);
                let field = self.field(of, &["k", "n", "v", "d.k"]);
                match self.is(2) {
                    true => format!("{field} {not}IN ({list})"),
                    false => format!("{field} {not}IN ({list}, {last})"),
                }
            }
            8 => {
                let (of_all, low) = (self.field(of, &NUMBERS), self.field(of, &NUMBERS));
                match self.is(2) {
                    true => format!("{of_all} {not}BETWEEN 1 AND 3"),
                    false => format!("{of_all} {not}BETWEEN {low} AND 3"),
                }
            }
            9 => {
                let value = self.one_of(&["DATE '2026-01-01'", "FALSE", "'a'", "1"]);
                format!("{} {} {value}", self.field(of, &ANY), self.one_of_equal())
            }
            _ => {
                let (a, b) = (self.field(of, &ANY), self.field(of, &["v", "l", "k"]));
                format!("{a} {} {b}", self.one_of_equal())
            }
        }
    }

    fn one_of_equal(&mut self) -> &'static str {
        self.one_of(&["=", "<>"])
    }

    fn condition(&mut self, of: &[&'static str], depth: usize) -> String {
        if depth == 0 || self.is(2) {
            return self.test(of);
        }
        self.conditions += 1;
        let a = self.part(of, depth - 1);
        if self.is(3) {
            return format!("NOT {a}");
        }
        let b = self.part(of, depth - 1);
        format!("{a} {} {b}", self.one_of(&["AND", "OR"]))
    }

    /// A condition inside another one, in parentheses or not: without them it may end up in
    /// other parts, the same ones for the two.
    fn part(&mut self, of: &[&'static str], depth: usize) -> String {
        let condition = self.condition(of, depth);
        match self.is(3) {
            true => format!("({condition})"),
            false => condition,
        }
    }

    /// Some of the collections `of`: one or all.
    fn some(&mut self, of: &[&'static str]) -> Vec<&'static str> {
        match self.is(3) {
            true => of.to_vec(),
            false => vec![self.one_of(of)],
        }
    }

    /// The `FROM` with its `JOIN`s and the `WHERE`.
    fn from(&mut self) -> String {
        let count = 1 + *self.random.of(&[0, 0, 0, 1, 1, 1, 2, 2]);
        let mut names = vec!["a", "b", "c", "k", "n", "s", "d", "v0", "x"];
        self.aliases = Vec::new();
        for _ in 0..count {
            let at = self.random.below(names.len());
            self.aliases.push(names.remove(at));
        }
        let all = self.aliases.clone();
        let mut from = format!("FROM {} {}", self.one_of(&TABLES), all[0]);
        for (i, new) in all.iter().enumerate().skip(1) {
            let of = *self
                .random
                .of(&[&["_id", "k", "n", "d.k"][..], &["_id", "k"], &TEXTS, &ANY]);
            let mut sides = [self.field(&all[..i], of), self.field(&[*new], of)];
            if self.is(2) {
                sides.reverse();
            }
            let mut on = vec![sides.join(" = ")];
            for _ in 0..*self.random.of(&[0, 0, 1, 2]) {
                let of = self.some(&all[..=i]);
                let place = self.random.below(on.len() + 1);
                on.insert(place, format!("({})", self.condition(&of, 1)));
            }
            let kind = self.one_of(&["JOIN", "LEFT JOIN"]);
            let table = self.one_of(&TABLES);
            from += &format!(" {kind} {table} {new} ON {}", on.join(" AND "));
        }
        if self.is(2) {
            let mut parts = Vec::new();
            for _ in 0..*self.random.of(&[1, 1, 2, 3]) {
                let of = self.some(&all);
                parts.push(self.part(&of, 2));
            }
            let condition = self.bare_field(&parts.join(" AND "));
            from += &format!(" WHERE {condition}");
        }
        from
    }

    /// `values` with names, more than half of them the ones of fields and of collections.
    fn columns(&mut self, values: Vec<Value>) -> Columns {
        let mut columns = Columns(Vec::new());
        for (i, mut value) in values.into_iter().enumerate() {
            value.text = self.bare_field(&value.text);
            let mut column = Column {
                value,
                name: String::new(),
                has_as: false,
            };
            let last = column.field().and_then(|path| path.split('.').next_back());
            let last = last.map(str::to_string);
            let is_free = last.as_ref().is_some_and(|name| !columns.has(name));
            column.name = match last {
                Some(name) if is_free && self.is(2) => name,
                _ => {
                    column.has_as = true;
                    let of_fields = ["k", "n", "m", "l", "s", "v", "d", "_id", "a", "b", "x"];
                    let name = self.one_of(&of_fields);
                    match columns.has(name) || self.is(3) {
                        true => format!("c{i}"),
                        false => name.to_string(),
                    }
                }
            };
            columns.0.push(column);
        }
        columns
    }

    /// An aggregate that gives a number, or `NULL`.
    fn number_of_group(&mut self) -> String {
        let all = self.aliases.clone();
        let (number, value) = (self.number(&all), self.value(&all).text);
        match self.random.below(8) {
            0 | 1 => "COUNT(*)".into(),
            2 => format!("COUNT({value})"),
            3 => format!("COUNT(DISTINCT {value})"),
            4 => format!("SUM({number})"),
            5 => format!("AVG({number})"),
            6 => format!("MIN({number})"),
            _ => format!("MAX({number})"),
        }
    }

    /// A value of a group by `keys`.
    fn value_of_group(&mut self, keys: &[Value]) -> Value {
        let all = self.aliases.clone();
        let number = self.number_of_group();
        let key = (!keys.is_empty()).then(|| self.random.of(keys).clone());
        let (text, kind) = match (self.random.below(8), key) {
            (0, Some(key)) if key.kind == Kind::Number => {
                (format!("(({}) + 1)", key.text), Kind::Number)
            }
            (0, Some(key)) if key.kind == Kind::Text => {
                (format!("LOWER({} || 'X')", key.text), Kind::Text)
            }
            (1, Some(key)) => (
                format!("CASE WHEN {number} > 2 THEN {} END", key.text),
                key.kind,
            ),
            (2, Some(key)) => (format!("COALESCE({}, {number})", key.text), Kind::Any),
            (3, _) => (format!("MAX({})", self.value(&all).text), Kind::Any),
            (4, _) => (format!("MIN({})", self.text(&all)), Kind::Text),
            (5, _) => (
                format!("({number} + {} * 2)", self.number_of_group()),
                Kind::Number,
            ),
            _ => (number, Kind::Number),
        };
        Value { text, kind }
    }

    /// `text`, which has `keys` in it: a name alone out of its aggregates is a field only when
    /// no column has it, or when a column uses that field.
    fn bare_of_group(&mut self, text: &str, columns: &Columns) -> String {
        self.bare(text, &|path| {
            let name = first(path);
            !columns.has(name) || columns.use_field(name)
        })
    }

    /// A key of the `GROUP BY`: its expression, the place of its column or the name of it.
    fn key(&mut self, i: usize, keys: &[Value], columns: &Columns) -> String {
        let key = &keys[i].text;
        let is_it = |column: &Column| qualified(&column.value.text) == *key;
        let place = columns.0.iter().position(is_it);
        match (self.random.below(3), place) {
            (0, Some(place)) => return (place + 1).to_string(),
            (1, Some(place)) => {
                let column = &columns.0[place];
                let others = keys.iter().enumerate().filter(|(n, _)| *n != i);
                let others: Vec<_> = others.map(|(_, key)| key.text.as_str()).collect();
                let is_column = !columns.use_field(&column.name) && !is_calculated(key, &others);
                if column.field() == Some(&*column.name) || is_column {
                    return format!("{{#{place}}}");
                }
            }
            _ => {}
        }
        match fields(key).len() == 1 && key.starts_with('{') {
            true => self.bare_of_group(key, columns),
            false => self.bare_field(key),
        }
    }

    fn having(&mut self, keys: &[Value], columns: &Columns) -> String {
        let mut having = String::new();
        for i in 0..1 + self.random.below(3) {
            self.conditions += 1;
            if i > 0 {
                having += self.one_of(&[" AND ", " OR ", " AND NOT ", " OR NOT "]);
            }
            let number = self.number_of_group();
            let number = self.bare_field(&number);
            let op = self.one_of(&["=", "<>", "<", "<=", ">", ">="]);
            let not = self.one_of(&["", "NOT "]);
            let part = match (self.random.below(5), keys) {
                (0, [key, ..]) => {
                    let key = self.bare_of_group(&key.text, columns);
                    format!("{not}({key} IS NULL)")
                }
                (1, [.., key]) if key.kind == Kind::Text => {
                    let key = self.bare_of_group(&key.text, columns);
                    format!("{key} {not}LIKE 'a%'")
                }
                (1, [.., key]) if key.kind == Kind::Number => {
                    let key = self.bare_of_group(&key.text, columns);
                    format!("{key} {op} {number}")
                }
                (2, _) => format!("{number} {not}BETWEEN 1 AND 10"),
                (3, _) => format!("{number} IS {not}NULL"),
                _ => format!("{number} {op} {}", self.one_of(&["0", "1", "2.5", "10"])),
            };
            having += &part;
        }
        having
    }

    /// Whether `text`, with the name of a column in it, is also the expression of a column
    /// where that name is a field. It is that column then.
    fn is_a_column(&self, text: &str, columns: &Columns) -> bool {
        let as_field = render(text, &|inside| match inside.strip_prefix('#') {
            Some(i) => {
                let name = &columns.0[i.parse::<usize>().unwrap()].name;
                format!("{{{}.{name}}}", self.aliases[0])
            }
            None => format!("{{{inside}}}"),
        });
        let mut texts = columns.0.iter().map(|column| qualified(&column.value.text));
        text.contains("{#") && self.is_single() && texts.any(|column| column == as_field)
    }

    /// The first keys of an `ORDER BY`. `others` are values that are not in the list, if it may
    /// have some.
    fn order(&mut self, columns: &Columns, others: &[Value]) -> Vec<String> {
        let mut order = Vec::new();
        for _ in 0..self.random.below(3) {
            let i = self.random.below(columns.0.len());
            let column = &columns.0[i];
            let is_constant = column.value.kind == Kind::Constant;
            let (text, kind) = match (self.random.below(4), others) {
                // Its expression is the column, and a name in it is what it is there. One
                // name alone would be the one of a column.
                (0, _) if column.field().is_none() && !is_constant => {
                    (format!("{{={i}}}"), column.value.kind)
                }
                (1, [_, ..]) => {
                    let other = self.random.of(others).clone();
                    let is_aggregate = other.text.contains("COUNT(") || other.text.contains("SUM(");
                    let text = match is_aggregate {
                        true => other.text,
                        false => self.bare(&other.text, &|path| !columns.has(first(path))),
                    };
                    (text, other.kind)
                }
                _ => (format!("{{#{i}}}"), column.value.kind),
            };
            let around = match (self.random.below(4), kind) {
                (0, Kind::Number) => format!("ABS({text} - 2)"),
                (0, Kind::Text) => format!("LENGTH({text})"),
                (1, Kind::Number | Kind::Text) => {
                    format!("CASE WHEN {text} IS NULL THEN 1 ELSE 0 END")
                }
                (1, Kind::Any) => format!("COALESCE({text}, 0)"),
                _ => text.clone(),
            };
            let text = match self.is_a_column(&around, columns) {
                true => text,
                false => around,
            };
            order.push(format!("{text}{}", self.one_of(&["", " DESC", " ASC"])));
        }
        order
    }

    fn select(&mut self) -> Written {
        let from = self.from();
        let all = self.aliases.clone();
        let is_grouped = self.is(2);
        let is_distinct = self.is(4);
        let mut keys: Vec<Value> = Vec::new();
        let mut values = Vec::new();
        if is_grouped {
            for _ in 0..self.random.below(4) {
                let key = match keys.last() {
                    // One that is calculated from another.
                    Some(last) if self.random.below(4) == 0 => Value {
                        text: format!("COALESCE({}, 0)", last.text),
                        kind: Kind::Any,
                    },
                    _ => self.value(&all),
                };
                // Without a field it is a value that is written.
                if keys.iter().all(|other| other.text != key.text) {
                    keys.push(key);
                }
            }
            let shown = keys.iter().filter(|_| self.random.below(5) > 0);
            values.extend(shown.cloned().collect::<Vec<_>>());
            for _ in 0..usize::from(values.is_empty()) + self.random.below(3) {
                let value = self.value_of_group(&keys);
                values.push(value);
            }
        } else {
            for _ in 0..1 + self.random.below(4) {
                let value = self.value(&all);
                values.push(value);
            }
        }
        if self.is(6) {
            let constant = self.constant();
            let place = self.random.below(values.len() + 1);
            values.insert(place, constant);
        }
        let columns = self.columns(values);
        let mut rest = String::new();
        if !keys.is_empty() {
            let by = (0..keys.len()).map(|i| self.key(i, &keys, &columns));
            rest += &format!(" GROUP BY {}", by.collect::<Vec<_>>().join(", "));
        }
        if is_grouped && self.is(2) {
            rest += &format!(" HAVING {}", self.having(&keys, &columns));
        }
        if self.random.below(4) > 0 {
            let others = match (is_distinct, is_grouped) {
                (true, _) => Vec::new(),
                (_, true) => [&keys[..], &[self.value_of_group(&keys)]].concat(),
                _ => vec![self.value(&all), self.value(&all)],
            };
            let mut order = self.order(&columns, &others);
            // Then by all the columns: two rows in any order are the same.
            order.extend((1..=columns.0.len()).map(|n| n.to_string()));
            rest += &format!(" ORDER BY {}", order.join(", "));
            rest += self.one_of(&[
                "",
                "",
                " LIMIT 5",
                " LIMIT 7 OFFSET 2",
                " LIMIT 3, 6",
                " LIMIT -1 OFFSET 4",
                " LIMIT 0",
            ]);
        }
        let distinct = if is_distinct { "DISTINCT " } else { "" };
        let columns_of = |write: &dyn Fn(&str) -> String, is_lite: bool| {
            let one = |column: &Column| match column.has_as || is_lite {
                true => format!("{} AS \"{}\"", write(&column.value.text), column.name),
                false => write(&column.value.text),
            };
            columns.0.iter().map(one).collect::<Vec<_>>().join(", ")
        };
        let (mongo, lite) = (
            |s: &str| columns.for_mongo(s),
            |s: &str| columns.for_sqlite(s),
        );
        let lines = self.one_of(&[" ", "\n", " /* a; b */ ", " -- c's\n"]);
        Written {
            mongo: format!(
                "SELECT {distinct}{}{lines}{}{lines}{}",
                columns_of(&mongo, false),
                mongo(&from),
                mongo(rest.trim_start())
            ),
            lite: format!(
                "SELECT {distinct}{} {}{}",
                columns_of(&lite, true),
                lite(&from),
                lite(&rest)
            ),
            names: columns.0.into_iter().map(|column| column.name).collect(),
        }
    }
}

/// Runs random `SELECT`s on `t` until [`LIMIT`], in a transaction where there are some.
async fn compare(t: Target) {
    let _alone = long_life().await;
    let docs = documents();
    let mut scratch = Scratch::new(&t, "random_mix");
    let name = scratch.name().to_string();
    let names = TABLES.map(|table| scratch.also(format!("{name}_{table}")).to_string());
    for (name, docs) in names.iter().zip(&docs) {
        seed(&t, DB, name, docs.clone()).await;
    }
    let mut lite = on_lite(&docs).await;
    let mut mongo = open_with(&config(&t), Some(DB), &attended(), false).await;
    let has_tx = t.name == MONGO_RS;
    if has_tx {
        mongo.set_tx_mode(TxMode::Manual).await.unwrap();
    }
    let seed_of_selects = 0x5eed_2026_1229;
    let mut selects = Selects {
        random: Random(seed_of_selects),
        aliases: Vec::new(),
        conditions: 0,
    };
    let start = Instant::now();
    let (mut n, mut found) = (0, 0);
    while start.elapsed() < LIMIT || selects.conditions < CONDITIONS {
        let select = selects.select();
        let what = format!("{}, seed {seed_of_selects:#x}, SELECT {n}", t.name);
        let mut sql = select.mongo.replace("LIMIT -1 ", "");
        for (table, name) in TABLES.iter().zip(&names) {
            for word in ["FROM", "JOIN"] {
                sql = sql.replace(&format!("{word} {table} "), &format!("{word} {name} "));
            }
        }
        let answer = through(&mut mongo, &sql).await;
        assert_eq!(answer.0, select.names, "{what}: {sql}");
        let rows = check_answer(answer, &mut lite, (&sql, &select.lite), &what).await;
        found += usize::from(rows > 1);
        n += 1;
        // The server ends one after a minute.
        if has_tx && n % 200 == 0 {
            mongo.rollback().await.unwrap();
        }
    }
    println!("{}: {n} SELECTs, {} conditions", t.name, selects.conditions);
    // One that finds nothing says little.
    assert!(found * 3 > n, "{}: {found} of {n}", t.name);
}

#[test]
fn any_select_answers_as_in_sqlite() {
    std::thread::scope(|scope| {
        for t in targets() {
            scope.spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build();
                rt.unwrap().block_on(compare(t));
            });
        }
    });
}
