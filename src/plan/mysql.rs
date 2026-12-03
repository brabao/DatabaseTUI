//! MySQL `EXPLAIN FORMAT=TREE` / `EXPLAIN ANALYZE` converter.
//!
//! The text has one line per node, `-> operation  (cost=… rows=…)`, indented
//! four spaces per level; `EXPLAIN ANALYZE` appends `(actual time=a..b rows=r
//! loops=l)` or `(never executed)`. A line without `-> ` continues the node
//! above (a long operation, such as a string literal with a line break).
//!
//! The numbers are taken from the end of the line; what is left is the
//! operation. The known access shapes (`Table scan on o`, `Index lookup on c
//! using PRIMARY (id=o.customer_id)`, …) are split into the operation, the
//! object (`c (PRIMARY)`) and a `condition` prop; `Filter: …` keeps its
//! condition in the same prop. Any other operation stays whole, as a node
//! without an object.

use super::{Actual, Converted, Cost, PlanNode};

/// The marker that starts a node line, after its indentation.
const ARROW: &str = "-> ";

/// What `EXPLAIN ANALYZE` prints, in parentheses, for a node that never ran.
const NEVER_EXECUTED: &str = "never executed";

/// The key of the condition in [`PlanNode::props`].
const CONDITION: &str = "condition";

/// Operations followed by `on <table> [using <index>] [condition]`. Any
/// `Covering index … on` is recognized as well (see [`access`]).
const ACCESS: &[&str] = &[
    "Table scan",
    "Index scan",
    "Index lookup",
    "Index range scan",
    "Single-row index lookup",
    "Full-text index search",
];

/// One logical line of the text: a node line plus its continuation lines.
struct Line {
    /// Columns before the `->`.
    indent: usize,
    /// The text after the `-> `, continuation lines joined with a space.
    text: String,
}

/// Reads MySQL's tree text. `None` when the text is not one: no node line,
/// or text before the first one.
pub(super) fn convert(text: &str) -> Option<Converted> {
    let mut lines: Vec<Line> = Vec::new();
    for raw in text.lines() {
        let body = raw.trim_start();
        if body.is_empty() {
            continue;
        }
        if let Some(rest) = body.strip_prefix(ARROW) {
            lines.push(Line {
                indent: raw.len() - body.len(),
                text: rest.trim_end().to_owned(),
            });
        } else {
            let last = lines.last_mut()?;
            last.text.push(' ');
            last.text.push_str(body.trim_end());
        }
    }
    if lines.is_empty() {
        return None;
    }

    // Open nodes from the root down, each with its indentation. A line closes
    // every open node at its indentation or deeper, attaching each to its
    // parent, and then opens its own node.
    let mut roots = Vec::new();
    let mut open: Vec<(usize, PlanNode)> = Vec::new();
    for line in lines {
        while open
            .last()
            .is_some_and(|(indent, _)| *indent >= line.indent)
        {
            close(&mut open, &mut roots);
        }
        open.push((line.indent, node(&line.text)));
    }
    while !open.is_empty() {
        close(&mut open, &mut roots);
    }
    Some(Converted {
        roots,
        planning_ms: None,
        execution_ms: None,
    })
}

/// Closes the innermost open node, attaching it to its parent (or to the
/// roots).
fn close(open: &mut Vec<(usize, PlanNode)>, roots: &mut Vec<PlanNode>) {
    if let Some((_, node)) = open.pop() {
        match open.last_mut() {
            Some((_, parent)) => parent.children.push(node),
            None => roots.push(node),
        }
    }
}

/// One node from its line, without the `-> `.
fn node(text: &str) -> PlanNode {
    let mut rest = text.trim_end();
    let mut actual = None;
    if let Some((before, _)) =
        group(rest, NEVER_EXECUTED).filter(|(_, inner)| *inner == NEVER_EXECUTED)
    {
        rest = before;
        actual = Some(Actual {
            rows: 0.0,
            loops: 0,
            total_ms: None,
        });
    } else if let Some((before, measured)) =
        group(rest, "actual ").and_then(|(before, inner)| Some((before, measured(inner)?)))
    {
        rest = before;
        actual = Some(measured);
    }
    let mut cost = None;
    let mut est_rows = None;
    if let Some((before, (c, rows))) =
        group(rest, "cost=").and_then(|(before, inner)| Some((before, estimate(inner)?)))
    {
        rest = before;
        cost = Some(c);
        est_rows = rows;
    }

    let (operation, object, condition) = match access(rest) {
        Some(parts) => parts,
        None => match rest.strip_prefix("Filter: ") {
            Some(condition) => ("Filter".to_owned(), None, Some(condition.trim())),
            None => (rest.to_owned(), None, None),
        },
    };
    let props = condition
        .filter(|c| !c.is_empty())
        .map(|c| (CONDITION.to_owned(), c.to_owned()))
        .into_iter()
        .collect();
    PlanNode {
        operation,
        object,
        cost,
        est_rows,
        actual,
        props,
        children: Vec::new(),
    }
}

/// The parenthesized group that ends `text` and starts with `prefix`:
/// the text before it (trimmed) and its contents. `None` when `text` does
/// not end with such a group, or the group holds parentheses of its own.
fn group<'a>(text: &'a str, prefix: &str) -> Option<(&'a str, &'a str)> {
    let body = text.strip_suffix(')')?;
    let start = body.rfind('(')?;
    let inner = &body[start + 1..];
    if !inner.starts_with(prefix) || inner.contains(')') {
        return None;
    }
    let before = &text[..start];
    // The group is separated from the operation by spaces, unless it is the
    // whole line.
    if !before.is_empty() && !before.ends_with(' ') {
        return None;
    }
    Some((before.trim_end(), inner))
}

/// `key=value` pairs separated by spaces. `None` when a word has no `=`.
fn pairs(inner: &str) -> Option<Vec<(&str, &str)>> {
    inner
        .split_whitespace()
        .map(|w| w.split_once('='))
        .collect()
}

/// `cost=X rows=Y` or `cost=A..B rows=Y`: the cost and the estimated rows.
/// `None` when a number does not parse or the cost is missing.
fn estimate(inner: &str) -> Option<(Cost, Option<f64>)> {
    let mut cost = None;
    let mut rows = None;
    for (key, value) in pairs(inner)? {
        match key {
            "cost" => {
                cost = Some(match value.split_once("..") {
                    Some((startup, total)) => Cost {
                        startup: Some(startup.parse().ok()?),
                        total: total.parse().ok()?,
                    },
                    None => Cost {
                        startup: None,
                        total: value.parse().ok()?,
                    },
                });
            }
            "rows" => rows = Some(value.parse().ok()?),
            // A key a newer server may add.
            _ => {}
        }
    }
    Some((cost?, rows))
}

/// `actual time=a..b rows=r loops=l`: measured numbers, with the total time
/// = time of the last row (per loop) × loops. The time is optional; rows and
/// loops are not.
fn measured(inner: &str) -> Option<Actual> {
    let inner = inner.strip_prefix("actual ")?;
    let mut total_per_loop = None;
    let mut rows = None;
    let mut loops = None;
    for (key, value) in pairs(inner)? {
        match key {
            "time" => {
                let (_, last) = value.split_once("..")?;
                total_per_loop = Some(last.parse::<f64>().ok()?);
            }
            "rows" => rows = Some(value.parse().ok()?),
            "loops" => loops = Some(count(value)?),
            _ => {}
        }
    }
    let loops = loops?;
    Some(Actual {
        rows: rows?,
        loops,
        total_ms: total_per_loop.map(|t| t * loops as f64),
    })
}

/// A loop count: an integer, or a whole number some versions may print as a
/// float.
fn count(value: &str) -> Option<u64> {
    value.parse().ok().or_else(|| {
        value
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f.round() as u64)
    })
}

/// Splits a known access shape, `<operation> on <table> [using <index>]
/// [over] [condition]`, into the operation, the object (`table (index)`) and
/// the condition. `None` for any other operation.
fn access(text: &str) -> Option<(String, Option<String>, Option<&str>)> {
    let (operation, target) = ACCESS
        .iter()
        .find_map(|op| Some((*op, text.strip_prefix(op)?.strip_prefix(" on ")?)))
        .or_else(|| {
            text.starts_with("Covering index ")
                .then(|| text.split_once(" on "))
                .flatten()
        })?;

    // `<temporary>` and `<union temporary>` are one name.
    let table_end = if target.starts_with('<') {
        target.find('>')? + 1
    } else {
        target.find(char::is_whitespace).unwrap_or(target.len())
    };
    let (table, mut rest) = target.split_at(table_end);
    if table.is_empty() {
        return None;
    }
    let mut object = table.to_owned();
    if let Some(after) = rest.trim_start().strip_prefix("using ") {
        let index_end = after
            .find(|c: char| c.is_whitespace() || c == ',')
            .unwrap_or(after.len());
        let (index, after) = after.split_at(index_end);
        object.push_str(&format!(" ({index})"));
        rest = after;
    }
    let rest = rest.trim_start_matches([' ', ',']);
    let condition = rest.strip_prefix("over ").unwrap_or(rest).trim();
    Some((
        operation.to_owned(),
        Some(object),
        (!condition.is_empty()).then_some(condition),
    ))
}

#[cfg(test)]
mod tests {
    use crate::plan::{parse, Actual, Cost, Plan, PlanFormat, PlanNode, PlanNote, RawPlan};

    fn parse_tree(text: &str, analyzed: bool) -> Plan {
        parse(RawPlan {
            format: PlanFormat::MysqlTree,
            text: text.into(),
            analyzed,
            notes: Vec::new(),
        })
    }

    /// The single root of a plan that must be readable.
    fn root(text: &str) -> PlanNode {
        let plan = parse_tree(text, false);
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
                    ".txt"
                )),
                $mode == "analyze",
            )
        };
    }

    /// Both captures of a query, with the root operation and the node count.
    macro_rules! both_modes {
        ($server:literal, $query:literal, $op:literal, $count:literal) => {
            [
                (fixture!($server, $query, "estimate"), $op, $count),
                (fixture!($server, $query, "analyze"), $op, $count),
            ]
        };
    }

    /// The value of the first `key=` token after `marker` on `line`, read
    /// independently of the converter (token by token).
    fn token<'a>(line: &'a str, marker: &str, key: &str) -> Option<&'a str> {
        let start = line.find(marker)?;
        line[start..]
            .split_whitespace()
            .map(|t| t.trim_start_matches('(').trim_end_matches(')'))
            .find_map(|t| t.strip_prefix(key))
    }

    fn number(text: &str) -> f64 {
        text.parse().unwrap()
    }

    /// The tree in pre-order, with each node's depth.
    fn flatten<'a>(nodes: &'a [PlanNode], depth: usize, out: &mut Vec<(usize, &'a PlanNode)>) {
        for node in nodes {
            out.push((depth, node));
            flatten(&node.children, depth + 1, out);
        }
    }

    /// Checks every node against its source line (the fixtures have one line
    /// per node): depth from the indentation, cost, estimated rows and the
    /// measured numbers, with total time = last-row time × loops.
    fn check_against_text(name: &str, plan: &Plan, text: &str, analyzed: bool) {
        let mut nodes = Vec::new();
        flatten(&plan.roots, 0, &mut nodes);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(nodes.len(), lines.len(), "{name}");
        for ((depth, node), line) in nodes.into_iter().zip(lines) {
            let indent = line.len() - line.trim_start().len();
            assert_eq!(depth, indent / 4, "{name}: {line}");
            assert!(
                line.trim_start()
                    .starts_with(&format!("-> {}", node.operation)),
                "{name}: {line}"
            );

            let cost = token(line, "(cost=", "cost=").map(|c| match c.split_once("..") {
                Some((startup, total)) => Cost {
                    startup: Some(number(startup)),
                    total: number(total),
                },
                None => Cost {
                    startup: None,
                    total: number(c),
                },
            });
            assert_eq!(node.cost, cost, "{name}: {line}");
            assert_eq!(
                node.est_rows,
                token(line, "(cost=", "rows=").map(number),
                "{name}: {line}"
            );

            let actual = token(line, "(actual ", "time=").map(|time| {
                let (_, last) = time.split_once("..").unwrap();
                let loops: u64 = token(line, "(actual ", "loops=").unwrap().parse().unwrap();
                Actual {
                    rows: number(token(line, "(actual ", "rows=").unwrap()),
                    loops,
                    total_ms: Some(number(last) * loops as f64),
                }
            });
            if !analyzed {
                assert_eq!(actual, None, "{name}: fixture mode");
            }
            assert_eq!(node.actual, actual, "{name}: {line}");
        }
    }

    #[test]
    fn parses_matrix_fixtures() {
        let cases = [
            both_modes!("mysql80", "join", "Nested loop inner join", 5),
            both_modes!("mysql80", "aggregate_sort", "Sort: s DESC", 6),
            both_modes!("mysql80", "subquery", "Filter", 5),
            both_modes!("mysql80", "cte", "Nested loop inner join", 8),
            both_modes!("mysql80", "union", "Table scan", 5),
            both_modes!("mysql80", "in_subquery", "Nested loop inner join", 4),
            both_modes!("mysql80", "update", "Update orders (buffered)", 6),
            both_modes!("mysql84", "join", "Nested loop inner join", 5),
            both_modes!("mysql84", "aggregate_sort", "Sort: s DESC", 6),
            both_modes!("mysql84", "subquery", "Filter", 5),
            both_modes!("mysql84", "cte", "Nested loop inner join", 8),
            both_modes!("mysql84", "union", "Table scan", 5),
            both_modes!("mysql84", "in_subquery", "Nested loop inner join", 4),
            both_modes!("mysql84", "update", "Update orders (buffered)", 6),
        ];
        for ((name, text, analyzed), op, count) in cases.into_iter().flatten() {
            let plan = parse_tree(text, analyzed);
            assert!(plan.notes.is_empty(), "{name}: {:?}", plan.notes);
            assert_eq!(plan.roots.len(), 1, "{name}");
            assert_eq!(plan.analyzed, analyzed, "{name}");
            assert_eq!(plan.roots[0].operation, op, "{name}");
            assert_eq!(plan.raw.text, text, "{name}");
            assert_eq!(plan.planning_ms, None, "{name}");
            assert_eq!(plan.execution_ms, None, "{name}");
            let mut nodes = Vec::new();
            flatten(&plan.roots, 0, &mut nodes);
            assert_eq!(nodes.len(), count, "{name}");
            check_against_text(name, &plan, text, analyzed);
            assert!(plan.hottest().is_some(), "{name}");
        }
    }

    #[test]
    fn fixture_details() {
        // Startup..total costs and times in scientific notation.
        let (_, text, _) = fixture!("mysql80", "cte", "analyze");
        let plan = parse_tree(text, true);
        let sort = plan.node(&[0, 0]).unwrap();
        assert_eq!(sort.operation, "Sort: big.s DESC");
        assert_eq!(
            sort.cost,
            Some(Cost {
                startup: Some(319.0),
                total: 319.0
            })
        );
        let lookup = plan.node(&[0, 1]).unwrap();
        assert_eq!(lookup.operation, "Single-row index lookup");
        assert_eq!(lookup.object.as_deref(), Some("c (PRIMARY)"));
        assert_eq!(prop(lookup, "condition"), Some("(id=big.customer_id)"));
        assert_eq!(
            lookup.actual,
            Some(Actual {
                rows: 1.0,
                loops: 200,
                total_ms: Some(509e-6 * 200.0),
            })
        );
        let index_scan = plan.node(&[0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(index_scan.operation, "Index scan");
        assert_eq!(
            index_scan.object.as_deref(),
            Some("orders (orders_customer_idx)")
        );
        assert!(index_scan.props.is_empty());
        let filter = plan.node(&[0, 0, 0, 0, 0]).unwrap();
        assert_eq!(filter.operation, "Filter");
        assert_eq!(prop(filter, "condition"), Some("(sum(orders.total) > 500)"));

        // Fractional actual rows; a covering lookup; a temporary table name
        // with a space.
        let (_, text, _) = fixture!("mysql84", "join", "analyze");
        let plan = parse_tree(text, true);
        let filter = plan.node(&[0, 1]).unwrap();
        assert_eq!(prop(filter, "condition"), Some("(o.`status` = 'open')"));
        assert_eq!(filter.actual.unwrap().rows, 0.6);
        assert_eq!(filter.est_rows, Some(0.6));
        let (_, text, _) = fixture!("mysql80", "union", "estimate");
        let plan = parse_tree(text, false);
        assert_eq!(plan.roots[0].object.as_deref(), Some("<union temporary>"));
        let covering = plan.node(&[0, 0, 1]).unwrap();
        assert_eq!(covering.operation, "Covering index lookup");
        assert_eq!(
            covering.object.as_deref(),
            Some("orders (orders_status_idx)")
        );
        assert_eq!(prop(covering, "condition"), Some("(status='open')"));

        // A line without numbers (the dependent subquery) is still a node,
        // and an ANALYZE plan stays analyzed around it.
        let (_, text, _) = fixture!("mysql84", "subquery", "analyze");
        let plan = parse_tree(text, true);
        assert!(plan.analyzed);
        let select = plan.node(&[0, 1]).unwrap();
        assert_eq!(
            select.operation,
            "Select #2 (subquery in condition; dependent)"
        );
        assert_eq!(select.cost, None);
        assert_eq!(select.actual, None);
        assert_eq!(select.children.len(), 1);

        // Estimated nodes without a cost (`Sort` and the temporary table).
        let (_, text, _) = fixture!("mysql80", "aggregate_sort", "estimate");
        let plan = parse_tree(text, false);
        assert!(!plan.analyzed);
        assert_eq!(plan.roots[0].cost, None);
        assert_eq!(plan.roots[0].est_rows, None);
        assert_eq!(
            plan.node(&[0, 0]).unwrap().object.as_deref(),
            Some("<temporary>")
        );
    }

    #[test]
    fn objects() {
        let node = root(
            "-> Nested loop inner join  (cost=41.3 rows=12)\n\
             \x20   -> Filter: (o.total > 100)  (cost=20.2 rows=20)\n\
             \x20       -> Table scan on o  (cost=20.2 rows=200)\n\
             \x20   -> Index lookup on c using PRIMARY (id=o.customer_id)  (cost=0.753 rows=3)",
        );
        assert_eq!(node.operation, "Nested loop inner join");
        assert_eq!(node.object, None);
        assert!(node.props.is_empty());

        let filter = &node.children[0];
        assert_eq!(filter.operation, "Filter");
        assert_eq!(filter.object, None);
        assert_eq!(
            filter.props,
            vec![("condition".to_owned(), "(o.total > 100)".to_owned())]
        );

        let scan = &filter.children[0];
        assert_eq!(scan.operation, "Table scan");
        assert_eq!(scan.object.as_deref(), Some("o"));
        assert!(scan.props.is_empty());
        assert_eq!(scan.est_rows, Some(200.0));

        let lookup = &node.children[1];
        assert_eq!(lookup.operation, "Index lookup");
        assert_eq!(lookup.object.as_deref(), Some("c (PRIMARY)"));
        assert_eq!(
            lookup.props,
            vec![("condition".to_owned(), "(id=o.customer_id)".to_owned())]
        );

        // The rest of the known shapes.
        let cases = [
            (
                "Index range scan on o using idx over (10 < id)",
                "Index range scan",
                "o (idx)",
                Some("(10 < id)"),
            ),
            (
                "Index scan on t using PRIMARY",
                "Index scan",
                "t (PRIMARY)",
                None,
            ),
            (
                "Covering index scan on t using idx",
                "Covering index scan",
                "t (idx)",
                None,
            ),
            (
                "Covering index skip scan for grouping on t using idx",
                "Covering index skip scan for grouping",
                "t (idx)",
                None,
            ),
            (
                "Full-text index search on d using ft (body = 'x')",
                "Full-text index search",
                "d (ft)",
                Some("(body = 'x')"),
            ),
            (
                "Table scan on <temporary>",
                "Table scan",
                "<temporary>",
                None,
            ),
        ];
        for (line, op, object, condition) in cases {
            let node = root(&format!("-> {line}  (cost=1 rows=2)"));
            assert_eq!(node.operation, op, "{line}");
            assert_eq!(node.object.as_deref(), Some(object), "{line}");
            assert_eq!(prop(&node, "condition"), condition, "{line}");
            assert_eq!(node.est_rows, Some(2.0), "{line}");
        }

        // A known prefix with nothing after it is left whole.
        let node = root("-> Table scan on  (cost=1 rows=2)");
        assert_eq!(node.operation, "Table scan on");
        assert_eq!(node.object, None);
    }

    #[test]
    fn continuation_lines() {
        // A string literal with a line break: the second line has no `-> `
        // and belongs to the node above, numbers included.
        let node = root(
            "-> Filter: (t.a = 'line one\n\
             line two')  (cost=1.5 rows=2) (actual time=0.1..0.25 rows=3 loops=2)\n\
             \x20   -> Table scan on t  (cost=0.5 rows=10) (actual time=0.01..0.1 rows=10 loops=1)",
        );
        assert_eq!(node.operation, "Filter");
        assert_eq!(
            prop(&node, "condition"),
            Some("(t.a = 'line one line two')")
        );
        assert_eq!(
            node.cost,
            Some(Cost {
                startup: None,
                total: 1.5
            })
        );
        assert_eq!(node.est_rows, Some(2.0));
        assert_eq!(
            node.actual,
            Some(Actual {
                rows: 3.0,
                loops: 2,
                total_ms: Some(0.5),
            })
        );
        assert_eq!(node.children.len(), 1);
        assert_eq!(node.children[0].object.as_deref(), Some("t"));

        // Blank lines are ignored.
        let node = root("\n-> Table scan on t  (cost=1 rows=2)\n\n");
        assert_eq!(node.object.as_deref(), Some("t"));
    }

    #[test]
    fn unknown_operation_is_a_node() {
        let node = root("-> Frobnicate widgets  (cost=1 rows=2)");
        assert_eq!(node.operation, "Frobnicate widgets");
        assert_eq!(node.object, None);
        assert!(node.props.is_empty());
        assert_eq!(
            node.cost,
            Some(Cost {
                startup: None,
                total: 1.0
            })
        );
        assert_eq!(node.est_rows, Some(2.0));
        assert_eq!(node.actual, None);

        // Without numbers, and with parentheses that are not numbers.
        let node = root("-> Frobnicate (gently)");
        assert_eq!(node.operation, "Frobnicate (gently)");
        assert_eq!(node.cost, None);
        let node = root("-> Index lookup on t using i (cost=o.x)");
        assert_eq!(node.object.as_deref(), Some("t (i)"));
        assert_eq!(prop(&node, "condition"), Some("(cost=o.x)"));
        assert_eq!(node.cost, None);
    }

    #[test]
    fn tree_shape() {
        // Siblings, a return to an outer level and several roots.
        let plan = parse_tree(
            "-> A  (cost=10 rows=1)\n\
             \x20   -> B  (cost=4 rows=1)\n\
             \x20       -> C  (cost=1 rows=1)\n\
             \x20   -> D  (cost=5 rows=1)\n\
             -> E  (cost=2 rows=1)",
            false,
        );
        let ops = |nodes: &[PlanNode]| -> Vec<String> {
            nodes.iter().map(|n| n.operation.clone()).collect()
        };
        assert_eq!(ops(&plan.roots), ["A", "E"]);
        assert_eq!(ops(&plan.roots[0].children), ["B", "D"]);
        assert_eq!(ops(&plan.roots[0].children[0].children), ["C"]);
        assert!(plan.roots[1].children.is_empty());
    }

    #[test]
    fn never_executed() {
        let plan = parse_tree(
            "-> Nested loop inner join  (cost=2 rows=1) (actual time=0.01..0.02 rows=0 loops=1)\n\
             \x20   -> Table scan on a  (cost=1 rows=1) (actual time=0.01..0.01 rows=0 loops=1)\n\
             \x20   -> Index lookup on b using PRIMARY (id=a.id)  (cost=0.35 rows=1) (never executed)",
            true,
        );
        assert!(plan.notes.is_empty(), "{:?}", plan.notes);
        assert!(plan.analyzed);
        let never = plan.node(&[0, 1]).unwrap();
        assert_eq!(never.operation, "Index lookup");
        assert_eq!(never.object.as_deref(), Some("b (PRIMARY)"));
        assert_eq!(prop(never, "condition"), Some("(id=a.id)"));
        assert_eq!(never.est_rows, Some(1.0));
        assert_eq!(
            never.actual,
            Some(Actual {
                rows: 0.0,
                loops: 0,
                total_ms: None,
            })
        );
        assert!(!never.misestimated());

        // Measured numbers without a cost (as `Sort` shows them).
        let node = root("-> Sort: s DESC  (actual time=0.961..0.961 rows=4 loops=1)");
        assert_eq!(node.operation, "Sort: s DESC");
        assert_eq!(node.cost, None);
        assert_eq!(
            node.actual,
            Some(Actual {
                rows: 4.0,
                loops: 1,
                total_ms: Some(0.961),
            })
        );
    }

    #[test]
    fn analyzed_follows_the_numbers() {
        // Estimate-only text stays unanalyzed even if the driver ran ANALYZE.
        let plan = parse_tree("-> Table scan on t  (cost=1 rows=2)", true);
        assert!(!plan.analyzed);
        let plan = parse_tree(
            "-> Table scan on t  (cost=1 rows=2) (actual time=0.1..0.2 rows=2 loops=1)",
            false,
        );
        assert!(plan.analyzed);
    }

    #[test]
    fn unreadable_text() {
        for text in [
            "",
            "\n\n",
            "whatever",
            "EXPLAIN\n-> Table scan on t",
            "{\"query_block\": {}}",
        ] {
            let plan = parse_tree(text, false);
            assert!(plan.roots.is_empty(), "{text:?}");
            assert_eq!(plan.notes, vec![PlanNote::Unreadable], "{text:?}");
            assert_eq!(plan.raw.text, text);
        }
    }

    #[test]
    fn json_is_text_only() {
        let raw = RawPlan {
            format: PlanFormat::MysqlJson,
            text: r#"{"query_block": {"select_id": 1}}"#.into(),
            analyzed: false,
            notes: Vec::new(),
        };
        let plan = parse(raw.clone());
        assert!(plan.roots.is_empty());
        assert_eq!(plan.notes, vec![PlanNote::NoTree]);
        assert!(!plan.analyzed);
        assert_eq!(plan.raw, raw);

        // The driver's own note is not repeated.
        let plan = parse(RawPlan {
            notes: vec![PlanNote::NoTree, PlanNote::NoAnalyze],
            ..raw
        });
        assert!(plan.roots.is_empty());
        assert_eq!(plan.notes, vec![PlanNote::NoTree, PlanNote::NoAnalyze]);
    }
}
