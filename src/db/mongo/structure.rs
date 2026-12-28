//! The structure of a collection: its fields, inferred from sampled documents (spec §7.7).
//!
//! A field path joins document keys with `.` and marks the elements of an array of documents
//! with `[]` (`itens[].sku`). Every walk over a document is bounded: paths stop at
//! [`MAX_PATH_DEPTH`] names, only the first [`ARRAY_SCAN`] elements of an array are looked at,
//! and at most [`MAX_FIELDS`] paths are kept per collection.

use std::collections::HashMap;

use bson::{doc, Bson, Document};

use crate::db::mongo::convert::bson_type_name;
use crate::db::types::{ColumnInfo, IndexInfo};

/// The deepest field path listed, in names (`a.b.c`).
pub const MAX_PATH_DEPTH: usize = 3;
/// The elements of each array looked at.
pub const ARRAY_SCAN: usize = 100;
/// The most field paths kept per collection.
pub const MAX_FIELDS: usize = 1000;

/// The index of the root in `Inference::nodes`: the sampled documents themselves.
const ROOT: usize = 0;

/// The fields of a collection inferred from sampled documents (spec §7.7).
#[derive(Debug)]
pub struct Inference {
    /// The field tree, the root first; children point into this list.
    nodes: Vec<Node>,
}

/// One field path, or the root (the documents).
#[derive(Debug, Default)]
struct Node {
    /// The full path (empty at the root).
    path: String,
    /// The names in the path (`[]` does not count; 0 at the root).
    depth: usize,
    /// The parent's index (the root's own at the root).
    parent: usize,
    /// Whether the field is a key of an array's document element (`parent[].x`).
    in_array: bool,
    /// The types seen other than `null`, in the order first seen.
    types: Vec<&'static str>,
    /// Times the field was `null`.
    nulls: usize,
    /// Times the field appeared, with any type (at the root: the documents added).
    seen: usize,
    /// Elements looked at in the arrays this field held, of any type.
    elements: usize,
    /// The children, in the order first seen.
    children: Vec<usize>,
    /// The children reached through a document value (`parent.x`), by key.
    keys: HashMap<String, usize>,
    /// The children reached through an array's document elements (`parent[].x`), by key.
    element_keys: HashMap<String, usize>,
}

impl Default for Inference {
    fn default() -> Inference {
        Inference {
            nodes: vec![Node::default()],
        }
    }
}

impl Inference {
    /// An inference with no documents.
    pub fn new() -> Inference {
        Inference::default()
    }

    /// Adds one sampled document.
    pub fn add(&mut self, doc: &Document) {
        self.nodes[ROOT].seen += 1;
        self.add_keys(ROOT, false, doc);
    }

    /// How many documents were added.
    #[cfg(test)]
    pub fn documents(&self) -> usize {
        self.nodes[ROOT].seen
    }

    /// The fields: `_id` first, then in the order first seen, each nested path right after
    /// its parent; the type is the union of the types seen, `nullable` per plan decision 1.
    pub fn columns(&self) -> Vec<ColumnInfo> {
        let root = &self.nodes[ROOT];
        let id = root.keys.get("_id").copied();
        let mut out = Vec::with_capacity(self.nodes.len() - 1);
        // Explicit stack of (node, parent nullable), popped in depth-first order.
        let mut stack: Vec<(usize, bool)> = Vec::new();
        let rest = root.children.iter().copied().filter(|&c| Some(c) != id);
        stack.extend(rest.rev().map(|c| (c, false)));
        stack.extend(id.map(|c| (c, false)));
        while let Some((index, parent_nullable)) = stack.pop() {
            let node = &self.nodes[index];
            let nullable = parent_nullable || node.nulls > 0 || node.seen < self.denominator(index);
            let mut type_name = node.types.join("|");
            if node.nulls > 0 {
                if !type_name.is_empty() {
                    type_name.push('|');
                }
                type_name.push_str("null");
            }
            out.push(ColumnInfo {
                name: node.path.clone(),
                type_name,
                nullable,
                primary_key: Some(index) == id,
                generated: false,
            });
            stack.extend(node.children.iter().rev().map(|&c| (c, nullable)));
        }
        out
    }

    /// Times the field at `index` could have appeared: the appearances of its parent, or the
    /// elements of the parent's arrays for a `parent[].x` field.
    fn denominator(&self, index: usize) -> usize {
        let node = &self.nodes[index];
        let parent = &self.nodes[node.parent];
        if node.in_array {
            parent.elements
        } else {
            parent.seen
        }
    }

    /// Records every key of `doc`, a value (or, with `in_array`, an array element) of the
    /// field at `parent`. Recursion is bounded: it only goes on below [`MAX_PATH_DEPTH`].
    fn add_keys(&mut self, parent: usize, in_array: bool, doc: &Document) {
        for (key, value) in doc {
            if let Some(index) = self.child(parent, in_array, key) {
                self.record(index, value);
            }
        }
    }

    /// Records one appearance of the field at `index` with `value`.
    fn record(&mut self, index: usize, value: &Bson) {
        let node = &mut self.nodes[index];
        node.seen += 1;
        match value {
            Bson::Null => node.nulls += 1,
            other => {
                let name = bson_type_name(other);
                if !node.types.contains(&name) {
                    node.types.push(name);
                }
            }
        }
        if node.depth >= MAX_PATH_DEPTH {
            return;
        }
        match value {
            Bson::Document(doc) => self.add_keys(index, false, doc),
            Bson::Array(items) => {
                for item in items.iter().take(ARRAY_SCAN) {
                    self.nodes[index].elements += 1;
                    if let Bson::Document(doc) = item {
                        self.add_keys(index, true, doc);
                    }
                }
            }
            _ => {}
        }
    }

    /// The child `key` of the field at `parent`, created on first sight; `None` once
    /// [`MAX_FIELDS`] paths are kept and `key` is a new one.
    fn child(&mut self, parent: usize, in_array: bool, key: &str) -> Option<usize> {
        let node = &self.nodes[parent];
        let keys = if in_array {
            &node.element_keys
        } else {
            &node.keys
        };
        if let Some(&index) = keys.get(key) {
            return Some(index);
        }
        // `nodes` holds the root too, so `len() - 1` paths are kept.
        if self.nodes.len() > MAX_FIELDS {
            return None;
        }
        let path = match (parent, in_array) {
            (ROOT, _) => key.to_string(),
            (_, true) => format!("{}[].{key}", node.path),
            (_, false) => format!("{}.{key}", node.path),
        };
        let index = self.nodes.len();
        let depth = node.depth + 1;
        self.nodes.push(Node {
            path,
            depth,
            parent,
            in_array,
            ..Node::default()
        });
        let parent = &mut self.nodes[parent];
        parent.children.push(index);
        if in_array {
            parent.element_keys.insert(key.to_string(), index);
        } else {
            parent.keys.insert(key.to_string(), index);
        }
        Some(index)
    }
}

/// The pipeline that samples `size` documents of a collection: a single `$sample` stage,
/// which the barrier classes as a read.
pub fn sample_pipeline(size: usize) -> Vec<Document> {
    let size = i64::try_from(size).unwrap_or(i64::MAX);
    vec![doc! {"$sample": {"size": size}}]
}

/// Converts the documents of `listIndexes` into [`IndexInfo`], in the server's order.
///
/// A document without `name` or `key` is skipped. A numeric key value is a direction
/// (`"<key>"` when positive, `"<key> -1"` when negative) and a text one a kind
/// (`"<key> 2dsphere"`). In a text index `_fts` and `_ftsx` are left out and the names in
/// `weights` stand in for `_fts` as `"<field> text"`. `_id_` is unique although the server
/// does not say so.
pub fn indexes(docs: &[Document]) -> Vec<IndexInfo> {
    docs.iter().filter_map(index_of).collect()
}

/// One `listIndexes` document as an [`IndexInfo`], or `None` without `name` or `key`.
fn index_of(doc: &Document) -> Option<IndexInfo> {
    let name = doc.get_str("name").ok()?;
    let key = doc.get_document("key").ok()?;
    let mut columns = Vec::new();
    for (field, value) in key {
        match (field.as_str(), value) {
            ("_ftsx", _) => {}
            ("_fts", _) => {
                if let Ok(weights) = doc.get_document("weights") {
                    columns.extend(weights.keys().map(|f| format!("{f} text")));
                }
            }
            (_, Bson::String(kind)) => columns.push(format!("{field} {kind}")),
            (_, value) => match number(value) {
                Some(n) if n < 0.0 => columns.push(format!("{field} -1")),
                _ => columns.push(field.clone()),
            },
        }
    }
    Some(IndexInfo {
        name: name.to_string(),
        columns,
        // A legacy index may hold `unique: 1`.
        unique: name == "_id_"
            || match doc.get("unique") {
                Some(Bson::Boolean(b)) => *b,
                Some(other) => number(other).is_some_and(|n| n != 0.0),
                None => false,
            },
        ttl_seconds: doc
            .get("expireAfterSeconds")
            .and_then(number)
            .map(|n| n as i64),
        partial: doc.contains_key("partialFilterExpression"),
    })
}

/// A numeric BSON value as `f64` (the server stores `Int32`, `Int64` or `Double`).
fn number(value: &Bson) -> Option<f64> {
    match value {
        Bson::Int32(n) => Some(f64::from(*n)),
        Bson::Int64(n) => Some(*n as f64),
        Bson::Double(n) => Some(*n),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::mongo::barrier::{class_of, Op, OpClass};
    use bson::doc;

    #[test]
    fn the_sample_is_a_read() {
        assert_eq!(
            sample_pipeline(100),
            vec![doc! {"$sample": {"size": 100_i64}}]
        );
        assert_eq!(
            class_of(Op::Aggregate(&sample_pipeline(100))),
            OpClass::Read
        );
    }

    fn cols(docs: &[Document]) -> Vec<(String, String, bool, bool)> {
        let mut inf = Inference::new();
        for d in docs {
            inf.add(d);
        }
        inf.columns()
            .into_iter()
            .map(|c| (c.name, c.type_name, c.nullable, c.primary_key))
            .collect()
    }

    fn row(name: &str, ty: &str, nullable: bool) -> (String, String, bool, bool) {
        (name.into(), ty.into(), nullable, name == "_id")
    }

    #[test]
    fn fields_types_and_nullable() {
        let docs = [
            doc! {
                "_id": 1, "nome": "Ana",
                "end": {"cidade": "Rio", "geo": {"lat": 1.5, "fundo": {"x": 1}}},
                "itens": [{"sku": "a"}, {"sku": "b", "qtd": 2}],
            },
            doc! {"_id": 2, "nome": null, "end": "sem", "itens": [], "novo": true},
            doc! {"_id": 3, "nome": "Bia", "end": {"cidade": "SP"}, "itens": [{"sku": "c"}, 7]},
        ];
        assert_eq!(
            cols(&docs),
            vec![
                row("_id", "int", false),
                row("nome", "string|null", true),
                row("end", "object|string", false),
                row("end.cidade", "string", true), // `end` is a string in one document
                row("end.geo", "object", true),
                row("end.geo.lat", "double", true),
                row("end.geo.fundo", "object", true), // three names: listed, not descended
                row("itens", "array", false),
                row("itens[].sku", "string", true), // the element 7 has no `sku`
                row("itens[].qtd", "int", true),
                row("novo", "bool", true),
            ]
        );
    }

    #[test]
    fn id_first_null_last_and_order_of_sight() {
        let docs = [
            doc! {"b": null, "a": 1},
            doc! {"_id": 9, "b": 1i64, "a": 2.5},
        ];
        assert_eq!(
            cols(&docs),
            vec![
                row("_id", "int", true),
                row("b", "long|null", true), // null in the first document
                row("a", "int|double", false),
            ]
        );
        assert!(cols(&[]).is_empty());
    }

    #[test]
    fn bounded_on_wide_and_deep_documents() {
        let elements = (0..10_000).map(|i| Bson::Document(doc! {format!("k{i}"): i}));
        let wide = doc! {"arr": elements.collect::<Vec<_>>()};
        let mut deep = doc! {"leaf": 1};
        for _ in 0..1000 {
            deep = doc! {"n": deep};
        }
        let mut many = Document::new();
        for i in 0..5000 {
            many.insert(format!("f{i}"), i);
        }
        let mut inf = Inference::new();
        let t = std::time::Instant::now();
        inf.add(&wide);
        inf.add(&deep);
        inf.add(&many);
        assert!(t.elapsed() < std::time::Duration::from_secs(1));
        let names: Vec<String> = inf.columns().into_iter().map(|c| c.name).collect();
        assert_eq!(names.len(), MAX_FIELDS);
        assert!(
            names.contains(&"arr[].k99".to_string()) && !names.iter().any(|n| n == "arr[].k100")
        );
        assert!(
            names.contains(&"n.n.n".to_string()) && !names.iter().any(|n| n.starts_with("n.n.n."))
        );
        assert_eq!(inf.documents(), 3);
    }

    #[test]
    fn arrays_in_arrays_are_not_walked_and_both_kinds_of_child_are_kept() {
        let docs = [doc! {"x": [[{"a": 1}], {"b": 1}]}, doc! {"x": {"c": 1}}];
        assert_eq!(
            cols(&docs),
            vec![
                row("x", "array|object", false),
                row("x[].b", "int", true), // one of the two elements has no `b`
                row("x.c", "int", true),   // `x` is an array in one document
            ]
        );
    }

    #[test]
    fn indexes_mark_unique_ttl_and_partial() {
        let docs = [
            doc! {"v": 2, "key": {"_id": 1}, "name": "_id_"},
            doc! {"v": 2, "key": {"email": 1}, "name": "email_1", "unique": true},
            doc! {"v": 2, "key": {"criado": -1}, "name": "criado_-1", "expireAfterSeconds": 3600},
            doc! {"v": 2, "key": {"status": 1, "total": -1}, "name": "st", "partialFilterExpression": {"status": "pago"}},
            // The server returns `weights` sorted by name.
            doc! {"v": 2, "key": {"_fts": "text", "_ftsx": 1}, "name": "txt", "weights": {"corpo": 1, "titulo": 1}},
            doc! {"v": 2, "key": {"loja": 1, "_fts": "text", "_ftsx": 1}, "name": "ltxt", "weights": {"nome": 1}},
            doc! {"v": 2, "key": {"loc": "2dsphere"}, "name": "geo"},
            doc! {"v": 2, "key": {"h": "hashed"}, "name": "h"},
            // Directions and TTLs in the other numeric types the server may store.
            doc! {"v": 2, "key": {"a": 1.0, "b": -1_i64}, "name": "ab", "expireAfterSeconds": 60_i64},
            doc! {"v": 2, "key": {"c": 1_i64}, "name": "c", "expireAfterSeconds": 90.0},
            // A legacy numeric `unique`: true when not zero.
            doc! {"v": 1, "key": {"u1": 1}, "name": "u1", "unique": 1},
            doc! {"v": 1, "key": {"u2": 1}, "name": "u2", "unique": 1_i64},
            doc! {"v": 1, "key": {"u3": 1}, "name": "u3", "unique": 1.0},
            doc! {"v": 1, "key": {"u0": 1}, "name": "u0", "unique": 0},
            doc! {"v": 1, "key": {"uf": 1}, "name": "uf", "unique": false},
            doc! {"v": 2, "name": "broken"},
        ];
        let got: Vec<_> = indexes(&docs)
            .into_iter()
            .map(|i| {
                (
                    i.name,
                    i.columns.join(","),
                    i.unique,
                    i.ttl_seconds,
                    i.partial,
                )
            })
            .collect();
        let s = |x: &str| x.to_string();
        assert_eq!(
            got,
            vec![
                (s("_id_"), s("_id"), true, None, false),
                (s("email_1"), s("email"), true, None, false),
                (s("criado_-1"), s("criado -1"), false, Some(3600), false),
                (s("st"), s("status,total -1"), false, None, true),
                (s("txt"), s("corpo text,titulo text"), false, None, false),
                (s("ltxt"), s("loja,nome text"), false, None, false),
                (s("geo"), s("loc 2dsphere"), false, None, false),
                (s("h"), s("h hashed"), false, None, false),
                (s("ab"), s("a,b -1"), false, Some(60), false),
                (s("c"), s("c"), false, Some(90), false),
                (s("u1"), s("u1"), true, None, false),
                (s("u2"), s("u2"), true, None, false),
                (s("u3"), s("u3"), true, None, false),
                (s("u0"), s("u0"), false, None, false),
                (s("uf"), s("uf"), false, None, false),
            ]
        );
    }
}
