//! MongoDB `explain` converter.
//!
//! The text is the server's reply, which has one of three forms:
//!
//! - `queryPlanner`: one plan, of a `find` or of a pipeline the query engine
//!   runs whole. Its stages nest under `inputStage` or `inputStages`. In a
//!   cluster the outer stage lists the `shards`, each with a plan of its own.
//! - `stages`: a pipeline, from the first stage to the last. The first one
//!   reads the collection (`$cursor`, whose plan is inside it) and is the leaf
//!   of the tree; each other stage is the parent of the one before it.
//! - `shards` alone: a pipeline in a cluster, a reply per shard.
//!
//! With measures, the classic engine repeats the tree in `executionStats`,
//! with the numbers of each stage. The slot-based engine (SBE, where the plan
//! is in `queryPlan`) measures other, smaller stages instead: each names in
//! `planNodeId` the stage of the plan it works for, which gets the numbers of
//! the first one, from the outside in. Between `ts_bucket_to_cellblock` and
//! `block_to_row` those stages count blocks of values, not documents: a stage
//! of the plan measured there has no numbers.
//!
//! What a stage of a pipeline does is an attribute named after it.
//!
//! The server gives no cost and no estimated rows. A stage ran once
//! ([`Actual::loops`] is 1), and its time includes that of the stages below.

use std::collections::HashMap;

use serde_json::{Map, Value};

use super::{json_text, Actual, Converted, PlanNode};

/// A JSON object, with its keys in the server's order.
type Object = Map<String, Value>;

/// The attributes of a stage shown in [`PlanNode::props`], in this order.
const PROPS: &[&str] = &[
    "keyPattern",
    "indexBounds",
    "direction",
    "filter",
    "eventFilter",
    "sortPattern",
    "usedDisk",
    "limitAmount",
    "skipAmount",
    "transformBy",
    "strategy",
    "localField",
    "foreignField",
    "keysExamined",
    "docsExamined",
];

/// What a whole plan examined: attributes of its outer stage.
const TOTALS: &[&str] = &["totalKeysExamined", "totalDocsExamined"];

/// The stages that read documents of the collection the plan is about.
const READS_COLLECTION: &[&str] = &[
    "COLLSCAN",
    "FETCH",
    "IDHACK",
    "CLUSTERED_IXSCAN",
    "EXPRESS_CLUSTERED_IXSCAN",
];

/// The deepest tree converted: more stages than a server takes in a pipeline
/// (1000), and few enough for the recursive walks of a plan.
const MAX_DEPTH: usize = 1200;

/// Reads the reply of an `explain`. `None` when the text is not one, or its
/// tree is deeper than [`MAX_DEPTH`].
pub(super) fn convert(text: &str) -> Option<Converted> {
    // The parser refuses a value nested too deep (128 levels), which bounds
    // the recursion over the stages here.
    let reply: Value = serde_json::from_str(text).ok()?;
    let reply = reply.as_object()?;
    let root = reply_tree(reply)?;
    let execution_ms =
        object(reply, "executionStats").and_then(|s| number(s, "executionTimeMillis"));
    Some(Converted {
        roots: vec![root],
        planning_ms: None,
        execution_ms,
    })
}

/// The tree of a reply: the whole one, a shard's, or the one inside `$cursor`.
fn reply_tree(reply: &Object) -> Option<PlanNode> {
    if let Some(planner) = object(reply, "queryPlanner") {
        return planned(planner, object(reply, "executionStats"));
    }
    if let Some(stages) = reply.get("stages") {
        return pipeline(stages.as_array()?);
    }
    let shards = object(reply, "shards").filter(|shards| !shards.is_empty())?;
    let children = shards.iter().map(|(name, reply)| {
        let reply = reply.as_object()?;
        Some(shard(
            name,
            reply_tree(reply)?,
            object(reply, "executionStats"),
        ))
    });
    let mut root = named("SHARDS");
    root.children = children.collect::<Option<_>>()?;
    push_prop(&mut root, "mergeType", reply.get("mergeType"));
    let split = object(reply, "splitPipeline");
    push_prop(
        &mut root,
        "mergerPart",
        split.and_then(|s| s.get("mergerPart")),
    );
    Some(root)
}

/// The tree of one plan: `planner` has its `winningPlan`, and `stats` what
/// was measured. Each item of the `shards` of a plan is such a pair too.
fn planned(planner: &Object, stats: Option<&Object>) -> Option<PlanNode> {
    let winning = object(planner, "winningPlan")?;
    let measured = stats.and_then(|s| object(s, "executionStages"));
    let namespace = text(planner, "namespace").unwrap_or_default();
    let mut root = if let Some(plan) = object(winning, "queryPlan") {
        let mut by_id = HashMap::new();
        if let Some(measured) = measured {
            slot_stages(measured, false, &mut by_id);
        }
        stage(plan, namespace, &Numbers::ByPlanNode(by_id))?
    } else {
        stage(measured.unwrap_or(winning), namespace, &Numbers::Own)?
    };
    if let Some(plans) = winning.get("shards") {
        let measured = measured
            .and_then(|m| m.get("shards"))
            .and_then(Value::as_array);
        // The two lists may be in different orders.
        let stats_of = |name: &str| {
            let mut shards = measured?.iter().filter_map(Value::as_object);
            shards.find(|s| text(s, "shardName") == Some(name))
        };
        for plan in plans.as_array()? {
            let plan = plan.as_object()?;
            let name = text(plan, "shardName")?;
            let stats = stats_of(name);
            root.children
                .push(shard(name, planned(plan, stats)?, stats));
        }
    }
    for total in TOTALS {
        push_prop(&mut root, total, stats.and_then(|s| s.get(*total)));
    }
    if let Some(rejected) = planner.get("rejectedPlans").and_then(Value::as_array) {
        push_prop(&mut root, "rejectedPlans", Some(&rejected.len().into()));
    }
    Some(root)
}

/// The node of the shard `name`, over its `plan`, with the numbers of `stats`.
fn shard(name: &str, plan: PlanNode, stats: Option<&Object>) -> PlanNode {
    PlanNode {
        object: Some(name.to_owned()),
        actual: stats.and_then(actual),
        children: vec![plan],
        ..named("SHARD")
    }
}

/// Where the numbers of the stages of a plan are.
enum Numbers<'a> {
    /// In each stage, when there are any.
    Own,
    /// In the stages of the slot-based engine, by their `planNodeId` and from
    /// the outside in.
    ByPlanNode(HashMap<u64, Vec<SlotStage<'a>>>),
}

/// A stage of the slot-based engine.
struct SlotStage<'a> {
    stage: &'a Object,
    /// Whether what it counts is blocks, not documents.
    in_blocks: bool,
}

/// Converts a stage of a plan and what it reads. `None` without a name.
fn stage(plan: &Object, namespace: &str, numbers: &Numbers) -> Option<PlanNode> {
    let mut node = named(text(plan, "stage")?);
    node.object = if let Some(foreign) = text(plan, "foreignCollection") {
        Some(collection(foreign, namespace))
    } else if let Some(index) = text(plan, "indexName") {
        Some(index.to_owned())
    } else {
        READS_COLLECTION
            .contains(&node.operation.as_str())
            .then(|| collection(namespace, namespace))
            .filter(|c| !c.is_empty())
    };
    match numbers {
        Numbers::Own => {
            node.actual = actual(plan);
            add_props(&mut node, |key| plan.get(key));
        }
        Numbers::ByPlanNode(stages) => {
            let id = plan.get("planNodeId").and_then(Value::as_u64);
            let stages = id.and_then(|id| stages.get(&id));
            let stages = stages.map_or(&[][..], Vec::as_slice);
            let first = stages.first();
            node.actual = first.filter(|s| !s.in_blocks).and_then(|s| actual(s.stage));
            // Said by the one that spills, which may not be the first.
            let spilled = stages.iter().filter_map(|s| s.stage.get("usedDisk"));
            let spilled = spilled.max_by_key(|used| used.as_bool());
            add_props(&mut node, |key| match key {
                "usedDisk" => spilled,
                "keysExamined" | "docsExamined" => first.and_then(|s| s.stage.get(key)),
                _ => plan.get(key),
            });
        }
    }
    let one = plan.get("inputStage").into_iter();
    let several = plan.get("inputStages").and_then(Value::as_array);
    for input in one.chain(several.into_iter().flatten()) {
        let child = stage(input.as_object()?, namespace, numbers)?;
        node.children.push(child);
    }
    Some(node)
}

/// Adds the stages of the slot-based engine under `from`, itself first, to
/// the ones of the stage of the plan each works for. `in_blocks`: what reads
/// from it takes blocks.
fn slot_stages<'a>(
    from: &'a Object,
    in_blocks: bool,
    by_id: &mut HashMap<u64, Vec<SlotStage<'a>>>,
) {
    if let Some(id) = from.get("planNodeId").and_then(Value::as_u64) {
        let stages = by_id.entry(id).or_default();
        stages.push(SlotStage {
            stage: from,
            in_blocks,
        });
    }
    let in_blocks = match text(from, "stage") {
        Some("block_to_row") => true,
        Some("ts_bucket_to_cellblock") => false,
        _ => in_blocks,
    };
    // `inputStage`, `outerStage`, `thenStage`...: what names a stage is one.
    for value in from.values() {
        let list = value
            .as_array()
            .map_or(std::slice::from_ref(value), Vec::as_slice);
        let stages = list.iter().filter_map(Value::as_object);
        for inner in stages.filter(|s| text(s, "stage").is_some()) {
            slot_stages(inner, in_blocks, by_id);
        }
    }
}

/// Converts the stages of a pipeline, each one the child of the next.
fn pipeline(stages: &[Value]) -> Option<PlanNode> {
    if stages.len() > MAX_DEPTH {
        return None;
    }
    let mut tree: Option<PlanNode> = None;
    for stage in stages {
        let stage = stage.as_object()?;
        // Its name is the key with what it does; the others are its numbers.
        let (name, content) = stage.iter().find(|(key, _)| key.starts_with('$'))?;
        let does = content.as_object();
        let mut node = named(name);
        node.actual = actual(stage);
        // Only of these: the keys inside the others may be the user's fields.
        let reads = match name.as_str() {
            "$lookup" | "$graphLookup" => "from",
            "$unionWith" => "coll",
            _ => "",
        };
        node.object = does.and_then(|d| text(d, reads)).map(str::to_owned);
        // The first stage may be a plan: its child, not an attribute.
        let plan = does.filter(|d| tree.is_none() && d.contains_key("queryPlanner"));
        if plan.is_none() {
            push_prop(&mut node, name, Some(content));
        }
        let lookup = does.filter(|_| name == "$lookup");
        add_props(&mut node, |key| match key {
            "localField" | "foreignField" => lookup?.get(key),
            _ => stage.get(key),
        });
        for total in TOTALS {
            push_prop(&mut node, total, stage.get(*total));
        }
        if let Some(before) = tree {
            node.children.push(before);
        } else if let Some(plan) = plan {
            node.children.push(reply_tree(plan)?);
        }
        tree = Some(node);
    }
    tree
}

/// A node named `operation`, with nothing else.
fn named(operation: &str) -> PlanNode {
    PlanNode {
        operation: operation.to_owned(),
        object: None,
        cost: None,
        est_rows: None,
        actual: None,
        props: Vec::new(),
        children: Vec::new(),
    }
}

/// The measured numbers of a stage or a shard (which has no estimate of its
/// time, but the time).
fn actual(from: &Object) -> Option<Actual> {
    Some(Actual {
        rows: number(from, "nReturned")?,
        loops: 1,
        total_ms: number(from, "executionTimeMillisEstimate")
            .or_else(|| number(from, "executionTimeMillis")),
    })
}

/// Adds the [`PROPS`] that `value` has.
fn add_props<'a>(node: &mut PlanNode, value: impl Fn(&str) -> Option<&'a Value>) {
    for key in PROPS {
        push_prop(node, key, value(key));
    }
}

fn push_prop(node: &mut PlanNode, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        node.props.push((key.to_owned(), json_text(value)));
    }
}

/// The collection of `name` (`database.collection`), without the database
/// when it is that of `namespace`.
fn collection(name: &str, namespace: &str) -> String {
    let database = namespace.split_once('.').map(|(db, _)| db);
    match name.split_once('.') {
        Some((db, collection)) if Some(db) == database => collection,
        _ => name,
    }
    .to_owned()
}

fn object<'a>(from: &'a Object, key: &str) -> Option<&'a Object> {
    from.get(key)?.as_object()
}

fn text<'a>(from: &'a Object, key: &str) -> Option<&'a str> {
    from.get(key)?.as_str()
}

fn number(from: &Object, key: &str) -> Option<f64> {
    from.get(key)?.as_f64()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::plan::{parse, Plan, PlanFormat, PlanNode, PlanNote, RawPlan};

    fn parse_mongo(text: &str, analyzed: bool) -> Plan {
        parse(RawPlan {
            format: PlanFormat::MongoJson,
            text: text.into(),
            analyzed,
            notes: Vec::new(),
        })
    }

    /// The only root of a plan that could be read.
    fn root(text: &str) -> PlanNode {
        let plan = parse_mongo(text, false);
        assert!(plan.notes.is_empty(), "{:?}: {text}", plan.notes);
        assert_eq!(plan.roots.len(), 1);
        plan.roots.into_iter().next().unwrap()
    }

    macro_rules! fixture {
        ($file:literal) => {
            include_str!(concat!("../../tests/fixtures/plan/", $file, ".json"))
        };
    }

    /// Both captures of a query: the estimate, and the measured one.
    macro_rules! both {
        ($query:literal) => {
            [
                include_str!(concat!(
                    "../../tests/fixtures/plan/",
                    $query,
                    ".estimate.json"
                )),
                include_str!(concat!(
                    "../../tests/fixtures/plan/",
                    $query,
                    ".analyze.json"
                )),
            ]
        };
    }

    /// The tree under `node`, a line per node: `operation [object] rows`.
    fn outline(node: &PlanNode) -> Vec<String> {
        fn walk(node: &PlanNode, depth: usize, out: &mut Vec<String>) {
            let mut line = format!("{}{}", "  ".repeat(depth), node.operation);
            if let Some(object) = &node.object {
                line.push_str(&format!(" [{object}]"));
            }
            if let Some(actual) = node.actual {
                assert_eq!(actual.loops, 1);
                assert!(actual.total_ms.is_some(), "{line}");
                line.push_str(&format!(" {}", actual.rows));
            }
            out.push(line);
            for child in &node.children {
                walk(child, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        walk(node, 0, &mut out);
        out
    }

    /// Checks the tree of both captures of a query: `lines` have the measured
    /// rows, which the estimate has not.
    fn check(name: &str, captures: [&str; 2], lines: &[&str]) {
        let unmeasured = |line: &&str| {
            let line = line.trim_end_matches(|c: char| c.is_ascii_digit());
            line.trim_end().to_owned()
        };
        let [estimate, analyze] = captures;
        let plan = parse_mongo(estimate, false);
        assert_eq!((plan.analyzed, plan.execution_ms), (false, None), "{name}");
        let want: Vec<_> = lines.iter().map(unmeasured).collect();
        assert_eq!(outline(&root(estimate)), want, "{name}");
        assert!(parse_mongo(analyze, true).analyzed, "{name}");
        assert_eq!(outline(&root(analyze)), lines, "{name}");
    }

    fn props(node: &PlanNode) -> Vec<(&str, &str)> {
        let props = node.props.iter();
        props.map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    /// The time of each node, in the order of [`outline`].
    fn times(node: &PlanNode) -> Vec<f64> {
        let own = node.actual.and_then(|a| a.total_ms);
        let below = node.children.iter().flat_map(times);
        own.into_iter().chain(below).collect()
    }

    /// The first node named `operation`, from the root down.
    fn find<'a>(node: &'a PlanNode, operation: &str) -> &'a PlanNode {
        fn go<'a>(node: &'a PlanNode, operation: &str) -> Option<&'a PlanNode> {
            if node.operation == operation {
                return Some(node);
            }
            node.children.iter().find_map(|c| go(c, operation))
        }
        go(node, operation).unwrap_or_else(|| panic!("no {operation}: {node:?}"))
    }

    #[test]
    fn collscan() {
        for captures in [both!("mongo60/collscan"), both!("mongo80/collscan")] {
            check("collscan", captures, &["COLLSCAN [orders] 304"]);
            let [estimate, analyze] = captures;
            let filter = ("filter", r#"{"total":{"$gt":500}}"#);
            assert_eq!(
                props(&root(estimate)),
                [("direction", "forward"), filter, ("rejectedPlans", "0")]
            );
            assert_eq!(
                props(&root(analyze)),
                [
                    ("direction", "forward"),
                    filter,
                    ("docsExamined", "600"),
                    ("totalKeysExamined", "0"),
                    ("totalDocsExamined", "600"),
                    ("rejectedPlans", "0"),
                ]
            );
            assert!(parse_mongo(analyze, true).execution_ms.is_some());
        }
    }

    #[test]
    fn index_fetch_sort() {
        for captures in [both!("mongo60/index_sort"), both!("mongo80/index_sort")] {
            check(
                "index_sort",
                captures,
                &[
                    "SORT 75",
                    "  FETCH [orders] 75",
                    "    IXSCAN [status_1_customer_id_1] 75",
                ],
            );
            let sort = root(captures[1]);
            assert_eq!(
                props(&sort),
                [
                    ("sortPattern", r#"{"total":-1}"#),
                    ("usedDisk", "false"),
                    ("totalKeysExamined", "75"),
                    ("totalDocsExamined", "75"),
                    ("rejectedPlans", "0"),
                ]
            );
            let fetch = &sort.children[0];
            assert_eq!(props(fetch), [("docsExamined", "75")]);
            // The keys of the index in its own order.
            assert_eq!(
                props(&fetch.children[0]),
                [
                    ("keyPattern", r#"{"status":1,"customer_id":1}"#),
                    (
                        "indexBounds",
                        r#"{"status":["[\"paid\", \"paid\"]"],"customer_id":["[-inf.0, 100]"]}"#
                    ),
                    ("direction", "forward"),
                    ("keysExamined", "75"),
                ]
            );
        }
    }

    /// The engine measures other stages than those of the plan.
    #[test]
    fn group_by_plan_node_id() {
        check(
            "group",
            both!("mongo80/group"),
            // The scan reads 600, and its stage outside, a filter, returns 304.
            &["GROUP 4", "  COLLSCAN [orders] 304"],
        );
        let group = root(fixture!("mongo80/group.analyze"));
        assert_eq!(
            props(&group),
            [
                // Of its third stage: the first two only shape the answer.
                ("usedDisk", "false"),
                ("totalKeysExamined", "0"),
                ("totalDocsExamined", "600"),
                ("rejectedPlans", "0"),
            ]
        );
        // The filter of the plan, not that of the engine's stage.
        assert_eq!(
            props(&group.children[0]),
            [
                ("direction", "forward"),
                ("filter", r#"{"total":{"$gt":500}}"#)
            ]
        );
    }

    /// Stages that work on blocks count blocks: 9800 documents match here.
    #[test]
    fn blocks_are_not_rows() {
        check(
            "time_series",
            both!("mongo80/time_series"),
            &[
                "GROUP 4",
                "  UNPACK_TS_BUCKET",
                // The buckets are read one by one.
                "    COLLSCAN [system.buckets.readings] 24",
            ],
        );
        let group = root(fixture!("mongo80/time_series.analyze"));
        // What is not a number of rows stays.
        assert!(props(&group).contains(&("usedDisk", "false")), "{group:?}");
        // The filter on the measures, which the stage has under another name.
        let filter = [("eventFilter", r#"{"v":{"$gt":50}}"#)];
        for reply in both!("mongo80/time_series") {
            let group = root(reply);
            assert_eq!(props(find(&group, "UNPACK_TS_BUCKET")), filter);
        }
    }

    #[test]
    fn pipeline_stages_nest() {
        check(
            "group",
            both!("mongo60/group"),
            &[
                "$group 4",
                "  $cursor 304",
                "    PROJECTION_SIMPLE 304",
                "      COLLSCAN [orders] 304",
            ],
        );
        let group = root(fixture!("mongo60/group.analyze"));
        assert_eq!(
            props(&group),
            [
                ("$group", r#"{"_id":"$status","total":{"$sum":"$total"}}"#),
                ("usedDisk", "false"),
            ]
        );
        // Its content is the plan below.
        assert_eq!(props(&group.children[0]), []);
        let projection = find(&group, "PROJECTION_SIMPLE");
        assert_eq!(
            props(projection)[0],
            ("transformBy", r#"{"status":1,"total":1,"_id":0}"#)
        );
        // The plan's totals are on its own root.
        assert!(props(projection).contains(&("totalDocsExamined", "600")));

        check(
            "lookup_facet",
            both!("mongo60/lookup_facet"),
            &[
                "$facet 1",
                "  $lookup [customers] 150",
                "    $cursor 150",
                "      FETCH [orders] 150",
                "        IXSCAN [status_1_customer_id_1] 150",
            ],
        );
        let lookup = root(fixture!("mongo60/lookup_facet.analyze"));
        assert_eq!(
            props(find(&lookup, "$lookup")),
            [
                (
                    "$lookup",
                    concat!(
                        r#"{"from":"customers","as":"customer","#,
                        r#""localField":"customer_id","foreignField":"_id"}"#
                    )
                ),
                ("localField", "customer_id"),
                ("foreignField", "_id"),
                ("totalKeysExamined", "150"),
                ("totalDocsExamined", "150"),
            ]
        );

        // The server's time of a stage includes that of the ones before.
        assert_eq!(times(&lookup), [3.0, 3.0, 0.0, 0.0, 0.0]);
        let facet = props(&lookup)[0];
        assert_eq!(facet.0, "$facet");
        assert!(facet.1.contains(r#""top":[{"#), "{}", facet.1);

        // The first stage is the leaf, whatever it is.
        let reply = json!({"stages": [
            {"$indexStats": {}, "nReturned": 2, "executionTimeMillisEstimate": 1},
            {"$match": {"filter": {"a": 1}}, "nReturned": 1, "executionTimeMillisEstimate": 3},
        ]});
        let matched = root(&reply.to_string());
        assert_eq!(outline(&matched), ["$match 1", "  $indexStats 2"]);
        assert_eq!(matched.self_ms(), Some(2.0));
        // A field of the user's is no attribute of the stage.
        assert_eq!(props(&matched), [("$match", r#"{"filter":{"a":1}}"#)]);
        assert_eq!(props(&matched.children[0]), [("$indexStats", "{}")]);

        // The other collection a stage reads.
        let reply = json!({"stages": [
            {"$queue": []},
            {"$graphLookup": {"from": "a", "as": "x"}},
            {"$unionWith": {"coll": "b", "pipeline": []}},
            {"$lookup": {"from": {"db": "d", "coll": "c"}, "as": "x"}},
            {"$group": {"_id": null, "from": "$from", "coll": "$coll", "queryPlanner": "$a"}},
        ]});
        let group = root(&reply.to_string());
        assert_eq!(
            outline(&group),
            [
                "$group",
                "  $lookup",
                "    $unionWith [b]",
                "      $graphLookup [a]",
                "        $queue"
            ]
        );
        assert_eq!(props(&group)[0].0, "$group");
    }

    #[test]
    fn sharded_plan_has_a_child_per_shard() {
        check(
            "cluster_index_sort",
            both!("mongo80/cluster_index_sort"),
            &[
                "SHARD_MERGE_SORT 75",
                "  SHARD [a] 50",
                "    SORT 50",
                "      SHARDING_FILTER 50",
                "        FETCH [orders] 50",
                "          IXSCAN [status_1_customer_id_1] 50",
                "  SHARD [b] 25",
                "    SORT 25",
                "      SHARDING_FILTER 25",
                "        FETCH [orders] 25",
                "          IXSCAN [status_1_customer_id_1] 25",
            ],
        );
        let merge = root(fixture!("mongo80/cluster_index_sort.analyze"));
        assert_eq!(
            props(&merge),
            [("totalKeysExamined", "75"), ("totalDocsExamined", "75")]
        );
        let sort = &merge.children[0].children[0];
        assert!(props(sort).contains(&("rejectedPlans", "0")), "{sort:?}");

        // The measures of each shard are found by its name.
        let plan = |name: &str| json!({"shardName": name, "namespace": "d.c", "winningPlan": {"stage": "COLLSCAN"}});
        let stats = |name: &str, n: i32| {
            json!({"shardName": name, "nReturned": n, "executionTimeMillis": n,
                "executionStages": {"stage": "COLLSCAN", "nReturned": n,
                    "executionTimeMillisEstimate": 0}})
        };
        let reply = json!({
            "queryPlanner": {"winningPlan": {
                "stage": "SHARD_MERGE", "shards": [plan("x"), plan("y"), plan("z")],
            }},
            "executionStats": {"executionStages": {
                "stage": "SHARD_MERGE", "nReturned": 3, "executionTimeMillis": 2,
                "shards": [stats("y", 2), stats("x", 1)],
            }},
        });
        assert_eq!(
            outline(&root(&reply.to_string())),
            [
                "SHARD_MERGE 3",
                "  SHARD [x] 1",
                "    COLLSCAN [c] 1",
                "  SHARD [y] 2",
                "    COLLSCAN [c] 2",
                "  SHARD [z]",
                "    COLLSCAN [c]",
            ]
        );

        // An `aggregate`: a reply per shard, and nothing above them.
        check(
            "cluster_group",
            both!("mongo80/cluster_group"),
            &[
                "SHARDS",
                "  SHARD [a] 4",
                "    GROUP 4",
                "      SHARDING_FILTER 154",
                "        COLLSCAN [orders] 154",
                "  SHARD [b] 4",
                "    GROUP 4",
                "      SHARDING_FILTER 150",
                "        COLLSCAN [orders] 150",
            ],
        );
        // What the cluster does with their results.
        for text in both!("mongo80/cluster_group") {
            let shards = root(text);
            let [("mergeType", "mongos"), ("mergerPart", merger)] = props(&shards)[..] else {
                panic!("{:?}", shards.props);
            };
            assert!(merger.starts_with(r#"[{"$mergeCursors":"#), "{merger}");
            assert!(merger.contains(r#""$doingMerge":true"#), "{merger}");
        }
    }

    /// The stages that read are under `outerStage` and `innerStage`.
    #[test]
    fn a_measured_scan_under_a_join_is_found() {
        check(
            "lookup_facet",
            both!("mongo80/lookup_facet"),
            &[
                "$facet 1",
                "  $cursor 150",
                "    EQ_LOOKUP [customers] 150",
                "      FETCH [orders] 150",
                "        IXSCAN [status_1_customer_id_1] 150",
            ],
        );
        let facet = root(fixture!("mongo80/lookup_facet.analyze"));
        assert_eq!(
            props(find(&facet, "EQ_LOOKUP")),
            [
                ("usedDisk", "false"),
                ("strategy", "IndexedLoopJoin"),
                ("localField", "customer_id"),
                ("foreignField", "_id"),
                ("totalKeysExamined", "300"),
                ("totalDocsExamined", "300"),
                ("rejectedPlans", "0"),
            ]
        );
        let scan = find(&facet, "IXSCAN");
        assert!(props(scan).contains(&("keysExamined", "150")), "{scan:?}");

        // Under any other key too, alone or in a list; and what spills says so.
        let measured = |id: i32, n: i32| {
            json!({"stage": "s", "planNodeId": id, "nReturned": n,
                "executionTimeMillisEstimate": 0})
        };
        let mut spills = measured(3, 9);
        spills["usedDisk"] = json!(true);
        let mut top = measured(3, 3);
        top["usedDisk"] = json!(false);
        top["branches"] = json!([spills, measured(1, 1)]);
        top["elseStage"] = measured(2, 2);
        top["thenStage"] = measured(1, 8);
        let reply = json!({
            "queryPlanner": {"namespace": "d.c", "winningPlan": {"queryPlan": {
                "stage": "SORT", "planNodeId": 3, "inputStages": [
                    {"stage": "COLLSCAN", "planNodeId": 1},
                    {"stage": "EOF", "planNodeId": 2},
                    {"stage": "EOF", "planNodeId": 7},
                ],
            }}},
            "executionStats": {"executionStages": top},
        });
        let sort = root(&reply.to_string());
        assert_eq!(
            outline(&sort),
            ["SORT 3", "  COLLSCAN [c] 1", "  EOF 2", "  EOF"]
        );
        assert_eq!(props(&sort), [("usedDisk", "true")]);
    }

    /// A collection of another database keeps its name whole.
    #[test]
    fn a_collection_is_named_without_the_database() {
        let reply = |foreign: &str| {
            let plan = json!({
                "stage": "EQ_LOOKUP", "foreignCollection": foreign,
                "inputStage": {"stage": "COLLSCAN"},
            });
            json!({"queryPlanner": {"namespace": "d.a.b", "winningPlan": plan}}).to_string()
        };
        assert_eq!(
            outline(&root(&reply("d.c"))),
            ["EQ_LOOKUP [c]", "  COLLSCAN [a.b]"]
        );
        assert_eq!(outline(&root(&reply("e.c")))[0], "EQ_LOOKUP [e.c]");
    }

    #[test]
    fn a_scan_by_id_names_the_collection() {
        for stage in ["IDHACK", "CLUSTERED_IXSCAN", "EXPRESS_CLUSTERED_IXSCAN"] {
            let plan = json!({"namespace": "d.c", "winningPlan": {"stage": stage}});
            let scan = root(&json!({"queryPlanner": plan}).to_string());
            assert_eq!(outline(&scan), [format!("{stage} [c]")]);
        }
    }

    #[test]
    fn unreadable_keeps_the_raw_text() {
        let collscan = json!({"stage": "COLLSCAN"});
        let nested = |depth: usize| {
            let open = r#"{"stage":"FETCH","inputStage":"#.repeat(depth);
            let plan = format!("{open}{collscan}{}", "}".repeat(depth));
            format!(r#"{{"queryPlanner":{{"winningPlan":{plan}}}}}"#)
        };
        let piped =
            |stages: usize| json!({"stages": vec![json!({"$skip": 1}); stages]}).to_string();
        assert_eq!(outline(&root(&nested(100))).len(), 101);
        assert_eq!(outline(&root(&piped(1000))).len(), 1000);
        for text in [
            "{".to_owned(),
            "[]".to_owned(),
            json!({}).to_string(),
            json!({"ok": 1.0}).to_string(),
            json!({"queryPlanner": 1}).to_string(),
            json!({"queryPlanner": {}}).to_string(),
            json!({"queryPlanner": {"winningPlan": {}}}).to_string(),
            json!({"queryPlanner": {"winningPlan": {"stage": 1}}}).to_string(),
            json!({"queryPlanner": {"winningPlan": {"queryPlan": {}}}}).to_string(),
            json!({"queryPlanner": {"winningPlan": {"stage": "FETCH", "inputStage": 1}}})
                .to_string(),
            json!({"queryPlanner": {"winningPlan": {"stage": "SHARD_MERGE", "shards": [1]}}})
                .to_string(),
            json!({"stages": []}).to_string(),
            json!({"stages": 1}).to_string(),
            json!({"stages": [{}]}).to_string(),
            json!({"stages": [{"$cursor": {"queryPlanner": {}}}]}).to_string(),
            json!({"shards": {}}).to_string(),
            json!({"shards": {"a": 1}}).to_string(),
            // Deeper than anything a server plans, in the text and in the tree.
            nested(100_000),
            piped(100_000),
        ] {
            let plan = parse_mongo(&text, true);
            let start: String = text.chars().take(80).collect();
            assert!(plan.roots.is_empty(), "{start}");
            assert_eq!(plan.notes, [PlanNote::Unreadable], "{start}");
            assert_eq!(plan.raw.text, text);
        }
    }
}
