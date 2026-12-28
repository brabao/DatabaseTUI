//! `bulkWrite`.

use bson::doc;

use super::test_support::{engine_and_log, engine_on, failure, reply};
use super::*;
use crate::db::mongo::barrier::OpClass;
use crate::db::mongo::writes::{WriteCounts, BULK_OPTIONS};
use crate::db::testing::{register_fake_docs, FakeDocs};
use crate::db::types::StatementKind;

fn boom() -> DbError {
    DbError::Query {
        message: "boom".into(),
        position: None,
    }
}

/// The message of a `bulkWrite` that failed with `error`.
fn bulk_failed(error: &str, done: u64, total: u64) -> String {
    trf(
        Msg::MongoBulkFailed,
        &[("error", &error), ("done", &done), ("total", &total)],
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn bulk_write_runs_its_items_in_order() {
    let server = register_fake_docs(FakeDocs::new("fake://bulk-order"));
    let (e, log) = engine_and_log("fake://bulk-order", Policy::Free);
    let js = "db.c.bulkWrite([ \
                {insertOne: {document: {_id: 1, n: 1}}}, \
                {insertOne: {document: {_id: 2, n: 1}}}, \
                {updateOne: {filter: {_id: 7}, update: {$set: {n: 5}}, upsert: true}}, \
                {deleteMany: {filter: {n: 1}}}, \
                {insertOne: {document: {_id: 'x'}}}, \
              ])";
    assert_eq!(
        reply(&e, js).await,
        doc! {
            "acknowledged": true,
            "insertedCount": 3,
            "insertedIds": {"0": 1, "1": 2, "4": "x"},
            "matchedCount": 0,
            "modifiedCount": 0,
            "deletedCount": 2,
            "upsertedCount": 1,
            "upsertedIds": {"2": 7},
        }
    );
    assert_eq!(
        server.ops(),
        [
            "insertMany loja.c",
            "updateOne loja.c",
            "deleteMany loja.c",
            "insertOne loja.c"
        ]
    );
    assert_eq!(
        log.take(),
        WriteCounts {
            kind: Some(StatementKind::Delete),
            affected: Some(6),
            started: 4,
            done: 4,
            ended: 4,
            outside: 4,
            kept: 4,
            commit_unknown: false,
            may_be_partial: false,
        }
    );
    let js = "db.c.bulkWrite([ \
                {updateMany: {filter: {}, update: {$set: {k: 1}}}}, \
                {replaceOne: {filter: {_id: 7}, replacement: {k: 1}}}, \
                {deleteOne: {filter: {k: 1}}}, \
              ], {ordered: true, writeConcern: {w: 1}, comment: 'meu'})";
    assert_eq!(
        reply(&e, js).await,
        doc! {
            "acknowledged": true, "insertedCount": 0, "insertedIds": {}, "matchedCount": 3,
            "modifiedCount": 3, "deletedCount": 1, "upsertedCount": 0, "upsertedIds": {},
        }
    );
    assert_eq!(server.docs("loja", "c"), [doc! {"_id": "x", "k": 1}]);
    assert!(server.comments().iter().all(|c| *c == op_comment("t", 1)));
    // The reply is a reply: text, not rows.
    let out = e
        .eval("db.c.bulkWrite([{deleteOne: {filter: {_id: 0}}}])", 1)
        .await;
    assert!(matches!(out.result, Ok(Final::Nothing)) && out.log.len() == 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn bulk_write_is_checked_whole_first() {
    let server = register_fake_docs(FakeDocs::new("fake://bulk-check"));
    let operations = "deleteMany, deleteOne, insertOne, replaceOne, updateMany, updateOne";
    let not_one = trf(
        Msg::MongoBulkItem,
        &[("op", &"db.c.bulkWrite"), ("n", &2), ("list", &operations)],
    );
    let unknown = |path: &str, name: &str, list: &str| {
        trf(
            Msg::MongoUnknownOption,
            &[
                ("op", &format!("db.c.bulkWrite: {path}")),
                ("name", &name),
                ("list", &list),
            ],
        )
    };
    let not_doc = |path: &str| {
        trf(
            Msg::MongoPathDocument,
            &[("op", &"db.c.bulkWrite"), ("path", &path)],
        )
    };
    let checked = |msg: Msg, op: &str| format!("db.c.bulkWrite: [2]: {}", trf(msg, &[("op", &op)]));
    for policy in [Policy::Free, Policy::Ask] {
        let (e, log) = engine_and_log("fake://bulk-check", policy);
        for (item, want) in [
            (
                "{updateOne: {filter: {a: 1}, update: {$set: {a: 1}}, upsret: true}}",
                unknown(
                    "[2].updateOne",
                    "upsret",
                    "arrayFilters, collation, filter, hint, update, upsert",
                ),
            ),
            (
                "{insertOne: {document: {}, ordered: true}}",
                unknown("[2].insertOne", "ordered", "document"),
            ),
            (
                "{deleteOne: {filter: {}, upsert: true}}",
                unknown("[2].deleteOne", "upsert", "collation, filter, hint"),
            ),
            ("{insertMany: {documents: [{}]}}", not_one.clone()),
            ("{DeleteOne: {filter: {}}}", not_one.clone()),
            ("{}", not_one.clone()),
            (
                "{insertOne: {document: {}}, deleteOne: {filter: {a: 1}}}",
                not_one.clone(),
            ),
            ("{insertOne: 1}", not_doc("[2].insertOne")),
            ("{insertOne: {}}", not_doc("[2].insertOne.document")),
            ("{deleteMany: {}}", not_doc("[2].deleteMany.filter")),
            ("{updateOne: {filter: {}}}", not_doc("[2].updateOne.update")),
            (
                "{updateMany: {filter: {}, update: [{$set: {a: 1}}, 1]}}",
                not_doc("[2].updateMany.update.1"),
            ),
            (
                "{replaceOne: {filter: {}, replacement: []}}",
                not_doc("[2].replaceOne.replacement"),
            ),
            (
                "{updateOne: {filter: {}, update: {a: 1}}}",
                checked(Msg::MongoUpdateOperators, "updateOne"),
            ),
            (
                "{replaceOne: {filter: {}, replacement: {$set: {a: 1}}}}",
                checked(Msg::MongoReplacementOperators, "replaceOne"),
            ),
        ] {
            let js = format!(
                "db.c.bulkWrite([{{insertOne: {{document: {{}}}}}}, {{deleteOne: {{filter: {{}}}}}}, {item}])"
            );
            assert_eq!(
                failure(&e, &js).await,
                format!("TypeError: {want}"),
                "{policy:?} {item}"
            );
        }
        // The call itself.
        let op = "db.c.bulkWrite";
        for (call, want) in [
            (
                "bulkWrite()",
                trf(Msg::MongoArgDocuments, &[("op", &op), ("n", &1)]),
            ),
            (
                "bulkWrite([{insertOne: {document: {}}}, 1])",
                trf(Msg::MongoArgDocuments, &[("op", &op), ("n", &1)]),
            ),
            ("bulkWrite([])", trf(Msg::MongoNoDocuments, &[("op", &op)])),
            (
                "bulkWrite([{insertOne: {document: {}}}], {orderd: false})",
                trf(
                    Msg::MongoUnknownOption,
                    &[
                        ("op", &"bulkWrite"),
                        ("name", &"orderd"),
                        ("list", &BULK_OPTIONS.join(", ")),
                    ],
                ),
            ),
            (
                "bulkWrite([{insertOne: {document: {}}}], {writeConcern: {w: 0}})",
                trf(Msg::MongoUnacknowledged, &[("op", &"bulkWrite")]),
            ),
        ] {
            let got = failure(&e, &format!("db.c.{call}")).await;
            assert_eq!(got, format!("TypeError: {want}"), "{call}");
        }
        for options in ["{ordered: 1}", "{let: 1}", "{writeConcern: 1}"] {
            let js = format!("db.c.bulkWrite([{{insertOne: {{document: {{}}}}}}], {options})");
            assert!(failure(&e, &js).await.starts_with("TypeError"), "{js}");
        }
        assert_eq!(log.take(), WriteCounts::default());
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

#[tokio::test(flavor = "multi_thread")]
async fn bulk_write_stops_or_goes_on() {
    let docs = vec![doc! {"_id": 1}, doc! {"_id": 2}];
    let items = "[{insertOne: {document: {_id: 3}}}, {deleteOne: {filter: {_id: 1}}}, \
                  {updateOne: {filter: {_id: 2}, update: {$set: {n: 1}}}}]";
    for (host, options, done, sent) in [
        ("fake://bulk-stops", "", 1, 2),
        ("fake://bulk-goes-on", ", {ordered: false}", 2, 3),
    ] {
        let server = register_fake_docs(
            FakeDocs::new(host)
                .collection("loja", "c", docs.clone())
                .fail_write("loja", "c", 2, boom()),
        );
        let (e, log) = engine_and_log(host, Policy::Free);
        let message = failure(&e, &format!("db.c.bulkWrite({items}{options})")).await;
        assert_eq!(message, format!("Error: {}", bulk_failed("boom", done, 3)));
        assert_eq!(server.ops().len(), sent, "{:?}", server.ops());
        let counts = log.take();
        assert_eq!(
            (counts.started, counts.done, counts.ended),
            (sent as u64, done, sent as u64)
        );
    }
}

/// The items are what is counted, however many go in one operation.
#[tokio::test(flavor = "multi_thread")]
async fn bulk_write_counts_the_items_that_went_in() {
    let items = "[{insertOne: {document: {_id: 1}}}, {insertOne: {document: {_id: 1}}}, \
                  {insertOne: {document: {_id: 2}}}, {deleteOne: {filter: {_id: 9}}}]";
    for (host, options, done, sent) in [
        ("fake://bulk-inserts-stop", "", 1, 1),
        ("fake://bulk-inserts-go-on", ", {ordered: false}", 3, 2),
    ] {
        let server = register_fake_docs(FakeDocs::new(host));
        let e = engine_on(host, Policy::Free);
        let message = failure(&e, &format!("db.c.bulkWrite({items}{options})")).await;
        assert!(message.contains("E11000"), "{message}");
        assert!(message.ends_with(&bulk_failed("", done, 4)), "{message}");
        // One count is enough.
        let twice = trf(Msg::MongoInsertManyFailed, &[("error", &""), ("n", &done)]);
        assert!(!message.contains(&twice), "{message}");
        assert_eq!(server.ops().len(), sent);
    }
    // A write whose write concern failed is done.
    let server =
        register_fake_docs(FakeDocs::new("fake://bulk-concern").fail_write_concern("loja", "c", 1));
    let (e, log) = engine_and_log("fake://bulk-concern", Policy::Free);
    let js = "db.c.bulkWrite([{insertOne: {document: {_id: 1}}}, {deleteOne: {filter: {_id: 1}}}])";
    let message = failure(&e, js).await;
    assert!(message.ends_with(&bulk_failed("", 1, 2)), "{message}");
    assert_eq!(server.docs("loja", "c"), [doc! {"_id": 1}]);
    assert_eq!(log.take().done, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bulk_write_is_one_operation_for_the_policy() {
    let server = register_fake_docs(FakeDocs::new("fake://bulk-policy"));
    let e = engine_on("fake://bulk-policy", Policy::UnattendedProduction);
    for js in [
        "db.c.bulkWrite([{insertOne: {document: {}}}, {deleteMany: {filter: {}}}])",
        "db.c.bulkWrite([{insertOne: {document: {}}}, {updateMany: {update: {$set: {a: 1}}}}])",
    ] {
        assert_eq!(
            e.eval(js, 1).await.result.err(),
            Some(DbError::OpRefused {
                op: "db.c.bulkWrite".into(),
                class: OpClass::Destructive,
                policy: Policy::UnattendedProduction,
            })
        );
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
    reply(&e, "db.c.bulkWrite([{deleteMany: {filter: {a: 1}}}])").await;
    assert_eq!(server.ops(), ["deleteMany loja.c"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_stops_a_bulk_write_where_it_is() {
    let server = register_fake_docs(FakeDocs::new("fake://bulk-cancel").hold_write("loja", "c", 2));
    let (e, log) = engine_and_log("fake://bulk-cancel", Policy::Free);
    let stop = e.interrupter();
    let js = "try { db.c.bulkWrite([{insertOne: {document: {_id: 1}}}, \
              {deleteOne: {filter: {_id: 9}}}, {insertOne: {document: {_id: 2}}}], \
              {ordered: false}) } catch (e) {} db.c.insertOne({_id: 3})";
    let cancel = async {
        // Bounded: with no second write the checks below fail instead of this waiting.
        for _ in 0..1000 {
            if server.ops().len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        stop.interrupt(1);
    };
    let (out, ()) = tokio::join!(e.eval(js, 1), cancel);
    assert_eq!(out.result.err(), Some(DbError::Cancelled));
    let counts = log.take();
    assert_eq!((counts.started, counts.done, counts.ended), (2, 1, 1));
    assert!(counts.in_flight());
    assert_eq!(server.docs("loja", "c"), [doc! {"_id": 1}]);
}
