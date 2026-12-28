//! Query plans: a neutral tree built from each database's `EXPLAIN` output,
//! plus the metrics the Plan tab shows (own time and cost, share, the hottest
//! node and misestimated row counts).
//!
//! The module is pure: no UI, no I/O and no i18n. A driver returns a
//! [`RawPlan`] (the text the server sent and its format), and [`parse`] turns
//! it into a [`Plan`]. Parsing never fails: an unreadable plan keeps its raw
//! text and carries [`PlanNote::Unreadable`].

mod mariadb;
mod mongo;
mod mysql;
mod postgres;
mod sqlite;

pub use sqlite::sqlite_tree_text;

/// The text form a driver received a plan in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanFormat {
    /// PostgreSQL `EXPLAIN (FORMAT JSON)`.
    PostgresJson,
    /// MySQL `EXPLAIN FORMAT=TREE` / `EXPLAIN ANALYZE` text.
    MysqlTree,
    /// MySQL `EXPLAIN FORMAT=JSON` (servers without `FORMAT=TREE`): text only.
    MysqlJson,
    /// MariaDB `EXPLAIN FORMAT=JSON` / `ANALYZE FORMAT=JSON`.
    MariadbJson,
    /// SQLite `EXPLAIN QUERY PLAN` rows, one `id|parent|detail` per line.
    SqliteRows,
    /// The reply of MongoDB's `explain` command, in relaxed Extended JSON.
    MongoJson,
}

/// A remark about a plan. The UI translates it; this module knows no text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanNote {
    /// ANALYZE was asked for, but the database cannot measure this plan.
    NoAnalyze,
    /// The server has no tree form of the plan: only the raw text is shown.
    NoTree,
    /// The converter could not read the plan: only the raw text is shown.
    Unreadable,
    /// The statement ran outside the transaction the user has open, so
    /// nothing in the plan counts what that one wrote.
    OutsideTx,
}

/// A plan exactly as the database returned it.
#[derive(Debug, Clone, PartialEq)]
pub struct RawPlan {
    /// How `text` is encoded.
    pub format: PlanFormat,
    /// The server's output, shown as the raw text of the plan.
    pub text: String,
    /// Whether the plan was produced by an ANALYZE run.
    pub analyzed: bool,
    /// Remarks the driver already knows about (for example [`PlanNote::NoAnalyze`]).
    pub notes: Vec<PlanNote>,
}

/// A converted plan: a tree of [`PlanNode`]s plus its totals and raw text.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The top-level nodes; usually one.
    pub roots: Vec<PlanNode>,
    /// Whether measured numbers are present.
    pub analyzed: bool,
    /// Planning time in milliseconds, when the database reports it.
    pub planning_ms: Option<f64>,
    /// Execution time in milliseconds, when the database reports it.
    pub execution_ms: Option<f64>,
    /// What the database returned, for the raw text view.
    pub raw: RawPlan,
    /// Remarks about the plan: the driver's ones plus the converter's.
    pub notes: Vec<PlanNote>,
}

/// One operation of a plan.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanNode {
    /// What the node does, for example `"Hash Join (Inner)"`.
    pub operation: String,
    /// The table or index it reads, with its alias, for example `"orders o"`.
    pub object: Option<String>,
    /// The planner's cost, in the database's own unit.
    pub cost: Option<Cost>,
    /// Estimated rows per loop.
    pub est_rows: Option<f64>,
    /// Measured numbers; only after ANALYZE.
    pub actual: Option<Actual>,
    /// Every other attribute, in the database's order, values as text.
    pub props: Vec<(String, String)>,
    /// Child operations.
    pub children: Vec<PlanNode>,
}

/// A planner cost, in the database's own unit (never converted).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cost {
    /// Cost before the first row, when the database reports it.
    pub startup: Option<f64>,
    /// Cost of the whole node, children included.
    pub total: f64,
}

/// Numbers measured by ANALYZE.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Actual {
    /// Rows per loop, as the databases report them.
    pub rows: f64,
    /// How many times the node ran.
    pub loops: u64,
    /// Total time of the node in milliseconds, across all loops.
    pub total_ms: Option<f64>,
}

/// A converter's result, before [`parse`] wraps it into a [`Plan`].
struct Converted {
    roots: Vec<PlanNode>,
    planning_ms: Option<f64>,
    execution_ms: Option<f64>,
}

/// From this ratio between estimated and actual rows on, a node is
/// misestimated.
const MISESTIMATE_FACTOR: f64 = 10.0;

/// Converts a raw plan into a tree. Never fails: an unreadable plan gives no
/// roots, keeps the raw text and adds [`PlanNote::Unreadable`]. MySQL's JSON
/// form ([`PlanFormat::MysqlJson`]) is not converted: it gives no roots and
/// [`PlanNote::NoTree`].
///
/// `analyzed` is true when the tree carries measured numbers; for a plan
/// without a tree it falls back to [`RawPlan::analyzed`], since the raw text
/// then holds them.
pub fn parse(raw: RawPlan) -> Plan {
    let converted = match raw.format {
        PlanFormat::PostgresJson => postgres::convert(&raw.text),
        PlanFormat::MysqlTree => mysql::convert(&raw.text),
        PlanFormat::MysqlJson => return text_only(raw, PlanNote::NoTree),
        PlanFormat::MariadbJson => mariadb::convert(&raw.text),
        PlanFormat::SqliteRows => sqlite::convert(&raw.text),
        PlanFormat::MongoJson => mongo::convert(&raw.text),
    };
    match converted {
        Some(c) => Plan {
            analyzed: any_node(&c.roots, &|n| n.actual.is_some()),
            roots: c.roots,
            planning_ms: c.planning_ms,
            execution_ms: c.execution_ms,
            notes: raw.notes.clone(),
            raw,
        },
        None => text_only(raw, PlanNote::Unreadable),
    }
}

/// A plan without a tree: only the raw text, with `note` added to the
/// driver's notes (once).
fn text_only(raw: RawPlan, note: PlanNote) -> Plan {
    let mut notes = raw.notes.clone();
    if !notes.contains(&note) {
        notes.push(note);
    }
    Plan {
        roots: Vec::new(),
        analyzed: raw.analyzed,
        planning_ms: None,
        execution_ms: None,
        raw,
        notes,
    }
}

/// Whether `pred` holds for any node of the trees under `nodes`.
fn any_node(nodes: &[PlanNode], pred: &dyn Fn(&PlanNode) -> bool) -> bool {
    nodes.iter().any(|n| pred(n) || any_node(&n.children, pred))
}

/// Total measured time of `nodes`. A node without one (a wrapper the
/// database does not time) counts as the sum of its children, recursively;
/// a timed node already includes its children. `None` when no node in the
/// trees has a time.
fn subtree_ms(nodes: &[PlanNode]) -> Option<f64> {
    subtree(nodes, &|n| n.actual.and_then(|a| a.total_ms))
}

/// The sum of `value` over `nodes`, a node without one counting as its
/// children (recursively). `None` when no node in the trees has one.
fn subtree(nodes: &[PlanNode], value: &dyn Fn(&PlanNode) -> Option<f64>) -> Option<f64> {
    nodes
        .iter()
        .filter_map(|n| value(n).or_else(|| subtree(&n.children, value)))
        .reduce(|a, b| a + b)
}

/// A loop count: an integer, or a whole float some versions may print.
fn json_count(value: &serde_json::Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f.round() as u64)
    })
}

/// A JSON value as the text shown in [`PlanNode::props`]: strings without
/// quotes, numbers and booleans as written, arrays and objects as compact JSON.
fn json_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl PlanNode {
    /// Time spent in this node alone: its total time minus its children's,
    /// never below 0 (databases round). A child without a measured time (a
    /// wrapper the database does not time) counts as its own children,
    /// recursively. `None` without a measured time.
    pub fn self_ms(&self) -> Option<f64> {
        let total = self.actual?.total_ms?;
        Some((total - subtree_ms(&self.children).unwrap_or(0.0)).max(0.0))
    }

    /// Cost of this node alone: its total cost minus its children's, never
    /// below 0. A child without a cost counts as its own children. `None`
    /// without a cost.
    pub fn self_cost(&self) -> Option<f64> {
        let total = self.cost?.total;
        Some(
            (total - subtree(&self.children, &|n| n.cost.map(|c| c.total)).unwrap_or(0.0)).max(0.0),
        )
    }

    /// Whether estimated and actual rows per loop differ by 10× or more (the
    /// smaller side counts as at least 1). `false` without ANALYZE, and `false`
    /// for a node that never executed (zero loops): its estimate has nothing
    /// to be checked against.
    pub fn misestimated(&self) -> bool {
        let (Some(est), Some(actual)) = (self.est_rows, self.actual) else {
            return false;
        };
        if actual.loops == 0 {
            return false;
        }
        let (low, high) = if est < actual.rows {
            (est, actual.rows)
        } else {
            (actual.rows, est)
        };
        high / low.max(1.0) >= MISESTIMATE_FACTOR
    }
}

/// Which own number ranks the nodes of a plan.
#[derive(Clone, Copy)]
enum Metric {
    /// [`PlanNode::self_ms`]: the plan has measured times.
    Time,
    /// [`PlanNode::self_cost`]: estimates only.
    Cost,
}

impl Metric {
    fn of(self, node: &PlanNode) -> Option<f64> {
        match self {
            Metric::Time => node.self_ms(),
            Metric::Cost => node.self_cost(),
        }
    }
}

/// The total the nodes of a plan have a share of (see [`Plan::shares`]);
/// `None` when they have no number or it is 0.
#[derive(Clone, Copy)]
pub struct Shares(Option<(Metric, f64)>);

impl Shares {
    /// The fraction (0 to 1) of the plan's total that `node`, one of its
    /// nodes, accounts for. `None` when either has no such number.
    pub fn of(self, node: &PlanNode) -> Option<f64> {
        let (metric, total) = self.0?;
        Some(metric.of(node)? / total)
    }
}

impl Plan {
    /// Index path from [`Plan::roots`] to the node with the largest own time
    /// (with measured times) or own cost (without). On a tie the first node in
    /// tree order wins. `None` when no node has either number.
    pub fn hottest(&self) -> Option<Vec<usize>> {
        fn walk(
            nodes: &[PlanNode],
            metric: Metric,
            path: &mut Vec<usize>,
            best: &mut Option<(f64, Vec<usize>)>,
        ) {
            for (i, node) in nodes.iter().enumerate() {
                path.push(i);
                if let Some(value) = metric.of(node) {
                    if best.as_ref().is_none_or(|(top, _)| value > *top) {
                        *best = Some((value, path.clone()));
                    }
                }
                walk(&node.children, metric, path, best);
                path.pop();
            }
        }
        let metric = self.metric()?;
        let mut best = None;
        walk(&self.roots, metric, &mut Vec::new(), &mut best);
        best.map(|(_, path)| path)
    }

    /// What each node accounts for of the plan's own time (or own cost,
    /// without measured times). It adds up the whole plan: ask it once for
    /// all the nodes.
    pub fn shares(&self) -> Shares {
        fn sum(nodes: &[PlanNode], metric: Metric) -> f64 {
            nodes
                .iter()
                .map(|n| metric.of(n).unwrap_or(0.0) + sum(&n.children, metric))
                .sum()
        }
        let total = self
            .metric()
            .map(|metric| (metric, sum(&self.roots, metric)));
        Shares(total.filter(|(_, total)| *total > 0.0))
    }

    /// The node at `path` (indices from [`Plan::roots`] down).
    pub fn node(&self, path: &[usize]) -> Option<&PlanNode> {
        let (first, rest) = path.split_first()?;
        rest.iter()
            .try_fold(self.roots.get(*first)?, |node, &i| node.children.get(i))
    }

    /// Measured time when any node has it, else cost, else nothing.
    fn metric(&self) -> Option<Metric> {
        if any_node(&self.roots, &|n| n.self_ms().is_some()) {
            Some(Metric::Time)
        } else if any_node(&self.roots, &|n| n.self_cost().is_some()) {
            Some(Metric::Cost)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(op: &str) -> PlanNode {
        PlanNode {
            operation: op.into(),
            object: None,
            cost: None,
            est_rows: None,
            actual: None,
            props: Vec::new(),
            children: Vec::new(),
        }
    }

    fn leaf_with(op: &str, children: Vec<PlanNode>) -> PlanNode {
        PlanNode {
            children,
            ..leaf(op)
        }
    }

    fn timed(op: &str, ms: f64, children: Vec<PlanNode>) -> PlanNode {
        PlanNode {
            actual: Some(Actual {
                rows: 1.0,
                loops: 1,
                total_ms: Some(ms),
            }),
            children,
            ..leaf(op)
        }
    }

    fn costed(op: &str, total: f64, children: Vec<PlanNode>) -> PlanNode {
        PlanNode {
            cost: Some(Cost {
                startup: None,
                total,
            }),
            children,
            ..leaf(op)
        }
    }

    fn plan_of(roots: Vec<PlanNode>) -> Plan {
        Plan {
            roots,
            analyzed: false,
            planning_ms: None,
            execution_ms: None,
            raw: RawPlan {
                format: PlanFormat::PostgresJson,
                text: String::new(),
                analyzed: false,
                notes: Vec::new(),
            },
            notes: Vec::new(),
        }
    }

    #[test]
    fn self_metrics() {
        let node = timed(
            "parent",
            10.0,
            vec![timed("a", 3.0, vec![]), timed("b", 4.0, vec![])],
        );
        assert_eq!(node.self_ms(), Some(3.0));
        assert_eq!(node.children[0].self_ms(), Some(3.0));
        // A child larger than its parent (rounding) floors at 0.
        let rounded = timed("parent", 1.0, vec![timed("a", 1.5, vec![])]);
        assert_eq!(rounded.self_ms(), Some(0.0));
        assert_eq!(leaf("x").self_ms(), None);

        let node = costed(
            "parent",
            10.0,
            vec![costed("a", 3.0, vec![]), costed("b", 4.0, vec![])],
        );
        assert_eq!(node.self_cost(), Some(3.0));
        let rounded = costed("parent", 1.0, vec![costed("a", 1.5, vec![])]);
        assert_eq!(rounded.self_cost(), Some(0.0));
        assert_eq!(leaf("x").self_cost(), None);
        // Cost alone gives no time.
        assert_eq!(node.self_ms(), None);
    }

    #[test]
    fn hottest_prefers_time_then_cost() {
        // With measured times, the largest own time wins even when another
        // node has a larger own cost.
        let mut slow = timed("slow", 8.0, vec![]);
        slow.cost = Some(Cost {
            startup: None,
            total: 1.0,
        });
        let mut pricey = timed("pricey", 1.0, vec![]);
        pricey.cost = Some(Cost {
            startup: None,
            total: 100.0,
        });
        let mut root = timed("root", 10.0, vec![pricey, slow]);
        root.cost = Some(Cost {
            startup: None,
            total: 101.0,
        });
        let plan = plan_of(vec![root]);
        assert_eq!(plan.hottest(), Some(vec![0, 1]));
        assert_eq!(
            plan.node(&[0, 1]).map(|n| n.operation.as_str()),
            Some("slow")
        );

        // Without measured times, the largest own cost wins.
        let plan = plan_of(vec![costed(
            "root",
            12.0,
            vec![costed("cheap", 2.0, vec![]), costed("dear", 9.0, vec![])],
        )]);
        assert_eq!(plan.hottest(), Some(vec![0, 1]));

        // On a tie the first node in tree order wins.
        let plan = plan_of(vec![timed(
            "root",
            9.0,
            vec![timed("a", 3.0, vec![]), timed("b", 3.0, vec![])],
        )]);
        assert_eq!(plan.hottest(), Some(vec![0]));
        let plan = plan_of(vec![
            costed("first", 5.0, vec![]),
            costed("second", 5.0, vec![]),
        ]);
        assert_eq!(plan.hottest(), Some(vec![0]));

        // No numbers at all.
        assert_eq!(plan_of(vec![leaf("x")]).hottest(), None);
        assert_eq!(plan_of(vec![]).hottest(), None);
    }

    #[test]
    fn misestimated_at_tenfold() {
        let node = |est: f64, real: f64| PlanNode {
            est_rows: Some(est),
            actual: Some(Actual {
                rows: real,
                loops: 1,
                total_ms: None,
            }),
            ..leaf("n")
        };
        assert!(node(10.0, 100.0).misestimated());
        assert!(!node(10.0, 99.0).misestimated());
        assert!(node(100.0, 10.0).misestimated());
        assert!(node(0.0, 10.0).misestimated());
        assert!(!node(0.0, 9.0).misestimated());
        let estimate_only = PlanNode {
            est_rows: Some(10.0),
            ..leaf("n")
        };
        assert!(!estimate_only.misestimated());
    }

    #[test]
    fn never_executed_is_not_misestimated() {
        // A node that never ran has actual rows 0 and loops 0: its estimate
        // is never checked against a measurement.
        let never_run = PlanNode {
            est_rows: Some(100.0),
            actual: Some(Actual {
                rows: 0.0,
                loops: 0,
                total_ms: Some(0.0),
            }),
            ..leaf("n")
        };
        assert!(!never_run.misestimated());
    }

    #[test]
    fn share_sums_to_one() {
        fn all<'a>(nodes: &'a [PlanNode], out: &mut Vec<&'a PlanNode>) {
            for n in nodes {
                out.push(n);
                all(&n.children, out);
            }
        }
        let timed_plan = plan_of(vec![timed(
            "root",
            10.0,
            vec![
                timed("a", 3.0, vec![timed("a1", 1.0, vec![])]),
                timed("b", 4.0, vec![]),
            ],
        )]);
        let costed_plan = plan_of(vec![
            costed("r1", 7.0, vec![costed("c", 2.5, vec![])]),
            costed("r2", 3.0, vec![]),
        ]);
        for plan in [timed_plan, costed_plan] {
            let mut nodes = Vec::new();
            all(&plan.roots, &mut nodes);
            let shares = plan.shares();
            let sum: f64 = nodes.iter().map(|n| shares.of(n).unwrap_or(0.0)).sum();
            assert!((sum - 1.0).abs() < 1e-9, "sum = {sum}");
        }
        assert_eq!(plan_of(vec![leaf("x")]).shares().of(&leaf("x")), None);
    }

    #[test]
    fn unreadable_falls_back_to_raw() {
        let raw = RawPlan {
            format: PlanFormat::PostgresJson,
            text: "oops".into(),
            analyzed: false,
            notes: Vec::new(),
        };
        let plan = parse(raw.clone());
        assert!(plan.roots.is_empty());
        assert_eq!(plan.notes, vec![PlanNote::Unreadable]);
        assert_eq!(plan.raw, raw);
        assert_eq!(plan.raw.text, "oops");
    }

    #[test]
    fn driver_notes_are_kept() {
        let raw = RawPlan {
            format: PlanFormat::PostgresJson,
            text: r#"[{"Plan": {"Node Type": "Result"}}]"#.into(),
            analyzed: false,
            notes: vec![PlanNote::NoAnalyze],
        };
        let plan = parse(raw);
        assert_eq!(plan.roots.len(), 1);
        assert_eq!(plan.notes, vec![PlanNote::NoAnalyze]);
    }

    #[test]
    fn garbage_is_unreadable_in_every_format() {
        for format in [
            PlanFormat::PostgresJson,
            PlanFormat::MysqlTree,
            PlanFormat::MariadbJson,
            PlanFormat::SqliteRows,
            PlanFormat::MongoJson,
        ] {
            let plan = parse(RawPlan {
                format,
                text: "whatever".into(),
                analyzed: false,
                notes: Vec::new(),
            });
            assert!(plan.roots.is_empty(), "{format:?}");
            assert_eq!(plan.notes, vec![PlanNote::Unreadable], "{format:?}");
            assert_eq!(plan.raw.text, "whatever", "{format:?}");
        }
    }

    #[test]
    fn nodes_without_numbers_are_transparent() {
        // A wrapper without a time counts as its children: the parent's own
        // time subtracts the timed nodes below the wrapper.
        let node = timed(
            "parent",
            10.0,
            vec![
                leaf_with("wrapper", vec![timed("a", 3.0, vec![])]),
                timed("b", 4.0, vec![]),
            ],
        );
        assert_eq!(node.self_ms(), Some(3.0));
        assert_eq!(node.children[0].self_ms(), None);
        let node = costed(
            "parent",
            10.0,
            vec![leaf_with("wrapper", vec![costed("a", 3.0, vec![])])],
        );
        assert_eq!(node.self_cost(), Some(7.0));
        // A timed node stops the descent: its own children are inside it.
        let node = timed(
            "parent",
            10.0,
            vec![leaf_with(
                "wrapper",
                vec![timed("a", 6.0, vec![timed("a1", 5.0, vec![])])],
            )],
        );
        assert_eq!(node.self_ms(), Some(4.0));
        let plan = plan_of(vec![node]);
        assert_eq!(plan.hottest(), Some(vec![0, 0, 0, 0]));
        assert_eq!(plan.shares().of(&plan.roots[0].children[0]), None);
    }
}
