//! MariaDB `EXPLAIN FORMAT=JSON` / `ANALYZE FORMAT=JSON` converter.
//!
//! The text is `{"query_block": {...}}`, plus `query_optimization` (the
//! planning time) with ANALYZE on MariaDB 11.x. The query block is the root.
//! Inside it, each member that holds plan objects becomes a node, in the
//! server's order: `table`, `filesort`, `temporary_table`,
//! `read_sorted_file`, `union_result`, `materialized`, the subquery caches,
//! and the blocks listed by `subqueries` and `query_specifications`. Two or
//! more tables joined one after the other become a `Nested loop` node with
//! one child per table, in join order: MariaDB 11.x lists them in a
//! `nested_loop` array, while 10.x repeats the `table` key in the same
//! object, so the JSON is read with its member order and duplicates kept.
//! A member MariaDB may add later that holds plan objects becomes a node
//! named after its key. Every other member goes to [`PlanNode::props`].
//!
//! A table's operation is its `access_type`, its object `table_name (key)`,
//! its estimate `rows` (per loop) and, with ANALYZE, its measured numbers
//! `r_rows` (per loop) and `r_loops`. The server times a table with
//! `r_table_time_ms` + `r_other_time_ms` (or `r_total_time_ms`), and a
//! filesort with `r_total_time_ms`; those are the node's own time, so the
//! node's total adds the measured nodes below it. A node that reports no
//! row count (a query block, a cache) has no measured numbers: its `r_*`
//! members stay in the props, and the metrics see through it.

use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use super::{json_count, json_text, subtree_ms, Actual, Converted, Cost, PlanNode};

/// A JSON value whose objects keep their members in the server's order,
/// duplicate keys included (MariaDB 10.x repeats `table`).
enum Json {
    /// A string, number, boolean or null.
    Leaf(Value),
    /// An array.
    Array(Vec<Json>),
    /// An object's members, in order.
    Object(Vec<(String, Json)>),
}

/// The members of a JSON object, in order.
type Members = [(String, Json)];

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct JsonVisitor;

        impl<'de> Visitor<'de> for JsonVisitor {
            type Value = Json;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON value")
            }

            fn visit_bool<E>(self, v: bool) -> Result<Json, E> {
                Ok(Json::Leaf(Value::Bool(v)))
            }

            fn visit_i64<E>(self, v: i64) -> Result<Json, E> {
                Ok(Json::Leaf(Value::from(v)))
            }

            fn visit_u64<E>(self, v: u64) -> Result<Json, E> {
                Ok(Json::Leaf(Value::from(v)))
            }

            fn visit_f64<E>(self, v: f64) -> Result<Json, E> {
                Ok(Json::Leaf(Value::from(v)))
            }

            fn visit_str<E>(self, v: &str) -> Result<Json, E> {
                Ok(Json::Leaf(Value::from(v)))
            }

            fn visit_string<E>(self, v: String) -> Result<Json, E> {
                Ok(Json::Leaf(Value::String(v)))
            }

            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Leaf(Value::Null))
            }

            fn visit_none<E>(self) -> Result<Json, E> {
                Ok(Json::Leaf(Value::Null))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Json::Array(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry()? {
                    members.push(member);
                }
                Ok(Json::Object(members))
            }
        }

        deserializer.deserialize_any(JsonVisitor)
    }
}

impl Json {
    fn object(&self) -> Option<&Members> {
        match self {
            Json::Object(members) => Some(members),
            _ => None,
        }
    }

    fn leaf(&self) -> Option<&Value> {
        match self {
            Json::Leaf(value) => Some(value),
            _ => None,
        }
    }

    /// The text shown in [`PlanNode::props`], as [`json_text`] writes it,
    /// with nested objects in the server's member order.
    fn text(&self) -> String {
        match self {
            Json::Leaf(value) => json_text(value),
            _ => {
                let mut out = String::new();
                self.compact(&mut out);
                out
            }
        }
    }

    /// Compact JSON, members in order.
    fn compact(&self, out: &mut String) {
        match self {
            Json::Leaf(value) => out.push_str(&value.to_string()),
            Json::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.compact(out);
                }
                out.push(']');
            }
            Json::Object(members) => {
                out.push('{');
                for (i, (key, value)) in members.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::from(key.as_str()).to_string());
                    out.push(':');
                    value.compact(out);
                }
                out.push('}');
            }
        }
    }
}

/// The first member named `key`.
fn get<'a>(members: &'a Members, key: &str) -> Option<&'a Json> {
    members.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// The number in the first member named `key`.
fn number(members: &Members, key: &str) -> Option<f64> {
    get(members, key)?.leaf()?.as_f64()
}

/// The string in the first member named `key`.
fn text<'a>(members: &'a Members, key: &str) -> Option<&'a str> {
    get(members, key)?.leaf()?.as_str()
}

/// Members MariaDB 10.x prints side by side, one per join position (11.x
/// lists them in `nested_loop`).
const JOINED: &[&str] = &["table", "read_sorted_file", "block-nl-join"];

/// Array members whose objects' members belong to the enclosing node.
const LISTS: &[&str] = &["nested_loop", "subqueries", "query_specifications"];

/// How a node is named.
#[derive(Clone, Copy)]
enum Shape<'a> {
    /// `query_block`: `Query block #id (operation)`.
    QueryBlock,
    /// `table`: its access type.
    Table,
    /// Any other member: a fixed name.
    Named(&'a str),
}

/// The shape of a member whose object value is always a node.
fn shape(key: &str) -> Option<Shape<'static>> {
    Some(match key {
        "query_block" => Shape::QueryBlock,
        "table" => Shape::Table,
        "read_sorted_file" => Shape::Named("Read sorted file"),
        "filesort" => Shape::Named("Filesort"),
        "temporary_table" => Shape::Named("Temporary table"),
        "union_result" => Shape::Named("Union result"),
        "materialized" => Shape::Named("Materialized"),
        "expression_cache" => Shape::Named("Expression cache"),
        "subquery_cache" => Shape::Named("Subquery cache"),
        _ => return None,
    })
}

/// Reads MariaDB's JSON plan. `None` when the text is not one: not JSON, or
/// no `query_block` object at the top.
pub(super) fn convert(text: &str) -> Option<Converted> {
    let top: Json = serde_json::from_str(text).ok()?;
    let top = top.object()?;
    let block = get(top, "query_block")?.object()?;
    let planning_ms = get(top, "query_optimization")
        .and_then(Json::object)
        .and_then(|m| number(m, "r_total_time_ms"));
    Some(Converted {
        roots: vec![node(Shape::QueryBlock, block)],
        planning_ms,
        execution_ms: number(block, "r_total_time_ms"),
    })
}

/// An object's members split into properties and child nodes.
struct Parts<'a> {
    /// Members that are not nodes, in order; `true` for the object's own
    /// members, `false` for those of a list item (never consumed as fields).
    props: Vec<(&'a str, &'a Json, bool)>,
    children: Vec<PlanNode>,
}

/// Splits `members` into properties and child nodes, in order. Runs of two
/// or more [`JOINED`] members become one `Nested loop` child.
fn split(members: &Members) -> Parts<'_> {
    let mut props = Vec::new();
    // Each child, with whether it is a join position.
    let mut entries: Vec<(bool, PlanNode)> = Vec::new();
    for (key, value) in members {
        let key = key.as_str();
        let joined = JOINED.contains(&key);
        if let (Some(shape), Json::Object(object)) = (shape(key), value) {
            entries.push((joined, node(shape, object)));
            continue;
        }
        let items = match value {
            Json::Array(items) => items
                .iter()
                .map(Json::object)
                .collect::<Option<Vec<_>>>()
                .filter(|items| !items.is_empty()),
            _ => None,
        };
        match (items, value) {
            (Some(items), _) => {
                let mut nodes = Vec::new();
                let mut item_props = Vec::new();
                for item in items {
                    let parts = split(item);
                    item_props.extend(parts.props.into_iter().map(|(k, v, _)| (k, v, false)));
                    nodes.extend(parts.children);
                }
                if nodes.is_empty() {
                    props.push((key, value, true));
                } else if !LISTS.contains(&key) {
                    // A list MariaDB may add later: a node named after it.
                    entries.push((joined, named(key, item_props, nodes)));
                } else {
                    props.extend(item_props);
                    if key == "nested_loop" && nodes.len() > 1 {
                        entries.push((false, named("Nested loop", Vec::new(), nodes)));
                    } else {
                        entries.extend(nodes.into_iter().map(|n| (false, n)));
                    }
                }
            }
            (None, Json::Object(object)) => {
                // An object MariaDB may add later: a node named after it when
                // it holds plan objects.
                let child = node(Shape::Named(key), object);
                if child.children.is_empty() {
                    props.push((key, value, true));
                } else {
                    entries.push((joined, child));
                }
            }
            (None, _) => props.push((key, value, true)),
        }
    }
    Parts {
        props,
        children: nest(entries),
    }
}

/// The children in order, each run of two or more join positions wrapped in
/// a `Nested loop` node.
fn nest(entries: Vec<(bool, PlanNode)>) -> Vec<PlanNode> {
    let mut children = Vec::new();
    let mut run = Vec::new();
    let flush = |run: &mut Vec<PlanNode>, children: &mut Vec<PlanNode>| {
        if run.len() > 1 {
            children.push(named("Nested loop", Vec::new(), std::mem::take(run)));
        } else {
            children.append(run);
        }
    };
    for (joined, node) in entries {
        if joined {
            run.push(node);
        } else {
            flush(&mut run, &mut children);
            children.push(node);
        }
    }
    flush(&mut run, &mut children);
    children
}

/// A node with only a name, properties and children.
fn named(operation: &str, props: Vec<(&str, &Json, bool)>, children: Vec<PlanNode>) -> PlanNode {
    PlanNode {
        operation: operation.to_owned(),
        object: None,
        cost: None,
        est_rows: None,
        actual: None,
        props: props
            .into_iter()
            .map(|(k, v, _)| (k.to_owned(), v.text()))
            .collect(),
        children,
    }
}

/// Converts one plan object and what it holds.
fn node(shape: Shape, members: &Members) -> PlanNode {
    let Parts { props, children } = split(members);
    // Members turned into fields, left out of the props.
    let mut used: Vec<&str> = Vec::new();
    let mut take = |key: &'static str, present: bool| {
        if present {
            used.push(key);
        }
    };

    let operation = match shape {
        Shape::QueryBlock => {
            let mut operation = String::from("Query block");
            if let Some(id) = get(members, "select_id").and_then(Json::leaf) {
                take("select_id", true);
                operation.push_str(&format!(" #{}", json_text(id)));
            }
            if let Some(kind) = text(members, "operation") {
                take("operation", true);
                operation.push_str(&format!(" ({kind})"));
            }
            operation
        }
        Shape::Table => {
            let access = text(members, "access_type");
            take("access_type", access.is_some());
            let message = access.is_none().then(|| text(members, "message")).flatten();
            take("message", message.is_some());
            let access = access.or(message).unwrap_or("Table");
            // The table an UPDATE or DELETE writes is flagged with `1`.
            match ["update", "delete"]
                .into_iter()
                .find(|k| get(members, k).is_some())
            {
                Some(write) => {
                    take(write, true);
                    let verb = if write == "update" {
                        "Update"
                    } else {
                        "Delete"
                    };
                    format!("{verb} ({access})")
                }
                None => access.to_owned(),
            }
        }
        Shape::Named(name) => name.to_owned(),
    };

    let name = text(members, "table_name");
    take("table_name", name.is_some());
    let index = match shape {
        Shape::Table => text(members, "key"),
        _ => None,
    };
    take("key", index.is_some());
    let object = match (name, index) {
        (Some(n), Some(i)) => Some(format!("{n} ({i})")),
        (n, i) => n.or(i).map(str::to_owned),
    };

    let cost = number(members, "cost").map(|total| Cost {
        startup: None,
        total,
    });
    take("cost", cost.is_some());
    let est_rows = number(members, "rows");
    take("rows", est_rows.is_some());

    // Measured numbers, only for a node that reports a row count.
    let rows_key = ["r_rows", "r_output_rows"]
        .into_iter()
        .find(|k| get(members, k).is_some());
    let actual = rows_key.map(|rows_key| {
        take(rows_key, true);
        let loops = get(members, "r_loops")
            .and_then(Json::leaf)
            .and_then(json_count);
        take("r_loops", loops.is_some());
        let server_ms = number(members, "r_total_time_ms");
        take("r_total_time_ms", server_ms.is_some());
        let total_ms = match shape {
            // A query block's time already includes the nodes below it.
            Shape::QueryBlock => server_ms,
            // Anything else reports its own time only.
            _ => {
                let own_ms = server_ms.or_else(|| {
                    let table = number(members, "r_table_time_ms");
                    let other = number(members, "r_other_time_ms");
                    table
                        .or(other)
                        .map(|_| table.unwrap_or(0.0) + other.unwrap_or(0.0))
                });
                match (own_ms, subtree_ms(&children)) {
                    (Some(own), Some(below)) => Some(own + below),
                    (own, below) => own.or(below),
                }
            }
        };
        Actual {
            rows: number(members, rows_key).unwrap_or(0.0),
            loops: loops.unwrap_or(1),
            total_ms,
        }
    });

    let props = props
        .into_iter()
        .filter(|(key, _, own)| !(*own && used.contains(key)))
        .map(|(key, value, _)| (key.to_owned(), value.text()))
        .collect();
    PlanNode {
        operation,
        object,
        cost,
        est_rows,
        actual,
        props,
        children,
    }
}

#[cfg(test)]
mod tests {
    use crate::plan::{parse, Actual, Cost, Plan, PlanFormat, PlanNode, PlanNote, RawPlan};

    fn parse_json(text: &str, analyzed: bool) -> Plan {
        parse(RawPlan {
            format: PlanFormat::MariadbJson,
            text: text.into(),
            analyzed,
            notes: Vec::new(),
        })
    }

    /// The single root of a plan that must be readable.
    fn root(text: &str) -> PlanNode {
        let plan = parse_json(text, false);
        assert!(plan.notes.is_empty(), "{:?}", plan.notes);
        assert_eq!(plan.roots.len(), 1);
        plan.roots.into_iter().next().unwrap()
    }

    fn prop<'a>(node: &'a PlanNode, key: &str) -> Option<&'a str> {
        node.props
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn keys(node: &PlanNode) -> Vec<&str> {
        node.props.iter().map(|(k, _)| k.as_str()).collect()
    }

    macro_rules! fixture {
        ($server:literal, $query:literal, $mode:literal) => {
            (
                concat!($server, "/", $query, ".", $mode),
                include_str!(concat!(
                    "../../tests/fixtures/plan/",
                    $server,
                    "/",
                    $query,
                    ".",
                    $mode,
                    ".json"
                )),
                $mode == "analyze",
            )
        };
    }

    /// Both captures of a query, which have the same tree, with its outline.
    macro_rules! both_modes {
        ($server:literal, $query:literal, $outline:expr) => {
            [
                (fixture!($server, $query, "estimate"), $outline),
                (fixture!($server, $query, "analyze"), $outline),
            ]
        };
    }

    /// The tree as indented `operation [object]` lines.
    fn outline(nodes: &[PlanNode]) -> String {
        fn walk(nodes: &[PlanNode], depth: usize, out: &mut String) {
            for node in nodes {
                out.push_str(&"  ".repeat(depth));
                out.push_str(&node.operation);
                if let Some(object) = &node.object {
                    out.push_str(&format!(" [{object}]"));
                }
                out.push('\n');
                walk(&node.children, depth + 1, out);
            }
        }
        let mut out = String::new();
        walk(nodes, 0, &mut out);
        out
    }

    /// The tree in pre-order.
    fn flatten<'a>(nodes: &'a [PlanNode], out: &mut Vec<&'a PlanNode>) {
        for node in nodes {
            out.push(node);
            flatten(&node.children, out);
        }
    }

    /// The values of `"key": value` lines, in the order of the text (the
    /// fixtures are pretty-printed, one member per line). `null` reads as 0.
    fn values(text: &str, key: &str) -> Vec<f64> {
        let marker = format!("\"{key}\": ");
        text.lines()
            .filter_map(|line| line.trim_start().strip_prefix(&marker))
            .map(|v| match v.trim_end_matches(',') {
                "null" => 0.0,
                v => v.parse().unwrap(),
            })
            .collect()
    }

    /// The `"table_name"` strings, in the order of the text.
    fn table_names(text: &str) -> Vec<String> {
        text.lines()
            .filter_map(|line| line.trim_start().strip_prefix("\"table_name\": \""))
            .map(|v| v.trim_end_matches(',').trim_end_matches('"').to_owned())
            .collect()
    }

    /// Members that hold plan nodes; none may end up in `props`.
    const STRUCTURE: &[&str] = &[
        "query_block",
        "table",
        "nested_loop",
        "read_sorted_file",
        "filesort",
        "temporary_table",
        "subqueries",
        "union_result",
        "query_specifications",
        "materialized",
        "expression_cache",
        "subquery_cache",
    ];

    const JOIN: &str = "\
Query block #1
  Nested loop
    ALL [o]
    eq_ref [c (PRIMARY)]
";
    const AGGREGATE_106: &str = "\
Query block #1
  Filesort
    Temporary table
      Nested loop
        ALL [c]
        ref [o (orders_customer_idx)]
";
    const AGGREGATE_114: &str = "\
Query block #1
  Filesort
    Temporary table
      Nested loop
        ALL [o]
        eq_ref [c (PRIMARY)]
";
    const SUBQUERY_106: &str = "\
Query block #1
  ALL [c]
  Expression cache
    Query block #2
      ref [o (orders_customer_idx)]
";
    const SUBQUERY_114: &str = "\
Query block #1
  ALL [c]
  Subquery cache
    Query block #2
      ref [o (orders_customer_idx)]
";
    const CTE: &str = "\
Query block #1
  Nested loop
    Read sorted file
      Filesort
        ALL [<derived2>]
          Materialized
            Query block #2
              Filesort
                Temporary table
                  ALL [orders]
    eq_ref [c (PRIMARY)]
";
    const UNION: &str = "\
Query block
  Union result [<union1,2>]
    Query block #1
      ALL [customers]
    Query block #2 (UNION)
      ref [orders (orders_status_idx)]
";
    const IN_SUBQUERY_106: &str = "\
Query block #1
  Nested loop
    ALL [customers]
    ref [orders (orders_customer_idx)]
";
    const SEMI_JOIN_114: &str = "\
Query block #1
  Nested loop
    ALL [orders]
    eq_ref [customers (PRIMARY)]
";
    const UPDATE_106: &str = "\
Query block #1
  Update (index) [orders (PRIMARY)]
  Query block #2
    unique_subquery [customers (PRIMARY)]
";

    #[test]
    fn parses_matrix_fixtures() {
        let cases = [
            both_modes!("mariadb106", "join", JOIN),
            both_modes!("mariadb106", "aggregate_sort", AGGREGATE_106),
            both_modes!("mariadb106", "subquery", SUBQUERY_106),
            both_modes!("mariadb106", "cte", CTE),
            both_modes!("mariadb106", "union", UNION),
            both_modes!("mariadb106", "in_subquery", IN_SUBQUERY_106),
            both_modes!("mariadb106", "update", UPDATE_106),
            both_modes!("mariadb114", "join", JOIN),
            both_modes!("mariadb114", "aggregate_sort", AGGREGATE_114),
            both_modes!("mariadb114", "subquery", SUBQUERY_114),
            both_modes!("mariadb114", "cte", CTE),
            both_modes!("mariadb114", "union", UNION),
            both_modes!("mariadb114", "in_subquery", SEMI_JOIN_114),
            both_modes!("mariadb114", "update", SEMI_JOIN_114),
        ];
        for ((name, text, analyzed), expected) in cases.into_iter().flatten() {
            let plan = parse_json(text, analyzed);
            assert!(plan.notes.is_empty(), "{name}: {:?}", plan.notes);
            assert_eq!(plan.roots.len(), 1, "{name}");
            assert_eq!(plan.analyzed, analyzed, "{name}");
            assert_eq!(plan.raw.text, text, "{name}");
            assert_eq!(outline(&plan.roots), expected, "{name}");

            // Every number of the text lands on its node, in text order.
            let mut nodes = Vec::new();
            flatten(&plan.roots, &mut nodes);
            let est: Vec<f64> = nodes.iter().filter_map(|n| n.est_rows).collect();
            assert_eq!(est, values(text, "rows"), "{name}");
            let costs: Vec<f64> = nodes
                .iter()
                .filter_map(|n| n.cost.map(|c| c.total))
                .collect();
            assert_eq!(costs, values(text, "cost"), "{name}");
            let mut measured = values(text, "r_rows");
            measured.extend(values(text, "r_output_rows"));
            let mut actual: Vec<f64> = nodes
                .iter()
                .filter_map(|n| n.actual.map(|a| a.rows))
                .collect();
            measured.sort_by(f64::total_cmp);
            actual.sort_by(f64::total_cmp);
            assert_eq!(actual, measured, "{name}");
            let objects: Vec<&str> = nodes
                .iter()
                .filter_map(|n| n.object.as_deref())
                .map(|o| o.split(" (").next().unwrap())
                .collect();
            assert_eq!(objects, table_names(text), "{name}");
            for node in &nodes {
                assert!(
                    node.cost.is_none_or(|c| c.startup.is_none()),
                    "{name}: {}",
                    node.operation
                );
                for key in keys(node) {
                    assert!(!STRUCTURE.contains(&key), "{name}: {key}");
                }
            }

            // MariaDB 10.6 reports no costs, so only its measured plans rank.
            let ranked = analyzed || name.starts_with("mariadb114");
            assert_eq!(plan.hottest().is_some(), ranked, "{name}");
        }
    }

    #[test]
    fn measured_numbers_follow_the_text() {
        // `r_rows` and `r_output_rows` in text order, against the nodes in
        // pre-order, for a plan where both kinds appear.
        let (_, text, _) = fixture!("mariadb114", "cte", "analyze");
        let plan = parse_json(text, true);
        let mut nodes = Vec::new();
        flatten(&plan.roots, &mut nodes);
        let measured: Vec<(&str, f64)> = nodes
            .iter()
            .filter_map(|n| n.actual.map(|a| (n.operation.as_str(), a.rows)))
            .collect();
        assert_eq!(
            measured,
            [
                ("Read sorted file", 200.0),
                ("Filesort", 200.0),
                ("ALL", 200.0),
                ("Filesort", 200.0),
                ("ALL", 600.0),
                ("eq_ref", 1.0),
            ]
        );
    }

    #[test]
    fn table_node() {
        let node = root(
            r#"{"query_block": {"table": {
                "table_name": "o",
                "access_type": "ref",
                "possible_keys": ["idx_a", "idx_b"],
                "key": "idx_a",
                "key_length": "4",
                "used_key_parts": ["customer_id"],
                "ref": ["db.c.id"],
                "loops": 200,
                "r_loops": 200,
                "rows": 3,
                "r_rows": 2.5,
                "cost": 0.25,
                "r_table_time_ms": 0.4,
                "r_other_time_ms": 0.1,
                "r_engine_stats": {"pages_updated": 1, "pages_accessed": 1400},
                "filtered": 100,
                "r_filtered": 40,
                "attached_condition": "o.`status` = 'open'"
            }}}"#,
        );
        let table = &node.children[0];
        assert_eq!(table.operation, "ref");
        assert_eq!(table.object.as_deref(), Some("o (idx_a)"));
        assert_eq!(table.est_rows, Some(3.0));
        assert_eq!(
            table.cost,
            Some(Cost {
                startup: None,
                total: 0.25
            })
        );
        assert_eq!(
            table.actual,
            Some(Actual {
                rows: 2.5,
                loops: 200,
                // r_table_time_ms + r_other_time_ms: already totals.
                total_ms: Some(0.4 + 0.1),
            })
        );
        assert_eq!(
            prop(table, "attached_condition"),
            Some("o.`status` = 'open'")
        );
        assert_eq!(prop(table, "filtered"), Some("100"));
        assert_eq!(prop(table, "r_filtered"), Some("40"));
        assert_eq!(prop(table, "used_key_parts"), Some(r#"["customer_id"]"#));
        assert_eq!(prop(table, "possible_keys"), Some(r#"["idx_a","idx_b"]"#));
        // Nested objects keep the server's member order.
        assert_eq!(
            prop(table, "r_engine_stats"),
            Some(r#"{"pages_updated":1,"pages_accessed":1400}"#)
        );
        // The database's key order is kept; the modeled keys are taken out.
        assert_eq!(
            keys(table),
            [
                "possible_keys",
                "key_length",
                "used_key_parts",
                "ref",
                "loops",
                "r_table_time_ms",
                "r_other_time_ms",
                "r_engine_stats",
                "filtered",
                "r_filtered",
                "attached_condition"
            ]
        );

        // `r_total_time_ms` on a table is its total; `r_loops` defaults to 1.
        let node = root(
            r#"{"query_block": {"table": {"table_name": "t", "access_type": "ALL",
                "rows": 10, "r_rows": 10, "r_total_time_ms": 0.7,
                "r_table_time_ms": 0.5, "r_other_time_ms": 0.1}}}"#,
        );
        let table = &node.children[0];
        assert_eq!(table.object.as_deref(), Some("t"));
        assert_eq!(
            table.actual,
            Some(Actual {
                rows: 10.0,
                loops: 1,
                total_ms: Some(0.7)
            })
        );
        assert_eq!(prop(table, "r_total_time_ms"), None);
        assert_eq!(prop(table, "r_table_time_ms"), Some("0.5"));

        // The real captures: a joined table after ANALYZE.
        let (_, text, _) = fixture!("mariadb114", "join", "analyze");
        let plan = parse_json(text, true);
        let c = plan.node(&[0, 0, 1]).unwrap();
        assert_eq!(c.operation, "eq_ref");
        assert_eq!(c.object.as_deref(), Some("c (PRIMARY)"));
        assert_eq!(c.est_rows, Some(1.0));
        assert_eq!(c.cost.map(|c| c.total), Some(0.108152));
        assert_eq!(
            c.actual,
            Some(Actual {
                rows: 1.0,
                loops: 120,
                total_ms: Some(0.056190509 + 0.008497687),
            })
        );
        assert_eq!(prop(c, "attached_condition"), Some("c.country = 'BR'"));
        assert_eq!(prop(c, "r_filtered"), Some("25"));
        assert_eq!(prop(c, "used_key_parts"), Some(r#"["id"]"#));
        assert_eq!(prop(c, "loops"), Some("120"));
        for consumed in [
            "table_name",
            "access_type",
            "key",
            "rows",
            "r_rows",
            "r_loops",
            "cost",
        ] {
            assert_eq!(prop(c, consumed), None, "{consumed}");
        }

        // The table an UPDATE writes (MariaDB 10.6 flags it).
        let (_, text, _) = fixture!("mariadb106", "update", "analyze");
        let plan = parse_json(text, true);
        let orders = plan.node(&[0, 0]).unwrap();
        assert_eq!(orders.operation, "Update (index)");
        assert_eq!(orders.object.as_deref(), Some("orders (PRIMARY)"));
        assert_eq!(
            orders.actual,
            Some(Actual {
                rows: 600.0,
                loops: 1,
                total_ms: Some(0.295),
            })
        );
        assert_eq!(prop(orders, "update"), None);
        assert_eq!(prop(orders, "key_length"), Some(""));
        assert_eq!(prop(orders, "r_filtered"), Some("5"));
        // A subquery table that never looped: `r_rows` is null.
        let customers = plan.node(&[0, 1, 0]).unwrap();
        assert_eq!(customers.operation, "unique_subquery");
        let actual = customers.actual.unwrap();
        assert_eq!((actual.rows, actual.loops), (0.0, 0));
        assert_eq!(actual.total_ms, Some(0.262 + 0.053));
        assert_eq!(prop(customers, "r_filtered"), Some("null"));
        assert!(!customers.misestimated());
    }

    #[test]
    fn execution_time() {
        let (_, text, _) = fixture!("mariadb114", "join", "analyze");
        let plan = parse_json(text, true);
        assert_eq!(plan.execution_ms, Some(0.244594899));
        // `query_optimization` is the planning time (MariaDB 11.x).
        assert_eq!(plan.planning_ms, Some(0.138852673));

        let (_, text, _) = fixture!("mariadb106", "join", "analyze");
        let plan = parse_json(text, true);
        assert_eq!(plan.execution_ms, Some(0.193));
        assert_eq!(plan.planning_ms, None);

        for (name, text, _) in [
            fixture!("mariadb106", "join", "estimate"),
            fixture!("mariadb114", "join", "estimate"),
        ] {
            let plan = parse_json(text, false);
            assert_eq!(plan.execution_ms, None, "{name}");
            assert_eq!(plan.planning_ms, None, "{name}");
        }

        // A UNION's top block has no time of its own.
        let (_, text, _) = fixture!("mariadb114", "union", "analyze");
        let plan = parse_json(text, true);
        assert_eq!(plan.execution_ms, None);
        assert_eq!(plan.planning_ms, Some(0.21795275));
    }

    #[test]
    fn measured_times() {
        let close = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-12);
        let (_, text, _) = fixture!("mariadb114", "cte", "analyze");
        let plan = parse_json(text, true);
        // A query block reports no rows: its numbers stay in the props.
        let block = &plan.roots[0];
        assert_eq!(block.actual, None);
        assert_eq!(prop(block, "r_total_time_ms"), Some("0.41231483"));
        assert_eq!(prop(block, "r_loops"), Some("1"));
        assert_eq!(prop(block, "select_id"), None);
        assert_eq!(
            block.cost,
            Some(Cost {
                startup: None,
                total: 1.066755858
            })
        );
        // A wrapper the server does not measure has no numbers.
        assert_eq!(plan.node(&[0, 0]).unwrap().actual, None);

        // A filesort's `r_total_time_ms` is its own time: the node's total
        // adds the measured nodes below it.
        let filesort = plan.node(&[0, 0, 0, 0]).unwrap();
        assert_eq!(filesort.operation, "Filesort");
        assert_eq!(prop(filesort, "sort_key"), Some("big.s desc"));
        assert_eq!(prop(filesort, "r_used_priority_queue"), Some("false"));
        assert_eq!(prop(filesort, "r_total_time_ms"), None);
        assert!(close(filesort.self_ms(), 0.03505285));
        let orders_ms = 0.075105669 + 0.116631165;
        let inner_sort_ms = 0.036833458 + orders_ms;
        let derived_ms = 0.012925287 + 0.060177088 + inner_sort_ms;
        assert!(close(
            filesort.actual.and_then(|a| a.total_ms),
            0.03505285 + derived_ms
        ));
        let derived = plan.node(&[0, 0, 0, 0, 0]).unwrap();
        assert_eq!(derived.object.as_deref(), Some("<derived2>"));
        assert!(close(derived.actual.and_then(|a| a.total_ms), derived_ms));
        assert!(close(derived.self_ms(), 0.012925287 + 0.060177088));
        let read = plan.node(&[0, 0, 0]).unwrap();
        assert!(close(read.self_ms(), 0.0));
        // The second block's sort read 600 rows into 200.
        let inner = plan.node(&[0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(inner.operation, "Query block #2");
        assert_eq!(prop(inner, "having_condition"), Some("s > 500"));
        assert!(close(inner.children[0].self_ms(), 0.036833458));
        // The slowest node is the full scan of `orders`, deep inside.
        assert_eq!(plan.hottest(), Some(vec![0; 10]));
        assert_eq!(
            plan.node(&[0; 10]).unwrap().object.as_deref(),
            Some("orders")
        );

        // A union result adds the measured nodes of its blocks.
        let (_, text, _) = fixture!("mariadb106", "union", "analyze");
        let plan = parse_json(text, true);
        let union = plan.node(&[0, 0]).unwrap();
        assert_eq!(prop(union, "access_type"), Some("ALL"));
        let actual = union.actual.unwrap();
        assert_eq!((actual.rows, actual.loops), (170.0, 1));
        assert!(close(actual.total_ms, 0.034 + 0.029 + 0.023 + 0.019));
        assert!(close(union.self_ms(), 0.0));
    }

    #[test]
    fn nested_loop_shapes() {
        // A one-table loop is not wrapped; 10.x's repeated `table` keys and
        // 11.x's `nested_loop` give the same tree.
        let one = root(
            r#"{"query_block": {"select_id": 1, "nested_loop": [
                {"table": {"table_name": "t", "access_type": "ALL"}}
            ]}}"#,
        );
        assert_eq!(outline(&[one]), "Query block #1\n  ALL [t]\n");
        let old = root(
            r#"{"query_block": {"select_id": 1,
                "table": {"table_name": "a", "access_type": "ALL"},
                "table": {"table_name": "b", "access_type": "ref", "key": "k"},
                "table": {"table_name": "c", "access_type": "eq_ref", "key": "PRIMARY"}
            }}"#,
        );
        let new = root(
            r#"{"query_block": {"select_id": 1, "nested_loop": [
                {"table": {"table_name": "a", "access_type": "ALL"}},
                {"table": {"table_name": "b", "access_type": "ref", "key": "k"}},
                {"table": {"table_name": "c", "access_type": "eq_ref", "key": "PRIMARY"}}
            ]}}"#,
        );
        let expected =
            "Query block #1\n  Nested loop\n    ALL [a]\n    ref [b (k)]\n    eq_ref [c (PRIMARY)]\n";
        assert_eq!(outline(&[old]), expected);
        assert_eq!(outline(&[new]), expected);
    }

    #[test]
    fn unknown_members() {
        let node = root(
            r#"{"query_block": {
                "select_id": 1,
                "outer_ref_condition": "x > 1",
                "frobnicate": {"mode": "fast",
                    "table": {"table_name": "t", "access_type": "ALL"}},
                "widgets": [
                    {"table": {"table_name": "u", "access_type": "ALL"}},
                    {"table": {"table_name": "v", "access_type": "ALL"}}
                ],
                "table": 3,
                "table": {"table_name": "w", "message": "No matching rows"},
                "flags": [1, 2]
            }}"#,
        );
        assert_eq!(
            outline(std::slice::from_ref(&node)),
            "Query block #1\n  frobnicate\n    ALL [t]\n  widgets\n    ALL [u]\n    ALL [v]\n  No matching rows [w]\n"
        );
        assert_eq!(keys(&node), ["outer_ref_condition", "table", "flags"]);
        assert_eq!(prop(&node, "table"), Some("3"));
        assert_eq!(prop(&node, "flags"), Some("[1,2]"));
        assert_eq!(prop(&node.children[0], "mode"), Some("fast"));
        assert_eq!(prop(&node.children[2], "message"), None);
        let bare = root(r#"{"query_block": {"table": {}}}"#);
        assert_eq!(outline(&[bare]), "Query block\n  Table\n");
    }

    #[test]
    fn malformed_json_is_unreadable() {
        for text in [
            "",
            "[]",
            "{}",
            r#"{"query_block": 3}"#,
            r#"{"query_block": []}"#,
            r#"{"other": {}}"#,
            r#"{"query_block": {"table": {}}"#,
        ] {
            let plan = parse_json(text, false);
            assert!(plan.roots.is_empty(), "{text:?}");
            assert_eq!(plan.notes, vec![PlanNote::Unreadable], "{text:?}");
        }
    }
}
