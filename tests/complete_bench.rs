//! The completion list's time budget: at most 5 ms per call on a catalog of
//! 10 000 tables × 20 columns, in release.
//!
//! Ignored by default; run it with
//! `cargo test --release --test complete_bench -- --ignored --nocapture`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use databasetui::db::types::{ColumnInfo, SchemaInfo, TableColumns, TableInfo, TableType};
use databasetui::db::worker::MetadataResponse;
use databasetui::metadata::{Catalog, MetaKey, MetadataCache};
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

/// Table `i`: `t0001` for 1 (the statement below names it), else a word
/// and the number, so that prefixes match many tables.
fn table_name(i: usize) -> String {
    if i == 1 {
        "t0001".to_string()
    } else {
        format!("{}_{i:04}", WORDS[i % WORDS.len()])
    }
}

/// `public` with [`TABLES`] tables of [`COLUMNS`], loaded like the
/// worker's answers.
fn catalog() -> (MetadataCache, MetaKey) {
    let key = MetaKey::new("bench", Some("db"));
    let mut cache = MetadataCache::default();
    let schema = "public".to_string();
    let names: Vec<String> = (0..TABLES).map(table_name).collect();
    let tables = names
        .iter()
        .map(|n| TableInfo {
            schema: schema.clone(),
            name: n.clone(),
            kind: TableType::Table,
            partition_of: None,
        })
        .collect();
    let columns = names
        .iter()
        .map(|n| TableColumns {
            table: n.clone(),
            columns: COLUMNS
                .iter()
                .map(|c| ColumnInfo {
                    name: c.to_string(),
                    type_name: "text".to_string(),
                    nullable: true,
                    primary_key: *c == "id",
                    generated: false,
                })
                .collect(),
        })
        .collect();
    let answers = [
        MetadataResponse::Schemas(vec![SchemaInfo {
            name: schema.clone(),
        }]),
        MetadataResponse::Tables {
            schema: schema.clone(),
            tables,
        },
        MetadataResponse::Columns {
            schema: schema.clone(),
            columns,
        },
        MetadataResponse::ForeignKeys {
            schema,
            fks: Vec::new(),
        },
    ];
    for answer in answers {
        assert!(cache.apply(&key, 0, answer));
    }
    (cache, key)
}

#[test]
#[ignore = "time budget; run in release with --ignored"]
fn ten_thousand_tables_under_budget() {
    let start = Instant::now();
    let (cache, key) = catalog();
    eprintln!("catalog built and loaded in {:.3?}", start.elapsed());
    let path = vec!["public".to_string()];
    let cat = Catalog::new(&cache, &key, Some(&path));
    let snippets = SnippetStore::builtin_only();
    for src in ["SELECT * FROM cu|", "SELECT na|", "SELECT o.| FROM t0001 o"] {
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
        assert!(items > 0, "{src}: no items");
        let start = Instant::now();
        for _ in 0..RUNS {
            black_box(complete(black_box(&req)));
        }
        let mean = start.elapsed() / RUNS;
        eprintln!("{src:<26} {mean:>10.3?} per call, {items} items");
        assert!(
            mean < BUDGET,
            "{src}: {mean:?} per call (budget {BUDGET:?})"
        );
    }
}
