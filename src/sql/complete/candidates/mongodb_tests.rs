//! What completion offers inside a `SELECT` of a MongoDB script.

use super::*;
use crate::db::types::TableDetail;
use crate::db::worker::MetadataResponse;
use crate::metadata::{MetaKey, MetadataCache};
use crate::mongo::sql::translate;
use crate::sql::complete::analyze;
use crate::sql::complete::dialect::needs_quotes;

const MONGO: Dialect = Dialect::Mongodb;

/// The collections of `test`, with the fields of the ones that have a sample.
type Collections<'a> = &'a [(&'a str, &'a [&'a str])];

const SHOP: Collections = &[
    (
        "pedidos",
        &[
            "_id",
            "total",
            "endereco",
            "endereco.cidade",
            "endereco.rua nova",
            "itens",
            "itens[].sku",
            "order",
            "msg.from",
        ],
    ),
    ("clientes", &["_id", "nome", "total", "clientes.a"]),
    ("Pedidos", &["maiusculo"]),
    ("app.logs", &["nivel"]),
    ("app.my-logs", &["a"]),
    ("logs.2024", &["dia"]),
    ("a..b", &[]),
    ("fim.", &[]),
    ("x.$y", &[]),
];

fn cache(collections: Collections) -> (MetadataCache, MetaKey) {
    let key = MetaKey::new("m", None);
    let mut cache = MetadataCache::default();
    cache.set_tables_only(&key);
    cache.set_schema_state(&key, "test", LoadState::Pending);
    let info = |name: &str| TableInfo {
        schema: "test".into(),
        name: name.into(),
        kind: TableType::Table,
        partition_of: None,
    };
    let tables = collections.iter().map(|(name, _)| info(name)).collect();
    let schema = "test".into();
    assert!(cache.apply(&key, 0, MetadataResponse::Tables { schema, tables }));
    for (name, fields) in collections {
        let columns = fields.iter().map(|field| ColumnInfo {
            name: (*field).into(),
            type_name: "string".into(),
            nullable: true,
            primary_key: false,
            generated: false,
        });
        cache.set_detail_state(&key, "test", name, LoadState::Pending);
        let detail = TableDetail {
            table: info(name),
            columns: columns.collect(),
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
        };
        assert!(cache.apply(&key, 0, MetadataResponse::Table(detail)));
    }
    (cache, key)
}

fn run_on(collections: Collections, src: &str) -> Completion {
    let cursor = src.find('|').expect("the cursor is a |");
    let sql = src.replacen('|', "", 1);
    let context = analyze(&sql, cursor, MONGO);
    let (cache, key) = cache(collections);
    let path = ["test".to_string()];
    complete(&Request {
        context: &context,
        catalog: Some(&Catalog::new(&cache, &key, Some(&path))),
        snippets: &SnippetStore::builtin_only(),
        dialect: MONGO,
        keyword_case: KeywordCase::Preserve,
        manual: false,
    })
}

fn run(src: &str) -> Completion {
    run_on(SHOP, src)
}

/// The labels of the items of `kind`.
fn of_kind(c: &Completion, kind: ItemKind) -> Vec<&str> {
    let items = c.items.iter().filter(|i| i.kind == kind);
    items.map(|i| i.label.as_str()).collect()
}

fn columns(src: &str) -> Vec<String> {
    let c = run(src);
    of_kind(&c, ItemKind::Column)
        .into_iter()
        .map(String::from)
        .collect()
}

/// `src` after the item `label` of `kind` is accepted with `Enter`.
fn accepted_on(collections: Collections, src: &str, kind: ItemKind, label: &str) -> String {
    let c = run_on(collections, src);
    let item = c.items.iter().find(|i| i.kind == kind && i.label == label);
    let item = item.unwrap_or_else(|| panic!("{src}: no {label} in {:?}", of_kind(&c, kind)));
    let Insertion::Text { text, .. } = &item.insertion else {
        panic!("{label} is no text");
    };
    let cursor = src.find('|').unwrap();
    let sql = src.replacen('|', "", 1);
    let range = replace_range(&analyze(&sql, cursor, MONGO), false);
    format!("{}{text}{}", &sql[..range.start], &sql[range.end..])
}

fn accepted(src: &str, kind: ItemKind, label: &str) -> String {
    accepted_on(SHOP, src, kind, label)
}

#[test]
fn collections_after_from_and_join() {
    let all = [
        "a..b",
        "app.logs",
        "app.my-logs",
        "clientes",
        "logs.2024",
        "Pedidos",
        "pedidos",
    ];
    // The last part of a name qualifies its fields: `fim.` and `x.$y` have none that can.
    for src in [
        "SELECT * FROM |",
        "SELECT * FROM pedidos p JOIN |",
        "SELECT * FROM pedidos p LEFT JOIN | ON p.a = c.b",
    ] {
        let c = run(src);
        assert_eq!(of_kind(&c, ItemKind::Table), all, "{src}");
        assert_eq!(c.items.len(), all.len(), "{src}: only collections");
    }
    // A name with dots is one collection, and no database.
    assert_eq!(
        of_kind(&run("SELECT * FROM app.|"), ItemKind::Table),
        ["logs", "my-logs"]
    );
    assert!(run("SELECT * FROM App.|").items.is_empty());
    for (src, label, sql) in [
        ("SELECT * FROM lo|", "app.logs", "SELECT * FROM app.logs"),
        ("SELECT * FROM app.lo|", "logs", "SELECT * FROM app.logs"),
        (
            "SELECT * FROM my|",
            "app.my-logs",
            "SELECT * FROM app.\"my-logs\"",
        ),
        (
            "SELECT * FROM app.m|",
            "my-logs",
            "SELECT * FROM app.\"my-logs\"",
        ),
        (
            "SELECT * FROM \"app.l|",
            "app.logs",
            "SELECT * FROM \"app.logs\"",
        ),
        (
            "SELECT * FROM lo|",
            "logs.2024",
            "SELECT * FROM logs.\"2024\"",
        ),
        ("SELECT * FROM a|", "a..b", "SELECT * FROM \"a..b\""),
    ] {
        assert_eq!(accepted(src, ItemKind::Table, label), sql);
        translate(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
}

#[test]
fn the_fields_of_one_collection() {
    let all = [
        "_id",
        "endereco",
        "endereco.cidade",
        "endereco.rua nova",
        "itens",
        "itens.sku",
        "msg.from",
        "order",
        "total",
    ];
    for src in [
        "SELECT | FROM pedidos",
        "SELECT total, | FROM pedidos p",
        "SELECT * FROM pedidos WHERE |",
        "SELECT * FROM pedidos p WHERE p.|",
        "SELECT * FROM pedidos WHERE pedidos.|",
        "SELECT * FROM pedidos ORDER BY |",
        "SELECT UPPER(|) FROM pedidos",
        "SELECT total FROM pedidos GROUP BY total HAVING |",
    ] {
        assert_eq!(columns(src), all, "{src}");
    }
    let c = run("SELECT tot| FROM pedidos");
    assert_eq!(c.items[0].label, "total");
    assert_eq!(c.items[0].detail, "string · pedidos");
    assert_eq!(c.status, MetaStatus::Ready);
    // Names differ by case, and a collection that is not listed has no fields.
    assert_eq!(columns("SELECT | FROM Pedidos"), ["maiusculo"]);
    for src in [
        "SELECT | FROM PEDIDOS",
        "SELECT * FROM pedidos p WHERE P.|",
        "SELECT * FROM pedidos p WHERE pedidos.|",
        "SELECT |",
        "SELECT * FROM pedidos LIMIT |",
        "SELECT total AS | FROM pedidos",
        "SELECT * FROM pedidos WHERE total = '|",
    ] {
        assert_eq!(columns(src), [""; 0], "{src}");
    }
    assert_eq!(columns("SELECT | FROM app.logs"), ["nivel"]);
    assert_eq!(columns("SELECT logs.| FROM app.logs"), ["nivel"]);
    assert_eq!(columns("SELECT | FROM app.\"my-logs\""), ["a"]);
    assert_eq!(columns("SELECT | FROM \"app.logs\""), ["nivel"]);
    assert_eq!(columns("SELECT | FROM logs.2024 WHERE dia = 1"), ["dia"]);
}

/// Words that other databases read before the name of a table are names here, and so is every
/// word the translator knows.
#[test]
fn a_collection_may_be_called_as_a_word() {
    let known = crate::mongo::sql::words::every();
    let known = known.into_iter().map(str::to_ascii_lowercase);
    let more = [
        "only",
        "lateral",
        "straight_join",
        "Only",
        "unnest",
        "table",
    ];
    for name in known.chain(more.map(String::from)) {
        let shop: Collections = &[(name.as_str(), &["campo"]), ("outra", &["a"])];
        let first = name.get(..1).unwrap();
        let taken =
            |src: &str| accepted_on(shop, &format!("{src}{first}|"), ItemKind::Table, &name);
        let alone = taken("SELECT * FROM ");
        let joined = taken("SELECT * FROM outra o JOIN ");
        let is_only = name.eq_ignore_ascii_case("only");
        assert_eq!(
            alone.ends_with('"'),
            is_only || needs_quotes(&name, MONGO),
            "{alone}"
        );
        let one = &alone["SELECT * FROM ".len()..];
        // With an alias, or a condition after it, it is still one.
        let sql = format!("SELECT z.campo FROM {one} z WHERE z.campo = 1");
        for sql in [&alone, &sql, &format!("{joined} j ON j.a = o.a")] {
            translate(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
        for src in [
            format!("SELECT | FROM {one}"),
            format!("SELECT z.| FROM {one} z"),
            format!("SELECT * FROM {one} WHERE |"),
            format!("{joined} j ON j.|"),
        ] {
            let c = run_on(shop, &src);
            assert_eq!(of_kind(&c, ItemKind::Column), ["campo"], "{src}");
        }
    }
}

#[test]
fn a_path_goes_on_with_what_is_inside() {
    for src in [
        "SELECT endereco.| FROM pedidos",
        "SELECT p.endereco.| FROM pedidos p",
        "SELECT * FROM pedidos p JOIN clientes c ON p.endereco.|",
    ] {
        assert_eq!(columns(src), ["cidade", "rua nova"], "{src}");
    }
    assert_eq!(columns("SELECT itens.| FROM pedidos"), ["sku"]);
    assert_eq!(columns("SELECT Endereco.| FROM pedidos"), [""; 0]);
    for (src, label, sql) in [
        (
            "SELECT cid| FROM pedidos",
            "endereco.cidade",
            "SELECT endereco.cidade FROM pedidos",
        ),
        (
            "SELECT rua| FROM pedidos",
            "endereco.rua nova",
            "SELECT endereco.\"rua nova\" FROM pedidos",
        ),
        (
            "SELECT endereco.r| FROM pedidos",
            "rua nova",
            "SELECT endereco.\"rua nova\" FROM pedidos",
        ),
        (
            "SELECT \"cid| FROM pedidos",
            "endereco.cidade",
            "SELECT \"endereco\".cidade FROM pedidos",
        ),
        (
            "SELECT sku| FROM pedidos",
            "itens.sku",
            "SELECT itens.sku FROM pedidos",
        ),
        // Only at the start of a path is a word reserved.
        (
            "SELECT ord| FROM pedidos",
            "order",
            "SELECT \"order\" FROM pedidos",
        ),
        (
            "SELECT p.ord| FROM pedidos p",
            "order",
            "SELECT p.order FROM pedidos p",
        ),
        (
            "SELECT msg| FROM pedidos",
            "msg.from",
            "SELECT msg.from FROM pedidos",
        ),
    ] {
        assert_eq!(accepted(src, ItemKind::Column, label), sql);
        translate(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
    // A path that would start with what qualifies the collection says it all.
    let sql = accepted("SELECT cli| FROM clientes", ItemKind::Column, "clientes.a");
    assert_eq!(sql, "SELECT clientes.clientes.a FROM clientes");
    let sql = accepted(
        "SELECT cli| FROM clientes c",
        ItemKind::Column,
        "clientes.a",
    );
    assert_eq!(sql, "SELECT c.clientes.a FROM clientes c");
}

#[test]
fn after_a_join_a_field_says_its_collection() {
    for (src, label, sql) in [
        (
            "SELECT nom| FROM pedidos p JOIN clientes c ON p.a = c._id",
            "nome",
            "SELECT c.nome FROM pedidos p JOIN clientes c ON p.a = c._id",
        ),
        (
            "SELECT p.total FROM pedidos p JOIN clientes c ON p.a = c._id WHERE cid|",
            "endereco.cidade",
            "SELECT p.total FROM pedidos p JOIN clientes c ON p.a = c._id WHERE p.endereco.cidade",
        ),
        (
            "SELECT p.a FROM pedidos p JOIN clientes c ON c._id = \"cid|",
            "endereco.cidade",
            "SELECT p.a FROM pedidos p JOIN clientes c ON c._id = p.\"endereco\".cidade",
        ),
        (
            "SELECT p.a FROM pedidos p JOIN app.\"my-logs\" ON p.a = a|",
            "a",
            "SELECT p.a FROM pedidos p JOIN app.\"my-logs\" ON p.a = \"my-logs\".a",
        ),
    ] {
        assert_eq!(accepted(src, ItemKind::Column, label), sql);
    }
    // The same field in two collections is one item of each.
    let c = run("SELECT total| FROM pedidos p JOIN clientes c ON p.a = c.b");
    let totals = c.items.iter().filter(|i| i.label == "total");
    let qualifiers: Vec<_> = totals.map(|i| i.qualifier.as_deref()).collect();
    assert_eq!(qualifiers, [Some("p"), Some("c")]);
    assert_eq!(
        columns("SELECT * FROM pedidos p JOIN clientes c ON c.|"),
        ["_id", "clientes.a", "nome", "total"]
    );
    // With two collections, a path that starts with neither has no fields.
    assert_eq!(
        columns("SELECT endereco.| FROM pedidos p JOIN clientes c ON p.a = c.b"),
        [""; 0]
    );
    // An `ON` sees the collections up to its own.
    let on = "SELECT * FROM pedidos p JOIN clientes c ON | JOIN app.logs l ON l.a = c.b";
    assert!(!columns(on).contains(&"nivel".to_string()));
    let on =
        "SELECT * FROM pedidos p JOIN clientes c ON UPPER(l.|) = 'a' JOIN app.logs l ON l.a = c.b";
    assert_eq!(columns(on), [""; 0]);
}

/// The quote just opened ends at the name, and not where the next name in quotes opens.
#[test]
fn a_quote_just_opened_takes_only_its_name() {
    let src = "SELECT \"cid| FROM pedidos\nWHERE \"rua nova\" = 1";
    assert_eq!(
        accepted(src, ItemKind::Column, "endereco.cidade"),
        "SELECT \"endereco\".cidade FROM pedidos\nWHERE \"rua nova\" = 1"
    );
}

/// A field called as a clause does not start one after a dot, and a clause does not become a
/// field when nothing is typed after the dot yet.
#[test]
fn a_clause_word_after_a_dot_is_a_field() {
    for src in [
        "SELECT msg.from, | FROM pedidos",
        "SELECT p.msg.from FROM pedidos p WHERE p.msg.from = 'a' AND |",
        "SELECT p.| FROM pedidos p",
        "SELECT p.|\nFROM pedidos p",
        "SELECT p.order FROM pedidos p ORDER BY p.|",
    ] {
        assert_eq!(columns(src).len(), 9, "{src}");
    }
}

/// The reader refuses a part of a path that is empty, starts with `$` or has only digits.
#[test]
fn what_no_select_can_name_is_not_offered() {
    let fields: &[&str] = &[
        "$price", "a.$b", "a..b", "", "a.", "x.0", "2024", "a\0b", "2x", "a\"b", "é 1", "a-b",
        "date", "count", "values", "delete", "a\nb",
    ];
    let collections: Collections = &[("c", fields)];
    let c = run_on(collections, "SELECT | FROM c");
    let offered = of_kind(&c, ItemKind::Column);
    assert_eq!(
        offered,
        ["2x", "a\nb", "a\"b", "a-b", "count", "date", "delete", "values", "é 1"]
    );
    for label in offered {
        let sql = accepted_on(collections, "SELECT | FROM c", ItemKind::Column, label);
        translate(&sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        // The context stays right after a name that other dialects reserve.
        let after = format!("{} WHERE |", sql.replace(" FROM c", ", 1 FROM c"));
        let c = run_on(collections, &after);
        assert_eq!(of_kind(&c, ItemKind::Column).len(), 9, "{after}");
    }
}

#[test]
fn the_alias_of_a_column_goes_in_order_by_and_group_by() {
    let aliases = |src: &str| {
        let c = run(src);
        let all = of_kind(&c, ItemKind::Alias);
        all.into_iter().map(String::from).collect::<Vec<_>>()
    };
    let select = "SELECT UPPER(nome) AS quem FROM clientes";
    assert_eq!(aliases(&format!("{select} ORDER BY |")), ["quem"]);
    assert_eq!(aliases(&format!("{select} GROUP BY |")), ["quem"]);
    assert_eq!(aliases(&format!("{select} WHERE |")), [""; 0]);
    let having = format!("{select} GROUP BY quem HAVING |");
    assert_eq!(aliases(&having), [""; 0]);
    let joined = "SELECT c.nome AS \"o nome\" FROM clientes c JOIN pedidos p ON p.a = c._id";
    let ordered = format!("{joined} ORDER BY nom|");
    let sql = accepted(&ordered, ItemKind::Alias, "o nome");
    assert_eq!(sql, format!("{joined} ORDER BY \"o nome\""));
    translate(&sql).unwrap();
}

/// No JOIN by foreign key, no database, no snippet, and no word of what is refused.
#[test]
fn only_what_a_select_can_say() {
    let refused = [
        "RIGHT",
        "FULL",
        "CROSS",
        "NATURAL",
        "USING",
        "UNION",
        "WITH",
        "EXISTS",
        "INSERT",
        "UPDATE",
        "DELETE",
        "OVER",
        "PARTITION",
        "WINDOW",
        "EXCEPT",
        "INTERSECT",
        "FETCH",
    ];
    for src in [
        "SELECT |",
        "SELECT | FROM pedidos",
        "SELECT * FROM pedidos |",
        "SELECT * FROM pedidos p JOIN clientes c ON |",
        "SELECT * FROM pedidos p JOIN clientes c |",
        "SELECT * FROM pedidos WHERE total = 1 |",
        "SELECT * FROM pedidos GROUP BY |",
    ] {
        let c = run(src);
        assert!(!c.items.is_empty(), "{src}");
        for i in &c.items {
            let kinds = [ItemKind::Join, ItemKind::Schema, ItemKind::Snippet];
            assert!(!kinds.contains(&i.kind), "{src}: {i:?}");
            let mut words = i.label.split(' ');
            let bad = i.kind == ItemKind::Keyword && words.any(|w| refused.contains(&w));
            assert!(!bad, "{src}: {i:?}");
            assert!(!i.label.contains("row_number"), "{src}");
        }
    }
    let c = run("SELECT |");
    assert!(of_kind(&c, ItemKind::Function).contains(&"count"));
    assert!(of_kind(&c, ItemKind::Keyword).contains(&"DISTINCT"));
}

#[test]
fn the_status_is_of_the_samples_the_cursor_needs() {
    let sql = "SELECT  FROM pedidos p JOIN clientes c ON p.a = c.b";
    let (mut cache, key) = cache(SHOP);
    let mut status = |clientes: LoadState, cursor: usize| {
        cache.set_detail_state(&key, "test", "clientes", clientes);
        let path = ["test".to_string()];
        complete(&Request {
            context: &analyze(sql, cursor, MONGO),
            catalog: Some(&Catalog::new(&cache, &key, Some(&path))),
            snippets: &SnippetStore::builtin_only(),
            dialect: MONGO,
            keyword_case: KeywordCase::Preserve,
            manual: false,
        })
        .status
    };
    assert_eq!(status(LoadState::Pending, 7), MetaStatus::Loading);
    assert_eq!(status(LoadState::Failed("x".into()), 7), MetaStatus::Failed);
    // After `p.` only the sample of `pedidos` matters.
    let after_p = sql.find("p.a").unwrap() + 2;
    assert_eq!(status(LoadState::Pending, after_p), MetaStatus::Ready);
}
