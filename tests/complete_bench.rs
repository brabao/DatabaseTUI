//! The completion list's time budget: at most 5 ms per call on a catalog of
//! 10 000 tables × 20 columns, in release, whether the column names are
//! mostly distinct (a number suffix, 3 000 tables per name, plus `id` and
//! `created_at` everywhere) or all 200 000 distinct.
//!
//! The MongoDB shell has the same budget (plan 2b, decision 24): a script of
//! 10 000 lines with the cursor at the end, over a database of 10 000
//! collections, measured as the app computes a list after one key: the
//! tab's statement starts, warm, reused past an edit near the end, then the
//! analysis of the cursor's statement and the list. A `SELECT` in the middle of
//! 20 000 lines has it too.
//!
//! Ignored by default; run it with
//! `cargo test --release --test complete_bench -- --ignored --nocapture`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use databasetui::db::types::{ColumnInfo, SchemaInfo, TableColumns, TableInfo, TableType};
use databasetui::db::worker::MetadataResponse;
use databasetui::metadata::{Catalog, LoadState, MetaKey, MetadataCache};
use databasetui::mongo::complete as mongo_complete;
use databasetui::mongo::sql::select_at;
use databasetui::mongo::StatementStarts;
use databasetui::snippets::SnippetStore;
use databasetui::sql::complete::{analyze, complete, KeywordCase, Request};
use databasetui::sql::Dialect;

const TABLES: usize = 10_000;
const COLUMNS: [&str; 20] = [
    "id",
    "name",
    "created_at",
    "updated_at",
    "customer_id",
    "status",
    "total",
    "description",
    "email",
    "phone",
    "address",
    "city",
    "country",
    "notes",
    "amount",
    "quantity",
    "price",
    "category_id",
    "is_active",
    "external_ref",
];
const WORDS: [&str; 10] = [
    "customers",
    "orders",
    "products",
    "invoices",
    "accounts",
    "payments",
    "shipments",
    "users",
    "events",
    "audit_log",
];
const RUNS: u32 = 50;
const BUDGET: Duration = Duration::from_millis(5);
/// Columns of each of the [`WIDE`] wide tables (PostgreSQL's maximum).
const WIDE_COLUMNS: usize = 1_600;
/// Wide tables the statement `SELECT | FROM wide0 a, … wide3 d` puts in
/// scope together.
const WIDE: usize = 4;

/// Table `i`: `t0001` for 1 (the statements below name it), else a word
/// and the number, so that prefixes match many tables.
fn table_name(i: usize) -> String {
    if i == 1 {
        "t0001".to_string()
    } else {
        format!("{}_{i:04}", WORDS[i % WORDS.len()])
    }
}

/// How the column names of the catalog repeat.
#[derive(Debug, Clone, Copy)]
enum Names {
    /// `name_17`: each name in about 3 tables, `id` and `created_at` in all.
    Mostly,
    /// `name_1234`: every column name distinct.
    Unique,
}

/// Column `c` of table `i`.
fn column_name(names: Names, i: usize, c: usize) -> String {
    let base = COLUMNS[c];
    match names {
        Names::Mostly if matches!(base, "id" | "created_at") => base.to_string(),
        Names::Mostly => format!("{base}_{}", i % 3000),
        Names::Unique => format!("{base}_{i}"),
    }
}

fn column(name: String, primary_key: bool) -> ColumnInfo {
    ColumnInfo {
        name,
        type_name: "text".to_string(),
        nullable: true,
        primary_key,
        generated: false,
    }
}

/// The answers that load `public`: [`TABLES`] tables of 20 columns named
/// per `names`, and [`WIDE`] tables of [`WIDE_COLUMNS`] columns of their
/// own.
fn answers(names: Names) -> Vec<MetadataResponse> {
    let schema = "public".to_string();
    let mut tables: Vec<String> = (0..TABLES).map(table_name).collect();
    tables.extend((0..WIDE).map(|w| format!("wide{w}")));
    let infos = tables
        .iter()
        .map(|n| TableInfo {
            schema: schema.clone(),
            name: n.clone(),
            kind: TableType::Table,
            partition_of: None,
        })
        .collect();
    let mut columns: Vec<TableColumns> = (0..TABLES)
        .map(|i| TableColumns {
            table: tables[i].clone(),
            columns: (0..COLUMNS.len())
                .map(|c| column(column_name(names, i, c), c == 0))
                .collect(),
        })
        .collect();
    columns.extend((0..WIDE).map(|w| {
        TableColumns {
            table: format!("wide{w}"),
            columns: (0..WIDE_COLUMNS)
                .map(|c| column(format!("w{w}_col_{c:04}"), false))
                .collect(),
        }
    }));
    vec![
        MetadataResponse::Schemas(vec![SchemaInfo {
            name: schema.clone(),
        }]),
        MetadataResponse::Tables {
            schema: schema.clone(),
            tables: infos,
        },
        MetadataResponse::Columns {
            schema: schema.clone(),
            columns,
        },
        MetadataResponse::ForeignKeys {
            schema,
            fks: Vec::new(),
        },
    ]
}

/// `public` loaded like the worker's answers, and the time the cache took
/// to store them (its indexes included).
fn catalog(names: Names) -> (MetadataCache, MetaKey, Duration) {
    let key = MetaKey::new("bench", Some("db"));
    let mut cache = MetadataCache::default();
    let answers = answers(names);
    let start = Instant::now();
    for answer in answers {
        assert!(cache.apply(&key, 0, answer));
    }
    (cache, key, start.elapsed())
}

/// The statements timed; `|` marks the cursor.
const CONTEXTS: [&str; 6] = [
    "SELECT * FROM cu|",
    "SELECT na|",
    "SELECT cu|",
    "SELECT xq|",
    "SELECT o.| FROM t0001 o",
    "SELECT | FROM wide0 a, wide1 b, wide2 c, wide3 d",
];

#[test]
#[ignore = "time budget; run in release with --ignored"]
fn ten_thousand_tables_under_budget() {
    let mut over = Vec::new();
    for names in [Names::Mostly, Names::Unique] {
        let (cache, key, load) = catalog(names);
        eprintln!("{names:?}: answers stored (indexes built) in {load:.3?}");
        // A refresh whose answers carry new columns rebuilds the index.
        let mut fresh = MetadataCache::default();
        let mut answers = answers(names);
        let columns = answers.remove(2);
        for answer in answers {
            assert!(fresh.apply(&key, 0, answer));
        }
        let start = Instant::now();
        assert!(fresh.apply(&key, 0, columns));
        eprintln!(
            "{names:?}: column answer (index rebuild) in {:.3?}",
            start.elapsed()
        );
        // A refresh whose answers are the same rebuilds nothing.
        let generation = fresh.refresh(&key);
        let same = self::answers(names);
        let start = Instant::now();
        for answer in same {
            assert!(fresh.apply(&key, generation, answer));
        }
        eprintln!(
            "{names:?}: same answers after a refresh in {:.3?}",
            start.elapsed()
        );
        drop(fresh);

        let path = vec!["public".to_string()];
        let cat = Catalog::new(&cache, &key, Some(&path));
        let snippets = SnippetStore::builtin_only();
        for src in CONTEXTS {
            let cursor = src.find('|').expect("cursor marked with |");
            let sql = format!("{}{}", &src[..cursor], &src[cursor + 1..]);
            let ctx = analyze(&sql, cursor, Dialect::Postgres);
            let req = Request {
                context: &ctx,
                catalog: Some(&cat),
                snippets: &snippets,
                dialect: Dialect::Postgres,
                keyword_case: KeywordCase::Preserve,
                manual: false,
            };
            let items = complete(&req).items.len();
            if !src.contains("xq") {
                assert!(items > 0, "{src}: no items");
            }
            let start = Instant::now();
            for _ in 0..RUNS {
                black_box(complete(black_box(&req)));
            }
            let mean = start.elapsed() / RUNS;
            eprintln!("{names:?} {src:<40} {mean:>10.3?} per call, {items} items");
            if mean >= BUDGET {
                over.push(format!("{names:?} {src}: {mean:?}"));
            }
        }
    }
    assert!(over.is_empty(), "over the {BUDGET:?} budget: {over:#?}");
}

#[test]
#[ignore = "time budget; run in release with --ignored"]
fn mongo_ten_thousand_lines_under_budget() {
    let key = MetaKey::new("m", None);
    let mut cache = MetadataCache::default();
    cache.set_tables_only(&key);
    cache.set_schema_state(&key, "test", LoadState::Pending);
    let tables = (0..10_000)
        .map(|i| TableInfo {
            schema: "test".into(),
            name: format!("c{i:05}"),
            kind: TableType::Table,
            partition_of: None,
        })
        .collect();
    assert!(cache.apply(
        &key,
        0,
        MetadataResponse::Tables {
            schema: "test".into(),
            tables
        }
    ));
    let path = vec!["test".to_string()];
    let cat = Catalog::new(&cache, &key, Some(&path));
    let script = "db.c00042.find({a: 1})\n".repeat(10_000);
    // The app reads a statement as SQL when it is a `SELECT`, to its end.
    let list_at = |starts: &mut StatementStarts, src: &str, cursor: usize| {
        let from = starts.window_start(src, cursor);
        let Some(select) = select_at(&src[from..], cursor - from) else {
            let ctx = mongo_complete::analyze(&src[from..], cursor - from);
            return mongo_complete::complete(&mongo_complete::Request {
                context: &ctx,
                catalog: Some(&cat),
                database: "test",
                manual: false,
            });
        };
        let start = from + select.start;
        let statement = &src[start..from + select.end];
        complete(&Request {
            context: &analyze(statement, cursor - start, Dialect::Mongodb),
            catalog: Some(&cat),
            snippets: &SnippetStore::builtin_only(),
            dialect: Dialect::Mongodb,
            keyword_case: KeywordCase::Preserve,
            manual: false,
        })
    };
    let mut over = Vec::new();
    for tail in [
        "db.",
        "db.c0004",
        "db.c00042.f",
        "db.c00042.find().",
        "SELECT |",
        "SELECT * FROM c0004",
        "SELECT up| FROM c00042 c JOIN c00043 d ON c.a = d.b WHERE d.b = 1",
    ] {
        let (before, after) = tail.split_once('|').unwrap_or((tail, ""));
        // The script goes on after a `SELECT`, which a blank line ends; the cursor of the rest
        // is at the end.
        let rest = match tail.starts_with("SELECT") {
            true => format!("\n\n{script}"),
            false => String::new(),
        };
        // The tab's starts, warm from a list at the end of the script.
        let mut starts = StatementStarts::default();
        let start = Instant::now();
        starts.window_start(&format!("{script}{rest}"), script.len());
        eprintln!("mongo warm-up split: {:.3?}", start.elapsed());
        // One edit near the end, then the list, as the app computes it.
        let src = format!("{script}{before}{after}{rest}");
        let start = Instant::now();
        let list = list_at(&mut starts, &src, script.len() + before.len());
        let took = start.elapsed();
        eprintln!("mongo {tail:?}: {} items in {took:.3?}", list.items.len());
        assert!(!list.items.is_empty(), "{tail}");
        if took > Duration::from_millis(5) {
            over.push(format!("mongo {tail:?}: {took:.3?}"));
        }
    }
    assert!(over.is_empty(), "over budget: {over:?}");
}
