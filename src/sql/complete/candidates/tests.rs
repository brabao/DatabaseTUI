use serde::Deserialize;

use super::*;
use crate::db::types::{ColumnInfo, ForeignKey, SchemaInfo, TableColumns, TableInfo, TableType};
use crate::db::worker::MetadataResponse;
use crate::fuzzy::Matcher;
use crate::metadata::{LoadState, MetaKey, MetadataCache};
use crate::sql::complete::analyze;

const PG: Dialect = Dialect::Postgres;
const MY: Dialect = Dialect::Mysql;

/// A table of a test catalog.
struct Tbl {
    schema: String,
    name: String,
    view: bool,
    partition_of: Option<String>,
    cols: Vec<(String, String)>,
}

/// The table `schema.name` with columns `(name, type)`.
fn tbl(at: &str, cols: &[(&str, &str)]) -> Tbl {
    let (schema, name) = at.split_once('.').expect("schema.table");
    Tbl {
        schema: schema.into(),
        name: name.into(),
        view: false,
        partition_of: None,
        cols: cols
            .iter()
            .map(|(n, t)| (n.to_string(), t.to_string()))
            .collect(),
    }
}

impl Tbl {
    fn view(mut self) -> Tbl {
        self.view = true;
        self
    }

    fn partition_of(mut self, parent: &str) -> Tbl {
        self.partition_of = Some(parent.into());
        self
    }
}

/// A foreign key from `from` (`schema.table`) columns to `to` columns.
fn fk(name: &str, from: &str, from_cols: &[&str], to: &str, to_cols: &[&str]) -> ForeignKey {
    let split = |t: &str| {
        let (s, n) = t.split_once('.').expect("schema.table");
        (s.to_string(), n.to_string())
    };
    let (from_schema, from_table) = split(from);
    let (to_schema, to_table) = split(to);
    let cols = |c: &[&str]| c.iter().map(|c| c.to_string()).collect();
    ForeignKey {
        name: Some(name.into()),
        from_schema,
        from_table,
        from_columns: cols(from_cols),
        to_schema,
        to_table,
        to_columns: cols(to_cols),
    }
}

/// A cache loaded with `tables` and `fks` through [`MetadataCache::apply`],
/// like the worker's answers: every schema they name is `Loaded`.
fn build(tables: &[Tbl], fks: &[ForeignKey]) -> (MetadataCache, MetaKey) {
    let key = MetaKey::new("c", Some("db"));
    let mut c = MetadataCache::default();
    let mut schemas: Vec<&str> = tables.iter().map(|t| t.schema.as_str()).collect();
    schemas.sort_unstable();
    schemas.dedup();
    let infos = schemas
        .iter()
        .map(|s| SchemaInfo {
            name: s.to_string(),
        })
        .collect();
    assert!(c.apply(&key, 0, MetadataResponse::Schemas(infos)));
    for schema in schemas {
        let own: Vec<&Tbl> = tables.iter().filter(|t| t.schema == schema).collect();
        let infos = own
            .iter()
            .map(|t| TableInfo {
                schema: t.schema.clone(),
                name: t.name.clone(),
                kind: if t.view {
                    TableType::View
                } else {
                    TableType::Table
                },
                partition_of: t.partition_of.clone(),
            })
            .collect();
        let columns = own
            .iter()
            .map(|t| TableColumns {
                table: t.name.clone(),
                columns: t
                    .cols
                    .iter()
                    .map(|(n, ty)| ColumnInfo {
                        name: n.clone(),
                        type_name: ty.clone(),
                        nullable: true,
                        primary_key: n == "id",
                        generated: false,
                    })
                    .collect(),
            })
            .collect();
        let own_fks = fks
            .iter()
            .filter(|f| f.from_schema == schema)
            .cloned()
            .collect();
        let schema = schema.to_string();
        let tables = MetadataResponse::Tables {
            schema: schema.clone(),
            tables: infos,
        };
        assert!(c.apply(&key, 0, tables));
        let columns = MetadataResponse::Columns {
            schema: schema.clone(),
            columns,
        };
        assert!(c.apply(&key, 0, columns));
        let fks = MetadataResponse::ForeignKeys {
            schema,
            fks: own_fks,
        };
        assert!(c.apply(&key, 0, fks));
    }
    (c, key)
}

/// `src` without the `|` that marks the cursor, and the cursor's byte.
fn split(src: &str) -> (String, usize) {
    let cursor = src.find('|').expect("test SQL marks the cursor with |");
    (format!("{}{}", &src[..cursor], &src[cursor + 1..]), cursor)
}

/// Analyzes `src`, where `|` marks the cursor.
fn ctx(src: &str, d: Dialect) -> Context {
    let (sql, cursor) = split(src);
    analyze(&sql, cursor, d)
}

/// A catalog, its search path and the snippets.
struct Env {
    cache: MetadataCache,
    key: MetaKey,
    path: Vec<String>,
    snippets: SnippetStore,
}

impl Env {
    fn new(tables: &[Tbl], fks: &[ForeignKey]) -> Env {
        let (cache, key) = build(tables, fks);
        Env {
            cache,
            key,
            path: vec!["public".into()],
            snippets: SnippetStore::builtin_only(),
        }
    }

    /// `public`: customers, orders (with a partition), order_items, the
    /// view order_totals, `Pedido` and `order`; `billing`: invoices.
    fn fixture() -> Env {
        let orders: &[(&str, &str)] = &[
            ("id", "int4"),
            ("customer_id", "int4"),
            ("total", "numeric"),
            ("created_at", "timestamptz"),
        ];
        Env::new(
            &[
                tbl(
                    "public.customers",
                    &[("id", "int4"), ("name", "text"), ("email", "text")],
                ),
                tbl("public.orders", orders),
                tbl("public.orders_2024", orders).partition_of("orders"),
                tbl(
                    "public.order_items",
                    &[
                        ("id", "int4"),
                        ("order_id", "int4"),
                        ("product", "text"),
                        ("qty", "int4"),
                    ],
                ),
                tbl(
                    "public.order_totals",
                    &[("order_id", "int4"), ("total", "numeric")],
                )
                .view(),
                tbl("public.Pedido", &[("id", "int4"), ("valor", "numeric")]),
                tbl("public.order", &[("id", "int4")]),
                tbl(
                    "billing.invoices",
                    &[("id", "int4"), ("order_id", "int4"), ("amount", "numeric")],
                ),
            ],
            &[
                fk(
                    "orders_customer_id_fkey",
                    "public.orders",
                    &["customer_id"],
                    "public.customers",
                    &["id"],
                ),
                fk(
                    "order_items_order_id_fkey",
                    "public.order_items",
                    &["order_id"],
                    "public.orders",
                    &["id"],
                ),
            ],
        )
    }

    fn run(&self, src: &str, d: Dialect) -> Completion {
        self.run_with(src, d, KeywordCase::Preserve, false)
    }

    fn run_with(&self, src: &str, d: Dialect, case: KeywordCase, manual: bool) -> Completion {
        let c = ctx(src, d);
        let cat = Catalog::new(&self.cache, &self.key, Some(&self.path));
        complete(&Request {
            context: &c,
            catalog: Some(&cat),
            snippets: &self.snippets,
            dialect: d,
            keyword_case: case,
            manual,
        })
    }
}

/// The list without a catalog (a tab without a connection).
fn run_without_catalog(src: &str, d: Dialect) -> Completion {
    let c = ctx(src, d);
    let snippets = SnippetStore::builtin_only();
    complete(&Request {
        context: &c,
        catalog: None,
        snippets: &snippets,
        dialect: d,
        keyword_case: KeywordCase::Preserve,
        manual: false,
    })
}

fn labels(c: &Completion) -> Vec<&str> {
    c.items.iter().map(|i| i.label.as_str()).collect()
}

fn of_kind(c: &Completion, kind: ItemKind) -> Vec<&str> {
    c.items
        .iter()
        .filter(|i| i.kind == kind)
        .map(|i| i.label.as_str())
        .collect()
}

/// The item labelled `label` of kind `kind`.
fn find<'c>(c: &'c Completion, label: &str, kind: ItemKind) -> &'c Item {
    c.items
        .iter()
        .find(|i| i.label == label && i.kind == kind)
        .unwrap_or_else(|| panic!("no {kind:?} {label} in {:?}", labels(c)))
}

/// The text of a [`Insertion::Text`].
fn text(i: &Item) -> &str {
    match &i.insertion {
        Insertion::Text { text, .. } => text,
        other => panic!("not a text insertion: {other:?}"),
    }
}

/// `src` (with `|` at the cursor) after accepting `insertion` as the editor
/// does: replacing [`replace_range`].
fn accept(src: &str, d: Dialect, insertion: &Insertion, tab: bool) -> String {
    let (sql, cursor) = split(src);
    let range = replace_range(&analyze(&sql, cursor, d), tab);
    let Insertion::Text { text, .. } = insertion else {
        panic!("not a text insertion: {insertion:?}");
    };
    format!("{}{}{}", &sql[..range.start], text, &sql[range.end..])
}

#[test]
fn kind_letters() {
    let kinds = [
        ItemKind::Keyword,
        ItemKind::Function,
        ItemKind::Schema,
        ItemKind::Table,
        ItemKind::View,
        ItemKind::Column,
        ItemKind::Alias,
        ItemKind::Join,
        ItemKind::Snippet,
    ];
    let letters: String = kinds.iter().map(|k| k.letter()).collect();
    assert_eq!(letters, "kfstvcaj+");
}

#[test]
fn tables_after_from() {
    let e = Env::fixture();
    let c = e.run("SELECT * FROM |", PG);
    // Tables of the search path, then schemas; no partition.
    assert_eq!(
        labels(&c),
        [
            "customers",
            "order",
            "order_items",
            "order_totals",
            "orders",
            "Pedido",
            "billing",
            "public",
        ]
    );
    assert_eq!(find(&c, "order_totals", ItemKind::View).detail, "public");
    assert_eq!(find(&c, "orders", ItemKind::Table).detail, "public");
    assert_eq!(of_kind(&c, ItemKind::Schema), ["billing", "public"]);
    assert_eq!(c.status, MetaStatus::Ready);

    let c = e.run("SELECT * FROM cu|", PG);
    assert_eq!(labels(&c)[0], "customers");
    // A schema qualifier lists that schema's tables.
    let c = e.run("SELECT * FROM billing.|", PG);
    assert_eq!(labels(&c), ["invoices"]);
    // CTEs of the statement are tables too, before the catalog's.
    let c = e.run("WITH recent AS (SELECT 1) SELECT * FROM |", PG);
    assert_eq!(labels(&c)[0], "recent");
    assert_eq!(c.items[0].kind, ItemKind::Table);
}

#[test]
fn columns_of_alias_with_detail() {
    let e = Env::fixture();
    let c = e.run("SELECT c.| FROM customers c", PG);
    assert_eq!(labels(&c), ["email", "id", "name"]);
    assert!(c.items.iter().all(|i| i.kind == ItemKind::Column));
    let id = find(&c, "id", ItemKind::Column);
    assert_eq!(id.detail, "int4 · customers");
    // After the qualifier, only the name is inserted.
    assert_eq!(text(id), "id");

    let c = e.run("SELECT c.na| FROM customers c", PG);
    assert_eq!(labels(&c), ["name"]);
    let c = e.run("SELECT customers.| FROM customers", PG);
    assert_eq!(labels(&c), ["email", "id", "name"]);
    let c = e.run("SELECT billing.invoices.| FROM billing.invoices", PG);
    assert_eq!(labels(&c), ["amount", "id", "order_id"]);
    // A table of the search path not in the statement.
    let c = e.run("SELECT orders.| FROM customers", PG);
    assert_eq!(labels(&c), ["created_at", "customer_id", "id", "total"]);
    // A CTE's derived columns.
    let c = e.run("WITH t AS (SELECT 1 AS a, b FROM x) SELECT t.| FROM t", PG);
    assert_eq!(labels(&c), ["a", "b"]);
    assert_eq!(find(&c, "a", ItemKind::Column).detail, "t");
    // The column list of an INSERT.
    let c = e.run("INSERT INTO customers (|", PG);
    assert_eq!(labels(&c), ["email", "id", "name"]);
}

#[test]
fn custid_finds_customer_id() {
    let e = Env::fixture();
    let c = e.run("SELECT custid| FROM orders", PG);
    assert_eq!(labels(&c)[0], "customer_id");
    let (_, p) = Matcher::new("custid")
        .positions("customer_id")
        .expect("matches");
    assert_eq!(c.items[0].positions, p);
}

#[test]
fn exact_prefix_beats_fuzzy() {
    let long = "customer_account_history_archive_x";
    let e = Env::new(
        &[tbl("public.misc", &[("c_u", "int4"), (long, "int4")])],
        &[],
    );
    // The fuzzy match scores higher than the long exact prefix…
    let mut m = Matcher::new("cu");
    assert!(m.score("c_u") > m.score(long));
    // … but an exact prefix comes first.
    let c = e.run("SELECT cu| FROM misc", PG);
    assert_eq!(labels(&c)[..2], [long, "c_u"]);
}

#[test]
fn band_order() {
    let e = Env::fixture();
    let c = e.run("SELECT | FROM orders o", PG);
    assert_eq!(
        labels(&c)[..5],
        ["created_at", "customer_id", "id", "o", "total"]
    );
    let o = find(&c, "o", ItemKind::Alias);
    assert_eq!(o.detail, "orders");
    let band = |k: ItemKind| match k {
        ItemKind::Column | ItemKind::Alias => 0,
        ItemKind::Function => 1,
        ItemKind::Keyword => 2,
        other => panic!("unexpected {other:?}"),
    };
    let bands: Vec<u8> = c.items.iter().map(|i| band(i.kind)).collect();
    assert!(bands.windows(2).all(|w| w[0] <= w[1]), "{bands:?}");
    assert!(bands.contains(&1) && bands.contains(&2));
    // Functions are alphabetical with an empty prefix.
    let f = of_kind(&c, ItemKind::Function);
    assert!(f.windows(2).all(|w| w[0] <= w[1]), "{f:?}");
}

#[test]
fn join_suggestions_first() {
    let e = Env::fixture();
    let c = e.run("SELECT * FROM orders o JOIN |", PG);
    let first = &c.items[0];
    assert_eq!(first.kind, ItemKind::Join);
    assert_eq!(first.label, "customers c ON c.id = o.customer_id");
    assert_eq!(text(first), "customers c ON c.id = o.customer_id");
    assert_eq!(first.detail, "orders_customer_id_fkey");
    // The foreign keys' order: the cited table's own first.
    assert_eq!(c.items[1].label, "order_items oi ON oi.order_id = o.id");
    assert!(c.items[2..].iter().all(|i| i.kind != ItemKind::Join));
    assert_eq!(c.items[2].kind, ItemKind::Table);
    // A prefix filters them too.
    let c = e.run("SELECT * FROM orders o JOIN cu|", PG);
    assert_eq!(c.items[0].label, "customers c ON c.id = o.customer_id");
    assert_eq!(of_kind(&c, ItemKind::Join).len(), 1);
    // Not after a comma.
    let c = e.run("SELECT * FROM orders o, |", PG);
    assert!(of_kind(&c, ItemKind::Join).is_empty());

    // After `ON`, the conditions.
    let c = e.run("SELECT * FROM orders o JOIN customers c ON |", PG);
    assert_eq!(c.items[0].kind, ItemKind::Join);
    assert_eq!(text(&c.items[0]), "c.id = o.customer_id");
    // Not elsewhere in an expression.
    let c = e.run(
        "SELECT * FROM orders o JOIN customers c ON c.id = o.customer_id WHERE |",
        PG,
    );
    assert!(of_kind(&c, ItemKind::Join).is_empty());
}

#[test]
fn all_columns_need_two_chars() {
    let e = Env::fixture();
    let c = e.run("SELECT n|", PG);
    assert!(of_kind(&c, ItemKind::Column).is_empty(), "{:?}", labels(&c));
    let c = e.run("SELECT na|", PG);
    assert!(of_kind(&c, ItemKind::Column).contains(&"name"));
    assert_eq!(
        find(&c, "name", ItemKind::Column).detail,
        "text · customers"
    );
    let last_other = c
        .items
        .iter()
        .rposition(|i| matches!(i.kind, ItemKind::Function | ItemKind::Keyword))
        .expect("string_agg matches");
    let first_column = c
        .items
        .iter()
        .position(|i| i.kind == ItemKind::Column)
        .expect("a column");
    assert!(first_column > last_other, "{:?}", labels(&c));
    // Asked for, one char is enough.
    let c = e.run_with("SELECT n|", PG, KeywordCase::Preserve, true);
    assert!(of_kind(&c, ItemKind::Column).contains(&"name"));
    // With a table in scope, only its columns.
    let c = e.run("SELECT na| FROM orders", PG);
    assert!(!of_kind(&c, ItemKind::Column).contains(&"name"));
}

#[test]
fn all_columns_match_by_word_start() {
    let e = Env::new(
        &[
            tbl(
                "public.a",
                &[
                    ("account_customer", "int4"),
                    ("customer_id", "int4"),
                    ("cxu", "int4"),
                    ("Customer Name", "text"),
                ],
            ),
            tbl("public.b", &[("cust", "int4"), ("customerId", "int4")]),
            tbl(
                "public.c",
                &[("customer_id", "int8"), ("AçãoCurta", "text")],
            ),
        ],
        &[],
    );
    let c = e.run("SELECT cu|", PG);
    let cols: Vec<(&str, &str)> = c
        .items
        .iter()
        .filter(|i| i.kind == ItemKind::Column)
        .map(|i| (i.label.as_str(), i.detail.as_str()))
        .collect();
    // The whole name first, then shorter, then alphabetical; no fuzzy match
    // (`cxu`).
    assert_eq!(
        cols,
        [
            ("cust", "int4 · b"),
            ("customerId", "int4 · b"),
            ("customer_id", "int4 · a"),
            ("customer_id", "int8 · c"),
            ("Customer Name", "text · a"),
            ("AçãoCurta", "text · c"),
            ("account_customer", "int4 · a"),
        ]
    );
    let positions = |label: &str| find(&c, label, ItemKind::Column).positions.clone();
    assert_eq!(positions("account_customer"), [8, 9]);
    assert_eq!(positions("customer_id"), [0, 1]);
    assert_eq!(positions("AçãoCurta"), [4, 5]);
    // Folded: case and accents.
    let c = e.run("SELECT ACAO|", PG);
    assert_eq!(of_kind(&c, ItemKind::Column), ["AçãoCurta"]);
    let c = e.run("SELECT name|", PG);
    assert_eq!(of_kind(&c, ItemKind::Column), ["Customer Name"]);
    let c = e.run("SELECT id|", PG);
    assert_eq!(
        of_kind(&c, ItemKind::Column),
        ["customerId", "customer_id", "customer_id"]
    );
    assert_eq!(
        c.items
            .iter()
            .find(|i| i.label == "customerId")
            .unwrap()
            .positions,
        [8, 9]
    );
}

#[test]
fn insertion_quotes_by_dialect() {
    let e = Env::fixture();
    let src = "SELECT * FROM Ped|";
    let c = e.run(src, PG);
    let p = find(&c, "Pedido", ItemKind::Table);
    assert_eq!(
        p.insertion,
        Insertion::Text {
            text: "\"Pedido\"".into(),
            cursor: 8,
        }
    );
    assert_eq!(
        accept(src, PG, &p.insertion, false),
        "SELECT * FROM \"Pedido\""
    );
    let c = e.run("SELECT * FROM ord|", MY);
    assert_eq!(text(find(&c, "order", ItemKind::Table)), "`order`");
    assert_eq!(text(find(&c, "orders", ItemKind::Table)), "orders");
    let c = e.run("SELECT * FROM Ped|", MY);
    assert_eq!(text(find(&c, "Pedido", ItemKind::Table)), "Pedido");

    // The user opened a quote: the insertion starts with it (the editor
    // replaces from it) and closes it.
    let src = "SELECT * FROM \"Ped|";
    let c = e.run(src, PG);
    let p = find(&c, "Pedido", ItemKind::Table);
    assert_eq!(text(p), "\"Pedido\"");
    assert_eq!(
        accept(src, PG, &p.insertion, false),
        "SELECT * FROM \"Pedido\""
    );
    // `Tab` inside a closed quoted name replaces through its closing quote.
    let src = "SELECT * FROM \"Ped|ido\" p";
    let c = e.run(src, PG);
    let p = find(&c, "Pedido", ItemKind::Table);
    assert_eq!(
        accept(src, PG, &p.insertion, true),
        "SELECT * FROM \"Pedido\" p"
    );
    // A name that needs no quotes keeps the quote the user opened.
    let src = "SELECT * FROM `ord|";
    let c = e.run(src, MY);
    let o = find(&c, "orders", ItemKind::Table);
    assert_eq!(
        accept(src, MY, &o.insertion, false),
        "SELECT * FROM `orders`"
    );
    // Inside quotes only names are offered.
    let c = e.run("SELECT \"| FROM orders o", PG);
    assert!(!c.items.is_empty());
    assert!(c.items.iter().all(|i| !matches!(
        i.kind,
        ItemKind::Keyword | ItemKind::Function | ItemKind::Snippet | ItemKind::Join
    )));
    // Quotes inside a name are doubled.
    let item = Item {
        label: "a\"b".into(),
        kind: ItemKind::Column,
        detail: String::new(),
        insertion: Insertion::Snippet(String::new()),
        positions: Vec::new(),
        qualifier: None,
        qualifier_written: false,
        written: None,
    };
    let quoted = ctx("SELECT \"a|", PG);
    assert_eq!(
        render_insertion(&item, &quoted, PG, KeywordCase::Preserve),
        Insertion::Text {
            text: "\"a\"\"b\"".into(),
            cursor: 6,
        }
    );
}

#[test]
fn ambiguous_column_is_qualified() {
    let e = Env::fixture();
    let c = e.run(
        "SELECT i| FROM orders o JOIN customers c ON c.id = o.customer_id",
        PG,
    );
    let ids: Vec<&str> = c
        .items
        .iter()
        .filter(|i| i.label == "id")
        .map(text)
        .collect();
    assert_eq!(ids, ["o.id", "c.id"]);
    let c = e.run("SELECT tot| FROM orders o JOIN customers c ON true", PG);
    assert_eq!(text(find(&c, "total", ItemKind::Column)), "total");
    // A table without alias qualifies by its name, quoted when needed.
    let c = e.run("SELECT i| FROM orders, \"Pedido\"", PG);
    let ids: Vec<&str> = c
        .items
        .iter()
        .filter(|i| i.label == "id")
        .map(text)
        .collect();
    assert_eq!(ids, ["orders.id", "\"Pedido\".id"]);
}

#[test]
fn function_inserts_parens() {
    let e = Env::fixture();
    let c = e.run("SELECT cou| FROM orders", PG);
    let f = find(&c, "count", ItemKind::Function);
    assert_eq!(
        f.insertion,
        Insertion::Text {
            text: "count()".into(),
            cursor: 6,
        }
    );
    assert!(!f.detail.is_empty());
}

#[test]
fn keyword_case_follows_prefix() {
    let e = Env::fixture();
    let kw = |src: &str, case: KeywordCase, keyword: &str| -> String {
        let c = e.run_with(src, PG, case, false);
        text(find(&c, keyword, ItemKind::Keyword)).to_string()
    };
    let p = KeywordCase::Preserve;
    assert_eq!(kw("SELECT * FROM orders wh|", p, "WHERE"), "where");
    assert_eq!(kw("SELECT * FROM orders Wh|", p, "WHERE"), "WHERE");
    assert_eq!(kw("SELECT * FROM orders |", p, "WHERE"), "WHERE");
    assert_eq!(kw("SELECT * FROM orders or|", p, "ORDER BY"), "order by");
    assert_eq!(
        kw("SELECT * FROM orders wh|", KeywordCase::Upper, "WHERE"),
        "WHERE"
    );
    assert_eq!(
        kw("SELECT * FROM orders WH|", KeywordCase::Lower, "WHERE"),
        "where"
    );

    #[derive(Deserialize)]
    struct Cfg {
        #[serde(default)]
        keyword_case: KeywordCase,
    }
    let parse = |s: &str| toml::from_str::<Cfg>(s).expect("valid").keyword_case;
    assert_eq!(parse(""), KeywordCase::Preserve);
    assert_eq!(parse("keyword_case = \"lower\""), KeywordCase::Lower);
    assert_eq!(parse("keyword_case = \"upper\""), KeywordCase::Upper);
    assert_eq!(parse("keyword_case = \"preserve\""), KeywordCase::Preserve);
}

#[test]
fn snippets_listed_in_keyword_positions() {
    let mut e = Env::fixture();
    let c = e.run("sel|", PG);
    let snippets = of_kind(&c, ItemKind::Snippet);
    assert!(snippets.contains(&"sel") && snippets.contains(&"selw"));
    let sel = find(&c, "sel", ItemKind::Snippet);
    assert_eq!(sel.insertion, Insertion::Snippet("sel".into()));
    assert!(!sel.detail.is_empty());
    // Snippets come before keywords.
    let first_keyword = c
        .items
        .iter()
        .position(|i| i.kind == ItemKind::Keyword)
        .expect("SELECT");
    assert!(c.items[..first_keyword]
        .iter()
        .all(|i| i.kind == ItemKind::Snippet));
    // Not in a WHERE.
    let c = e.run("SELECT * FROM orders WHERE sel|", PG);
    assert!(of_kind(&c, ItemKind::Snippet).is_empty());
    // In an expression of another clause.
    let c = e.run("SELECT * FROM orders LIMIT |", PG);
    assert!(!of_kind(&c, ItemKind::Snippet).is_empty());

    // Only those that apply to the dialect.
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("snippets.toml");
    let toml = "[[snippet]]\nprefix = \"pgonly\"\nbody = \"SELECT 1\"\ndialects = [\"postgres\"]\n";
    std::fs::write(&path, toml).expect("write");
    let (store, warning) = SnippetStore::load(&path);
    assert!(warning.is_none());
    e.snippets = store;
    assert_eq!(of_kind(&e.run("pgo|", PG), ItemKind::Snippet), ["pgonly"]);
    assert!(of_kind(&e.run("pgo|", MY), ItemKind::Snippet).is_empty());
}

#[test]
fn status_reflects_schema_state() {
    let mut e = Env::fixture();
    assert_eq!(e.run("SELECT * FROM |", PG).status, MetaStatus::Ready);
    for (state, want) in [
        (LoadState::Pending, MetaStatus::Loading),
        (LoadState::NeedsLogin, MetaStatus::NeedsLogin),
        (LoadState::Failed("boom".into()), MetaStatus::Failed),
    ] {
        e.cache.set_schema_state(&e.key, "public", state);
        let c = e.run("SELECT * FROM |", PG);
        assert_eq!(c.status, want);
        // What is cached still answers.
        assert!(labels(&c).contains(&"orders"));
        let c = e.run("SELECT | FROM orders", PG);
        assert_eq!(c.status, want);
    }
    // Keywords and snippets need no metadata.
    assert_eq!(e.run("sel|", PG).status, MetaStatus::Ready);
    // A schema the loaded list does not have never loads.
    let c = e.run("SELECT * FROM other.|", PG);
    assert_eq!(c.status, MetaStatus::Ready);
    assert!(c.items.is_empty());
    // The schema of a scope table cited by alias, and of an INSERT's target.
    e.cache
        .set_schema_state(&e.key, "public", LoadState::Loaded);
    e.cache
        .set_schema_state(&e.key, "billing", LoadState::Pending);
    assert_eq!(
        e.run("SELECT o.| FROM orders o", PG).status,
        MetaStatus::Ready
    );
    let c = e.run("SELECT b.| FROM billing.invoices b", PG);
    assert_eq!(c.status, MetaStatus::Loading);
    assert!(labels(&c).contains(&"amount"));
    let c = e.run("SELECT billing.invoices.| FROM billing.invoices", PG);
    assert_eq!(c.status, MetaStatus::Loading);
    let c = e.run("INSERT INTO billing.invoices (|", PG);
    assert_eq!(c.status, MetaStatus::Loading);
    assert!(labels(&c).contains(&"amount"));
    let c = e.run("INSERT INTO customers (|", PG);
    assert_eq!(c.status, MetaStatus::Ready);
    e.cache
        .set_schema_state(&e.key, "public", LoadState::Pending);
    assert_eq!(
        e.run("INSERT INTO customers (|", PG).status,
        MetaStatus::Loading
    );

    // Without a catalog: keywords, functions and snippets.
    let c = run_without_catalog("SELECT cou|", PG);
    assert_eq!(c.status, MetaStatus::Ready);
    assert!(of_kind(&c, ItemKind::Function).contains(&"count"));
    let c = run_without_catalog("sel|", PG);
    assert_eq!(c.status, MetaStatus::Ready);
    assert!(of_kind(&c, ItemKind::Snippet).contains(&"sel"));
    assert!(of_kind(&c, ItemKind::Keyword).contains(&"SELECT"));
    let c = run_without_catalog("SELECT * FROM |", PG);
    assert_eq!(c.status, MetaStatus::Ready);
}

#[test]
fn cap_at_200() {
    let tables: Vec<Tbl> = (0..500)
        .map(|i| tbl(&format!("public.t{i:03}"), &[("id", "int4")]))
        .collect();
    let e = Env::new(&tables, &[]);
    let c = e.run("SELECT * FROM |", PG);
    assert_eq!(c.items.len(), MAX_ITEMS);
    assert_eq!(MAX_ITEMS, 200);
    assert_eq!(labels(&c)[..3], ["t000", "t001", "t002"]);
    let c = e.run("SELECT * FROM t49|", PG);
    assert_eq!(labels(&c)[..2], ["t490", "t491"]);
}

#[test]
fn scope_levels_and_subqueries() {
    let e = Env::fixture();
    // An inner table hides the outer one's column of the same name.
    let c = e.run(
        "SELECT * FROM orders o WHERE EXISTS (SELECT 1 FROM customers c WHERE i|)",
        PG,
    );
    let ids: Vec<&str> = c
        .items
        .iter()
        .filter(|i| i.label == "id")
        .map(text)
        .collect();
    assert_eq!(ids, ["id", "o.id"]);
    // A subquery's derived columns, through its alias.
    let c = e.run("SELECT s.| FROM (SELECT id AS n, total FROM orders) s", PG);
    assert_eq!(labels(&c), ["n", "total"]);
    assert_eq!(find(&c, "n", ItemKind::Column).detail, "s");
}

#[test]
fn shadowed_tables_are_qualified() {
    let mut e = Env::new(
        &[
            tbl("public.invoices", &[("id", "int4")]),
            tbl("billing.invoices", &[("id", "int4")]),
            tbl("billing.payments", &[("id", "int4")]),
        ],
        &[],
    );
    e.path = vec!["public".into(), "billing".into()];
    let c = e.run("SELECT * FROM inv|", PG);
    let found: Vec<(&str, &str, Option<&str>)> = c
        .items
        .iter()
        .filter(|i| i.label == "invoices")
        .map(|i| (i.detail.as_str(), text(i), i.qualifier.as_deref()))
        .collect();
    assert_eq!(
        found,
        [
            ("public", "invoices", None),
            ("billing", "billing.invoices", Some("billing")),
        ]
    );
    let c = e.run("SELECT * FROM pay|", PG);
    assert_eq!(text(find(&c, "payments", ItemKind::Table)), "payments");

    // Inside an opened quote the qualifier stays, before the quoted name.
    let src = "SELECT * FROM \"inv|";
    let c = e.run(src, PG);
    let texts: Vec<&str> = c
        .items
        .iter()
        .filter(|i| i.label == "invoices")
        .map(text)
        .collect();
    assert_eq!(texts, ["\"invoices\"", "billing.\"invoices\""]);
    let billing = c
        .items
        .iter()
        .find(|i| i.qualifier.as_deref() == Some("billing"))
        .expect("billing.invoices");
    assert_eq!(
        accept(src, PG, &billing.insertion, false),
        "SELECT * FROM billing.\"invoices\""
    );
}

#[test]
fn quoted_prefix_keeps_qualifier() {
    let e = Env::fixture();
    let src = "SELECT \"i| FROM orders o, customers c";
    let c = e.run(src, PG);
    let ids: Vec<&str> = c
        .items
        .iter()
        .filter(|i| i.label == "id")
        .map(text)
        .collect();
    assert_eq!(ids, ["o.\"id\"", "c.\"id\""]);
    let o = c.items.iter().find(|i| i.label == "id").expect("o.id");
    assert_eq!(
        accept(src, PG, &o.insertion, false),
        "SELECT o.\"id\" FROM orders o, customers c"
    );
    // A qualifier that needs quotes is quoted for the dialect.
    let c = e.run("SELECT * FROM orders, `order` WHERE `i|", MY);
    let ids: Vec<&str> = c
        .items
        .iter()
        .filter(|i| i.label == "id")
        .map(text)
        .collect();
    assert_eq!(ids, ["orders.`id`", "`order`.`id`"]);
}

#[test]
fn enter_inside_closed_quote_replaces_the_name() {
    let e = Env::fixture();
    for (src, want) in [
        ("SELECT * FROM \"Ped|\"", "SELECT * FROM \"Pedido\""),
        ("SELECT * FROM \"Ped|ido\" p", "SELECT * FROM \"Pedido\" p"),
        ("SELECT * FROM \"Pedido\"|", "SELECT * FROM \"Pedido\""),
    ] {
        let c = e.run(src, PG);
        let p = find(&c, "Pedido", ItemKind::Table);
        for tab in [false, true] {
            assert_eq!(accept(src, PG, &p.insertion, tab), want, "{src} tab={tab}");
        }
    }
    // An open quote: `Enter` replaces up to the cursor, `Tab` to the end
    // of the name.
    let src = "SELECT * FROM \"Ped|ido";
    let c = e.run(src, PG);
    let p = find(&c, "Pedido", ItemKind::Table);
    assert_eq!(
        accept(src, PG, &p.insertion, false),
        "SELECT * FROM \"Pedido\"ido"
    );
    assert_eq!(
        accept(src, PG, &p.insertion, true),
        "SELECT * FROM \"Pedido\""
    );
}

#[test]
fn replace_ranges() {
    // (source, Enter range, Tab range) in bytes of the source without `|`.
    for (src, enter, tab) in [
        ("SELECT * FROM ord|", 14..17, 14..17),
        ("SELECT cust|omer_id FROM t", 7..11, 7..18),
        ("SELECT |", 7..7, 7..7),
        ("SELECT \"Ped|", 7..11, 7..11),
        ("SELECT \"Ped|ido", 7..11, 7..14),
        ("SELECT \"Ped|ido\" FROM t", 7..15, 7..15),
        ("SELECT \"Ped|\"", 7..12, 7..12),
        ("SELECT \"Pedido\"|", 7..15, 7..15),
        ("SELECT \"a\"\"b|", 7..12, 7..12),
        ("SELECT \"a\"\"|b", 7..11, 7..12),
        ("SELECT o.\"Ped|", 9..13, 9..13),
    ] {
        let c = ctx(src, PG);
        assert_eq!(replace_range(&c, false), enter, "Enter in {src}");
        assert_eq!(replace_range(&c, true), tab, "Tab in {src}");
    }
}

#[test]
fn references_are_inserted_as_written() {
    let e = Env::fixture();
    // An unquoted mixed-case alias stays as the user wrote it.
    let c = e.run("SELECT * FROM orders O JOIN |", PG);
    assert_eq!(text(&c.items[0]), "customers c ON c.id = O.customer_id");
    let c = e.run("SELECT * FROM orders O JOIN customers C ON |", PG);
    assert_eq!(text(&c.items[0]), "C.id = O.customer_id");
    let c = e.run("SELECT i| FROM orders O, customers C", PG);
    let ids: Vec<&str> = c
        .items
        .iter()
        .filter(|i| i.label == "id")
        .map(text)
        .collect();
    assert_eq!(ids, ["O.id", "C.id"]);
    let c = e.run("SELECT * FROM orders O WHERE |", PG);
    assert_eq!(text(find(&c, "O", ItemKind::Alias)), "O");
    // A quoted alias stays quoted.
    let c = e.run("SELECT * FROM orders \"O\" WHERE |", PG);
    assert_eq!(text(find(&c, "O", ItemKind::Alias)), "\"O\"");
    let c = e.run("SELECT i| FROM orders \"O\", customers", PG);
    assert!(c.items.iter().any(|i| text(i) == "\"O\".id"));
    // An unquoted mixed-case table name too.
    let c = e.run("SELECT * FROM Orders JOIN |", PG);
    assert_eq!(
        text(&c.items[0]),
        "customers c ON c.id = Orders.customer_id"
    );
    // A quote the user opened is kept.
    let src = "SELECT * FROM orders O WHERE \"|";
    let c = e.run(src, PG);
    assert_eq!(text(find(&c, "O", ItemKind::Alias)), "\"O\"");
    // Catalog schemas are still quoted for the dialect.
    let mut e2 = Env::new(
        &[
            tbl("public.t", &[("id", "int4")]),
            tbl("Other.t", &[("id", "int4")]),
        ],
        &[],
    );
    e2.path = vec!["public".into(), "Other".into()];
    let c = e2.run("SELECT * FROM |", PG);
    assert!(
        c.items.iter().any(|i| text(i) == "\"Other\".t"),
        "{:?}",
        c.items.iter().map(text).collect::<Vec<_>>()
    );
}

#[test]
fn unknown_schema_is_not_loading() {
    let e = Env::fixture();
    let c = e.run("SELECT * FROM nosuch.t WHERE |", PG);
    assert_eq!(c.status, MetaStatus::Ready);
    let c = e.run("SELECT * FROM nosuch.|", PG);
    assert_eq!(c.status, MetaStatus::Ready);
}
