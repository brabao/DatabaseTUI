//! The stages and operators of the MongoDB query language, for autocomplete.
//!
//! Every list is sorted and holds the documented names of the 8.0 server, checked against
//! what that server registers. Names an older server does not have are offered too: its
//! own error says so.

/// The stages of an aggregation pipeline that a single server or a replica set runs. The ones
/// that exist only in Atlas (`$search`, `$vectorSearch`) or only on a sharded cluster
/// (`$shardedDataDistribution`) are not offered: written by hand, they are sent as they are.
pub const STAGES: &[&str] = &[
    "$addFields",
    "$bucket",
    "$bucketAuto",
    "$changeStream",
    "$changeStreamSplitLargeEvent",
    "$collStats",
    "$count",
    "$currentOp",
    "$densify",
    "$documents",
    "$facet",
    "$fill",
    "$geoNear",
    "$graphLookup",
    "$group",
    "$indexStats",
    "$limit",
    "$listLocalSessions",
    "$listSampledQueries",
    "$listSessions",
    "$lookup",
    "$match",
    "$merge",
    "$out",
    "$planCacheStats",
    "$project",
    "$querySettings",
    "$queryStats",
    "$redact",
    "$replaceRoot",
    "$replaceWith",
    "$sample",
    "$set",
    "$setWindowFields",
    "$skip",
    "$sort",
    "$sortByCount",
    "$unionWith",
    "$unset",
    "$unwind",
];

/// The operators of the condition of one field in a filter (`{field: {$gt: 1}}`).
pub const QUERY: &[&str] = &[
    "$all",
    "$bitsAllClear",
    "$bitsAllSet",
    "$bitsAnyClear",
    "$bitsAnySet",
    "$elemMatch",
    "$eq",
    "$exists",
    "$geoIntersects",
    "$geoWithin",
    "$gt",
    "$gte",
    "$in",
    "$lt",
    "$lte",
    "$mod",
    "$ne",
    "$near",
    "$nearSphere",
    "$nin",
    "$not",
    "$options",
    "$regex",
    "$size",
    "$type",
];

/// The operators that go in a filter beside the fields (`{$or: […]}`).
pub const QUERY_TOP: &[&str] = &[
    "$and",
    "$comment",
    "$expr",
    "$jsonSchema",
    "$nor",
    "$or",
    "$sampleRate",
    "$text",
    "$where",
];

/// The operators of an update.
pub const UPDATE: &[&str] = &[
    "$addToSet",
    "$bit",
    "$currentDate",
    "$inc",
    "$max",
    "$min",
    "$mul",
    "$pop",
    "$pull",
    "$pullAll",
    "$push",
    "$rename",
    "$set",
    "$setOnInsert",
    "$unset",
];

/// The accumulators of `$group` (and of the `output` of `$bucket` and `$bucketAuto`).
pub const ACCUMULATORS: &[&str] = &[
    "$accumulator",
    "$addToSet",
    "$avg",
    "$bottom",
    "$bottomN",
    "$count",
    "$first",
    "$firstN",
    "$last",
    "$lastN",
    "$max",
    "$maxN",
    "$median",
    "$mergeObjects",
    "$min",
    "$minN",
    "$percentile",
    "$push",
    "$stdDevPop",
    "$stdDevSamp",
    "$sum",
    "$top",
    "$topN",
];

/// The operators of an aggregation expression.
pub const EXPRESSIONS: &[&str] = &[
    "$abs",
    "$acos",
    "$acosh",
    "$add",
    "$allElementsTrue",
    "$and",
    "$anyElementTrue",
    "$arrayElemAt",
    "$arrayToObject",
    "$asin",
    "$asinh",
    "$atan",
    "$atan2",
    "$atanh",
    "$avg",
    "$binarySize",
    "$bitAnd",
    "$bitNot",
    "$bitOr",
    "$bitXor",
    "$bsonSize",
    "$ceil",
    "$cmp",
    "$concat",
    "$concatArrays",
    "$cond",
    "$convert",
    "$cos",
    "$cosh",
    "$dateAdd",
    "$dateDiff",
    "$dateFromParts",
    "$dateFromString",
    "$dateSubtract",
    "$dateToParts",
    "$dateToString",
    "$dateTrunc",
    "$dayOfMonth",
    "$dayOfWeek",
    "$dayOfYear",
    "$degreesToRadians",
    "$divide",
    "$eq",
    "$exp",
    "$filter",
    "$first",
    "$firstN",
    "$floor",
    "$function",
    "$getField",
    "$gt",
    "$gte",
    "$hour",
    "$ifNull",
    "$in",
    "$indexOfArray",
    "$indexOfBytes",
    "$indexOfCP",
    "$isArray",
    "$isNumber",
    "$isoDayOfWeek",
    "$isoWeek",
    "$isoWeekYear",
    "$last",
    "$lastN",
    "$let",
    "$literal",
    "$ln",
    "$log",
    "$log10",
    "$lt",
    "$lte",
    "$ltrim",
    "$map",
    "$max",
    "$maxN",
    "$median",
    "$mergeObjects",
    "$meta",
    "$millisecond",
    "$min",
    "$minN",
    "$minute",
    "$mod",
    "$month",
    "$multiply",
    "$ne",
    "$not",
    "$objectToArray",
    "$or",
    "$percentile",
    "$pow",
    "$radiansToDegrees",
    "$rand",
    "$range",
    "$reduce",
    "$regexFind",
    "$regexFindAll",
    "$regexMatch",
    "$replaceAll",
    "$replaceOne",
    "$reverseArray",
    "$round",
    "$rtrim",
    "$second",
    "$setDifference",
    "$setEquals",
    "$setField",
    "$setIntersection",
    "$setIsSubset",
    "$setUnion",
    "$sin",
    "$sinh",
    "$size",
    "$slice",
    "$sortArray",
    "$split",
    "$sqrt",
    "$stdDevPop",
    "$stdDevSamp",
    "$strLenBytes",
    "$strLenCP",
    "$strcasecmp",
    "$substr",
    "$substrBytes",
    "$substrCP",
    "$subtract",
    "$sum",
    "$switch",
    "$tan",
    "$tanh",
    "$toBool",
    "$toDate",
    "$toDecimal",
    "$toDouble",
    "$toHashedIndexKey",
    "$toInt",
    "$toLong",
    "$toLower",
    "$toObjectId",
    "$toString",
    "$toUUID",
    "$toUpper",
    "$trim",
    "$trunc",
    "$tsIncrement",
    "$tsSecond",
    "$type",
    "$unsetField",
    "$week",
    "$year",
    "$zip",
];

/// The operators of [`EXPRESSIONS`] and [`ACCUMULATORS`] that read the keys of an object as
/// arguments of their own (`{$cond: {if: …}}`) or take none: the object after any other
/// operator is an expression.
pub const NAMED_ARGUMENTS: &[&str] = &[
    "$accumulator",
    "$bottom",
    "$bottomN",
    "$cond",
    "$convert",
    "$count",
    "$dateAdd",
    "$dateDiff",
    "$dateFromParts",
    "$dateFromString",
    "$dateSubtract",
    "$dateToParts",
    "$dateToString",
    "$dateTrunc",
    "$filter",
    "$firstN",
    "$function",
    "$getField",
    "$lastN",
    "$let",
    "$literal",
    "$ltrim",
    "$map",
    "$maxN",
    "$median",
    "$meta",
    "$minN",
    "$percentile",
    "$rand",
    "$reduce",
    "$regexFind",
    "$regexFindAll",
    "$regexMatch",
    "$replaceAll",
    "$replaceOne",
    "$rtrim",
    "$setField",
    "$sortArray",
    "$switch",
    "$top",
    "$topN",
    "$trim",
    "$unsetField",
    "$zip",
];

/// The keys that stage `stage` (`$lookup`) takes, for the stages whose keys are always the
/// same words; `_id` for `$group`, which names the rest. Empty for the others.
pub fn stage_keys(stage: &str) -> &'static [&'static str] {
    match stage {
        "$group" => &["_id"],
        "$lookup" => &[
            "as",
            "foreignField",
            "from",
            "let",
            "localField",
            "pipeline",
        ],
        "$merge" => &["into", "let", "on", "whenMatched", "whenNotMatched"],
        "$unwind" => &["includeArrayIndex", "path", "preserveNullAndEmptyArrays"],
        _ => &[],
    }
}

/// The modifiers that the update operator `operator` takes in the value of a field
/// (`{$push: {field: {$each: […]}}}`). Empty for the ones that take none.
pub fn modifiers(operator: &str) -> &'static [&'static str] {
    match operator {
        "$push" => &["$each", "$position", "$slice", "$sort"],
        "$addToSet" => &["$each"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_of_atlas_or_of_a_cluster_are_not_offered() {
        for stage in [
            "$listSearchIndexes",
            "$search",
            "$searchMeta",
            "$shardedDataDistribution",
            "$vectorSearch",
        ] {
            assert!(!STAGES.contains(&stage), "{stage}");
        }
    }

    #[test]
    fn operator_lists_are_sorted() {
        let keys = ["$group", "$lookup", "$merge", "$unwind"].map(stage_keys);
        let lists = [
            STAGES,
            QUERY,
            QUERY_TOP,
            UPDATE,
            ACCUMULATORS,
            EXPRESSIONS,
            NAMED_ARGUMENTS,
        ];
        let modifiers = ["$push", "$addToSet"].map(modifiers);
        for list in lists.iter().chain(&keys).chain(&modifiers) {
            assert!(!list.is_empty());
            for pair in list.windows(2) {
                assert!(pair[0] < pair[1], "{pair:?}");
            }
        }
        for name in lists.concat() {
            assert!(name.starts_with('$'), "{name}");
        }
        for name in NAMED_ARGUMENTS {
            assert!(
                EXPRESSIONS.contains(name) || ACCUMULATORS.contains(name),
                "{name}"
            );
        }
    }
}
