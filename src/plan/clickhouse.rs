//! ClickHouse `EXPLAIN json = 1` converter.
//!
//! The server answers a JSON array with one `Plan` object per plan of the
//! query: a step's `Node Type`, the `Description` it has (what it reads, or
//! what it does), the `Header` it outputs, the `Indexes` that pruned parts
//! and granules of a `ReadFromMergeTree`, and its children under `Plans`.
//! ClickHouse reports no costs and no row estimates, and no measured
//! numbers are read (the ANALYZE of the servers this was written against
//! has no JSON form).

use serde_json::Value as Json;

use super::{Converted, PlanNode};

/// Reads the plans. `None` when the text is not such an array.
pub(super) fn convert(text: &str) -> Option<Converted> {
    let plans: Vec<Json> = serde_json::from_str(text).ok()?;
    let roots = plans
        .iter()
        .map(|plan| node(plan.get("Plan")?))
        .collect::<Option<Vec<_>>>()?;
    (!roots.is_empty()).then_some(Converted {
        roots,
        planning_ms: None,
        execution_ms: None,
    })
}

/// One step of a plan.
fn node(plan: &Json) -> Option<PlanNode> {
    let operation = text(plan, "Node Type")?;
    let description = plan.get("Description").and_then(Json::as_str);
    let mut props = Vec::new();
    // A step that reads names what it reads; the others, what they do.
    let object = match description {
        Some(d) if operation.starts_with("ReadFrom") => Some(d.to_owned()),
        other => {
            if let Some(d) = other {
                props.push(("Description".to_owned(), d.to_owned()));
            }
            None
        }
    };
    if let Some(header) = plan.get("Header").and_then(Json::as_array) {
        let columns: Vec<String> = header
            .iter()
            .map(|c| match text(c, "Type") {
                Some(t) => format!("{} {t}", text(c, "Name").unwrap_or_default()),
                None => text(c, "Name").unwrap_or_default(),
            })
            .collect();
        props.push(("Output".to_owned(), columns.join(", ")));
    }
    for idx in plan
        .get("Indexes")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        props.push(index(idx));
    }
    let children = plan
        .get("Plans")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .map(node)
        .collect::<Option<Vec<_>>>()?;
    Some(PlanNode {
        operation,
        object,
        cost: None,
        est_rows: None,
        actual: None,
        props,
        children,
    })
}

/// An index that pruned: its name, and its keys, condition and what it
/// left of the parts and the granules, as the server reports them (23.8:
/// `Initial`/`Selected` counts; newer servers: `Parts` and `Granules` as
/// `selected/initial`).
fn index(value: &Json) -> (String, String) {
    let kind = text(value, "Type").unwrap_or_else(|| "Index".to_owned());
    let name = text(value, "Name").map_or(kind.clone(), |n| format!("{kind} {n}"));
    let mut said = Vec::new();
    if let Some(keys) = value.get("Keys").and_then(Json::as_array) {
        let keys: Vec<String> = keys.iter().filter_map(text_of).collect();
        said.push(format!("keys: {}", keys.join(", ")));
    }
    if let Some(condition) = text(value, "Condition") {
        said.push(format!("condition: {condition}"));
    }
    for (what, selected, initial) in [
        ("parts", "Selected Parts", "Initial Parts"),
        ("granules", "Selected Granules", "Initial Granules"),
    ] {
        if let (Some(s), Some(i)) = (text(value, selected), text(value, initial)) {
            said.push(format!("{what}: {s}/{i}"));
        }
    }
    for (what, key) in [("parts", "Parts"), ("granules", "Granules")] {
        if let Some(v) = text(value, key) {
            said.push(format!("{what}: {v}"));
        }
    }
    if let Some(description) = text(value, "Description") {
        said.push(description);
    }
    (name, said.join(" · "))
}

/// A JSON value as text: strings as they are, numbers and booleans as
/// written; `None` for everything else (and for `null`).
fn text(value: &Json, key: &str) -> Option<String> {
    text_of(value.get(key)?)
}

fn text_of(value: &Json) -> Option<String> {
    match value {
        Json::String(s) => Some(s.clone()),
        Json::Number(n) => Some(n.to_string()),
        Json::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{parse, PlanFormat, RawPlan};
    use super::*;

    const AGGREGATE: &str =
        include_str!("../../tests/fixtures/plan/clickhouse/aggregate.23.8.json");
    const SELECT: &str = include_str!("../../tests/fixtures/plan/clickhouse/select.23.8.json");
    const NUMBERS: &str = include_str!("../../tests/fixtures/plan/clickhouse/numbers.23.8.json");
    const UNION: &str = include_str!("../../tests/fixtures/plan/clickhouse/union.25.3.json");
    const JOIN: &str = include_str!("../../tests/fixtures/plan/clickhouse/join.25.3.json");

    fn plan(text: &str) -> super::super::Plan {
        parse(RawPlan {
            format: PlanFormat::ClickhouseJson,
            text: text.to_owned(),
            analyzed: false,
            notes: Vec::new(),
        })
    }

    /// The steps of the tree, in order.
    fn steps(nodes: &[PlanNode], out: &mut Vec<String>) {
        for n in nodes {
            out.push(n.operation.clone());
            steps(&n.children, out);
        }
    }

    #[test]
    fn an_aggregate_over_a_merge_tree_table() {
        let plan = plan(AGGREGATE);
        assert_eq!(plan.roots.len(), 1);
        assert!(!plan.analyzed);
        assert!(plan.notes.is_empty());
        let mut got = Vec::new();
        steps(&plan.roots, &mut got);
        assert_eq!(
            got,
            vec![
                "Expression",
                "Aggregating",
                "Expression",
                "ReadFromMergeTree"
            ]
        );
        let root = &plan.roots[0];
        assert_eq!(root.object, None);
        assert_eq!(
            root.props,
            vec![
                (
                    "Description".to_owned(),
                    "(Projection + Before ORDER BY)".to_owned()
                ),
                (
                    "Output".to_owned(),
                    "item_id String, sum(price) UInt64".to_owned()
                ),
            ]
        );
        let read = &root.children[0].children[0].children[0];
        assert_eq!(
            read.object.as_deref(),
            Some("default.yeti_202606_adhoc_monthly_shop_price")
        );
        assert_eq!(
            read.props,
            vec![
                ("Output".to_owned(), "item_id String, price UInt32".to_owned()),
                (
                    "MinMax".to_owned(),
                    "keys: date · condition: (date in [20454, +Inf)) · parts: 1/1 · granules: 1/1".to_owned()
                ),
                (
                    "Partition".to_owned(),
                    "keys: toYYYYMM(date) · condition: (toYYYYMM(date) in [202601, +Inf)) · parts: 1/1 · granules: 1/1".to_owned()
                ),
                (
                    "PrimaryKey".to_owned(),
                    "keys: item_id, date · condition: and((item_id in ['x', 'x']), (date in [20454, +Inf))) · parts: 0/1 · granules: 0/1".to_owned()
                ),
            ]
        );
        // Nothing is estimated or measured on ClickHouse.
        assert!(root.cost.is_none() && root.est_rows.is_none() && root.actual.is_none());
    }

    #[test]
    fn a_select_with_its_limit_and_sorting() {
        let plan = plan(SELECT);
        let mut got = Vec::new();
        steps(&plan.roots, &mut got);
        assert_eq!(
            got,
            vec![
                "Expression",
                "Limit",
                "Sorting",
                "Expression",
                "ReadFromMergeTree"
            ]
        );
        let limit = &plan.roots[0].children[0];
        assert_eq!(limit.object, None);
        assert_eq!(
            limit.props[0],
            (
                "Description".to_owned(),
                "preliminary LIMIT (without OFFSET)".to_owned()
            )
        );
    }

    #[test]
    fn a_union_and_a_join() {
        let union = plan(UNION);
        assert_eq!(union.roots[0].operation, "Union");
        assert_eq!(union.roots[0].children.len(), 2);
        assert_eq!(
            union.roots[0].children[1].children[0].object.as_deref(),
            Some("SystemOne")
        );
        let join = plan(JOIN);
        let mut got = Vec::new();
        steps(&join.roots, &mut got);
        assert_eq!(
            got,
            vec![
                "Expression",
                "Sorting",
                "Expression",
                "Expression",
                "Join",
                "Expression",
                "ReadFromSystemNumbers",
                "Expression",
                "ReadFromSystemNumbers"
            ]
        );
    }

    #[test]
    fn a_plan_over_numbers_has_no_indexes() {
        let plan = plan(NUMBERS);
        let read = leaf(&plan.roots[0]);
        assert_eq!(read.operation, "ReadFromStorage");
        assert_eq!(read.object.as_deref(), Some("SystemNumbers"));
        // A system table: nothing pruned, so no index, only its output.
        assert!(
            read.props.iter().all(|(k, _)| k == "Output"),
            "{:?}",
            read.props
        );
    }

    /// The first leaf of a plan.
    fn leaf(node: &PlanNode) -> &PlanNode {
        node.children.first().map_or(node, leaf)
    }

    #[test]
    fn newer_servers_report_parts_as_one_string() {
        let text = r#"[{"Plan": {"Node Type": "ReadFromMergeTree", "Description": "t", "Indexes": [
            {"Type": "PrimaryKey", "Keys": ["x", "y"], "Condition": "x > 1", "Parts": "2/3", "Granules": "6/10", "Search Algorithm": "generic exclusion search"},
            {"Type": "Skip", "Name": "t_minmax", "Description": "minmax GRANULARITY 2", "Parts": "1/2", "Granules": "2/6"}
        ], "Plans": []}}]"#;
        let plan = plan(text);
        let read = &plan.roots[0];
        assert_eq!(
            read.props,
            vec![
                (
                    "PrimaryKey".to_owned(),
                    "keys: x, y · condition: x > 1 · parts: 2/3 · granules: 6/10".to_owned()
                ),
                (
                    "Skip t_minmax".to_owned(),
                    "parts: 1/2 · granules: 2/6 · minmax GRANULARITY 2".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn what_is_not_a_plan_stays_raw_text() {
        for text in [
            "",
            "not json",
            "{}",
            "[]",
            r#"[{"Plan": {}}]"#,
            r#"[{"Explain": 1}]"#,
        ] {
            let plan = plan(text);
            assert!(plan.roots.is_empty(), "{text}");
            assert!(
                plan.notes.contains(&super::super::PlanNote::Unreadable),
                "{text}"
            );
            assert_eq!(plan.raw.text, text);
        }
    }

    #[test]
    fn numbers_and_booleans_of_the_server_are_text() {
        let value = serde_json::json!({"a": "x", "b": 2, "c": true, "d": null, "e": [1]});
        assert_eq!(text(&value, "a").as_deref(), Some("x"));
        assert_eq!(text(&value, "b").as_deref(), Some("2"));
        assert_eq!(text(&value, "c").as_deref(), Some("true"));
        assert_eq!(text(&value, "d"), None);
        assert_eq!(text(&value, "e"), None);
        assert_eq!(text(&value, "missing"), None);
    }
}
