//! SQLite `EXPLAIN QUERY PLAN` converter.
//!
//! The driver sends one `id|parent|detail` line per row. A row whose `parent`
//! is the `id` of an earlier row is that row's child; any other row is a root.
//! `detail` is the whole operation; `SCAN x` and `SEARCH x USING …` name the
//! object `x`. SQLite reports neither costs nor row counts, and has no
//! ANALYZE.

use super::{Converted, PlanNode};

/// One plan row.
struct Row<'a> {
    id: i64,
    parent: i64,
    detail: &'a str,
}

/// Reads SQLite's plan rows. `None` when a line is not `id|parent|detail`.
pub(super) fn convert(text: &str) -> Option<Converted> {
    Some(Converted {
        roots: tree(&rows(text)?),
        planning_ms: None,
        execution_ms: None,
    })
}

/// The plan rows as the `sqlite3` shell draws them: `QUERY PLAN`, then one
/// line per row, `|--` before a row with a sibling below it and `` `-- ``
/// before the last one. Text that is not plan rows comes back unchanged.
pub fn sqlite_tree_text(raw: &str) -> String {
    fn draw(nodes: &[PlanNode], prefix: &str, out: &mut String) {
        for (i, node) in nodes.iter().enumerate() {
            let last = i + 1 == nodes.len();
            out.push('\n');
            out.push_str(prefix);
            out.push_str(if last { "`--" } else { "|--" });
            out.push_str(&node.operation);
            let below = format!("{prefix}{}", if last { "   " } else { "|  " });
            draw(&node.children, &below, out);
        }
    }
    let Some(rows) = rows(raw) else {
        return raw.to_owned();
    };
    let mut out = String::from("QUERY PLAN");
    draw(&tree(&rows), "", &mut out);
    out
}

/// The rows of the text, skipping blank lines. `None` when a line is not
/// `id|parent|detail` with integer ids (the detail may hold `|`).
fn rows(text: &str) -> Option<Vec<Row<'_>>> {
    text.lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut parts = line.splitn(3, '|');
            let id = parts.next()?.trim().parse().ok()?;
            let parent = parts.next()?.trim().parse().ok()?;
            let detail = parts.next()?;
            Some(Row { id, parent, detail })
        })
        .collect()
}

/// The rows as a forest: a row's parent is the latest earlier row whose id
/// is its `parent`; a row without one is a root. Rows keep their order.
fn tree(rows: &[Row]) -> Vec<PlanNode> {
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); rows.len()];
    let mut roots = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        match rows[..i].iter().rposition(|r| r.id == row.parent) {
            Some(parent) => children[parent].push(i),
            None => roots.push(i),
        }
    }
    fn build(i: usize, rows: &[Row], children: &[Vec<usize>]) -> PlanNode {
        let detail = rows[i].detail;
        PlanNode {
            operation: detail.to_owned(),
            object: object(detail),
            cost: None,
            est_rows: None,
            actual: None,
            props: Vec::new(),
            children: children[i]
                .iter()
                .map(|&c| build(c, rows, children))
                .collect(),
        }
    }
    roots
        .into_iter()
        .map(|i| build(i, rows, &children))
        .collect()
}

/// The table of `SCAN x …` and `SEARCH x …`; `None` for any other detail
/// and for `SCAN CONSTANT ROW` / `SCAN n CONSTANT ROWS` (no table).
fn object(detail: &str) -> Option<String> {
    let rest = detail
        .strip_prefix("SCAN ")
        .or_else(|| detail.strip_prefix("SEARCH "))?;
    if rest.ends_with("CONSTANT ROW") || rest.ends_with("CONSTANT ROWS") {
        return None;
    }
    rest.split_whitespace().next().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::sqlite_tree_text;
    use crate::plan::{parse, Plan, PlanFormat, PlanNode, PlanNote, RawPlan};

    fn parse_rows(text: &str, notes: Vec<PlanNote>) -> Plan {
        parse(RawPlan {
            format: PlanFormat::SqliteRows,
            text: text.into(),
            analyzed: false,
            notes,
        })
    }

    macro_rules! fixture {
        ($query:literal) => {
            include_str!(concat!(
                "../../tests/fixtures/plan/sqlite/",
                $query,
                ".estimate.txt"
            ))
        };
    }

    /// The tree as indented `detail [object]` lines.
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

    #[test]
    fn tree_by_parent() {
        let plan = parse_rows(
            "2|0|SCAN o\n5|0|SEARCH c USING INTEGER PRIMARY KEY (rowid=?)\n9|0|USE TEMP B-TREE FOR ORDER BY",
            Vec::new(),
        );
        assert!(plan.notes.is_empty(), "{:?}", plan.notes);
        assert!(!plan.analyzed);
        assert_eq!(plan.roots.len(), 3);
        let ops: Vec<&str> = plan.roots.iter().map(|n| n.operation.as_str()).collect();
        assert_eq!(
            ops,
            [
                "SCAN o",
                "SEARCH c USING INTEGER PRIMARY KEY (rowid=?)",
                "USE TEMP B-TREE FOR ORDER BY"
            ]
        );
        assert_eq!(plan.roots[0].object.as_deref(), Some("o"));
        assert_eq!(plan.roots[1].object.as_deref(), Some("c"));
        assert_eq!(plan.roots[2].object, None);
        for node in &plan.roots {
            assert!(node.children.is_empty());
            assert_eq!(node.cost, None);
            assert_eq!(node.est_rows, None);
            assert_eq!(node.actual, None);
            assert!(node.props.is_empty());
        }
        assert_eq!(plan.hottest(), None);

        // A row whose parent is another row's id is its child.
        let plan = parse_rows(fixture!("union"), Vec::new());
        assert_eq!(
            outline(&plan.roots),
            "MERGE (UNION)\n\
             \x20 LEFT\n\
             \x20   SCAN customers [customers]\n\
             \x20   USE TEMP B-TREE FOR ORDER BY\n\
             \x20 RIGHT\n\
             \x20   SEARCH orders USING INDEX orders_status_idx (status=?) [orders]\n\
             \x20   USE TEMP B-TREE FOR ORDER BY\n"
        );

        // A parent that is no earlier row's id makes a root.
        let plan = parse_rows("3|7|SCAN t\n4|0|SCAN u", Vec::new());
        assert_eq!(outline(&plan.roots), "SCAN t [t]\nSCAN u [u]\n");
    }

    #[test]
    fn parses_fixtures() {
        let cases = [
            (
                fixture!("join"),
                "SCAN c [c]\n\
                 SEARCH o USING INDEX orders_customer_idx (customer_id=?) [o]\n",
            ),
            (
                fixture!("aggregate_sort"),
                "SCAN c [c]\n\
                 SEARCH o USING INDEX orders_customer_idx (customer_id=?) [o]\n\
                 USE TEMP B-TREE FOR GROUP BY\n\
                 USE TEMP B-TREE FOR ORDER BY\n",
            ),
            (
                fixture!("subquery"),
                "SCAN c [c]\n\
                 CORRELATED SCALAR SUBQUERY 1\n\
                 \x20 SEARCH o USING INDEX orders_customer_idx (customer_id=?) [o]\n",
            ),
            (
                fixture!("cte"),
                "CO-ROUTINE big\n\
                 \x20 SCAN orders USING INDEX orders_customer_idx [orders]\n\
                 SCAN big [big]\n\
                 SEARCH c USING INDEX sqlite_autoindex_customers_1 (id=?) [c]\n\
                 USE TEMP B-TREE FOR ORDER BY\n",
            ),
            (
                fixture!("in_subquery"),
                "SEARCH orders USING INDEX orders_customer_idx (customer_id=?) [orders]\n\
                 LIST SUBQUERY 1\n\
                 \x20 SCAN customers [customers]\n",
            ),
            (
                fixture!("update"),
                "SEARCH orders USING INDEX orders_customer_idx (customer_id=?) [orders]\n\
                 LIST SUBQUERY 1\n\
                 \x20 SCAN customers [customers]\n",
            ),
        ];
        for (text, expected) in cases {
            let plan = parse_rows(text, Vec::new());
            assert!(plan.notes.is_empty(), "{text}");
            assert_eq!(plan.raw.text, text);
            assert_eq!(outline(&plan.roots), expected, "{text}");
        }
    }

    #[test]
    fn objects() {
        let object = |detail: &str| {
            let plan = parse_rows(&format!("1|0|{detail}"), Vec::new());
            plan.roots[0].object.clone()
        };
        assert_eq!(object("SCAN o").as_deref(), Some("o"));
        assert_eq!(
            object("SCAN c USING COVERING INDEX idx_c").as_deref(),
            Some("c")
        );
        assert_eq!(object("SEARCH t USING INDEX i (a=?)").as_deref(), Some("t"));
        assert_eq!(object("SCAN CONSTANT ROW"), None);
        assert_eq!(object("SCAN 3 CONSTANT ROWS"), None);
        assert_eq!(object("SCANNER x"), None);
        assert_eq!(object("SCAN"), None);
        assert_eq!(object("MATERIALIZE big"), None);
        // A detail may hold the separator.
        let plan = parse_rows("1|0|SEARCH t USING INDEX i (a=?) -- a|b", Vec::new());
        assert_eq!(
            plan.roots[0].operation,
            "SEARCH t USING INDEX i (a=?) -- a|b"
        );
    }

    #[test]
    fn tree_text_like_cli() {
        assert_eq!(
            sqlite_tree_text(fixture!("union")),
            "QUERY PLAN\n\
             `--MERGE (UNION)\n\
             \x20  |--LEFT\n\
             \x20  |  |--SCAN customers\n\
             \x20  |  `--USE TEMP B-TREE FOR ORDER BY\n\
             \x20  `--RIGHT\n\
             \x20     |--SEARCH orders USING INDEX orders_status_idx (status=?)\n\
             \x20     `--USE TEMP B-TREE FOR ORDER BY"
        );
        assert_eq!(
            sqlite_tree_text(fixture!("subquery")),
            "QUERY PLAN\n\
             |--SCAN c\n\
             `--CORRELATED SCALAR SUBQUERY 1\n\
             \x20  `--SEARCH o USING INDEX orders_customer_idx (customer_id=?)"
        );
        assert_eq!(
            sqlite_tree_text(fixture!("cte")),
            "QUERY PLAN\n\
             |--CO-ROUTINE big\n\
             |  `--SCAN orders USING INDEX orders_customer_idx\n\
             |--SCAN big\n\
             |--SEARCH c USING INDEX sqlite_autoindex_customers_1 (id=?)\n\
             `--USE TEMP B-TREE FOR ORDER BY"
        );
        // Text that is not plan rows is shown as it came.
        assert_eq!(sqlite_tree_text("not a plan"), "not a plan");
    }

    #[test]
    fn no_analyze_note() {
        let plan = parse_rows(fixture!("join"), vec![PlanNote::NoAnalyze]);
        assert!(!plan.analyzed);
        assert!(!plan.raw.analyzed);
        assert_eq!(plan.notes, vec![PlanNote::NoAnalyze]);
        assert_eq!(plan.roots.len(), 2);
    }

    #[test]
    fn unreadable_rows() {
        for text in [
            "SCAN t",
            "x|0|SCAN t",
            "1|y|SCAN t",
            "1|0",
            "1|0|SCAN t\nboom",
        ] {
            let plan = parse_rows(text, vec![PlanNote::NoAnalyze]);
            assert!(plan.roots.is_empty(), "{text:?}");
            assert_eq!(
                plan.notes,
                vec![PlanNote::NoAnalyze, PlanNote::Unreadable],
                "{text:?}"
            );
        }
        // No rows at all is an empty plan, not an unreadable one; blank
        // lines and a trailing newline are skipped.
        let plan = parse_rows("", Vec::new());
        assert!(plan.roots.is_empty());
        assert!(plan.notes.is_empty());
        let plan = parse_rows("1|0|SCAN t\r\n\n2|0|SCAN u\n", Vec::new());
        assert_eq!(outline(&plan.roots), "SCAN t [t]\nSCAN u [u]\n");
        assert_eq!(sqlite_tree_text(""), "QUERY PLAN");
    }
}
