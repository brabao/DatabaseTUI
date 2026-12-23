//! Tests of the MongoDB shell's autocomplete.

use super::*;
use crate::db::types::{SchemaInfo, TableInfo, TableType};
use crate::db::worker::MetadataResponse;
use crate::metadata::{Catalog, LoadState, MetaKey, MetadataCache};
use crate::mongo::methods;
use crate::sql::complete::{Completion, Insertion, MetaStatus};

/// `src` with `|` marking the cursor.
pub(super) fn at(src: &str) -> Context {
    let cursor = src.find('|').unwrap();
    analyze(&src.replacen('|', "", 1), cursor)
}

#[test]
fn contexts_at_the_cursor() {
    let db = |d: Option<&str>| Want::Database {
        database: d.map(str::to_owned),
    };
    let find = Want::Cursor { aggregate: false };
    let global = || Want::Global {
        statement_start: false,
    };
    for (src, want, prefix) in [
        ("db.|", db(None), ""),
        ("db.pe|", db(None), "pe"),
        ("db.pedidos.f|", Want::Collection, "f"),
        ("db.pedidos\n  .find({a: 1})\n  .so|", find.clone(), "so"),
        ("db.c.aggregate([]).|", Want::Cursor { aggregate: true }, ""),
        ("db.c.find().sort({a: 1}).limit(5).|", find, ""),
        ("db.c.findOne().|", Want::None, ""),
        ("db.c.find.|", Want::None, ""),
        ("db.getSiblingDB('loja').|", db(Some("loja")), ""),
        ("db.getSiblingDB(\"loja\").pedidos.|", Want::Collection, ""),
        ("db.getCollection('a-b').|", Want::Collection, ""),
        ("db['a b'].|", Want::Collection, ""),
        ("db.a.b.|", Want::Collection, ""),
        ("use lo|", Want::UseDatabase, "lo"),
        ("show c|", Want::Show, "c"),
        (
            "d|",
            Want::Global {
                statement_start: true,
            },
            "d",
        ),
        (
            "x = d|",
            Want::Global {
                statement_start: false,
            },
            "d",
        ),
        ("db.c.find()\ndb.|", db(None), ""),
        ("const x = 1; db.|", db(None), ""),
        ("db.c.find({a: 'db.|'})", Want::None, ""),
        ("// db.|", Want::None, ""),
        ("var |", Want::None, ""),
        ("obj.|", Want::None, ""),
        ("foo.db.|", Want::None, ""),
        // `?.` reads as a member access, `${` as an opener.
        ("db?.pe|", db(None), "pe"),
        ("db.c?.find()?.|", Want::Cursor { aggregate: false }, ""),
        ("`n: ${d|", global(), "d"),
        ("`n: ${db.|", db(None), ""),
        // The database's `aggregate` returns the aggregate cursor.
        ("db.aggregate([]).|", Want::Cursor { aggregate: true }, ""),
        // `getCollection` names a collection only with a string literal.
        ("db.getCollection(x).|", Want::None, ""),
        ("db.getCollection('a' + b).|", Want::None, ""),
        // After a keyword that takes an expression or starts a statement.
        ("new Obj|", global(), "Obj"),
        ("await d|", global(), "d"),
        ("x = typeof d|", global(), "d"),
        ("void d|", global(), "d"),
        ("delete d|", global(), "d"),
        ("throw d|", global(), "d"),
        ("switch (x) { case d|", global(), "d"),
        ("if (k in d|", global(), "d"),
        ("for (const k of d|", global(), "d"),
        ("function* g() { yield d|", global(), "d"),
        ("if (x) f(); else d|", global(), "d"),
        ("do d|", global(), "d"),
        ("return d|", global(), "d"),
        ("if d|", Want::None, ""),
    ] {
        let c = at(src);
        assert_eq!((c.want, c.prefix.as_str()), (want, prefix), "{src:?}");
    }
    let deep = format!("db.c.find(){}.|", ".sort({})".repeat(MAX_CHAIN + 1));
    assert_eq!(at(&deep).want, Want::None);
}

#[test]
fn any_cursor_is_read_without_panicking() {
    let global = Want::Global {
        statement_start: false,
    };
    // Non-ASCII before the cursor.
    let src = "// é ☕\ndb.ação.f";
    let c = analyze(src, src.len());
    assert_eq!((c.want, c.prefix.as_str()), (Want::Collection, "f"));
    // Inside a multibyte char: read from that char's start.
    let c = analyze("db.\u{e7}", 4);
    assert_eq!(
        (c.want, c.prefix.as_str(), c.start, c.word_end),
        (Want::Database { database: None }, "", 3, 5)
    );
    let c = analyze("x = ☕", 6);
    assert_eq!((c.want, c.start, c.word_end), (global.clone(), 4, 4));
    // Past the end: read at the end.
    let c = analyze("db.pe", 99);
    assert_eq!(
        (c.want, c.prefix.as_str(), c.start, c.word_end),
        (Want::Database { database: None }, "pe", 3, 5)
    );
    let c = analyze("", 3);
    assert_eq!((c.start, c.word_end), (0, 0));
    // Unterminated strings, templates, regular expressions and comments: nothing fits.
    for src in [
        "db.c.find({a: 'x",
        "db.c.find({a: \"x",
        "x = `a",
        "x = `a ${b} c",
        "x = /ab",
        "/* db.",
        "// db.",
    ] {
        let c = analyze(src, src.len());
        assert_eq!((c.want, c.start), (Want::None, src.len()), "{src:?}");
    }
    // Unclosed brackets: the name inside them.
    for (src, prefix) in [
        ("db.c.find({a: d", "d"),
        ("db.c.find(", ""),
        ("x = [1, [d", "d"),
        ("x = `a ${d", "d"),
    ] {
        let c = analyze(src, src.len());
        assert_eq!(
            (c.want, c.prefix.as_str()),
            (global.clone(), prefix),
            "{src:?}"
        );
    }
}

#[test]
fn ranges_for_enter_and_tab() {
    let c = at("db.ped|idos.find()");
    assert_eq!((c.start, c.word_end, c.prefix.as_str()), (3, 10, "ped"));
    let none = at("db.c.find({a: 'x|y'})");
    assert_eq!(
        (none.want, none.prefix.as_str(), none.start, none.word_end),
        (Want::None, "", 16, 16)
    );
}

/// A catalog where database `test` lists `pedidos`, `a-b`, `stats`, `c.sub`, `c.find`,
/// `then` and the view `vw`, and the databases `loja` and `test` are listed (`loja` never
/// loaded).
pub(super) fn catalog_fixture() -> (MetadataCache, MetaKey, Vec<String>) {
    let key = MetaKey::new("m1", None);
    let mut cache = MetadataCache::default();
    let schemas = ["loja", "test"]
        .map(|name| SchemaInfo { name: name.into() })
        .to_vec();
    assert!(cache.apply(&key, 0, MetadataResponse::Schemas(schemas)));
    let table = |name: &str, kind| TableInfo {
        schema: "test".into(),
        name: name.into(),
        kind,
        partition_of: None,
    };
    let mut tables: Vec<TableInfo> = ["pedidos", "a-b", "stats", "c.sub", "c.find", "then"]
        .into_iter()
        .map(|n| table(n, TableType::Table))
        .collect();
    tables.push(table("vw", TableType::View));
    cache.set_schema_state(&key, "test", LoadState::Pending);
    assert!(cache.apply(
        &key,
        0,
        MetadataResponse::Tables {
            schema: "test".into(),
            tables
        }
    ));
    // Names only (Task 13 adds `set_tables_only`): mark the schema loaded by hand.
    cache.set_schema_state(&key, "test", LoadState::Loaded);
    (cache, key, vec!["test".to_string()])
}

pub(super) fn labels(c: &Completion) -> Vec<(&str, char)> {
    c.items
        .iter()
        .map(|i| (i.label.as_str(), i.kind.letter()))
        .collect()
}

pub(super) fn text(c: &Completion, label: &str) -> (String, usize) {
    match &c.items.iter().find(|i| i.label == label).unwrap().insertion {
        Insertion::Text { text, cursor } => (text.clone(), *cursor),
        other => panic!("{other:?}"),
    }
}

#[test]
fn candidates_for_each_context() {
    let (cache, key, path) = catalog_fixture();
    let cat = Catalog::new(&cache, &key, Some(&path));
    let run = |src: &str, manual: bool| {
        let ctx = at(src);
        complete(&Request {
            context: &ctx,
            catalog: Some(&cat),
            database: "test",
            manual,
        })
    };
    let c = run("db.|", false);
    assert_eq!(c.status, MetaStatus::Ready);
    assert_eq!(
        &labels(&c)[..7],
        [
            ("a-b", 't'),
            ("c.find", 't'),
            ("c.sub", 't'),
            ("pedidos", 't'),
            ("stats", 't'),
            ("then", 't'),
            ("vw", 'v')
        ]
    );
    assert!(labels(&c).contains(&("getSiblingDB", 'f')));
    assert_eq!(text(&run("db.c.f|", false), "find"), ("find()".into(), 5));
    let c = run("db.c.find().|", false);
    let cursor: Vec<_> = labels(&c).into_iter().map(|l| l.0).collect();
    assert_eq!(cursor, methods::FIND_CURSOR);
    let c = run("db.c.aggregate([]).|", false);
    let agg: Vec<_> = labels(&c).into_iter().map(|l| l.0).collect();
    assert_eq!(agg, methods::AGGREGATE_CURSOR);
    assert_eq!(labels(&run("use |", true)), [("loja", 's'), ("test", 's')]);
    assert_eq!(labels(&run("show |", true)).len(), 4);
    assert_eq!(labels(&run("Obj|", false)), [("ObjectId", 'f')]);
    assert_eq!(labels(&run("new Obj|", false)), [("ObjectId", 'f')]);
    for src in ["await d|", "throw d|", "if (x) f()\nelse d|", "case d|"] {
        assert_eq!(labels(&run(src, false))[0], ("db", 'k'), "{src:?}");
    }
    assert!(
        run("|", false).items.is_empty(),
        "globals need a typed char"
    );
    let c = run("|", true);
    let globals: Vec<_> = labels(&c).into_iter().map(|l| l.0).take(4).collect();
    assert_eq!(
        globals,
        ["db", "show", "use", "BinData"],
        "db, then use and show, then functions"
    );
    assert!(
        labels(&run("db.c.fnd|", false)).contains(&("find", 'f')),
        "fuzzy after a dot"
    );
    let sib = at("db.getSiblingDB('loja').|");
    assert_eq!(sib.named_database(), Some("loja"));
    let c = complete(&Request {
        context: &sib,
        catalog: Some(&cat),
        database: "test",
        manual: false,
    });
    assert_eq!(c.status, MetaStatus::Loading);
}

#[test]
fn collection_names_insert_as_runnable_code() {
    let (cache, key, path) = catalog_fixture();
    let cat = Catalog::new(&cache, &key, Some(&path));
    let ctx = at("db.|");
    let c = complete(&Request {
        context: &ctx,
        catalog: Some(&cat),
        database: "test",
        manual: false,
    });
    assert_eq!(text(&c, "pedidos").0, "pedidos");
    assert_eq!(text(&c, "c.sub").0, "c.sub");
    assert_eq!(text(&c, "a-b").0, "getCollection(\"a-b\")");
    assert_eq!(
        text(&c, "stats").0,
        "getCollection(\"stats\")",
        "the collection, not the method"
    );
    assert_eq!(
        text(&c, "c.find").0,
        "getCollection(\"c.find\")",
        "`db.c.find` is the method"
    );
    assert_eq!(
        text(&c, "then").0,
        "getCollection(\"then\")",
        "`db.then` is undefined"
    );
}
