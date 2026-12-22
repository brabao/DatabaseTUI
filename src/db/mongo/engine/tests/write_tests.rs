//! Writes of the shell API.

use bson::doc;

use super::test_support::{engine_and_log, engine_on, failure, reply, scalar, unknown_option};
use super::*;
use crate::db::mongo::barrier::OpClass;
use crate::db::mongo::writes::WriteCounts;
use crate::db::testing::{register_fake_docs, FakeDocs};
use crate::db::types::StatementKind;

#[tokio::test(flavor = "multi_thread")]
async fn crud_replies_have_the_shell_shape() {
    let server = register_fake_docs(FakeDocs::new("fake://write-shape"));
    let e = engine_on("fake://write-shape", Policy::Free);
    let updated = |matched: i32, modified: i32| {
        doc! {
            "acknowledged": true, "insertedId": null, "matchedCount": matched,
            "modifiedCount": modified, "upsertedCount": 0,
        }
    };
    for (js, want) in [
        (
            "db.c.insertOne({_id: 1, n: 1})",
            doc! {"acknowledged": true, "insertedId": 1},
        ),
        (
            "db.c.insertMany([{_id: 'b', n: 2}, {_id: NumberLong(3), n: 2}])",
            doc! {"acknowledged": true, "insertedIds": {"0": "b", "1": 3_i64}},
        ),
        ("db.c.updateOne({n: 2}, {$set: {n: 5}})", updated(1, 1)),
        ("db.c.updateMany({}, {$set: {n: 5}})", updated(3, 2)),
        (
            "db.c.updateOne({_id: 9}, {$set: {n: 9}}, {upsert: true})",
            doc! {
                "acknowledged": true, "insertedId": 9, "matchedCount": 0,
                "modifiedCount": 0, "upsertedCount": 1,
            },
        ),
        ("db.c.replaceOne({_id: 9}, {m: 1})", updated(1, 1)),
        (
            "db.c.findOneAndUpdate({_id: 9}, {$inc: {m: 1}}, {returnDocument: 'after'})",
            doc! {"_id": 9, "m": 2},
        ),
        (
            "db.c.findOneAndReplace({_id: 9}, {m: 7})",
            doc! {"_id": 9, "m": 2},
        ),
        ("db.c.findOneAndDelete({_id: 9})", doc! {"_id": 9, "m": 7}),
        (
            "db.c.deleteOne({n: 5})",
            doc! {"acknowledged": true, "deletedCount": 1},
        ),
    ] {
        assert_eq!(reply(&e, js).await, want, "{js}");
    }
    assert_eq!(
        server.docs("loja", "c"),
        [doc! {"_id": "b", "n": 5}, doc! {"_id": 3_i64, "n": 5}]
    );
    assert_eq!(
        reply(&e, "db.c.deleteMany({})").await,
        doc! {"acknowledged": true, "deletedCount": 2}
    );
    assert!(server.docs("loja", "c").is_empty());
    for js in [
        "db.c.findOneAndUpdate({_id: 9}, {$set: {a: 1}})",
        "db.c.findOneAndReplace({_id: 9}, {a: 1})",
        "db.c.findOneAndDelete({_id: 9})",
    ] {
        assert_eq!(scalar(&e, js, 1).await, Bson::Null, "{js}");
    }
    // Counts are JavaScript numbers; a generated `_id` is an `ObjectId`.
    assert_eq!(
        scalar(
            &e,
            "const r = db.c.insertOne({}); \
             [typeof db.c.deleteMany({}).deletedCount, r.insertedId instanceof ObjectId] + ''",
            1
        )
        .await,
        Bson::String("number,true".into())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn counts_add_up() {
    register_fake_docs(FakeDocs::new("fake://write-counts"));
    let (e, log) = engine_and_log("fake://write-counts", Policy::Free);
    let js = "db.c.insertMany([{_id: 1, n: 1}, {_id: 2, n: 1}, {_id: 3, n: 2}]); \
              db.c.updateMany({n: 1}, {$set: {n: 5}}); db.c.deleteOne({_id: 1})";
    assert!(e.eval(js, 1).await.result.is_ok());
    assert_eq!(
        log.take(),
        WriteCounts {
            kind: Some(StatementKind::Delete),
            affected: Some(6),
            started: 3,
            done: 3,
            ended: 3,
            outside: 3,
            kept: 3,
            commit_unknown: false,
            may_be_partial: false,
        }
    );
    // An upsert is a document, and so is the one a `findOneAnd*` answers; reads are none.
    for (js, kind, affected) in [
        (
            "db.c.updateOne({_id: 7}, {$set: {n: 1}}, {upsert: true})",
            Some(StatementKind::Update),
            Some(1),
        ),
        (
            "db.c.findOneAndReplace({_id: 7}, {n: 2})",
            Some(StatementKind::Update),
            Some(1),
        ),
        (
            "db.c.findOneAndDelete({_id: 7})",
            Some(StatementKind::Delete),
            Some(1),
        ),
        (
            "db.c.findOneAndDelete({_id: 7})",
            Some(StatementKind::Delete),
            Some(0),
        ),
        ("db.c.find().toArray()", None, None),
    ] {
        assert!(e.eval(js, 1).await.result.is_ok(), "{js}");
        let counts = log.take();
        assert_eq!((counts.kind, counts.affected), (kind, affected), "{js}");
    }
    // The documents of an `insertMany` that went in before it failed count.
    let message = failure(
        &e,
        "db.c.insertMany([{_id: 8}, {_id: 9}, {_id: 8}, {_id: 10}])",
    )
    .await;
    assert!(message.contains("E11000"), "{message}");
    let tail = trf(Msg::MongoInsertManyFailed, &[("error", &""), ("n", &2)]);
    assert!(message.ends_with(&tail), "{message}");
    let counts = log.take();
    assert_eq!(
        (counts.affected, counts.done, counts.ended),
        (Some(2), 1, 1)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_write_wins_over_bad_arguments() {
    let server = register_fake_docs(FakeDocs::new("fake://write-args"));
    let e = engine_on("fake://write-args", Policy::ReadOnly);
    assert_eq!(
        e.eval("db.c.updateOne()", 1).await.result.err(),
        Some(DbError::OpRefused {
            op: "db.c.updateOne".into(),
            class: OpClass::Write,
            policy: Policy::ReadOnly,
        })
    );
    // Bad arguments win over the question: nobody confirms a malformed call.
    for policy in [Policy::Free, Policy::Ask] {
        let (e, log) = engine_and_log("fake://write-args", policy);
        for (call, msg, n) in [
            ("insertOne()", Msg::MongoArgDocument, 1),
            ("insertOne([{}])", Msg::MongoArgDocument, 1),
            ("insertMany({})", Msg::MongoArgDocuments, 1),
            ("insertMany([{}, 1])", Msg::MongoArgDocuments, 1),
            ("updateOne()", Msg::MongoArgDocument, 1),
            ("updateOne(null, {$set: {a: 1}})", Msg::MongoArgDocument, 1),
            ("updateOne({})", Msg::MongoArgDocument, 2),
            ("updateMany(1, {$set: {a: 1}})", Msg::MongoArgDocument, 1),
            ("updateMany({}, 'x')", Msg::MongoArgDocument, 2),
            ("updateMany({}, [1])", Msg::MongoArgDocuments, 2),
            (
                "updateMany({}, {$set: {a: 1}}, 1)",
                Msg::MongoArgDocument,
                3,
            ),
            ("replaceOne({})", Msg::MongoArgDocument, 2),
            ("replaceOne({}, [{a: 1}])", Msg::MongoArgDocument, 2),
            ("deleteOne()", Msg::MongoArgDocument, 1),
            ("deleteMany()", Msg::MongoArgDocument, 1),
            ("deleteMany([])", Msg::MongoArgDocument, 1),
            ("deleteMany({}, true)", Msg::MongoArgDocument, 2),
            ("findOneAndUpdate()", Msg::MongoArgDocument, 1),
            ("findOneAndReplace({})", Msg::MongoArgDocument, 2),
            ("findOneAndDelete()", Msg::MongoArgDocument, 1),
        ] {
            let op = format!("db.c.{}", &call[..call.find('(').unwrap()]);
            let text = trf(msg, &[("op", &op), ("n", &n)]);
            assert_eq!(
                failure(&e, &format!("db.c.{call}")).await,
                format!("TypeError: {text}"),
                "{policy:?} {call}"
            );
        }
        assert_eq!(log.take(), WriteCounts::default());
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_option_is_refused_before_the_server() {
    let server = register_fake_docs(FakeDocs::new("fake://write-options"));
    let e = engine_on("fake://write-options", Policy::Free);
    let update = "arrayFilters, bypassDocumentValidation, collation, comment, hint, let, \
                  upsert, writeConcern";
    let concern = "j, w, wtimeout, wtimeoutMS";
    let collation = "alternate, backwards, caseFirst, caseLevel, locale, maxVariable, \
                     normalization, numericOrdering, strength";
    for (call, name, list) in [
        (
            "updateOne({}, {$set: {a: 1}}, {upsret: true})",
            "upsret",
            update,
        ),
        (
            "updateOne({}, {$set: {a: 1}}, {comment: 1, maxTimeMS: 5})",
            "maxTimeMS",
            update,
        ),
        (
            "insertOne({}, {writeConcern: {w: 1, journal: true}})",
            "writeConcern.journal",
            concern,
        ),
        (
            "deleteMany({}, {collation: {locale: 'pt', strenght: 1}})",
            "collation.strenght",
            collation,
        ),
    ] {
        let op = &call[..call.find('(').unwrap()];
        let js = format!("let m; try {{ db.c.{call} }} catch (e) {{ m = e.message }}; m");
        assert_eq!(
            scalar(&e, &js, 1).await,
            Bson::String(unknown_option(op, name, list)),
            "{call}"
        );
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
    // The accepted ones pass.
    reply(
        &e,
        "db.c.insertOne({}, {writeConcern: {w: 1, j: true, wtimeout: 5}})",
    )
    .await;
    assert_eq!(server.ops(), ["insertOne loja.c"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_write_is_an_argument_error() {
    let server = register_fake_docs(FakeDocs::new("fake://write-malformed"));
    let (e, log) = engine_and_log("fake://write-malformed", Policy::Free);
    for call in [
        "updateOne({}, {$set: {a: 1}}, {upsert: 1})",
        "deleteMany({}, {hint: 1})",
        "insertOne({}, {writeConcern: 1})",
        "findOneAndDelete({}, {maxTimeMS: '5'})",
        "findOneAndUpdate({}, {$set: {a: 1}}, {returnDocument: 'after', returnNewDocument: false})",
        "updateMany({}, {a: 1})",
        "updateMany({}, {})",
        "findOneAndUpdate({}, {a: 1})",
        "replaceOne({}, {$set: {a: 1}})",
        "findOneAndReplace({}, {$set: {a: 1}})",
        "insertMany([])",
        "insertOne({}, {writeConcern: {w: 0}})",
        "deleteMany({}, {writeConcern: {w: 0, j: true}})",
    ] {
        let js =
            format!("let m; try {{ db.c.{call} }} catch (e) {{ m = e instanceof TypeError }}; m");
        assert_eq!(scalar(&e, &js, 1).await, Bson::Boolean(true), "{call}");
    }
    assert_eq!(log.take(), WriteCounts::default());
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

#[tokio::test(flavor = "multi_thread")]
async fn undefined_in_a_write_filter_is_an_error() {
    let docs = vec![doc! {"_id": 1, "a": 1}, doc! {"_id": 2}];
    let server = register_fake_docs(FakeDocs::new("fake://write-undefined").collection(
        "loja",
        "c",
        docs.clone(),
    ));
    let (e, log) = engine_and_log("fake://write-undefined", Policy::Free);
    for (call, path) in [
        ("deleteOne({_id: ({}).typo})", "_id"),
        ("deleteMany({_id: undefined})", "_id"),
        ("deleteMany({a: 1, b: {c: undefined}})", "b.c"),
        ("deleteMany({_id: {$in: [1, undefined]}})", "_id.$in.1"),
        ("deleteMany({_id: {$in: [1, , 2]}})", "_id.$in.1"),
        (
            "updateMany({$and: [{a: 1}, {_id: undefined}]}, {$set: {a: 2}})",
            "$and.1._id",
        ),
        ("updateOne({_id: undefined}, {$set: {a: 2}})", "_id"),
        ("replaceOne({_id: undefined}, {a: 2})", "_id"),
        ("findOneAndUpdate({_id: undefined}, {$set: {a: 2}})", "_id"),
        ("findOneAndReplace({_id: undefined}, {a: 2})", "_id"),
        ("findOneAndDelete({_id: undefined})", "_id"),
    ] {
        let op = format!("db.c.{}", &call[..call.find('(').unwrap()]);
        let js = format!("let m; try {{ db.c.{call} }} catch (e) {{ m = e.message }}; m");
        let want = trf(Msg::MongoUndefinedInFilter, &[("op", &op), ("path", &path)]);
        assert_eq!(scalar(&e, &js, 1).await, Bson::String(want), "{call}");
    }
    assert_eq!(log.take(), WriteCounts::default());
    assert!(server.ops().is_empty(), "{:?}", server.ops());
    assert_eq!(server.docs("loja", "c"), docs);
    // The refusal still comes first.
    let refusing = engine_on("fake://write-undefined", Policy::ReadOnly);
    assert!(matches!(
        refusing
            .eval("db.c.deleteMany({_id: undefined})", 1)
            .await
            .result,
        Err(DbError::OpRefused { .. })
    ));
    // Anywhere else it is `null`, and a whole argument is not given.
    reply(
        &e,
        "db.c.updateMany({a: 1}, {$set: {a: undefined}}, undefined)",
    )
    .await;
    reply(
        &e,
        "db.c.insertOne({_id: 3, b: [undefined], c: {d: undefined}})",
    )
    .await;
    assert_eq!(
        server.docs("loja", "c"),
        [
            doc! {"_id": 1, "a": null},
            doc! {"_id": 2},
            doc! {"_id": 3, "b": [null], "c": {"d": null}},
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn undefined_in_a_read_is_null() {
    register_fake_docs(FakeDocs::new("fake://read-undefined").collection(
        "loja",
        "c",
        vec![doc! {"_id": 1}],
    ));
    let e = engine_on("fake://read-undefined", Policy::ReadOnly);
    match e
        .eval(
            "db.c.find({a: undefined, b: {$in: [undefined]}}).sort({c: undefined})",
            1,
        )
        .await
        .result
    {
        Ok(Final::Cursor(PendingCursor {
            source: CursorSource::Unopened(CursorRequest::Find { spec, .. }),
            ..
        })) => {
            assert_eq!(spec.filter, doc! {"a": null, "b": {"$in": [null]}});
            assert_eq!(spec.sort, Some(doc! {"c": null}));
        }
        other => panic!("{:?}", other.err()),
    }
    // Options and whole arguments: not given.
    let js = "db.c.countDocuments(undefined, {limit: undefined, skip: undefined})";
    assert_eq!(scalar(&e, js, 1).await, Bson::Int32(1));
    // A stage that would vanish is still judged.
    assert!(matches!(
        e.eval("db.c.aggregate([{$match: {}}, {$out: undefined}])", 1)
            .await
            .result,
        Err(DbError::OpRefused { .. })
    ));
    // What a script shows is as before.
    let out = e
        .eval("print({a: undefined}); ({b: 1, a: undefined})", 1)
        .await;
    assert_eq!(out.log, ["{}"]);
    assert!(matches!(out.result, Ok(Final::Docs(d)) if d == [doc! {"b": 1}]));
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_to_the_server_s_collections_are_administrative() {
    let server = register_fake_docs(FakeDocs::new("fake://write-system"));
    let e = engine_on("fake://write-system", Policy::Unattended);
    for (js, op) in [
        // The server splits a namespace at its first dot.
        (
            "db.getSiblingDB('admin.system').users.renameCollection('x')",
            "db.users.renameCollection",
        ),
        (
            "__dbtui.call('deleteOne', 'admin.system', 'users', [{}])",
            "db.users.deleteOne",
        ),
        ("db.getSiblingDB('admin').x.insertOne({})", "db.x.insertOne"),
        (
            "db.getSiblingDB('config').x.updateOne({}, {$set: {a: 1}})",
            "db.x.updateOne",
        ),
        ("db.system.users.deleteOne({})", "db.system.users.deleteOne"),
        ("db.getCollection('system').drop()", "db.system.drop"),
        ("db.c.renameCollection('system.x')", "db.c.renameCollection"),
        ("db.createCollection('system.x')", "db.createCollection"),
        ("db.createView('system.x', 'c', [])", "db.createView"),
        ("db.getSiblingDB('local').dropDatabase()", "db.dropDatabase"),
        (
            "db.c.aggregate([{$out: {db: 'admin', coll: 'x'}}])",
            "db.c.aggregate",
        ),
    ] {
        assert_eq!(
            e.eval(js, 1).await.result.err(),
            Some(DbError::OpRefused {
                op: op.into(),
                class: OpClass::Admin,
                policy: Policy::Unattended,
            }),
            "{js}"
        );
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
    reply(&e, "db.systems.insertOne({})").await;
    assert_eq!(server.ops(), ["insertOne loja.systems"]);
    assert_eq!(
        scalar(&e, "db.system.users.countDocuments({})", 1).await,
        Bson::Int32(0)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_write_concern_counts_what_was_written() {
    let server = register_fake_docs(
        FakeDocs::new("fake://write-concern")
            .fail_write_concern("loja", "c", 1)
            .fail_write_concern("loja", "c", 2)
            .fail_write_concern("loja", "c", 3),
    );
    let (e, log) = engine_and_log("fake://write-concern", Policy::Free);
    for (call, affected) in [
        ("insertOne({_id: 1})", Some(1)),
        ("insertMany([{_id: 2}, {_id: 3}])", Some(2)),
        ("updateMany({}, {$set: {a: 1}})", None),
    ] {
        let js = format!("let m; try {{ db.c.{call} }} catch (e) {{ m = e.message }}; m");
        let Bson::String(message) = scalar(&e, &js, 1).await else {
            panic!("{call}: no error")
        };
        assert!(message.contains("replication timed out"), "{message}");
        let counts = log.take();
        assert_eq!(
            (counts.affected, counts.started, counts.done, counts.ended),
            (affected, 1, 1, 1),
            "{call}"
        );
    }
    assert_eq!(
        server.docs("loja", "c"),
        [1, 2, 3].map(|id| doc! {"_id": id, "a": 1})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_error_is_catchable() {
    let server = register_fake_docs(FakeDocs::new("fake://write-error").collection(
        "loja",
        "c",
        vec![doc! {"_id": 1}],
    ));
    let (e, log) = engine_and_log("fake://write-error", Policy::Free);
    let js = "let hit = ''; try { db.c.insertOne({_id: 1}) } catch (e) { hit = e.message }; hit";
    let Bson::String(message) = scalar(&e, js, 1).await else {
        panic!("not a string")
    };
    assert!(message.contains("E11000"), "{message}");
    assert_eq!(
        log.take(),
        WriteCounts {
            kind: Some(StatementKind::Insert),
            affected: None,
            started: 1,
            done: 0,
            ended: 1,
            outside: 1,
            kept: 0,
            commit_unknown: false,
            may_be_partial: false,
        }
    );
    assert_eq!(server.docs("loja", "c"), [doc! {"_id": 1}]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operation_without_an_answer_stays_in_flight() {
    let server = register_fake_docs(
        FakeDocs::new("fake://write-hold")
            .hold_write("loja", "c", 2)
            .fail_write("loja", "d", 1, DbError::ConnectionLost("gone".into())),
    );
    let (e, log) = engine_and_log("fake://write-hold", Policy::Free);
    let stop = e.interrupter();
    let js = "db.c.insertOne({_id: 1}); try { db.c.insertOne({_id: 2}) } catch (e) {} \
              db.c.insertOne({_id: 3})";
    let cancel = async {
        // Bounded: with no second write the checks below fail instead of this waiting.
        for _ in 0..1000 {
            if server.ops().len() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        stop.interrupt(1);
    };
    let (out, ()) = tokio::join!(e.eval(js, 1), cancel);
    assert_eq!(out.result.err(), Some(DbError::Cancelled));
    let counts = log.take();
    assert_eq!((counts.started, counts.done, counts.ended), (2, 1, 1));
    assert!(counts.in_flight());
    // Cancelled before it left: not even started.
    let out = e.eval("db.c.insertOne({_id: 4})", 1).await;
    assert_eq!(out.result.err(), Some(DbError::Cancelled));
    assert_eq!(log.take(), WriteCounts::default());
    // A lost connection says nothing of the operation either, and ends the statement.
    let out = e
        .eval(
            "try { db.d.insertOne({}) } catch (e) {} db.d.insertOne({})",
            2,
        )
        .await;
    assert_eq!(
        out.result.err(),
        Some(DbError::ConnectionLost("gone".into()))
    );
    let counts = log.take();
    assert_eq!((counts.started, counts.done, counts.ended), (1, 0, 0));
    assert_eq!(server.docs("loja", "c"), [doc! {"_id": 1}]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_getter_is_read_once() {
    let server = register_fake_docs(FakeDocs::new("fake://write-getter").collection(
        "loja",
        "c",
        vec![doc! {"_id": 1}, doc! {"_id": 2}],
    ));
    // Destructive (no filter) is refused here: the first read is what is judged and sent.
    let e = engine_on("fake://write-getter", Policy::UnattendedProduction);
    let js = "let n = 0; const args = [{}]; \
              Object.defineProperty(args, 0, {get() { return n++ ? {} : {_id: 1} }}); \
              [__dbtui.call('deleteMany', 'loja', 'c', args).deletedCount, n] + ''";
    assert_eq!(scalar(&e, js, 1).await, Bson::String("1,1".into()));
    assert_eq!(server.docs("loja", "c"), [doc! {"_id": 2}]);
    let js = "let k = 0; const f = {get _id() { return k++ ? {$gt: 0} : 7 }}; \
              [db.c.deleteMany(f).deletedCount, k] + ''";
    assert_eq!(scalar(&e, js, 1).await, Bson::String("0,1".into()));
    assert_eq!(server.docs("loja", "c"), [doc! {"_id": 2}]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_inside_a_getter_stops_the_write_around_it() {
    let server = register_fake_docs(FakeDocs::new("fake://write-nested"));
    let e = engine_on("fake://write-nested", Policy::UnattendedProduction);
    // A `Promise` executor drops the uncatchable error of the refusal.
    let js = "db.c.insertOne({get a() { new Promise(() => db.c.deleteMany({})); return 1 }})";
    assert_eq!(
        e.eval(js, 1).await.result.err(),
        Some(DbError::OpRefused {
            op: "db.c.deleteMany".into(),
            class: OpClass::Destructive,
            policy: Policy::UnattendedProduction,
        })
    );
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_comment_goes_on_writes() {
    let server = register_fake_docs(FakeDocs::new("fake://write-comment"));
    let e = engine_on("fake://write-comment", Policy::Free);
    for (n, js) in [
        "db.c.insertOne({_id: 1}, {comment: 'meu'})",
        "db.c.insertMany([{_id: 2}], {comment: {a: 1}})",
        "db.c.updateMany({_id: 1}, {$set: {a: 1}}, {comment: 'meu'})",
        "db.c.replaceOne({_id: 1}, {a: 1}, {comment: 'meu'})",
        "db.c.findOneAndDelete({_id: 1}, {comment: 'meu'})",
        "db.c.deleteMany({_id: 2}, {comment: 'meu'})",
    ]
    .into_iter()
    .enumerate()
    {
        let generation = n as u64 + 1;
        assert!(e.eval(js, generation).await.result.is_ok(), "{js}");
        assert_eq!(
            server.comments().last(),
            Some(&op_comment("t", generation)),
            "{js}"
        );
    }
    assert_eq!(server.comments().len(), 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_final_write_reply_is_log_not_grid() {
    register_fake_docs(FakeDocs::new("fake://write-final"));
    let e = engine_on("fake://write-final", Policy::Free);
    let shown = |id: i32| format!("{{\n  \"acknowledged\": true,\n  \"insertedId\": {id}\n}}");
    let logged = |out: Evaluated, log: &[String]| {
        assert!(matches!(out.result, Ok(Final::Nothing)));
        assert_eq!(out.log, log);
    };
    logged(e.eval("db.c.insertOne({_id: 1})", 1).await, &[shown(1)]);
    logged(
        e.eval("print('a'); r = db.c.insertOne({_id: 2})", 2).await,
        &["a".to_string(), shown(2)],
    );
    // The reply of an earlier statement, and one out of a promise.
    logged(e.eval("r", 3).await, &[shown(2)]);
    logged(
        e.eval("(async () => db.c.insertOne({_id: 3}))()", 4).await,
        &[shown(3)],
    );
    for (js, want) in [
        ("[r]", doc! {"acknowledged": true, "insertedId": 2}),
        ("({...r})", doc! {"acknowledged": true, "insertedId": 2}),
        ("db.c.findOneAndDelete({_id: 3})", doc! {"_id": 3}),
    ] {
        let out = e.eval(js, 5).await;
        assert!(out.log.is_empty(), "{js}: {:?}", out.log);
        match out.result {
            Ok(Final::Docs(docs)) => assert_eq!(docs, [want], "{js}"),
            _ => panic!("{js}: not a document"),
        }
    }
    assert_eq!(scalar(&e, "r.insertedId", 6).await, Bson::Int32(2));
    // Tampering with the builtins neither breaks the mark nor makes one.
    let js = "WeakSet.prototype.add = () => {}; WeakSet.prototype.has = () => true; \
              WeakSet = null; Reflect.apply = () => true; JSON.stringify = JSON.parse = () => '{}'; \
              Object.defineProperty(Array.prototype, 0, {set(v) { hit = 1 }, get() { hit = 1 }, configurable: true}); \
              Array.prototype[Symbol.iterator] = () => { hit = 1 }; \
              Object.prototype.toJSON = () => 'x'; db.c.insertOne({_id: 4})";
    logged(e.eval(js, 7).await, &[shown(4)]);
    assert_eq!(
        scalar(&e, "typeof hit", 8).await,
        Bson::String("undefined".into())
    );
    let out = e.eval("({acknowledged: true, insertedId: 1})", 9).await;
    assert!(matches!(out.result, Ok(Final::Docs(_))) && out.log.is_empty());
}

/// An argument past the ones a method takes would be dropped in silence, whatever it asked for.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_refuses_more_arguments_than_it_takes() {
    let server = register_fake_docs(FakeDocs::new("fake://write-extra"));
    let calls = [
        ("c.insertOne({}, {}", 2),
        ("c.insertMany([{}], {}", 2),
        ("c.updateOne({}, {$set: {a: 1}}, {}", 3),
        ("c.updateMany({}, {$set: {a: 1}}, {}", 3),
        ("c.replaceOne({}, {}, {}", 3),
        ("c.deleteOne({}, {}", 2),
        ("c.deleteMany({}, {}", 2),
        ("c.findOneAndUpdate({}, {$set: {a: 1}}, {}", 3),
        ("c.findOneAndReplace({}, {}, {}", 3),
        ("c.findOneAndDelete({}, {}", 2),
        ("c.bulkWrite([{insertOne: {document: {}}}], {}", 2),
        ("c.aggregate([{$out: 'x'}], {}", 2),
        ("aggregate([{$documents: []}, {$out: 'x'}], {}", 2),
        ("c.createIndex({a: 1}, {}", 2),
        ("c.createIndexes([{a: 1}], {}", 2),
        ("c.dropIndex('a_1'", 1),
        ("c.dropIndexes('a_1'", 1),
        ("c.renameCollection('x', true", 2),
        ("c.drop(", 0),
        ("createCollection('x', {}", 2),
        ("createView('x', 'c', [], {}", 4),
        ("dropDatabase(", 0),
        ("runCommand({fakeAdmin: 1}", 1),
        ("adminCommand({fakeAdmin: 1}", 1),
    ];
    for policy in [Policy::Free, Policy::Ask] {
        let (e, log) = engine_and_log("fake://write-extra", policy);
        for (call, max) in calls {
            let op = format!("db.{}", &call[..call.find('(').unwrap()]);
            let want = trf(Msg::MongoTooManyArguments, &[("op", &op), ("max", &max)]);
            // One given as `undefined` counts: what comes after it would be lost too.
            for extra in [
                "{w: 1}",
                "undefined",
                "undefined, {w: 1}",
                "1, 2, 3, 4, 5, 6, 7, 8, 9",
            ] {
                let comma = if max == 0 { "" } else { ", " };
                let js = format!("db.{call}{comma}{extra})");
                assert_eq!(failure(&e, &js).await, format!("TypeError: {want}"), "{js}");
            }
        }
        assert_eq!(log.take(), WriteCounts::default());
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
    // The refusal still comes first, and a read ignores them as ever.
    let e = engine_on("fake://write-extra", Policy::ReadOnly);
    assert!(matches!(
        e.eval("db.c.drop(1)", 1).await.result,
        Err(DbError::OpRefused { .. })
    ));
    let js = "db.c.find({}, {}, {}, 1).toArray(); db.c.aggregate([], {}, 1).toArray(); \
              db.runCommand({ping: 1}, 1); 1";
    assert_eq!(scalar(&e, js, 1).await, Bson::Int32(1));
}
