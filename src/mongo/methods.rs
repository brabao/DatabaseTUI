//! The methods of the shell's objects and its global functions, in one place: the lists
//! the "not a method" error of the engine shows and the ones autocomplete offers.
//!
//! Every list is in byte order, the order of that error. A test of the engine checks
//! them against the prelude.

/// The methods of a database (`db.`).
pub const DATABASE: &[&str] = &[
    "adminCommand",
    "aggregate",
    "createCollection",
    "createView",
    "dropDatabase",
    "getCollection",
    "getCollectionInfos",
    "getCollectionNames",
    "getName",
    "getSiblingDB",
    "runCommand",
    "stats",
];

/// The methods of a collection (`db.c.`).
pub const COLLECTION: &[&str] = &[
    "aggregate",
    "bulkWrite",
    "count",
    "countDocuments",
    "createIndex",
    "createIndexes",
    "deleteMany",
    "deleteOne",
    "distinct",
    "drop",
    "dropIndex",
    "dropIndexes",
    "estimatedDocumentCount",
    "find",
    "findOne",
    "findOneAndDelete",
    "findOneAndReplace",
    "findOneAndUpdate",
    "getFullName",
    "getIndexes",
    "getName",
    "insertMany",
    "insertOne",
    "renameCollection",
    "replaceOne",
    "stats",
    "updateMany",
    "updateOne",
];

/// The methods of the cursor of `find`.
pub const FIND_CURSOR: &[&str] = &[
    "batchSize",
    "count",
    "explain",
    "forEach",
    "hasNext",
    "hint",
    "limit",
    "map",
    "maxTimeMS",
    "next",
    "pretty",
    "project",
    "projection",
    "skip",
    "sort",
    "toArray",
];

/// The methods of the cursor of `aggregate`: no query to change, no count.
pub const AGGREGATE_CURSOR: &[&str] = &[
    "batchSize",
    "explain",
    "forEach",
    "hasNext",
    "hint",
    "map",
    "maxTimeMS",
    "next",
    "pretty",
    "toArray",
];

/// The cursor methods that return the cursor itself.
pub const CURSOR_CHAIN: &[&str] = &[
    "batchSize",
    "hint",
    "limit",
    "maxTimeMS",
    "pretty",
    "project",
    "projection",
    "skip",
    "sort",
];

/// The shell's global functions.
pub const GLOBALS: &[&str] = &[
    "BinData",
    "ISODate",
    "MaxKey",
    "MinKey",
    "NumberDecimal",
    "NumberInt",
    "NumberLong",
    "ObjectId",
    "Timestamp",
    "UUID",
    "print",
    "printjson",
];
