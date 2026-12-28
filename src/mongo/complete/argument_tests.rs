//! Tests of autocomplete inside the arguments of a call.

use std::collections::HashSet;

use super::tests::{at, catalog_fixture, labels};
use super::*;
use crate::db::types::{ColumnInfo, TableDetail, TableInfo, TableType};
use crate::db::worker::MetadataResponse;
use crate::metadata::{Catalog, LoadState, MetaKey, MetadataCache};
use crate::mongo::operators;
use crate::sql::complete::{Completion, Insertion, ItemKind, MetaStatus, MAX_ITEMS};

/// The place at the cursor, with the collection it reads (`database/name`, the database only
/// when the statement names one); `None` outside [`Want::Argument`].
fn place(src: &str) -> Option<(Place, String)> {
    match at(src).want {
        Want::Argument { coll, place } => {
            let database = coll.database.map_or(String::new(), |d| format!("{d}/"));
            Some((place, format!("{database}{}", coll.name)))
        }
        _ => None,
    }
}

#[test]
fn argument_places() {
    use Place::*;
    let keys = |stage: &str| StageKeys(stage.into());
    let rows: Vec<(&str, Place, &str)> = vec![
        // The keys of a filter.
        ("db.c.find({|", Filter, "c"),
        ("db.c.find({en|", Filter, "c"),
        ("db.c.find({\"en|", Filter, "c"),
        ("db.c.find({'en|'})", Filter, "c"),
        ("db.c.find({a: 1, |", Filter, "c"),
        ("db.c.find({a: {$gt: 1}, b: [1, {}], |})", Filter, "c"),
        ("db.getCollection(\"a b\").find({|", Filter, "a b"),
        ("db['a b'].find({|", Filter, "a b"),
        ("db.a.b.find({|", Filter, "a.b"),
        (
            "db.getSiblingDB('loja').getCollection('x').y.find({|",
            Filter,
            "loja/x.y",
        ),
        ("db.c.findOne({|", Filter, "c"),
        ("db.c.count({|", Filter, "c"),
        ("db.c.countDocuments({|", Filter, "c"),
        ("db.c.distinct('a', {|", Filter, "c"),
        ("db.c.updateOne({|", Filter, "c"),
        ("db.c.updateMany({|", Filter, "c"),
        ("db.c.deleteOne({|", Filter, "c"),
        ("db.c.deleteMany({|", Filter, "c"),
        ("db.c.replaceOne({|", Filter, "c"),
        ("db.c.findOneAndUpdate({|", Filter, "c"),
        ("db.c.findOneAndReplace({|", Filter, "c"),
        ("db.c.findOneAndDelete({|", Filter, "c"),
        ("db.c.aggregate([{$match: {|", Filter, "c"),
        ("db.c.find({$and: [{|", Filter, "c"),
        ("db.c.find({$or: [{a: 1}, {$nor: [{|", Filter, "c"),
        // The keys of a field's condition.
        ("db.c.find({a: {|", FilterValue, "c"),
        ("db.c.find({\"a.b\": {$gt: 1, $l|", FilterValue, "c"),
        ("db.c.find({a: {$not: {|", FilterValue, "c"),
        ("db.c.find({$or: [{in: {|", FilterValue, "c"),
        // Keys that are fields.
        ("db.c.find({}, {|", Fields, "c"),
        ("db.c.findOne({a: 1}, {b: 1, |", Fields, "c"),
        ("db.c.find({}, {}, {sort: {|", Fields, "c"),
        ("db.c.findOneAndDelete({}, {sort: {|", Fields, "c"),
        ("db.c.findOneAndUpdate({}, {}, {projection: {|", Fields, "c"),
        ("db.c.find().sort({|", Fields, "c"),
        ("db.c.find({a: 1}).limit(2).projection({|", Fields, "c"),
        ("db.c.find().project({|", Fields, "c"),
        ("db.c.createIndex({|", Fields, "c"),
        ("db.c.createIndexes([{a: 1}, {|", Fields, "c"),
        ("db.c.insertOne({|", Fields, "c"),
        ("db.c.insertMany([{a: 1}, {|", Fields, "c"),
        ("db.c.replaceOne({}, {|", Fields, "c"),
        ("db.c.updateOne({}, {$set: {|", Fields, "c"),
        ("db.c.updateMany({}, {$set: {a: 1}, $unset: {|", Fields, "c"),
        ("db.c.updateOne({}, [{$set: {|", Fields, "c"),
        ("db.c.aggregate([{$project: {|", Fields, "c"),
        ("db.c.aggregate([{$addFields: {|", Fields, "c"),
        ("db.c.aggregate([{$set: {|", Fields, "c"),
        ("db.c.aggregate([{$sort: {|", Fields, "c"),
        ("db.c.aggregate([{$unset: \"|", Fields, "c"),
        ("db.c.aggregate([{$unset: ['a', 'b|", Fields, "c"),
        // The keys of an update.
        ("db.c.updateOne({}, {|", UpdateTop, "c"),
        ("db.c.updateMany({}, {$set: {a: 1}, |", UpdateTop, "c"),
        ("db.c.findOneAndUpdate({}, {$i|", UpdateTop, "c"),
        // The key of a stage.
        ("db.c.aggregate([{|", Stage, "c"),
        ("db.c.aggregate([{$match: {}}, {|", Stage, "c"),
        ("db.c.aggregate([{$match: {}}, {'$ma|", Stage, "c"),
        ("db.aggregate([{|", Stage, ""),
        ("db.c.aggregate([{$facet: {x: [{|", Stage, "c"),
        (
            "db.c.aggregate([{$lookup: {from: 'd', pipeline: [{|",
            Stage,
            "d",
        ),
        // The words a stage takes, and the accumulators.
        ("db.c.aggregate([{$group: {|", keys("$group"), "c"),
        ("db.c.aggregate([{$lookup: {|", keys("$lookup"), "c"),
        (
            "db.c.aggregate([{$lookup: {from: 'x', lo|",
            keys("$lookup"),
            "c",
        ),
        ("db.c.aggregate([{$unwind: {|", keys("$unwind"), "c"),
        ("db.c.aggregate([{$merge: {|", keys("$merge"), "c"),
        ("db.c.aggregate([{$group: {_id: 1, n: {|", GroupValue, "c"),
        ("db.c.aggregate([{$bucket: {output: {n: {|", GroupValue, "c"),
        // The operators of an expression.
        ("db.c.aggregate([{$project: {a: {|", Expression, "c"),
        ("db.c.aggregate([{$addFields: {a: {|", Expression, "c"),
        ("db.c.aggregate([{$set: {a: {b: {|", Expression, "c"),
        ("db.c.find({$expr: {|", Expression, "c"),
        ("db.c.aggregate([{$match: {$expr: {|", Expression, "c"),
        ("db.c.aggregate([{$set: {a: {$add: [1, {|", Expression, "c"),
        (
            "db.c.aggregate([{$set: {a: {$cond: {if: {|",
            Expression,
            "c",
        ),
        ("db.c.aggregate([{$set: {a: {$toUpper: {|", Expression, "c"),
        ("db.c.aggregate([{$group: {_id: {|", Expression, "c"),
        ("db.c.aggregate([{$group: {n: {$sum: {|", Expression, "c"),
        // Field paths.
        ("db.c.aggregate([{$group: {_id: \"$|", FieldPath, "c"),
        (
            "db.c.aggregate([{$group: {n: {$sum: '$to|'}}}])",
            FieldPath,
            "c",
        ),
        ("db.c.aggregate([{$project: {a: '$|", FieldPath, "c"),
        (
            "db.c.aggregate([{$set: {a: {$add: ['$a', '$|",
            FieldPath,
            "c",
        ),
        ("db.c.aggregate([{$sortByCount: '$|", FieldPath, "c"),
        (
            "db.c.aggregate([{$replaceRoot: {newRoot: '$|",
            FieldPath,
            "c",
        ),
        ("db.c.aggregate([{$redact: {$cond: ['$|", FieldPath, "c"),
        ("db.c.find({$expr: {$gt: ['$|", FieldPath, "c"),
        // `$unwind` takes a path and nothing else: the `$` need not be typed.
        ("db.c.aggregate([{$unwind: \"|", FieldPath, "c"),
        ("db.c.aggregate([{$unwind: {path: '|", FieldPath, "c"),
        // Names of fields and of collections.
        ("db.c.distinct(\"|", FieldName, "c"),
        ("db.c.distinct('en|')", FieldName, "c"),
        ("db.c.aggregate([{$lookup: {localField: '|", FieldName, "c"),
        (
            "db.c.aggregate([{$lookup: {from: 'd', foreignField: '|",
            FieldName,
            "d",
        ),
        ("db.c.aggregate([{$lookup: {from: '|", CollectionName, "c"),
        (
            "db.c.aggregate([{$graphLookup: {from: '|",
            CollectionName,
            "c",
        ),
        ("db.c.aggregate([{$out: '|", CollectionName, "c"),
        ("db.c.aggregate([{$merge: {into: '|", CollectionName, "c"),
        ("db.c.aggregate([{$merge: '|", CollectionName, "c"),
        ("db.c.aggregate([{$unionWith: '|", CollectionName, "c"),
        ("db.getCollection('|", CollectionName, ""),
        ("db.getCollection('pe|').find()", CollectionName, ""),
        (
            "db.getSiblingDB('x').getCollection('|",
            CollectionName,
            "x/",
        ),
        // Broken or busy text around the cursor.
        ("db.x.find({a: 1\ndb.c.find({|", Filter, "c"),
        ("db.x.find({a: [1)}\ndb.c.find({|", Filter, "c"),
        ("db.x.find({a: 'abc\ndb.c.find({|", Filter, "c"),
        ("db.c.find({a: /[{(]/, /* }]) */ |", Filter, "c"),
        ("db.c.find({a: `${{b: 1}.b}`, |", Filter, "c"),
        ("db.c.find({a: (1, 2), b: f(x => { g(); }), |", Filter, "c"),
        ("const r = db.c.find({|", Filter, "c"),
        ("f(db.c.find({|", Filter, "c"),
        ("db.c.find({|}).sort({a: 1", Filter, "c"),
        ("db?.c?.find({|", Filter, "c"),
    ];
    for (src, want, coll) in rows {
        assert_eq!(place(src), Some((want, coll.to_string())), "{src:?}");
    }
}

#[test]
fn unknown_places_offer_nothing_new() {
    let global = || Want::Global {
        statement_start: false,
    };
    for (src, want) in [
        // A function, a block, a loose object, a parenthesis.
        ("db.c.find().forEach(d => { x({|", global()),
        ("db.c.find({a: function() { return {|", global()),
        ("db.c.find({a: () => ({|", global()),
        ("db.c.aggregate([1].map(x => ({|", global()),
        ("x = {|", global()),
        ("const p = [{$match: {|", global()),
        ("db.c.find(({|", global()),
        ("f({|", global()),
        ("x.find({|", global()),
        // Methods and arguments the table does not have.
        ("db.runCommand({|", global()),
        ("db.c.find().hint({|", global()),
        ("db.c.aggregate([]).sort({|", global()),
        ("db.c.aggregate([]).projection({|", global()),
        ("db.c.updateOne({}, {cliente: {|", global()),
        ("db.c.updateOne({}, {$set: {a: {|", global()),
        ("db.c.updateOne({}, {$push: {a: {nome: 1, |", global()),
        ("db.c.aggregate([]).hint({|", global()),
        ("db.c.bulkWrite([{|", global()),
        ("db.c.find({}, {}, {|", global()),
        ("db.c.aggregate([], {|", global()),
        ("db.c.createIndex({a: 1}, {|", global()),
        ("db.c.aggregate({|", global()),
        ("db.c.find([{|", global()),
        ("db.c.insertOne({a: {|", global()),
        // Values, which are not keys.
        ("db.c.find(|", global()),
        ("db.c.find({a: |", global()),
        ("db.c.aggregate([|", global()),
        ("db.c.find({a: ObjectId(|", global()),
        // Keys that depend on something else.
        ("db.c.find({a: {b: {|", global()),
        ("db.c.find({a: {$elemMatch: {|", global()),
        ("db.c.find({[k]: {|", global()),
        ("db.c.find({...|", global()),
        ("db.c.find(...a, {|", global()),
        ("db.c.find({a: x + {|", global()),
        ("db.c.updateOne({}, [{|", global()),
        ("db.c.aggregate([{$match: {}, |", global()),
        ("db.c.aggregate([{$limit: {|", global()),
        ("db.c.aggregate([{$bucket: {|", global()),
        ("db.c.aggregate([{$set: {a: {$cond: {|", global()),
        (
            "db.c.aggregate([{$set: {a: {$switch: {branches: [{|",
            global(),
        ),
        ("db.c.aggregate([{$set: {a: {$let: {vars: {|", global()),
        ("db.c.aggregate([{$set: {a: {$nope: {|", global()),
        ("db.c.aggregate([{$group: {n: {$top: {|", global()),
        // Brackets of the wrong kind between the call and the cursor.
        ("db.c.find({a: [1), |", global()),
        ("db.c.aggregate([{$match: {a: 1}, {|", global()),
        // No comma before the key.
        ("db.c.find({a: 1 |", Want::None),
        // Strings that are only text.
        ("db.c.find({a: '|", Want::None),
        ("db.c.find({a: '$|", Want::None),
        ("db.c.aggregate([{$match: {a: '$|", Want::None),
        ("db.c.aggregate([{$project: {a: '|", Want::None),
        ("db.c.aggregate([{$project: {a: '$$|", Want::None),
        ("db.c.aggregate([{$set: {a: {$literal: '$|", Want::None),
        ("db.c.aggregate([{$count: '|", Want::None),
        ("db.c.aggregate([{$lookup: {as: '|", Want::None),
        ("db.getSiblingDB('|", Want::None),
        ("db.c.find('|", Want::None),
        ("x = '|", Want::None),
        ("print('$|", Want::None),
        // A template, a regular expression, a comment, an escape.
        ("db.c.find({`a|", Want::None),
        ("db.c.find({a: /x|", Want::None),
        ("db.c.find({ // a|", Want::None),
        ("db.c.find({'a\\'|", Want::None),
        ("db.c.find({'a\\\nb|", Want::None),
        ("`${a}'b|", Want::None),
    ] {
        let c = at(src);
        assert_eq!(c.want, want, "{src:?}");
        assert!(!c.quoted && !c.source_fields, "{src:?}");
        assert_eq!(c.collection(), None, "{src:?}");
    }
    // Deeper than the limit.
    let deep = |n: usize| format!("db.c.find({}{{|", "{$and: [".repeat(n));
    let within = place(&deep(MAX_CHAIN / 2 - 1));
    assert_eq!(within, Some((Place::Filter, "c".into())));
    assert_eq!(at(&deep(MAX_CHAIN / 2)).want, global());
}

#[test]
fn the_collection_is_asked_only_where_fields_go() {
    let name = |src: &str| at(src).collection().map(|c| c.name.clone());
    assert_eq!(name("db.c.find({|").as_deref(), Some("c"));
    assert_eq!(name("db.c.distinct('|").as_deref(), Some("c"));
    let path = "db.c.aggregate([{$project: {a: '$|";
    assert_eq!(name(path).as_deref(), Some("c"));
    for src in [
        "db.c.find({a: {|",
        "db.c.aggregate([{|",
        "db.c.updateOne({}, {|",
        "db.aggregate([{$match: {|",
        "db.c.aggregate([{$count: 'n'}, {$match: {|",
        "db.c.aggregate([{$lookup: {foreignField: '|",
        "db.getCollection('|",
        "db.c.|",
        // An operator is being typed.
        "db.c.find({$|",
        "db.c.find({\"$a|",
    ] {
        assert_eq!(name(src), None, "{src:?}");
    }
    let c = at("db.getSiblingDB('loja').c.find({|");
    assert_eq!(c.named_database(), Some("loja"));
}

#[test]
fn reshaping_stages_replace_the_fields() {
    for (stages, source, named) in [
        ("{$match: {a: 1}}", true, vec![]),
        ("{$project: {a: 1, 'b.c': 1}}", true, vec!["a", "b.c"]),
        ("{$addFields: {t: {$add: [1, 2]}}}", true, vec!["t"]),
        ("{$set: {t: 1}}, {$set: {t: 2, u}}", true, vec!["t", "u"]),
        (
            "{$lookup: {from: 'x', pipeline: [{$set: {no: 1}}], as: 'xs'}}",
            true,
            vec!["xs"],
        ),
        ("{$unwind: '$itens'}", true, vec!["itens"]),
        (
            "{$graphLookup: {from: 'x', as: 'tree'}}",
            true,
            vec!["tree"],
        ),
        (
            "{$setWindowFields: {sortBy: {no: 1}, output: {r: {$rank: {}}}}}",
            true,
            vec!["r"],
        ),
        (
            "{$geoNear: {near: [0, 0], distanceField: 'dist.m'}}",
            true,
            vec!["dist.m"],
        ),
        (
            "{$unwind: {path: '$itens', includeArrayIndex: 'i'}}",
            true,
            vec!["itens", "i"],
        ),
        (
            "{$group: {_id: '$a', total: {$sum: '$v'}}}",
            false,
            vec!["_id", "total"],
        ),
        (
            "{$set: {t: 1}}, {$group: {_id: '$t'}}, {$set: {u: 1}}",
            false,
            vec!["_id", "u"],
        ),
        (
            "{$bucket: {groupBy: '$a', boundaries: [0, 1]}}",
            false,
            vec!["_id", "count"],
        ),
        (
            "{$bucketAuto: {groupBy: '$a', buckets: 2, output: {n: {$sum: 1}}}}",
            false,
            vec!["_id", "n"],
        ),
        ("{$sortByCount: '$a'}", false, vec!["_id", "count"]),
        ("{$count: 'n'}", false, vec!["n"]),
        ("{$replaceRoot: {newRoot: '$a'}}", false, vec![]),
        ("{$replaceRoot: {newRoot: {x: '$a'}}}", false, vec!["x"]),
        (
            "{$replaceWith: {$mergeObjects: ['$a', '$b']}}",
            false,
            vec![],
        ),
        (
            "{$facet: {f: [{$count: 'n'}], g: []}}",
            false,
            vec!["f", "g"],
        ),
        // An element that is not a stage written out says nothing.
        ("stage, ...rest, f({$count: 'n'})", true, vec![]),
        ("{[k]: {$count: 'n'}}, {$count: n}", false, vec![]),
    ] {
        let c = at(&format!("db.c.aggregate([{stages}, {{$sort: {{|"));
        assert_eq!(c.source_fields, source, "{stages}");
        assert_eq!(c.extra_fields, named, "{stages}");
        assert_eq!(c.collection().is_some(), source, "{stages}");
    }
    // Only the stages before the cursor's count.
    let c = at("db.c.aggregate([{$sort: {|}}, {$count: 'n'}])");
    assert!(c.source_fields && c.extra_fields.is_empty());
    // The pipelines inside a stage start from what reaches them.
    let c = at("db.c.aggregate([{$count: 'n'}, {$facet: {f: [{$set: {m: 1}}, {$sort: {|");
    assert_eq!((c.source_fields, c.extra_fields.len()), (false, 2));
    let c = at("db.c.aggregate([{$count: 'n'}, {$lookup: {from: 'd', pipeline: [{$sort: {|");
    assert_eq!(c.collection().map(|c| c.name.as_str()), Some("d"));
    assert!(c.extra_fields.is_empty());
}

/// A sampled collection `test.name`.
fn sampled(name: &str, fields: &[(&str, &str)]) -> MetadataResponse {
    let field = |(name, type_name): &(&str, &str)| ColumnInfo {
        name: (*name).into(),
        type_name: (*type_name).into(),
        nullable: true,
        primary_key: false,
        generated: false,
    };
    MetadataResponse::Table(TableDetail {
        table: TableInfo {
            schema: "test".into(),
            name: name.into(),
            kind: TableType::Table,
            partition_of: None,
        },
        columns: fields.iter().map(field).collect(),
        indexes: Vec::new(),
        foreign_keys: Vec::new(),
    })
}

/// [`catalog_fixture`] with the fields of `pedidos`.
fn catalog_with_fields() -> (MetadataCache, MetaKey, Vec<String>) {
    let (mut cache, key, path) = catalog_fixture();
    let fields = [
        ("_id", "objectId"),
        ("cliente", "string"),
        ("endereco", "object"),
        ("endereco.cidade", "string"),
        ("itens", "array"),
        ("itens[].sku", "string"),
        ("nome do meio", "string"),
        ("d'água \"x\"\\\n", "int"),
        ("$price", "int"),
        ("ref.$id", "int"),
    ];
    assert!(cache.apply(&key, 0, sampled("pedidos", &fields)));
    (cache, key, path)
}

/// The list at the cursor of `src`, with the fields of `pedidos`.
fn completed(src: &str) -> Completion {
    let (cache, key, path) = catalog_with_fields();
    let cat = Catalog::new(&cache, &key, Some(&path));
    complete(&Request {
        context: &at(src),
        catalog: Some(&cat),
        database: "test",
        manual: false,
    })
}

/// The text after accepting `label` at the cursor of `src` with `Enter`, or with `Tab`, as the
/// app does it.
fn accepted(src: &str, label: &str, tab: bool) -> String {
    let ctx = at(src);
    let list = completed(src);
    let item = list.items.iter().find(|i| i.label == label);
    let insertion = &item
        .unwrap_or_else(|| panic!("{src:?}: no {label}"))
        .insertion;
    let Insertion::Text { text, .. } = insertion else {
        panic!("{insertion:?}");
    };
    let mut out = src.replacen('|', "", 1);
    let range = replace_range(&ctx, tab || brings_quotes(&ctx, insertion));
    out.replace_range(range, text);
    out
}

#[test]
fn dotted_fields_insert_quoted() {
    let (city, sku) = ("endereco.cidade", "itens[].sku");
    let odd = "d'água \"x\"\\\n";
    for (src, label, want) in [
        // A key: quoted when it is not an identifier.
        (
            "db.pedidos.find({en|",
            "endereco",
            "db.pedidos.find({endereco",
        ),
        (
            "db.pedidos.find({en|",
            city,
            "db.pedidos.find({\"endereco.cidade\"",
        ),
        (
            "db.pedidos.find({it|",
            sku,
            "db.pedidos.find({\"itens.sku\"",
        ),
        (
            "db.pedidos.find({|})",
            "nome do meio",
            "db.pedidos.find({\"nome do meio\"})",
        ),
        (
            "db.pedidos.find({|})",
            odd,
            "db.pedidos.find({\"d'água \\\"x\\\"\\\\\\n\"})",
        ),
        // Inside a string: no second quotes, and the closing one when it is missing.
        (
            "db.pedidos.find({\"en|\": 1})",
            city,
            "db.pedidos.find({\"endereco.cidade\": 1})",
        ),
        (
            "db.pedidos.find({\"en|",
            city,
            "db.pedidos.find({\"endereco.cidade\"",
        ),
        (
            "db.pedidos.find({'en|",
            city,
            "db.pedidos.find({'endereco.cidade'",
        ),
        (
            "db.pedidos.find({'en|: 1, 'b': 2})",
            city,
            "db.pedidos.find({'endereco.cidade': 1, 'b': 2})",
        ),
        (
            "db.pedidos.find({'|'})",
            odd,
            "db.pedidos.find({'d\\'água \"x\"\\\\\\n'})",
        ),
        (
            "db.pedidos.distinct('it|')",
            sku,
            "db.pedidos.distinct('itens.sku')",
        ),
        (
            "db.pedidos.distinct('en|' + x)",
            city,
            "db.pedidos.distinct('endereco.cidade' + x)",
        ),
        // Whether the next quote closes the string.
        (
            "db.pedidos.find({'en|' 1})",
            city,
            "db.pedidos.find({'endereco.cidade' 1})",
        ),
        (
            "db.pedidos.find({'|'b': 1})",
            city,
            "db.pedidos.find({'endereco.cidade''b': 1})",
        ),
        // The next quote opens a value: nothing of it goes, and the name is closed.
        (
            "db.pedidos.find({\"cli|: {$regex: \"^a\"}})",
            "cliente",
            "db.pedidos.find({\"cliente\": {$regex: \"^a\"}})",
        ),
        (
            "db.pedidos.updateOne({}, {$set: {\"cli|: \"/home/ana\"}})",
            "cliente",
            "db.pedidos.updateOne({}, {$set: {\"cliente\": \"/home/ana\"}})",
        ),
        (
            "db.pedidos.find({\"cli|: \"+55 11 9999\"})",
            "cliente",
            "db.pedidos.find({\"cliente\": \"+55 11 9999\"})",
        ),
        (
            "db.pedidos.find({\"cli|: \"-\"})",
            "cliente",
            "db.pedidos.find({\"cliente\": \"-\"})",
        ),
        (
            "db.pedidos.find({\"cli|: \"*\", b: \"x\"})",
            "cliente",
            "db.pedidos.find({\"cliente\": \"*\", b: \"x\"})",
        ),
        (
            "db.pedidos.find({\"cli|: \"<none>\"})",
            "cliente",
            "db.pedidos.find({\"cliente\": \"<none>\"})",
        ),
        (
            "db.pedidos.find({\"cli|: \", \"})",
            "cliente",
            "db.pedidos.find({\"cliente\": \", \"})",
        ),
        (
            "db.pedidos.find({\"cli|: \":\"})",
            "cliente",
            "db.pedidos.find({\"cliente\": \":\"})",
        ),
        (
            "db.pedidos.find({\"cli|: \"}\"})",
            "cliente",
            "db.pedidos.find({\"cliente\": \"}\"})",
        ),
        (
            "db.pedidos.find({\"cli|: \"//x\"})",
            "cliente",
            "db.pedidos.find({\"cliente\": \"//x\"})",
        ),
        (
            "db.pedidos.find({\"cli|: /\"/})",
            "cliente",
            "db.pedidos.find({\"cliente\": /\"/})",
        ),
        (
            "db.pedidos.find({\"cli|: \"",
            "cliente",
            "db.pedidos.find({\"cliente\": \"",
        ),
        (
            "db.pedidos.find({\"cli|: \"it",
            "cliente",
            "db.pedidos.find({\"cliente\": \"it",
        ),
        (
            "db.pedidos.find({\"cli|: {$in: [\"/a\", \"/b\"]}})",
            "cliente",
            "db.pedidos.find({\"cliente\": {$in: [\"/a\", \"/b\"]}})",
        ),
        (
            "db.x.aggregate([{$lookup: {from: \"pe|, localField: \".x\"}}])",
            "pedidos",
            "db.x.aggregate([{$lookup: {from: \"pedidos\", localField: \".x\"}}])",
        ),
        (
            "db.x.aggregate([{$lookup: {from: \"pe|, as: \"-\"}}])",
            "pedidos",
            "db.x.aggregate([{$lookup: {from: \"pedidos\", as: \"-\"}}])",
        ),
        (
            "db.x.aggregate([{$lookup: {from: \"pe|, as: \"//\"}}])",
            "pedidos",
            "db.x.aggregate([{$lookup: {from: \"pedidos\", as: \"//\"}}])",
        ),
        (
            "db.pedidos.aggregate([{$unset: [\"cli|, \"-\"]}])",
            "cliente",
            "db.pedidos.aggregate([{$unset: [\"cliente\", \"-\"]}])",
        ),
        // It closes this one, whatever is broken after it.
        (
            "db.pedidos.find({\"cli|\": \"it",
            "cliente",
            "db.pedidos.find({\"cliente\": \"it",
        ),
        (
            "db.pedidos.find({\"cli|\": {$regex: \"^a\"}})",
            "cliente",
            "db.pedidos.find({\"cliente\": {$regex: \"^a\"}})",
        ),
        (
            "db.pedidos.aggregate([{$unset: [\"cli|\", \"-",
            "cliente",
            "db.pedidos.aggregate([{$unset: [\"cliente\", \"-",
        ),
        // A path starts with one `$`, typed or not.
        (
            "db.pedidos.aggregate([{$group: {_id: \"$|\"}}])",
            "$endereco.cidade",
            "db.pedidos.aggregate([{$group: {_id: \"$endereco.cidade\"}}])",
        ),
        (
            "db.pedidos.aggregate([{$unwind: '$it|",
            "$itens",
            "db.pedidos.aggregate([{$unwind: '$itens'",
        ),
        (
            "db.pedidos.aggregate([{$unwind: '|'}])",
            "$itens",
            "db.pedidos.aggregate([{$unwind: '$itens'}])",
        ),
        (
            "db.pedidos.aggregate([{$project: {a: '$|'}}])",
            "$itens[].sku",
            "db.pedidos.aggregate([{$project: {a: '$itens.sku'}}])",
        ),
        // Operators, bare and inside quotes.
        ("db.pedidos.find({$o|", "$or", "db.pedidos.find({$or"),
        ("db.pedidos.find({'$o|'", "$or", "db.pedidos.find({'$or'"),
        // Collections as strings: the name and nothing else.
        ("db.getCollection('|')", "a-b", "db.getCollection('a-b')"),
        (
            "db.getCollection(\"st|",
            "stats",
            "db.getCollection(\"stats\"",
        ),
        (
            "db.pedidos.aggregate([{$out: '|'}])",
            "a-b",
            "db.pedidos.aggregate([{$out: 'a-b'}])",
        ),
    ] {
        for tab in [false, true] {
            assert_eq!(accepted(src, label, tab), want, "{src:?} tab: {tab}");
        }
    }
    // A bare name put in a bare name: `Tab` takes the rest, `Enter` leaves it.
    let src = "db.pedidos.find({en|x: 1})";
    let bare = |tab| accepted(src, "endereco", tab);
    assert_eq!(bare(true), "db.pedidos.find({endereco: 1})");
    assert_eq!(bare(false), "db.pedidos.find({enderecox: 1})");
}

#[test]
fn accepting_takes_the_rest_of_a_quoted_name() {
    let city = "endereco.cidade";
    for (src, label, want) in [
        // Inside a closed string.
        (
            "db.pedidos.find({\"en|dereco\": 1})",
            "endereco",
            "db.pedidos.find({\"endereco\": 1})",
        ),
        (
            "db.pedidos.find({\"en|dereco.rua\": 1})",
            city,
            "db.pedidos.find({\"endereco.cidade\": 1})",
        ),
        (
            "db.pedidos.find({'nome |do meio': 1})",
            "nome do meio",
            "db.pedidos.find({'nome do meio': 1})",
        ),
        (
            "db.getCollection(\"|a-b\")",
            "pedidos",
            "db.getCollection(\"pedidos\")",
        ),
        (
            "db.getCollection(\"a|-b\").find()",
            "a-b",
            "db.getCollection(\"a-b\").find()",
        ),
        // Inside one that is not closed: the insertion closes it.
        (
            "db.pedidos.find({\"en|dereco: 1})",
            "endereco",
            "db.pedidos.find({\"endereco\": 1})",
        ),
        (
            "db.pedidos.find({\"en|dereco: 1})",
            city,
            "db.pedidos.find({\"endereco.cidade\": 1})",
        ),
        // A bare name that becomes a quoted one.
        (
            "db.pedidos.find({en|dereco: 1})",
            city,
            "db.pedidos.find({\"endereco.cidade\": 1})",
        ),
        ("db.a|b.find()", "a-b", "db.getCollection(\"a-b\").find()"),
        // A bare path, not valid until it is quoted.
        (
            "db.pedidos.find({endereco.|",
            city,
            "db.pedidos.find({\"endereco.cidade\"",
        ),
        (
            "db.pedidos.find({endereco.ci|",
            city,
            "db.pedidos.find({\"endereco.cidade\"",
        ),
        (
            "db.pedidos.find({endereco.ci|dad: 1})",
            city,
            "db.pedidos.find({\"endereco.cidade\": 1})",
        ),
        (
            "db.pedidos.find({en|dereco.cid: 1})",
            city,
            "db.pedidos.find({\"endereco.cidade\": 1})",
        ),
        (
            "db.pedidos.find().sort({a: 1, itens.s|",
            "itens[].sku",
            "db.pedidos.find().sort({a: 1, \"itens.sku\"",
        ),
    ] {
        for tab in [false, true] {
            assert_eq!(accepted(src, label, tab), want, "{src:?} tab: {tab}");
        }
    }
    // Only where a key goes, and a field that may be a path.
    for src in [
        "db.pedidos.find({a: endereco.|",
        "db.pedidos.insertOne({endereco.|",
        "db.pedidos.updateOne({}, {a.|",
        "db.pedidos.find({endereco .|",
    ] {
        assert_eq!(at(src).want, Want::None, "{src:?}");
    }
}

/// A `.` is part of a path only between two names: a spread after the cursor stays.
#[test]
fn accepting_before_a_spread_leaves_it() {
    let (client, city) = ("cliente", "endereco.cidade");
    for (src, label, want) in [
        // Right before it, after a space, at the start of the key.
        (
            "db.pedidos.deleteMany({cli|...base})",
            client,
            "db.pedidos.deleteMany({cliente...base})",
        ),
        (
            "db.pedidos.deleteMany({cli| ...base})",
            client,
            "db.pedidos.deleteMany({cliente ...base})",
        ),
        (
            "db.pedidos.deleteMany({|...base})",
            client,
            "db.pedidos.deleteMany({cliente...base})",
        ),
        (
            "db.pedidos.deleteMany({ | ...base})",
            client,
            "db.pedidos.deleteMany({ cliente ...base})",
        ),
        (
            "db.pedidos.find({|...base, a: 1})",
            city,
            "db.pedidos.find({\"endereco.cidade\"...base, a: 1})",
        ),
        (
            "db.pedidos.find({en|...base, a: 1})",
            city,
            "db.pedidos.find({\"endereco.cidade\"...base, a: 1})",
        ),
        (
            "db.pedidos.find({endereco.|...base})",
            city,
            "db.pedidos.find({\"endereco.cidade\"...base})",
        ),
        (
            "db.pedidos.find({endereco.ci|...base})",
            city,
            "db.pedidos.find({\"endereco.cidade\"...base})",
        ),
        (
            "db.pedidos.aggregate([{$sort: {_id: 1, |...order}}])",
            client,
            "db.pedidos.aggregate([{$sort: {_id: 1, cliente...order}}])",
        ),
        // In a string that is not closed.
        (
            "db.pedidos.aggregate([{$unset: [\"cli|...rest]}])",
            client,
            "db.pedidos.aggregate([{$unset: [\"cliente\"...rest]}])",
        ),
        (
            "db.pedidos.aggregate([{$unset: [\"cli| ...rest]}])",
            client,
            "db.pedidos.aggregate([{$unset: [\"cliente\" ...rest]}])",
        ),
        (
            "db.pedidos.aggregate([{$unset: [\"|...rest, \"b\"]}])",
            client,
            "db.pedidos.aggregate([{$unset: [\"cliente\"...rest, \"b\"]}])",
        ),
        (
            "db.pedidos.find({\"cli|...base, \"b\": 1})",
            client,
            "db.pedidos.find({\"cliente\"...base, \"b\": 1})",
        ),
        // A quote after the spread, before what can follow a key.
        (
            "db.pedidos.find({\"cli|...base, a: \":\"})",
            client,
            "db.pedidos.find({\"cliente\"...base, a: \":\"})",
        ),
        (
            "db.pedidos.find({\"cli|...f(\"}\")})",
            client,
            "db.pedidos.find({\"cliente\"...f(\"}\")})",
        ),
    ] {
        for tab in [false, true] {
            assert_eq!(accepted(src, label, tab), want, "{src:?} tab: {tab}");
        }
    }
    // The dots inside a path go with it; one that ends it does not.
    let tab = |src| accepted(src, city, true);
    assert_eq!(
        tab("db.pedidos.find({en|dereco.a.b: 1})"),
        "db.pedidos.find({\"endereco.cidade\": 1})"
    );
    assert_eq!(
        tab("db.pedidos.find({endereco|.a: 1})"),
        "db.pedidos.find({\"endereco.cidade\": 1})"
    );
    assert_eq!(
        tab("db.pedidos.find({en|dereco.: 1})"),
        "db.pedidos.find({\"endereco.cidade\".: 1})"
    );
}

#[test]
fn fields_come_before_the_operators() {
    let c = completed("db.pedidos.find({|");
    assert_eq!(c.status, MetaStatus::Ready);
    let list = labels(&c);
    assert_eq!(list[0], ("_id", 'c'));
    assert_eq!(
        list[9..],
        operators::QUERY_TOP
            .iter()
            .map(|o| (*o, 'k'))
            .collect::<Vec<_>>()
    );
    let detail = |c: &Completion, label: &str| {
        let item = c.items.iter().find(|i| i.label == label).unwrap();
        (item.kind, item.detail.clone())
    };
    assert_eq!(detail(&c, "cliente"), (ItemKind::Column, "string".into()));
    // A `$` leaves only the operators.
    let c = completed("db.pedidos.find({$|");
    assert!(labels(&c)
        .iter()
        .all(|(l, k)| l.starts_with('$') && *k == 'k'));
    assert_eq!(c.items.len(), operators::QUERY_TOP.len());
    // The dots of a path typed match a field of an array's documents.
    let c = completed("db.pedidos.find({'itens.s|");
    assert_eq!(labels(&c)[0], ("itens[].sku", 'c'));
    // A document is inserted with names, not paths.
    let c = completed("db.pedidos.insertOne({|");
    assert!(c.items.iter().all(|i| !i.label.contains('.')));
    assert_eq!(c.items.len(), 7);
    // The fields of the statement, once each, without a type.
    let c = completed("db.pedidos.aggregate([{$set: {cliente: 1, novo: 1}}, {$sort: {|");
    assert_eq!(detail(&c, "novo"), (ItemKind::Column, String::new()));
    let names = labels(&c);
    assert_eq!(names.iter().filter(|(l, _)| *l == "cliente").count(), 1);
    let c = completed("db.pedidos.aggregate([{$count: 'n'}, {$sort: {|");
    assert_eq!(labels(&c), [("n", 'c')]);
    // Each place has its list.
    for (src, list) in [
        ("db.pedidos.find({a: {|", operators::QUERY),
        ("db.pedidos.updateOne({}, {|", operators::UPDATE),
        (
            "db.pedidos.updateOne({}, {$push: {itens: {|",
            &["$each", "$position", "$slice", "$sort"],
        ),
        (
            "db.pedidos.updateOne({}, {$push: {itens: {$each: [], |",
            &["$each", "$position", "$slice", "$sort"],
        ),
        (
            "db.pedidos.updateOne({}, {$addToSet: {itens: {|",
            &["$each"],
        ),
        ("db.pedidos.aggregate([{|", operators::STAGES),
        ("db.pedidos.aggregate([{$group: {|", &["_id"]),
        (
            "db.pedidos.aggregate([{$group: {n: {|",
            operators::ACCUMULATORS,
        ),
        (
            "db.pedidos.aggregate([{$set: {n: {|",
            operators::EXPRESSIONS,
        ),
    ] {
        let c = completed(src);
        let got: HashSet<&str> = c.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(got, list.iter().copied().collect(), "{src:?}");
        assert!(c.items.iter().all(|i| i.kind == ItemKind::Keyword));
    }
    assert!(operators::QUERY_TOP.contains(&"$sampleRate"));
    // `$$price` would be a variable, not the field `$price`.
    let c = completed("db.pedidos.aggregate([{$project: {a: '$|");
    assert!(c.items.iter().all(|i| !i.label.starts_with("$$")));
    assert!(labels(&c).contains(&("$ref.$id", 'c')));
    let c = completed("db.x.aggregate([{$lookup: {from: '|");
    assert_eq!(labels(&c).last(), Some(&("vw", 'v')));
    assert_eq!(c.items.len(), 7);
}

#[test]
fn operators_show_without_the_fields() {
    let (cache, key, path) = catalog_fixture();
    let cat = Catalog::new(&cache, &key, Some(&path));
    let run = |src: &str, catalog| {
        let c = complete(&Request {
            context: &at(src),
            catalog,
            database: "test",
            manual: false,
        });
        (c.items.len(), c.status)
    };
    let n = operators::QUERY_TOP.len();
    // Not sampled, not in the list of collections, or no catalog at all.
    let listed = Some(&cat);
    assert_eq!(run("db.pedidos.find({|", listed), (n, MetaStatus::Ready));
    assert_eq!(run("db.nada.find({|", listed), (n, MetaStatus::Ready));
    assert_eq!(run("db.pedidos.find({|", None), (n, MetaStatus::Ready));
    // The collections of the database named did not load.
    let far = "db.getSiblingDB('loja').c.";
    let (filter, stage) = (format!("{far}find({{|"), format!("{far}aggregate([{{|"));
    assert_eq!(run(&filter, listed), (n, MetaStatus::Loading));
    assert_eq!(run(&stage, listed).1, MetaStatus::Ready);
}

/// The status is the one of the sample, once it was asked for.
#[test]
fn the_status_is_the_state_of_the_sample() {
    let (mut cache, key, path) = catalog_fixture();
    let run = |cache: &MetadataCache, src: &str| {
        let c = complete(&Request {
            context: &at(src),
            catalog: Some(&Catalog::new(cache, &key, Some(&path))),
            database: "test",
            manual: false,
        });
        (c.items.len(), c.status)
    };
    let filter = "db.pedidos.find({|";
    let operators = operators::QUERY_TOP.len();
    let failed = LoadState::Failed("not authorized".into());
    for (state, status) in [
        (LoadState::Pending, MetaStatus::Loading),
        (failed.clone(), MetaStatus::Failed),
        (LoadState::NeedsLogin, MetaStatus::NeedsLogin),
    ] {
        cache.set_detail_state(&key, "test", "pedidos", state);
        assert_eq!(run(&cache, filter), (operators, status));
        // Another collection, and where no field goes.
        assert_eq!(
            run(&cache, "db.c.sub.find({|"),
            (operators, MetaStatus::Ready)
        );
        assert_eq!(run(&cache, "db.pedidos.find({$|").1, MetaStatus::Ready);
        assert_eq!(run(&cache, "db.pedidos.find({a: {|").1, MetaStatus::Ready);
    }
    assert!(cache.apply(&key, 0, sampled("pedidos", &[("a", "int")])));
    assert_eq!(run(&cache, filter), (operators + 1, MetaStatus::Ready));
    // Asked again: the fields known show meanwhile.
    cache.set_detail_state(&key, "test", "pedidos", LoadState::Pending);
    assert_eq!(run(&cache, filter), (operators + 1, MetaStatus::Loading));
    // An empty collection has none.
    assert!(cache.apply(&key, 0, sampled("c.sub", &[])));
    let empty = run(&cache, "db.c.sub.find({|");
    assert_eq!(empty, (operators, MetaStatus::Ready));
}

/// More fields than places leave room for the operators of the position.
#[test]
fn many_fields_leave_room_for_the_operators() {
    let (mut cache, key, path) = catalog_fixture();
    let names: Vec<String> = (0..300).map(|i| format!("campo{i:03}")).collect();
    let fields: Vec<_> = names.iter().map(|n| (n.as_str(), "int")).collect();
    for n in [300, MAX_ITEMS, MAX_ITEMS - 3, 5] {
        assert!(cache.apply(&key, 0, sampled("pedidos", &fields[..n])));
        let run = |src: &str| {
            complete(&Request {
                context: &at(src),
                catalog: Some(&Catalog::new(&cache, &key, Some(&path))),
                database: "test",
                manual: false,
            })
        };
        let c = run("db.pedidos.find({|");
        let words = operators::QUERY_TOP.len();
        let kept = n.min(MAX_ITEMS - words);
        let list = labels(&c);
        assert_eq!(list.len(), kept + words, "{n}");
        assert!(list[..kept].iter().zip(&names).all(|(l, n)| l.0 == n));
        let operators: Vec<_> = list[kept..].iter().map(|l| l.0).collect();
        assert_eq!(operators, operators::QUERY_TOP, "{n}");
        // No operator there, or a name typed: the fields take every place.
        assert_eq!(run("db.pedidos.find({}, {|").items.len(), n.min(MAX_ITEMS));
        assert_eq!(run("db.pedidos.find({cam|").items.len(), n.min(MAX_ITEMS));
    }
}

/// The analysis runs at each key: it must stay linear in the statement. A quadratic one would
/// take minutes on these; the limit is generous.
#[test]
fn a_statement_of_one_megabyte_is_read_in_time() {
    const SIZE: usize = 1 << 20;
    let fill = |piece: &str| piece.repeat(SIZE / piece.len());
    let one_key = (0..SIZE / 12).map(|i| format!("campo{i}: 1, "));
    for (what, src) in [
        (
            "documents",
            format!("db.c.insertMany([{}{{|", fill("{a: 1, b: [1, 2]}, ")),
        ),
        (
            "stages",
            format!("db.c.aggregate([{}{{$sort: {{|", fill("{$set: {a: 1}}, ")),
        ),
        (
            "fields",
            format!(
                "db.c.aggregate([{{$set: {{{}}}}}, {{$sort: {{|",
                one_key.collect::<String>()
            ),
        ),
        (
            "open brackets",
            format!("db.c.find({}{{|", fill("{$and: [")),
        ),
        ("open calls", format!("{}{{|", fill("db.c.find({a: "))),
        (
            "text after the cursor",
            format!("db.c.find({{'a|': 1, {}", fill("b: 'x', ")),
        ),
    ] {
        let begin = std::time::Instant::now();
        let ctx = at(&src);
        assert!(ctx.fits(), "{what}");
        let took = begin.elapsed();
        assert!(took.as_secs() < 20, "{what}: {took:?}");
    }
}

#[test]
fn any_cursor_inside_arguments_is_read_without_panicking() {
    for src in [
        "db.çã.find({\"endereço.☕\": {$gt: 'é'}, 'nome': /[é]/, b: `${x}☕`})",
        "db.getCollection('açaí ☕').aggregate([{$group: {_id: \"$é\", n: {$sum: 1}}}, {$sort: {",
        "db.c.find({\r\n  'a\r\n  \"b\\\r\n c\", }]) ${ } ` ' \\",
        "db.c.updateOne({'\u{1f600}|\u{301}': 1}, [{$set: {\"\\u00e9\": '$a'}}])",
        "db.c.aggregate([{$lookup: {from: 'é', pipeline: [{$unwind: '$é.ã",
    ] {
        for cut in 0..=src.len() {
            // The text after the cursor there, and still to be typed.
            for text in [src, src.get(..cut).unwrap_or(src)] {
                let c = analyze(text, cut);
                assert!(c.start <= c.word_end, "{cut} of {text:?}");
                assert!(text.get(c.start..c.word_end).is_some(), "{cut} of {text:?}");
                assert!(text[c.start..].starts_with(&c.prefix), "{cut} of {text:?}");
                complete(&Request {
                    context: &c,
                    catalog: None,
                    database: "test",
                    manual: true,
                });
            }
        }
    }
}
