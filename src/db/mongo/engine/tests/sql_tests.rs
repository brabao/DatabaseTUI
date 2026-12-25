//! What the translation of a `SELECT` writes is taken by the engine: a person's
//! text is that text again, a pipeline is a read, and the deepest one fits.

use super::test_support::engine;
use super::*;
use crate::db::mongo::barrier::{class_of, Op, OpClass};
use crate::mongo::sql::ast::{Name, MAX_DEPTH};
use crate::mongo::sql::js::{regex_quote, Js, Key};
use crate::mongo::sql::{translate, SqlErrorKind};

/// The pieces of the random texts: what could end a literal, start code or mean
/// something in a pattern.
const PIECES: &[&str] = &[
    "a",
    "Z",
    "_",
    "10",
    " ",
    "'",
    "\"",
    "`",
    "\\",
    "\\\\",
    "/",
    "//",
    "/*",
    "*/",
    "\n",
    "\r",
    "\t",
    "\0",
    "\u{7}",
    "\u{7f}",
    "\u{85}",
    "\u{a0}",
    "\u{2028}",
    "\u{2029}",
    "\u{202e}",
    "\u{feff}",
    "é",
    "e\u{301}",
    "🚀",
    "👩‍💻",
    "$",
    "${x}",
    "$where",
    "{",
    "}",
    "[",
    "]",
    "(",
    ")",
    "(?:",
    "^",
    ".",
    "*",
    "+",
    "?",
    "|",
    "-",
    ",",
    ":",
    ";",
    "u{41}",
    "x41",
    "n",
    "u2028",
    "%",
    "<!--",
    "-->",
    "</script>",
    "__proto__",
    "constructor",
    "f()",
];

/// `n` texts of up to six pieces, the same in every run (xorshift).
fn texts(n: usize) -> Vec<String> {
    let mut state = 0x2026_1223_u64;
    let mut below = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let mut text = || {
        let pieces = below(7);
        (0..pieces).map(|_| PIECES[below(PIECES.len())]).collect()
    };
    (0..n).map(|_| text()).collect()
}

/// The values of `items`, written in one array, as the engine gives them back.
async fn values(e: &Engine, items: Vec<Js>, generation: u64) -> Vec<Bson> {
    let n = items.len();
    let js = Js::Array(items).to_string();
    let read = match e.eval(&js, generation).await.result {
        Ok(Final::Values(values)) => values,
        Ok(Final::Docs(docs)) => docs.into_iter().map(Bson::Document).collect(),
        Ok(_) => panic!("{js}: not an array"),
        Err(err) => panic!("{js}: {err}"),
    };
    assert_eq!(read.len(), n, "{js}");
    read
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_a_key_and_a_pattern_come_back_the_same() {
    let e = engine("fake://engine-sql-text", Policy::ReadOnly);
    let texts = texts(5_000);
    let mut generation = 0;
    for texts in texts.chunks(500) {
        generation += 3;
        let written = texts.iter().cloned().map(Js::Str).collect();
        let read = values(&e, written, generation).await;
        for (text, read) in texts.iter().zip(read) {
            assert_eq!(read, Bson::String(text.clone()));
        }
        let patterns = texts.iter().map(|text| Js::Regex {
            source: regex_quote(text),
            ignore_case: false,
        });
        let read = values(&e, patterns.collect(), generation + 1).await;
        for (text, read) in texts.iter().zip(read) {
            let Bson::RegularExpression(read) = read else {
                panic!("{read:?}");
            };
            assert_eq!(read.options.as_str(), "");
            // Read as the server does, it is that text and nothing more or less.
            let pattern = format!(r"\A(?:{})\z", read.pattern.as_str());
            let pattern = regex::Regex::new(&pattern).unwrap();
            assert!(pattern.is_match(text), "{pattern} of {text:?}");
            assert!(!pattern.is_match(&format!("{text}x")), "{pattern}");
        }
    }
    // A key cannot be any text: the ones that are no `Name` are left out.
    let names = |n| {
        let all = self::texts(n);
        all.into_iter().filter_map(|text| Name::new(&text, 0).ok())
    };
    let keys: Vec<Name> = names(12_000).take(5_000).collect();
    assert_eq!(keys.len(), 5_000);
    for keys in keys.chunks(500) {
        generation += 3;
        let objects = keys.iter().enumerate().map(|(i, key)| {
            let path = vec![key.clone(), keys[(i + 1) % keys.len()].clone()];
            let one = |key| (key, Js::Int(1));
            Js::Object(vec![
                one(Key::Path(vec![key.clone()])),
                one(Key::Path(path)),
            ])
        });
        let read = values(&e, objects.collect(), generation).await;
        for (i, read) in read.into_iter().enumerate() {
            let (key, next) = (keys[i].as_str(), keys[(i + 1) % keys.len()].as_str());
            let mut want = bson::Document::new();
            want.insert(key, 1);
            want.insert(format!("{key}.{next}"), 1);
            assert_eq!(read, Bson::Document(want));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_number_comes_back_the_same() {
    let e = engine("fake://engine-sql-number", Policy::ReadOnly);
    let mut numbers = Vec::new();
    for n in [0, 1, -5, 1 << 31, (1 << 53) + 1, i64::MAX, i64::MIN] {
        numbers.push((Js::Int(n), n as f64));
    }
    for n in [0.5, -1.5, 1e300, 5e-324, f64::MAX, 0.1 + 0.2] {
        numbers.push((Js::Double(n), n));
    }
    let written = numbers.iter().map(|(js, _)| js.clone()).collect();
    for (read, (js, want)) in values(&e, written, 1).await.into_iter().zip(numbers) {
        match (read, js) {
            (Bson::Int32(n), Js::Int(want)) => assert_eq!(i64::from(n), want),
            (Bson::Int64(n), Js::Int(want)) => assert_eq!(n, want),
            (Bson::Double(n), _) => assert_eq!(n, want),
            other => panic!("{other:?}"),
        }
    }
}

/// The stages a translation may have (Global Constraints of the plan): all of them only
/// read.
const STAGES: &[&str] = &[
    "$match",
    "$replaceWith",
    "$lookup",
    "$unwind",
    "$group",
    "$facet",
    "$set",
    "$sort",
    "$skip",
    "$limit",
    "$project",
];

/// The pipeline that the engine makes of the translation of `sql`, checked to be a read
/// for the barrier and to have only [`STAGES`], in a `$lookup` too.
async fn pipeline(e: &Engine, sql: &str, js: &str, generation: u64) -> Vec<bson::Document> {
    let cursor = match e.eval(js, generation).await.result {
        Ok(Final::Cursor(cursor)) => cursor,
        Ok(_) => panic!("{sql}\n{js}\nnot a cursor"),
        Err(err) => panic!("{sql}\n{js}\n{err}"),
    };
    let CursorSource::Unopened(CursorRequest::Aggregate { pipeline, .. }) = cursor.source else {
        panic!("{sql}\n{js}\nnot an aggregate");
    };
    let class = class_of(Op::Aggregate(&pipeline));
    assert_eq!(class, OpClass::Read, "{sql}\n{js}");
    let inside = pipeline.iter().filter_map(|stage| {
        let lookup = stage.get_document("$lookup").ok()?;
        Some(lookup.get_array("pipeline").unwrap())
    });
    let inside = inside.flatten().map(|stage| stage.as_document().unwrap());
    for stage in pipeline.iter().chain(inside) {
        let names: Vec<_> = stage.keys().map(String::as_str).collect();
        assert!(
            names.len() == 1 && STAGES.contains(&names[0]),
            "{sql}\n{js}"
        );
    }
    pipeline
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

    fn of<'t>(&mut self, texts: &[&'t str]) -> &'t str {
        texts[self.below(texts.len())]
    }
}

/// The fields of the random texts, and the ones of a `SELECT` with a `JOIN`.
const FIELDS: &[&str] = &["a", "b.c", "t.\"x y\"", "\"x$\\\""];
const JOINED_FIELDS: &[&str] = &["t.a", "u.a", "u.b.c", "t.\"x y\"", "u.\"x$\\\""];

/// Random texts of the language of the translation: `@` is a field, `$` a value and `?` a
/// condition, to choose again.
const VALUES: &[&str] = &[
    "@",
    "@",
    "@",
    "@",
    "1",
    "-2.5e3",
    "9007199254740993",
    "'$a'",
    "'it''s'",
    "''",
    "NULL",
    "TRUE",
    "DATE '2026-01-31'",
    "NOW()",
    "ObjectId('64b7c0ffee64b7c0ffee64b7')",
    "UUID('123e4567-e89b-12d3-a456-426614174000')",
    "$ + $",
    "$ - $ - $ + $",
    "($) * ($)",
    "($) / ($) % 2",
    "-($)",
    "($) || ($)",
    "($) + INTERVAL '3 months'",
    "CASE WHEN ? THEN $ WHEN ? THEN $ ELSE $ END",
    "CASE WHEN ? THEN $ END",
    "CASE $ WHEN $ THEN $ WHEN $ THEN $ END",
    "COALESCE($, $)",
    "NULLIF($, $)",
    "LOWER($)",
    "LENGTH($)",
    "TRIM($)",
    "SUBSTRING($, $)",
    "SUBSTRING($, 1, $)",
    "ROUND($, 2)",
    "ABS($)",
    "YEAR($)",
    "EXTRACT(MINUTE FROM $)",
    "DATE($)",
    "DATE_TRUNC('week', $)",
    "CAST($ AS INT)",
    "CAST($ AS DATE)",
];

const CONDITIONS: &[&str] = &[
    "$ = $",
    "$ <> $",
    "$ < $",
    "5 >= $",
    "$ BETWEEN $ AND $",
    "$ NOT BETWEEN $ AND 9",
    "$ IN ($, 1, NULL, $)",
    "$ NOT IN ($, 'x')",
    "$ IS NULL",
    "$ IS NOT NULL",
    "$ LIKE '%a/b\\%_*'",
    "$ LIKE 'a/%b\\%_*'",
    "$ NOT ILIKE 'x%'",
    "NOT (?)",
    "(?) AND (?)",
    "(?) OR (?) OR (?)",
];

/// Random texts of a `SELECT` with groups: `#` is an aggregate and `~` a value of them, to
/// choose again. All the fields of [`VALUES`] are keys, so any value may be next to them.
const GROUPED: &[&str] = &[
    "SELECT # AS x FROM t|",
    "SELECT ~ AS x, # AS \"2\" FROM t| HAVING ~ > # LIMIT 0",
    "SELECT DISTINCT ~ AS x FROM t| ORDER BY x DESC OFFSET 3",
    "SELECT $ AS x FROM t| GROUP BY $, a, b.c, t.\"x y\", \"x$\\\"",
    "SELECT ~ AS x, $ AS \"2\", # AS _id, a FROM t| GROUP BY a, b.c, t.\"x y\", \"x$\\\" \
     HAVING ? AND ~ < ~ ORDER BY x + 1, #, $, a DESC LIMIT 5 OFFSET 7",
    "SELECT ~ AS x, a AS a0 FROM t| GROUP BY \"x$\\\", a, b.c, t.\"x y\" HAVING NOT (~ IN (#, $) OR ?)",
    "SELECT DISTINCT $ AS x, ~ AS b FROM t| GROUP BY a, b.c, t.\"x y\", \"x$\\\" ORDER BY 2, x",
    "SELECT DISTINCT $ AS x, b.c FROM t| ORDER BY x, LOWER(b.c)",
    "SELECT $ AS x, $ AS y, COUNT(*) AS n FROM t| GROUP BY x, y ORDER BY COALESCE(x, y), n",
];

/// Random texts of a `SELECT` with `JOIN`s.
const JOINED: &[&str] = &[
    "SELECT $ AS x, $ AS \"2\" FROM t JOIN u ON t.a = u.a AND (?)| ORDER BY @, x DESC LIMIT 5",
    "SELECT *, $ AS x FROM t LEFT JOIN u ON (?) AND (u.b.c = t.\"x y\" AND (?))| ORDER BY $, x + 1",
    "SELECT * FROM app.logs t JOIN u ON t.a = u.a LEFT JOIN u AS \"x v\" ON t.a = u.a AND (?) AND \
     $ < \"x v\".a AND u.a = \"x v\".b| ORDER BY t.a, t.b.c DESC LIMIT 0",
    "SELECT t.*, $ AS x FROM t JOIN u ON t.a = u.a| ORDER BY x OFFSET 3",
    "SELECT u.* FROM t LEFT JOIN u ON t.a = u.a AND (?)|",
    "SELECT ~ AS x, # AS _id FROM t JOIN u ON t.a = u.a AND (?)| HAVING ~ > #",
    "SELECT ~ AS x, $ AS \"2\", u.a FROM t LEFT JOIN u ON t.a = u.a| GROUP BY t.a, u.a, \
     u.b.c, t.\"x y\", u.\"x$\\\" HAVING ? AND ~ < ~ ORDER BY x + 1, #, $ LIMIT 5",
    "SELECT DISTINCT $ AS x, $ AS y FROM t JOIN u ON t.a = u.a| ORDER BY y, LOWER(x)",
];

const AGGREGATES: &[&str] = &[
    "COUNT(*)",
    "COUNT($)",
    "COUNT(DISTINCT $)",
    "SUM(@ * ($))",
    "AVG(-($))",
    "MIN($)",
    "MAX($)",
];

/// Values with an aggregate in them.
const OF_AGGREGATES: &[&str] = &[
    "#",
    "# / (# + 1)",
    "CASE WHEN # > # THEN # ELSE 'x' END",
    "CASE # WHEN 1 THEN # WHEN # THEN 2 END",
    "COALESCE(#, ~)",
    "LOWER(~)",
    "SUBSTRING(#, 1, ~)",
];

/// `text` with something of [`VALUES`], [`CONDITIONS`], [`AGGREGATES`] and [`OF_AGGREGATES`]
/// in the place of its `$`, `?`, `#` and `~`, with at most `depth` levels of them, and one of
/// `fields` in the place of its `@`. A name or a text has its `$` before a quote or a letter,
/// which is no place.
fn filled(text: &str, random: &mut Random, fields: &[&str], depth: usize) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let list = match c {
            '$' if !chars.peek().is_some_and(|c| "a\\".contains(*c)) => VALUES,
            '?' => CONDITIONS,
            '#' => AGGREGATES,
            '~' => OF_AGGREGATES,
            '@' => fields,
            c => {
                out.push(c);
                continue;
            }
        };
        let chosen = match (depth, c) {
            (0, '$') => random.of(&VALUES[..16]),
            (0, '~') => "#",
            (0, '#') => random.of(&["COUNT(*)", "COUNT(DISTINCT @)", "SUM(@)"]),
            (0, '?') => "@ = 1",
            _ => random.of(list),
        };
        out.push_str(&filled(chosen, random, fields, depth.saturating_sub(1)));
    }
    out
}

/// A random `SELECT` of the documents of a collection.
fn random_select(random: &mut Random) -> String {
    let columns = [
        "*",
        "*, $ AS x",
        "$ AS x",
        "$ AS x, $ AS \"2\", _id, b",
        "t.*",
    ];
    let order = [
        "",
        " ORDER BY $",
        " ORDER BY a DESC, $, b.c",
        " ORDER BY x, x + 1",
    ];
    let page = [
        "",
        " LIMIT 0",
        " LIMIT 5 OFFSET 7",
        " OFFSET 9223372036854775807",
    ];
    format!(
        "SELECT {} FROM {}{}{}{}",
        random.of(&columns),
        random.of(&["t", "app.logs AS t", "\"a'b\" t"]),
        random.of(FILTERS),
        random.of(&order),
        random.of(&page),
    )
}

const FILTERS: &[&str] = &["", " WHERE ?", " WHERE ? AND ? OR ?"];

#[tokio::test(flavor = "multi_thread")]
async fn what_is_generated_is_a_read() {
    let e = engine("fake://engine-sql-read", Policy::ReadOnly);
    let random = &mut Random(0x2026_1225);
    let mut accepted = [0; 3];
    for generation in 1..=9_000 {
        let kind = (generation % 3) as usize;
        let sql = match kind {
            0 => random.of(JOINED).replace('|', random.of(FILTERS)),
            1 => random.of(GROUPED).replace('|', random.of(FILTERS)),
            _ => random_select(random),
        };
        let depth = random.below(4);
        let fields = if kind == 0 { JOINED_FIELDS } else { FIELDS };
        let sql = filled(&sql, random, fields, depth);
        let translated = match translate(&sql) {
            Ok(translated) => translated,
            Err(err) => {
                use SqlErrorKind::{
                    ColumnOrField, DateAndNumber, NoGroup, NoOrder, NotANumber, NullComparison,
                    NullInNotIn, NullLimit, SubstringStart,
                };
                let is_meant = matches!(
                    err.what,
                    ColumnOrField(..)
                        | DateAndNumber(_)
                        | NoGroup(_)
                        | NoOrder(_)
                        | NotANumber(_)
                        | NullComparison(_)
                        | NullLimit(_)
                        | NullInNotIn
                        | SubstringStart(_)
                );
                assert!(is_meant, "{sql}\n{:?}", err.what);
                continue;
            }
        };
        accepted[kind] += 1;
        let stages = pipeline(&e, &sql, &translated.js, generation).await;
        let project = stages
            .last()
            .and_then(|stage| stage.get_document("$project").ok());
        // The columns of `*` with a `JOIN` are the fields that the documents have by then.
        let is_star = kind == 0 && sql.starts_with("SELECT *");
        let has_columns = translated.columns.is_some();
        assert_eq!(project.is_some() || is_star, has_columns, "{sql}");
        if let (Some(project), Some(columns)) = (project, translated.columns) {
            for column in &columns {
                assert!(project.contains_key(column), "{sql}\n{column}");
            }
        }
    }
    assert!(accepted.iter().all(|n| *n > 1_500), "{accepted:?}");
}

/// What opens and closes a level of an expression, for every operator and function that
/// needs a level of JavaScript or a guard.
const LEVELS: &[(&str, &str)] = &[
    ("- (", ")"),
    ("(a - b) * (", ")"),
    ("1 / (", ")"),
    ("(", ") / b % c"),
    ("c || (", ")"),
    ("a - (", ")"),
    ("(", ") - b + c - d"),
    ("a - b - c - (", ")"),
    ("a - (", ") - c + d - e - f - g - h - i"),
    ("LOWER(", ")"),
    ("LENGTH(", ")"),
    ("SUBSTRING(", ", a, b)"),
    ("SUBSTRING(", ", 2)"),
    ("SUBSTRING(a, ", ")"),
    ("TRIM(", ")"),
    ("ROUND(", ", 2)"),
    ("COALESCE(a, ", ")"),
    ("NULLIF(", ", a)"),
    ("NULLIF(a, ", ")"),
    ("EXTRACT(YEAR FROM ", ")"),
    ("DATE(", ")"),
    ("DATE_TRUNC('week', ", ")"),
    ("(", ") + INTERVAL '1 day'"),
    ("CAST(", " AS DATE)"),
    ("CASE WHEN a = 1 THEN ", " END"),
    ("CASE WHEN a = 1 THEN b WHEN a = 2 THEN ", " END"),
    ("CASE WHEN a = 1 THEN 1 ELSE ", " END"),
    ("CASE WHEN ", " > b THEN 1 END"),
    (
        "CASE WHEN NOT (a = 1 AND LOWER(c) < ",
        ") THEN 1 WHEN b = 1 THEN 2 END",
    ),
    ("CASE WHEN a BETWEEN b AND ", " THEN 1 END"),
    ("CASE WHEN ", " NOT BETWEEN b AND c THEN 1 END"),
    ("CASE WHEN a IN (1, b, ", ") THEN 1 END"),
    ("CASE WHEN ", " NOT IN (a, 1) THEN 1 WHEN b = 1 THEN 2 END"),
    ("CASE WHEN ", " IS NULL THEN 1 END"),
    ("CASE WHEN ", " NOT LIKE 'x' THEN 1 END"),
    ("CASE WHEN ", " LIKE 'x%y' THEN 1 END"),
    ("CASE WHEN ", " NOT LIKE 'x%y' THEN 1 END"),
    ("CASE ", " WHEN a THEN 1 END"),
    ("CASE ", " WHEN a THEN 1 WHEN b + 1 THEN 2 END"),
    ("CASE a WHEN ", " THEN 1 WHEN 2 THEN 2 END"),
    (
        "CASE LOWER(a) WHEN b THEN 1 WHEN ",
        " THEN 2 ELSE LOWER(c) END",
    ),
    ("CASE a WHEN b THEN 1 WHEN c THEN ", " END"),
];

/// Where an expression is in a `SELECT`, with what is inside all of its levels: each place
/// has its own levels around it.
const PLACES: &[(&str, &str, &str)] = &[
    ("SELECT ", "a", " AS k FROM t"),
    ("SELECT *, ", "a", " AS k FROM t"),
    ("SELECT * FROM t WHERE ", "a", " <> b"),
    (
        "SELECT * FROM t WHERE a = 1 OR b < c AND NOT (a = 1 AND b IN (c, ",
        "a",
        "))",
    ),
    ("SELECT * FROM t ORDER BY ", "a", ""),
    ("SELECT ", "a", " AS k FROM t ORDER BY k + 1, k"),
    ("SELECT a + 1 AS a FROM t ORDER BY ", "a", ""),
    ("SELECT a + 1 AS a FROM t ORDER BY ", "a + 1", ""),
    // In an aggregate.
    ("SELECT COUNT(", "a", ") + 1 AS k FROM t"),
    (
        "SELECT a FROM t GROUP BY a HAVING NOT (a = 1 AND a IN (2, COUNT(DISTINCT ",
        "a",
        ")))",
    ),
    ("SELECT a FROM t GROUP BY a ORDER BY 1 + MAX(", "a", ")"),
    // Around one, next to the keys.
    (
        "SELECT ",
        "MAX(a)",
        " AS k FROM t GROUP BY a, b, c, d, e, f, g, h, i",
    ),
    (
        "SELECT a FROM t GROUP BY a, b, c, d, e, f, g, h, i HAVING a = 1 OR b < c AND NOT \
         (a = 1 AND b IN (c, ",
        "MAX(a)",
        "))",
    ),
    (
        "SELECT a + 1 AS a FROM t GROUP BY a, b, c, d, e, f, g, h, i ORDER BY ",
        "MAX(a)",
        "",
    ),
    // A key, and a part of one.
    ("SELECT COUNT(*) AS n FROM t GROUP BY ", "a", ""),
    (
        "SELECT ",
        "a",
        " AS k, COUNT(*) AS n FROM t GROUP BY 1 ORDER BY k + 1",
    ),
    ("SELECT DISTINCT ", "a", " AS k FROM t ORDER BY k + 1"),
    (
        "SELECT DISTINCT ",
        "MAX(a)",
        " AS k FROM t GROUP BY a, b, c, d, e, f, g, h, i ORDER BY k",
    ),
    // In the pipeline of a `$lookup`, of each side.
    (
        "SELECT * FROM t JOIN u ON t.x = u.x AND ",
        "a",
        " < LOWER(u.y)",
    ),
    (
        "SELECT * FROM t LEFT JOIN u ON (u.y = 1 OR u.y < a AND NOT (u.y = 1 AND b IN (c, ",
        "u.y",
        "))) AND t.x = u.x",
    ),
    // After it.
    (
        "SELECT * FROM t JOIN u ON t.x = u.x WHERE u.y = 1 OR b < c AND NOT (a = 1 AND b IN (c, ",
        "u.y",
        "))",
    ),
    (
        "SELECT t.*, ",
        "u.y",
        " AS k FROM t LEFT JOIN u ON t.x = u.x ORDER BY k + 1",
    ),
    (
        "SELECT MAX(",
        "u.y",
        ") + 1 AS k FROM t LEFT JOIN u ON t.x = u.x",
    ),
];

/// `sql` with each field called by one letter as one of `t`, which a `JOIN` needs.
fn qualified(sql: &str) -> String {
    let bare = regex::Regex::new(r"(^|[^.\w])([a-i])\b").unwrap();
    bare.replace_all(sql, "${1}t.$2").into_owned()
}

/// `place` with as many of `levels` in it, in turns, as the translation takes: with more, it
/// is too deep. Nothing when they add a number to a date.
fn deepest(place: (&str, &str, &str), levels: &[(&str, &str)]) -> Option<String> {
    let (before, core, after) = place;
    for n in (0..=MAX_DEPTH + 1).rev() {
        let around = (0..n).rev().map(|n| levels[n % levels.len()]);
        let (open, mut close): (Vec<_>, Vec<_>) = around.unzip();
        close.reverse();
        let (open, close) = (open.concat(), close.concat());
        let mut text = format!("{before}{open}{core}{close}{after}");
        if text.contains(" JOIN ") {
            text = qualified(&text);
        }
        match translate(&text).map_err(|err| err.what) {
            Ok(_) => return Some(text),
            Err(SqlErrorKind::TooDeep) => {}
            Err(SqlErrorKind::DateAndNumber(_)) => return None,
            Err(err) => panic!("{text}\n{err:?}"),
        }
    }
    panic!("{place:?}, {levels:?}");
}

/// The reading takes 16 levels of SQL, and the engine 100 of JavaScript: whatever the
/// levels are, and whatever guards they need, the first ones fit in the second.
#[tokio::test(flavor = "multi_thread")]
async fn the_deepest_select_runs() {
    let e = engine("fake://engine-sql-depth", Policy::ReadOnly);
    let mut texts = Vec::new();
    for &a in LEVELS {
        texts.extend(PLACES.iter().map(|&place| (place, vec![a])));
        texts.extend(LEVELS.iter().map(|&b| (PLACES[0], vec![a, b])));
    }
    let random = &mut Random(0x2026_1225);
    for _ in 0..1_000 {
        let levels = (0..16).map(|_| LEVELS[random.below(LEVELS.len())]);
        let levels = levels.collect();
        texts.push((PLACES[random.below(PLACES.len())], levels));
    }
    let mut generation = 0;
    for (place, levels) in texts {
        let Some(sql) = deepest(place, &levels) else {
            continue;
        };
        generation += 1;
        let js = translate(&sql).unwrap().js;
        pipeline(&e, &sql, &js, generation).await;
    }
    assert!(generation > 2_000, "{generation}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_select_runs() {
    let e = engine("fake://engine-sql-long", Policy::ReadOnly);
    let long = |sign: &str, part: &str| vec![part; 5_000].join(sign);
    for (generation, sql) in (1..).zip([
        format!("SELECT {} AS k FROM t", long(" + ", "a")),
        format!("SELECT {} AS k FROM t", long(" - ", "a")),
        format!("SELECT {} AS k FROM t", long(" - b + ", "LOWER(a)")),
        format!("SELECT {} AS k FROM t", long(" || ", "a")),
        format!("SELECT * FROM t WHERE {}", long(" AND ", "a < b")),
        format!("SELECT * FROM t WHERE NOT ({})", long(" OR ", "a = 1")),
        format!("SELECT * FROM t WHERE a IN ({})", long(", ", "b + 1")),
        format!("SELECT {} AS k FROM t", long(" - ", "SUM(a)")),
        format!(
            "SELECT DISTINCT a + 1 AS k FROM t GROUP BY {} HAVING {}",
            long(", ", "a + 1"),
            long(" OR ", "a + 1 < MAX(b)")
        ),
        format!(
            "SELECT * FROM t JOIN u ON {} WHERE {}",
            long(" AND ", "t.a = u.a"),
            long(" AND ", "t.a < u.a")
        ),
    ]) {
        let js = translate(&sql).unwrap().js;
        pipeline(&e, &sql[..60], &js, generation).await;
    }
}

/// `ISODate` of the first and the last days that a text may have, in any zone.
#[tokio::test(flavor = "multi_thread")]
async fn a_date_comes_back_the_same() {
    let e = engine("fake://engine-sql-date", Policy::ReadOnly);
    for (generation, (text, millis)) in (1..).zip([
        ("1970-01-01", 0),
        ("1969-12-31 23:59:59.999", -1),
        ("2026-01-31 10:30:15.25-03:00", 1_769_866_215_250_i64),
        ("0001-01-01", -62_135_596_800_000),
        ("0001-01-01 00:00:00+05:00", -62_135_614_800_000),
        ("0000-01-01 00:00:00+23:59", -62_167_305_540_000),
        ("9999-12-30 20:00:00", 253_402_200_000_000),
        ("9999-12-31", 253_402_214_400_000),
        ("9999-12-31 23:59:59.5", 253_402_300_799_500),
        ("9999-12-31 23:59:59.999", 253_402_300_799_999),
        ("9999-12-31 23:59:59-23:59", 253_402_387_139_000),
    ]) {
        let sql = format!("SELECT TIMESTAMP '{text}' AS k FROM t");
        let translated = translate(&sql).unwrap();
        let stages = pipeline(&e, &sql, &translated.js, generation).await;
        let project = stages[0].get_document("$project").unwrap();
        let date = project.get_datetime("k").unwrap();
        assert_eq!(date.timestamp_millis(), millis, "{text}");
    }
}
