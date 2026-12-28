//! Indexes, collections, `$out` and raw commands.

use bson::doc;

use super::test_support::{engine_and_log, engine_on, failure, reply, scalar, unknown_option};
use super::*;
use crate::db::mongo::barrier::OpClass;
use crate::db::mongo::writes::WriteCounts;
use crate::db::testing::{register_fake_docs, FakeDocs};
use crate::db::types::StatementKind;

#[tokio::test(flavor = "multi_thread")]
async fn ddl_sends_the_commands() {
    let server = register_fake_docs(FakeDocs::new("fake://ddl-commands").collection(
        "loja",
        "c",
        vec![doc! {"_id": 1}],
    ));
    let (e, log) = engine_and_log("fake://ddl-commands", Policy::Free);
    let index = |keys: Document, name: &str| doc! {"key": keys, "name": name};
    let ok = doc! {"ok": 1};
    for (js, on, cmd, want) in [
        (
            "db.c.createIndexes([{a: 1}, {'b.x': -1, g: '2dsphere'}], {sparse: true})",
            "loja",
            doc! {"createIndexes": "c", "indexes": [
                {"key": {"a": 1}, "name": "a_1", "sparse": true},
                {"key": {"b.x": -1, "g": "2dsphere"}, "name": "b.x_-1_g_2dsphere", "sparse": true},
            ]},
            Bson::from(vec!["a_1", "b.x_-1_g_2dsphere"]),
        ),
        (
            "db.c.dropIndex('a_1')",
            "loja",
            doc! {"dropIndexes": "c", "index": "a_1"},
            Bson::Document(ok.clone()),
        ),
        (
            "db.c.dropIndex({'b.x': -1, g: '2dsphere'})",
            "loja",
            doc! {"dropIndexes": "c", "index": {"b.x": -1, "g": "2dsphere"}},
            Bson::Document(ok.clone()),
        ),
        (
            "db.c.createIndexes([{a: 1}, {b: 1}])",
            "loja",
            doc! {"createIndexes": "c", "indexes": [index(doc! {"a": 1}, "a_1"), index(doc! {"b": 1}, "b_1")]},
            Bson::from(vec!["a_1", "b_1"]),
        ),
        (
            "db.c.dropIndexes(['a_1', 'b_1'])",
            "loja",
            doc! {"dropIndexes": "c", "index": ["a_1", "b_1"]},
            Bson::Document(ok.clone()),
        ),
        (
            "db.c.dropIndexes()",
            "loja",
            doc! {"dropIndexes": "c", "index": "*"},
            Bson::Document(ok.clone()),
        ),
        (
            "db.c.renameCollection('d')",
            "admin",
            doc! {"renameCollection": "loja.c", "to": "loja.d", "dropTarget": false},
            Bson::Document(ok.clone()),
        ),
        (
            "db.createCollection('c', {capped: true, size: 4096, comment: 'meu'})",
            "loja",
            doc! {"create": "c", "capped": true, "size": 4096},
            Bson::Document(ok.clone()),
        ),
        (
            "db.d.renameCollection('c', true)",
            "admin",
            doc! {"renameCollection": "loja.d", "to": "loja.c", "dropTarget": true},
            Bson::Document(ok.clone()),
        ),
        (
            "db.createCollection('plain')",
            "loja",
            doc! {"create": "plain"},
            Bson::Document(ok.clone()),
        ),
        (
            "db.createView('v', 'c', [{$match: {a: 1}}])",
            "loja",
            doc! {"create": "v", "viewOn": "c", "pipeline": [{"$match": {"a": 1}}]},
            Bson::Document(ok),
        ),
        (
            "db.dropDatabase()",
            "loja",
            doc! {"dropDatabase": 1},
            Bson::Document(doc! {"ok": 1, "dropped": "loja"}),
        ),
    ] {
        // Seen from inside a document: a final reply is text.
        assert_eq!(
            reply(&e, &format!("({{r: {js}}})")).await,
            doc! {"r": want},
            "{js}"
        );
        let sent = server.commands().pop().unwrap();
        assert_eq!(sent.0, on, "{js}");
        // The order of the keys too: the first is the command.
        assert_eq!(sent.1.to_string(), cmd.to_string(), "{js}");
        assert_eq!(server.comments().pop().unwrap(), op_comment("t", 1), "{js}");
        assert_eq!(
            log.take(),
            WriteCounts {
                kind: Some(StatementKind::Ddl),
                affected: None,
                started: 1,
                done: 1,
                ended: 1,
                outside: 1,
                kept: 1,
                commit_unknown: false,
                may_be_partial: false,
            },
            "{js}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ddl_answers_that_are_scalars() {
    let server = register_fake_docs(FakeDocs::new("fake://ddl-scalars"));
    let (e, log) = engine_and_log("fake://ddl-scalars", Policy::Free);
    for (js, want) in [
        ("db.c.createIndex({a: 1, b: -1})", Bson::from("a_1_b_-1")),
        (
            "db.c.createIndex({d: 1}, {name: 'mine', expireAfterSeconds: 60})",
            Bson::from("mine"),
        ),
        ("db.c.createIndex({l: NumberLong(1)})", Bson::from("l_1")),
        ("db.c.drop()", Bson::Boolean(true)),
        ("db.c.drop()", Bson::Boolean(false)),
    ] {
        assert_eq!(scalar(&e, js, 1).await, want, "{js}");
        assert_eq!(log.take().kind, Some(StatementKind::Ddl), "{js}");
    }
    assert_eq!(
        server.commands()[1].1,
        doc! {"createIndexes": "c", "indexes": [
            {"key": {"d": 1}, "name": "mine", "expireAfterSeconds": 60},
        ]}
    );
    assert_eq!(server.ops().last().unwrap(), "drop loja.c");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_does_not_say_that_there_was_nothing_to_drop() {
    let host = "fake://ddl-drop-cluster";
    let fake = FakeDocs::new(host).collection("loja", "c", vec![doc! {"_id": 1}]);
    register_fake_docs(fake.sharded());
    let (e, _) = engine_and_log(host, Policy::Free);
    // Its answer is the same for the second one.
    for _ in 0..2 {
        assert_eq!(scalar(&e, "db.c.drop()", 1).await, Bson::Boolean(true));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ddl_arguments_are_never_coerced() {
    let server = register_fake_docs(FakeDocs::new("fake://ddl-args"));
    for policy in [Policy::Free, Policy::Ask] {
        let (e, log) = engine_and_log("fake://ddl-args", policy);
        for (call, msg, n) in [
            ("c.renameCollection()", Msg::MongoArgString, 1),
            // The barrier only sees the new name when it is a string.
            (
                "c.renameCollection({value: 'system.x'})",
                Msg::MongoArgString,
                1,
            ),
            ("c.renameCollection(['system.x'])", Msg::MongoArgString, 1),
            (
                "c.renameCollection(new String('system.x'))",
                Msg::MongoArgString,
                1,
            ),
            ("c.renameCollection('x', 1)", Msg::MongoArgBoolean, 2),
            (
                "c.renameCollection('x', {dropTarget: true})",
                Msg::MongoArgBoolean,
                2,
            ),
            ("createCollection()", Msg::MongoArgString, 1),
            ("createCollection(['system.x'])", Msg::MongoArgString, 1),
            ("createCollection('x', 1)", Msg::MongoArgDocument, 2),
            ("createView(['system.x'], 'c', [])", Msg::MongoArgString, 1),
            ("createView('x')", Msg::MongoArgString, 2),
            (
                "createView('x', 'c', {$match: {}})",
                Msg::MongoArgPipeline,
                3,
            ),
            ("createView('x', 'c', [1])", Msg::MongoArgPipeline, 3),
            ("createView('x', 'c', [], 1)", Msg::MongoArgDocument, 4),
            ("c.createIndex()", Msg::MongoArgDocument, 1),
            ("c.createIndex('a')", Msg::MongoArgDocument, 1),
            ("c.createIndexes({a: 1})", Msg::MongoArgDocuments, 1),
            ("c.createIndexes([])", Msg::MongoNoDocuments, 1),
            ("c.dropIndex()", Msg::MongoArgIndex, 1),
            ("c.dropIndex('*')", Msg::MongoArgIndex, 1),
            ("c.dropIndex(['a_1'])", Msg::MongoArgIndex, 1),
            // Most likely a mistyped name, which must not drop every index.
            ("c.dropIndexes(undefined)", Msg::MongoArgIndex, 1),
            ("c.dropIndexes(null)", Msg::MongoArgIndex, 1),
            ("c.dropIndexes(1)", Msg::MongoArgIndex, 1),
            ("c.dropIndexes(['a_1', undefined])", Msg::MongoArgIndex, 1),
            ("c.aggregate({$out: 'x'})", Msg::MongoArgPipeline, 1),
            ("c.aggregate([{$out: 'x'}, 1])", Msg::MongoArgPipeline, 1),
            ("runCommand()", Msg::MongoArgDocument, 1),
            ("runCommand([{ping: 1}])", Msg::MongoArgDocument, 1),
            ("adminCommand({})", Msg::MongoArgDocument, 1),
        ] {
            let op = format!("db.{}", &call[..call.find('(').unwrap()]);
            let want = trf(msg, &[("op", &op), ("n", &n)]);
            let got = failure(&e, &format!("db.{call}")).await;
            assert_eq!(got, format!("TypeError: {want}"), "{policy:?} {call}");
        }
        // An option that would replace what the barrier saw, or go past the server's checks.
        for (call, name) in [
            ("createCollection('x', {create: 'system.x'})", "create"),
            ("createCollection('x', {$db: 'admin'})", "$db"),
            ("createView('x', 'c', [], {create: 'system.x'})", "create"),
            ("createView('x', 'c', [], {viewOn: 'd'})", "viewOn"),
            ("createView('x', 'c', [], {pipeline: []})", "pipeline"),
            ("c.createIndex({a: 1}, {key: {b: 1}})", "key"),
            ("c.createIndexes([{a: 1}], {key: {b: 1}})", "key"),
        ] {
            let op = format!("db.{}", &call[..call.find('(').unwrap()]);
            let want = trf(Msg::MongoNotAnOption, &[("op", &op), ("name", &name)]);
            let got = failure(&e, &format!("db.{call}")).await;
            assert_eq!(got, format!("TypeError: {want}"), "{call}");
        }
        assert_eq!(log.take(), WriteCounts::default());
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_is_read_once_by_the_barrier_and_the_command() {
    let server =
        register_fake_docs(FakeDocs::new("fake://ddl-getter").collection("loja", "c", vec![]));
    let e = engine_on("fake://ddl-getter", Policy::Unattended);
    let js = "let n = 0; const args = ['x']; \
              Object.defineProperty(args, 0, {get() { return n++ ? 'system.x' : 'd' }}); \
              __dbtui.call('renameCollection', 'loja', 'c', args)";
    assert!(e.eval(js, 1).await.result.is_ok());
    assert_eq!(server.commands()[0].1.get_str("to").unwrap(), "loja.d");
    // Indexes of the server's own collections, and a database of its own.
    for js in [
        "db.system.views.createIndexes([{a: 1}])",
        "db.system.views.dropIndexes()",
        "db.getSiblingDB('admin').createCollection('x')",
    ] {
        assert!(
            matches!(
                e.eval(js, 1).await.result,
                Err(DbError::OpRefused {
                    class: OpClass::Admin,
                    ..
                })
            ),
            "{js}"
        );
    }
    assert_eq!(server.commands().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_write_concern_of_ddl_is_an_error() {
    let server =
        register_fake_docs(FakeDocs::new("fake://ddl-concern").fail_write_concern("loja", "c", 1));
    let (e, log) = engine_and_log("fake://ddl-concern", Policy::Free);
    let want = trf(
        Msg::MongoWriteConcernFailed,
        &[("error", &"waiting for replication timed out")],
    );
    assert_eq!(
        failure(&e, "db.createCollection('c')").await,
        format!("Error: {want}")
    );
    let counts = log.take();
    assert_eq!((counts.done, counts.ended), (1, 1));
    assert_eq!(server.ops(), ["command loja create"]);
    // A command of the user's own shows the server's reply as it is.
    register_fake_docs(FakeDocs::new("fake://raw-concern").fail_write_concern("loja", "c", 1));
    let (e, log) = engine_and_log("fake://raw-concern", Policy::Free);
    let got = reply(&e, "db.runCommand({create: 'c'})").await;
    assert!(got.contains_key("writeConcernError"), "{got}");
    assert_eq!(log.take().done, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn out_runs_even_when_nobody_reads_the_cursor() {
    let docs = vec![doc! {"_id": 1}, doc! {"_id": 2}];
    let server = register_fake_docs(
        FakeDocs::new("fake://out-unread")
            .collection("loja", "a", docs.clone())
            .fail_write(
                "loja",
                "bad",
                1,
                DbError::Query {
                    message: "boom".into(),
                    position: None,
                },
            ),
    );
    let (e, log) = engine_and_log("fake://out-unread", Policy::Free);
    let out = e
        .eval(
            "db.a.aggregate([{$out: 'b'}], {allowDiskUse: true}); print('ok')",
            1,
        )
        .await;
    assert!(out.result.is_ok());
    assert_eq!(out.log, ["ok"]);
    assert_eq!(server.docs("loja", "b"), docs);
    assert_eq!(
        log.take(),
        WriteCounts {
            kind: Some(StatementKind::Insert),
            affected: None,
            started: 1,
            done: 1,
            ended: 1,
            outside: 1,
            kept: 1,
            commit_unknown: false,
            may_be_partial: false,
        }
    );
    // It ran, once, and its cursor has nothing left.
    assert_eq!(
        scalar(
            &e,
            "const c = db.a.aggregate([{$out: 'b'}]); c.toArray().length",
            2
        )
        .await,
        Bson::Int32(0)
    );
    assert_eq!(
        scalar(&e, "try { c.batchSize(5) } catch (e) { e.message }", 3).await,
        Bson::String(tr(Msg::MongoCursorUsed).into())
    );
    match e.eval("db.a.aggregate([{$out: 'b'}])", 4).await.result {
        Ok(Final::Cursor(PendingCursor {
            buffered,
            source: CursorSource::Exhausted,
        })) => assert!(buffered.is_empty()),
        _ => panic!("not a spent cursor"),
    }
    assert_eq!(server.ops(), ["out loja.b"; 3]);
    assert!(server.cursor_requests().is_empty());
    // Its error comes at the call, and is catchable.
    assert_eq!(
        scalar(
            &e,
            "try { db.a.aggregate([{$out: 'bad'}]); 1 } catch (e) { e.message }",
            5
        )
        .await,
        Bson::from("boom")
    );
    let list = "allowDiskUse, batchSize, bypassDocumentValidation, collation, comment, hint, \
                let, maxTimeMS, readConcern, writeConcern";
    let sent = server.ops().len();
    assert_eq!(
        failure(&e, "db.a.aggregate([{$out: 'b'}], {alowDiskUse: true})").await,
        format!(
            "TypeError: {}",
            unknown_option("aggregate", "alowDiskUse", list)
        )
    );
    assert_eq!(server.ops().len(), sent);
}

#[tokio::test(flavor = "multi_thread")]
async fn out_never_runs_without_a_cursor_to_answer() {
    let server = register_fake_docs(FakeDocs::new("fake://out-cursors"));
    let e = engine_on("fake://out-cursors", Policy::Free);
    // The cursors of a statement are closed when it ends: past the limit, nothing is sent.
    let js = "const all = []; \
              try { for (;;) all.push(db.a.aggregate([{$out: 'b'}])) } catch (e) {} all.length";
    let Bson::Int32(made) = scalar(&e, js, 1).await else {
        panic!("not a number")
    };
    assert_eq!(server.ops().len(), usize::try_from(made).unwrap());
    // Nor is anything asked.
    let e = engine_on("fake://out-cursors", Policy::Ask);
    let js = "const all = []; for (let i = 0; i < 1000; i++) all.push(db.a.find()); \
              db.a.aggregate([{$out: 'b'}])";
    let want = trf(Msg::MongoTooManyCursors, &[("n", &1000)]);
    assert_eq!(failure(&e, js).await, format!("Error: {want}"));
}

/// The object of a cursor is made while a write waits to be sent: user code run then could
/// send another before it, or be what stops it.
#[tokio::test(flavor = "multi_thread")]
async fn no_user_code_runs_while_a_cursor_is_made() {
    let docs = vec![doc! {"_id": 1}];
    let server = register_fake_docs(FakeDocs::new("fake://out-getter").collection(
        "loja",
        "a",
        docs.clone(),
    ));
    let e = engine_on("fake://out-getter", Policy::Free);
    // What `defineProperty` reads of a descriptor with a prototype.
    let js = "var hits = 0; \
              for (const key of ['get', 'set', 'value', 'writable', 'enumerable', 'configurable']) \
                Object.defineProperty(Object.prototype, key, {__proto__: null, configurable: true, \
                  get() { hits++; db.x.insertOne({}); }}); \
              db.a.aggregate([{$out: 'b'}]); \
              const n = db.a.find().map(d => d._id).length; \
              [n, hits]";
    match e.eval(js, 1).await.result {
        Ok(Final::Values(got)) => assert_eq!(got, [Bson::Int32(1), Bson::Int32(0)]),
        Err(e) => panic!("{e:?}"),
        Ok(_) => panic!("not the two numbers"),
    }
    assert_eq!(server.docs("loja", "b"), docs);
    assert_eq!(server.ops(), ["out loja.b", "find loja.a", "close loja.a"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn aggregate_options_reach_the_server() {
    let server = register_fake_docs(FakeDocs::new("fake://aggregate-options").collection(
        "loja",
        "c",
        vec![doc! {"_id": 1}],
    ));
    let e = engine_on("fake://aggregate-options", Policy::ReadOnly);
    let js = "db.c.aggregate([], {allowDiskUse: true, maxTimeMS: 5, hint: 'a_1', \
              batchSize: undefined, comment: 'meu'}).batchSize(7).toArray().length";
    assert_eq!(scalar(&e, js, 1).await, Bson::Int32(1));
    assert_eq!(
        server.cursor_requests(),
        [CursorRequest::Aggregate {
            db: "loja".into(),
            coll: Some("c".into()),
            pipeline: vec![],
            batch_size: Some(7),
            max_time_ms: Some(5),
            hint: Some("a_1".into()),
            options: doc! {"allowDiskUse": true},
        }]
    );
    let sent = server.ops().len();
    let list = "allowDiskUse, batchSize, bypassDocumentValidation, collation, comment, hint, \
                let, maxTimeMS, readConcern, writeConcern";
    for call in ["db.c.aggregate", "db.aggregate"] {
        assert_eq!(
            failure(&e, &format!("{call}([], {{alowDiskUse: true}})")).await,
            format!(
                "TypeError: {}",
                unknown_option("aggregate", "alowDiskUse", list)
            )
        );
        for options in ["1", "{maxTimeMS: '5'}", "{batchSize: -1}", "{hint: 1}"] {
            let got = failure(&e, &format!("{call}([], {options})")).await;
            assert!(got.starts_with("TypeError"), "{options}: {got}");
        }
    }
    assert_eq!(server.ops().len(), sent, "nothing was sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_commands_run_only_when_free() {
    let server = register_fake_docs(FakeDocs::new("fake://admin-free"));
    let (e, log) = engine_and_log("fake://admin-free", Policy::Free);
    for (js, on) in [
        ("db.runCommand({fakeAdmin: 1, comment: 'meu'})", "loja"),
        ("db.runCommand('fakeAdmin')", "loja"),
        ("db.adminCommand({fakeAdmin: 1})", "admin"),
    ] {
        assert_eq!(reply(&e, js).await, doc! {"ok": 1}, "{js}");
        assert_eq!(
            server.commands().pop(),
            Some((on.to_string(), doc! {"fakeAdmin": 1})),
            "{js}"
        );
        assert_eq!(server.comments().pop().unwrap(), op_comment("t", 1));
        assert_eq!(
            log.take(),
            WriteCounts {
                kind: Some(StatementKind::Other),
                affected: None,
                started: 1,
                done: 1,
                ended: 1,
                outside: 1,
                kept: 1,
                commit_unknown: false,
                may_be_partial: false,
            }
        );
    }
    let sent = server.ops().len();
    let e = engine_on("fake://admin-free", Policy::Unattended);
    assert_eq!(
        e.eval("db.runCommand({fakeAdmin: 1})", 1)
            .await
            .result
            .err(),
        Some(DbError::OpRefused {
            op: "db.runCommand".into(),
            class: OpClass::Admin,
            policy: Policy::Unattended,
        })
    );
    assert_eq!(server.ops().len(), sent);
}

#[tokio::test(flavor = "multi_thread")]
async fn undefined_where_it_would_widen_a_write_is_an_error() {
    let server = register_fake_docs(FakeDocs::new("fake://undefined-more"));
    let (e, log) = engine_and_log("fake://undefined-more", Policy::Free);
    let (filter, command) = (Msg::MongoUndefinedInFilter, Msg::MongoUndefinedInCommand);
    for (call, msg, path) in [
        (
            "c.bulkWrite([{insertOne: {document: {a: undefined}}}, {deleteOne: {filter: {a: 1}}}, \
             {updateOne: {filter: {a: undefined}, update: {$set: {a: 1}}}}])",
            filter,
            "[2].updateOne.filter.a",
        ),
        (
            "c.bulkWrite([{deleteMany: {filter: {b: {$in: [undefined]}}}}])",
            filter,
            "[0].deleteMany.filter.b.$in.0",
        ),
        (
            "c.bulkWrite([{deleteMany: {filter: undefined}}])",
            filter,
            "[0].deleteMany.filter",
        ),
        (
            "c.bulkWrite([{updateOne: {filter: {}, update: {$set: {'a.$[x].b': 1}}, \
             arrayFilters: [{'x.c': undefined}]}}])",
            filter,
            "[0].updateOne.arrayFilters.0.x.c",
        ),
        (
            "c.updateMany({a: 1}, {$set: {'a.$[x].b': 1}}, {arrayFilters: [{'x.c': undefined}]})",
            filter,
            "arrayFilters.0.x.c",
        ),
        (
            "c.findOneAndUpdate({}, {$set: {'a.$[x]': 1}}, {arrayFilters: [{x: undefined}]})",
            filter,
            "arrayFilters.0.x",
        ),
        (
            "runCommand({delete: 'c', deletes: [{q: {_id: undefined}, limit: 0}]})",
            command,
            "deletes.0.q._id",
        ),
        (
            "adminCommand({setParameter: 1, x: undefined})",
            command,
            "x",
        ),
    ] {
        let op = format!("db.{}", &call[..call.find('(').unwrap()]);
        let want = trf(msg, &[("op", &op), ("path", &path)]);
        assert_eq!(
            scalar(
                &e,
                &format!("try {{ db.{call} }} catch (e) {{ e.message }}"),
                1
            )
            .await,
            Bson::String(want),
            "{call}"
        );
    }
    assert_eq!(log.take(), WriteCounts::default());
    assert!(server.ops().is_empty(), "{:?}", server.ops());
    // The refusal still comes first, and a read keeps its `null`.
    let e = engine_on("fake://undefined-more", Policy::ReadOnly);
    assert!(matches!(
        e.eval("db.runCommand({drop: undefined})", 1).await.result,
        Err(DbError::OpRefused { .. })
    ));
    reply(&e, "db.runCommand({ping: undefined})").await;
    assert_eq!(server.commands()[0].1, doc! {"ping": null});
    // Outside the filters it is `null`.
    let e = engine_on("fake://undefined-more", Policy::Free);
    reply(
        &e,
        "db.c.bulkWrite([{insertOne: {document: {_id: 1, a: undefined}}}])",
    )
    .await;
    assert_eq!(server.docs("loja", "c"), [doc! {"_id": 1, "a": null}]);
}
