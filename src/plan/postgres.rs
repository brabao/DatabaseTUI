//! PostgreSQL `EXPLAIN (FORMAT JSON)` converter.
//!
//! The text is `[{"Plan": {...}, "Planning Time": …, "Execution Time": …}]`,
//! one element per planned statement. Each node's `Plans` are its children;
//! the keys the tree models (operation, object, cost, rows, measured numbers)
//! are taken out and every other key goes to [`PlanNode::props`] in the
//! server's order.

use std::fmt;

use serde::de::{Deserializer, MapAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;

use super::{json_text, Actual, Converted, Cost, PlanNode};

/// One element of the top-level array.
#[derive(Deserialize)]
struct Statement {
    #[serde(rename = "Plan")]
    plan: RawNode,
    #[serde(rename = "Planning Time")]
    planning_time: Option<f64>,
    #[serde(rename = "Execution Time")]
    execution_time: Option<f64>,
}

/// A plan node with its keys in the server's order (`serde_json::Map` would
/// sort them, since the `preserve_order` feature is off).
struct RawNode {
    fields: Vec<(String, Value)>,
    plans: Vec<RawNode>,
}

impl<'de> Deserialize<'de> for RawNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NodeVisitor;

        impl<'de> Visitor<'de> for NodeVisitor {
            type Value = RawNode;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a PostgreSQL plan node")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<RawNode, A::Error> {
                let mut fields = Vec::new();
                let mut plans = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    if key == "Plans" {
                        plans = map.next_value()?;
                    } else {
                        fields.push((key, map.next_value()?));
                    }
                }
                Ok(RawNode { fields, plans })
            }
        }

        deserializer.deserialize_map(NodeVisitor)
    }
}

/// Reads PostgreSQL's JSON plan. `None` when the text is not one.
pub(super) fn convert(text: &str) -> Option<Converted> {
    let statements: Vec<Statement> = serde_json::from_str(text).ok()?;
    if statements.is_empty() {
        return None;
    }
    let mut roots = Vec::with_capacity(statements.len());
    let mut planning_ms = None;
    let mut execution_ms = None;
    for statement in statements {
        roots.push(node(statement.plan)?);
        planning_ms = add(planning_ms, statement.planning_time);
        execution_ms = add(execution_ms, statement.execution_time);
    }
    Some(Converted {
        roots,
        planning_ms,
        execution_ms,
    })
}

/// Sum of two optional times; `None` only when both are.
fn add(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

/// Keys turned into [`PlanNode`] fields, never shown in `props`.
/// `Parent Relationship` is consumed only when it names a subplan.
const CONSUMED: &[&str] = &[
    "Node Type",
    "Join Type",
    "Strategy",
    "Relation Name",
    "Alias",
    "Index Name",
    "Startup Cost",
    "Total Cost",
    "Plan Rows",
    "Actual Rows",
    "Actual Loops",
    "Actual Total Time",
];

/// Converts one node and its children. `None` without a `Node Type`.
fn node(raw: RawNode) -> Option<PlanNode> {
    let RawNode { fields, plans } = raw;
    let get = |key: &str| fields.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let text = |key: &str| get(key).and_then(Value::as_str);
    let number = |key: &str| get(key).and_then(Value::as_f64);

    let node_type = text("Node Type")?;
    // A ModifyTable is named by its operation (Update, Insert, ...), which
    // the server also reports under `Operation`.
    let modify_operation = if node_type == "ModifyTable" {
        text("Operation")
    } else {
        None
    };
    let modify = modify_operation.is_some();
    let mut operation = modify_operation.unwrap_or(node_type).to_owned();
    if let Some(join) = text("Join Type") {
        operation.push_str(&format!(" ({join})"));
    }
    if let Some(strategy) = text("Strategy") {
        operation.push_str(&format!(" ({strategy})"));
    }
    let subplan = text("Parent Relationship").filter(|r| matches!(*r, "SubPlan" | "InitPlan"));
    if let Some(relationship) = subplan {
        operation.push_str(&format!(" [{relationship}]"));
    }

    let object = object(text("Index Name"), text("Relation Name"), text("Alias"));
    let cost = number("Total Cost").map(|total| Cost {
        startup: number("Startup Cost"),
        total,
    });
    let est_rows = number("Plan Rows");
    let loops = get("Actual Loops").and_then(count);
    let actual = (loops.is_some() || get("Actual Rows").is_some()).then(|| {
        let loops = loops.unwrap_or(1);
        Actual {
            rows: number("Actual Rows").unwrap_or(0.0),
            loops,
            // `Actual Total Time` is per loop.
            total_ms: number("Actual Total Time").map(|t| t * loops as f64),
        }
    });

    let consumed = |key: &str| {
        CONSUMED.contains(&key)
            || (key == "Parent Relationship" && subplan.is_some())
            || (key == "Operation" && modify)
    };
    let props = fields
        .iter()
        .filter(|(k, _)| !consumed(k))
        .map(|(k, v)| (k.clone(), json_text(v)))
        .collect();
    let children = plans.into_iter().map(node).collect::<Option<Vec<_>>>()?;
    Some(PlanNode {
        operation,
        object,
        cost,
        est_rows,
        actual,
        props,
        children,
    })
}

/// A loop count: an integer, or a whole float some versions may print.
fn count(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f.round() as u64)
    })
}

/// `index on relation alias`, leaving out the missing parts; the alias only
/// when it differs from the relation.
fn object(index: Option<&str>, relation: Option<&str>, alias: Option<&str>) -> Option<String> {
    let alias = alias.filter(|a| Some(*a) != relation);
    let target = match (relation, alias) {
        (Some(r), Some(a)) => Some(format!("{r} {a}")),
        (Some(r), None) => Some(r.to_owned()),
        (None, Some(a)) => Some(a.to_owned()),
        (None, None) => None,
    };
    match (index, target) {
        (Some(i), Some(t)) => Some(format!("{i} on {t}")),
        (Some(i), None) => Some(i.to_owned()),
        (None, t) => t,
    }
}

#[cfg(test)]
mod tests {
    use crate::plan::{parse, Plan, PlanFormat, PlanNode, RawPlan};
    use serde_json::Value;

    fn parse_pg(text: &str, analyzed: bool) -> Plan {
        parse(RawPlan {
            format: PlanFormat::PostgresJson,
            text: text.into(),
            analyzed,
            notes: Vec::new(),
        })
    }

    fn single(node_json: &str) -> PlanNode {
        let plan = parse_pg(&format!(r#"[{{"Plan": {node_json}}}]"#), false);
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

    macro_rules! both_modes {
        ($server:literal, $query:literal, $op:literal) => {
            [
                (fixture!($server, $query, "estimate"), $op),
                (fixture!($server, $query, "analyze"), $op),
            ]
        };
    }

    /// Checks `node` against its JSON source, recursively: measured numbers,
    /// total time = per-loop time × loops, and the same children.
    fn check_against_json(name: &str, node: &PlanNode, json: &Value, analyzed: bool) {
        let loops = json.get("Actual Loops").and_then(Value::as_u64);
        let per_loop = json.get("Actual Total Time").and_then(Value::as_f64);
        if analyzed {
            let actual = node
                .actual
                .unwrap_or_else(|| panic!("{name}: {} has no actual", node.operation));
            let loops = loops.unwrap_or_else(|| panic!("{name}: no Actual Loops"));
            assert_eq!(actual.loops, loops, "{name}");
            assert_eq!(
                Some(actual.rows),
                json.get("Actual Rows").and_then(Value::as_f64),
                "{name}"
            );
            assert_eq!(
                actual.total_ms,
                per_loop.map(|t| t * loops as f64),
                "{name}"
            );
        } else {
            assert_eq!(node.actual, None, "{name}");
        }
        assert_eq!(
            node.cost.map(|c| c.total),
            json.get("Total Cost").and_then(Value::as_f64),
            "{name}"
        );
        assert_eq!(
            node.est_rows,
            json.get("Plan Rows").and_then(Value::as_f64),
            "{name}"
        );
        assert!(prop(node, "Plans").is_none(), "{name}");
        let kids = json
            .get("Plans")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            node.children.len(),
            kids.len(),
            "{name}: {}",
            node.operation
        );
        for (child, kid) in node.children.iter().zip(&kids) {
            check_against_json(name, child, kid, analyzed);
        }
    }

    #[test]
    fn parses_matrix_fixtures() {
        let cases = [
            both_modes!("pg13", "join", "Hash Join (Inner)"),
            both_modes!("pg13", "aggregate_sort", "Sort"),
            both_modes!("pg13", "subquery", "Seq Scan"),
            both_modes!("pg13", "cte", "Sort"),
            both_modes!("pg13", "union", "Aggregate (Hashed)"),
            both_modes!("pg13", "in_subquery", "Hash Join (Inner)"),
            both_modes!("pg13", "update", "Update"),
            both_modes!("pg18", "join", "Hash Join (Inner)"),
            both_modes!("pg18", "aggregate_sort", "Sort"),
            both_modes!("pg18", "subquery", "Seq Scan"),
            both_modes!("pg18", "cte", "Sort"),
            both_modes!("pg18", "union", "Aggregate (Hashed)"),
            both_modes!("pg18", "in_subquery", "Hash Join (Inner)"),
            both_modes!("pg18", "update", "Update"),
        ];
        for ((name, text, analyzed), op) in cases.into_iter().flatten() {
            let plan = parse_pg(text, analyzed);
            assert!(plan.notes.is_empty(), "{name}: {:?}", plan.notes);
            assert_eq!(plan.roots.len(), 1, "{name}");
            assert_eq!(plan.analyzed, analyzed, "{name}");
            assert_eq!(plan.roots[0].operation, op, "{name}");
            assert_eq!(plan.raw.text, text, "{name}");

            let json: Value = serde_json::from_str(text).unwrap();
            let top = &json[0];
            assert_eq!(
                plan.planning_ms,
                top.get("Planning Time").and_then(Value::as_f64),
                "{name}"
            );
            assert_eq!(
                plan.execution_ms,
                top.get("Execution Time").and_then(Value::as_f64),
                "{name}"
            );
            assert_eq!(plan.execution_ms.is_some(), analyzed, "{name}");
            check_against_json(name, &plan.roots[0], &top["Plan"], analyzed);
            assert!(plan.hottest().is_some(), "{name}");
        }
    }

    #[test]
    fn modify_table_uses_operation() {
        let (_, text, _) = fixture!("pg13", "update", "estimate");
        let plan = parse_pg(text, false);
        let root = &plan.roots[0];
        // The operation replaces "ModifyTable", as text EXPLAIN shows it.
        assert_eq!(root.operation, "Update");
        assert_eq!(root.object.as_deref(), Some("orders"));
        assert_eq!(prop(root, "Operation"), None);
        assert_eq!(prop(root, "Node Type"), None);
        assert_eq!(prop(root, "Parallel Aware"), Some("false"));
        // Other nodes keep their own names.
        assert_eq!(root.children[0].operation, "Hash Join (Inner)");
    }

    #[test]
    fn fixture_details() {
        let (_, text, _) = fixture!("pg18", "join", "analyze");
        let plan = parse_pg(text, true);
        let root = &plan.roots[0];
        assert_eq!(root.object, None);
        assert_eq!(prop(root, "Hash Cond"), Some("(o.customer_id = c.id)"));
        assert_eq!(prop(root, "Inner Unique"), Some("true"));
        assert_eq!(prop(root, "Join Type"), None);
        let heap = &root.children[0];
        assert_eq!(heap.operation, "Bitmap Heap Scan");
        assert_eq!(heap.object.as_deref(), Some("orders o"));
        assert_eq!(prop(heap, "Parent Relationship"), Some("Outer"));
        assert_eq!(
            heap.children[0].object.as_deref(),
            Some("orders_status_idx")
        );
        assert_eq!(root.children[1].object, None);
        assert_eq!(
            root.children[1].children[0].object.as_deref(),
            Some("customers c")
        );

        // A subquery scan has only an alias.
        let (_, text, _) = fixture!("pg18", "cte", "estimate");
        let plan = parse_pg(text, false);
        let sub = plan.node(&[0, 0, 1, 0]).unwrap();
        assert_eq!(sub.operation, "Subquery Scan");
        assert_eq!(sub.object.as_deref(), Some("big"));
        // The alias is left out when it equals the relation.
        assert_eq!(
            plan.node(&[0, 0, 1, 0, 0, 0]).unwrap().object.as_deref(),
            Some("orders")
        );

        // Fractional actual rows (PostgreSQL 18) and per-loop times.
        let (_, text, _) = fixture!("pg18", "subquery", "analyze");
        let plan = parse_pg(text, true);
        let agg = plan.node(&[0, 0]).unwrap();
        let actual = agg.actual.unwrap();
        assert_eq!(actual.loops, 200);
        assert_eq!(actual.rows, 1.0);
        assert_eq!(actual.total_ms, Some(0.003 * 200.0));
    }

    #[test]
    fn object_and_props() {
        let node = single(
            r#"{
                "Node Type": "Index Scan",
                "Parent Relationship": "Outer",
                "Scan Direction": "Forward",
                "Index Name": "idx_name",
                "Relation Name": "orders",
                "Alias": "o",
                "Startup Cost": 0.28,
                "Total Cost": 8.30,
                "Plan Rows": 1,
                "Plan Width": 15,
                "Index Cond": "(id = 42)",
                "Filter": "(status = 'open')",
                "Plans": []
            }"#,
        );
        assert_eq!(node.operation, "Index Scan");
        assert_eq!(node.object.as_deref(), Some("idx_name on orders o"));
        let cost = node.cost.unwrap();
        assert_eq!(cost.startup, Some(0.28));
        assert_eq!(cost.total, 8.30);
        assert_eq!(node.est_rows, Some(1.0));
        assert_eq!(node.actual, None);
        assert_eq!(prop(&node, "Index Cond"), Some("(id = 42)"));
        assert_eq!(prop(&node, "Filter"), Some("(status = 'open')"));
        assert_eq!(prop(&node, "Plans"), None);
        for consumed in [
            "Node Type",
            "Index Name",
            "Relation Name",
            "Alias",
            "Startup Cost",
            "Total Cost",
            "Plan Rows",
        ] {
            assert_eq!(prop(&node, consumed), None, "{consumed}");
        }
        // The database's key order is kept.
        let keys: Vec<&str> = node.props.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "Parent Relationship",
                "Scan Direction",
                "Plan Width",
                "Index Cond",
                "Filter"
            ]
        );

        // Index and relation without alias; alias equal to the relation.
        let node = single(
            r#"{"Node Type": "Index Scan", "Index Name": "i", "Relation Name": "t", "Alias": "t"}"#,
        );
        assert_eq!(node.object.as_deref(), Some("i on t"));
        let node = single(r#"{"Node Type": "Index Only Scan", "Index Name": "i", "Alias": "x"}"#);
        assert_eq!(node.object.as_deref(), Some("i on x"));
        let node = single(r#"{"Node Type": "Result"}"#);
        assert_eq!(node.object, None);
        assert_eq!(node.cost, None);
    }

    #[test]
    fn extra_keys_go_to_props() {
        let node = single(
            r#"{
                "Node Type": "Sort",
                "Some Future Key": "text value",
                "Sort Key": ["c.name", "o.id DESC"],
                "Workers": [{"Worker Number": 0, "Actual Rows": 10}],
                "Presorted": false,
                "Peak Memory Usage": 25,
                "Ratio": 0.50,
                "Nothing": null
            }"#,
        );
        assert_eq!(prop(&node, "Some Future Key"), Some("text value"));
        assert_eq!(prop(&node, "Sort Key"), Some(r#"["c.name","o.id DESC"]"#));
        let workers = prop(&node, "Workers").unwrap();
        let back: serde_json::Value = serde_json::from_str(workers).unwrap();
        assert_eq!(
            back,
            serde_json::json!([{"Worker Number": 0, "Actual Rows": 10}])
        );
        assert!(!workers.contains('\n'));
        assert_eq!(prop(&node, "Presorted"), Some("false"));
        assert_eq!(prop(&node, "Peak Memory Usage"), Some("25"));
        assert_eq!(prop(&node, "Ratio"), Some("0.5"));
        assert_eq!(prop(&node, "Nothing"), Some("null"));
    }

    #[test]
    fn subplans_and_initplans() {
        let node = single(
            r#"{
                "Node Type": "Result",
                "Plans": [
                    {"Node Type": "Seq Scan", "Parent Relationship": "SubPlan",
                     "Subplan Name": "SubPlan 1", "Relation Name": "t", "Alias": "t"},
                    {"Node Type": "Aggregate", "Strategy": "Plain",
                     "Parent Relationship": "InitPlan", "Subplan Name": "InitPlan 1"},
                    {"Node Type": "Nested Loop", "Join Type": "Left",
                     "Parent Relationship": "Outer"}
                ]
            }"#,
        );
        let ops: Vec<&str> = node.children.iter().map(|n| n.operation.as_str()).collect();
        assert_eq!(
            ops,
            [
                "Seq Scan [SubPlan]",
                "Aggregate (Plain) [InitPlan]",
                "Nested Loop (Left)"
            ]
        );
        assert_eq!(prop(&node.children[0], "Subplan Name"), Some("SubPlan 1"));
        assert_eq!(prop(&node.children[0], "Parent Relationship"), None);
        assert_eq!(
            prop(&node.children[2], "Parent Relationship"),
            Some("Outer")
        );

        // The real capture: a correlated subquery.
        let (_, text, _) = fixture!("pg13", "subquery", "estimate");
        let plan = parse_pg(text, false);
        assert_eq!(
            plan.node(&[0, 0]).unwrap().operation,
            "Aggregate (Plain) [SubPlan]"
        );
    }

    #[test]
    fn malformed_json_is_unreadable() {
        for text in [
            "",
            "[]",
            "{}",
            r#"[{"Plan": {}}]"#,
            r#"[{"Plan": {"Node Type": 3}}]"#,
            r#"[{"Plan": {"Node Type": "Sort", "Plans": {}}}]"#,
            r#"[{"Plan": {"Node Type": "Sort"}}"#,
        ] {
            let plan = parse_pg(text, false);
            assert!(plan.roots.is_empty(), "{text:?}");
            assert_eq!(
                plan.notes,
                vec![crate::plan::PlanNote::Unreadable],
                "{text:?}"
            );
        }
    }
}
