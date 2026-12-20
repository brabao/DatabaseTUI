//! The structure of a collection: its fields, inferred from sampled documents (spec §7.7).
//!
//! A field path joins document keys with `.` and marks the elements of an array of documents
//! with `[]` (`itens[].sku`). Every walk over a document is bounded: paths stop at
//! [`MAX_PATH_DEPTH`] names, only the first [`ARRAY_SCAN`] elements of an array are looked at,
//! and at most [`MAX_FIELDS`] paths are kept per collection.

use std::collections::HashMap;

use bson::{Bson, Document};

use crate::db::mongo::convert::bson_type_name;
use crate::db::types::ColumnInfo;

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

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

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
}
