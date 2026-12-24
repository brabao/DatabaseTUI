//! Reads, cursors and the barrier of the shell API.

use bson::doc;

use tokio::sync::mpsc::UnboundedReceiver;

use super::test_support::{
    asking_engine, engine_on, engine_with_limits, failure, scalar, unknown_option,
};
use super::*;
use crate::db::mongo::backend::{
    FindSpec, COUNT_OPTIONS, DISTINCT_OPTIONS, ESTIMATED_COUNT_OPTIONS, FIND_ONE_OPTIONS,
    FIND_OPTIONS, READ_CONCERN_LEVELS,
};
use crate::db::mongo::barrier::OpClass;
use crate::db::testing::{register_fake_docs, FakeDocs, FakeDocsServer};

fn pedidos(host: &str) -> FakeDocsServer {
    register_fake_docs(FakeDocs::new(host).collection(
        "loja",
        "pedidos",
        vec![
            doc! {"_id": 1, "status": "pago", "n": 10},
            doc! {"_id": 2, "status": "aberto", "n": 20},
            doc! {"_id": 3, "status": "pago", "n": 30},
        ],
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn find_is_lazy_and_reads_on_demand() {
    let server = pedidos("fake://shell-find");
    let e = engine_on("fake://shell-find", Policy::ReadOnly);
    match e
        .eval(
            "db.pedidos.find({status: 'pago'}).sort({n: -1}).limit(2)",
            1,
        )
        .await
        .result
    {
        Ok(Final::Cursor(PendingCursor {
            buffered,
            source: CursorSource::Unopened(CursorRequest::Find { db, coll, spec }),
        })) => {
            assert!(buffered.is_empty());
            assert_eq!((db.as_str(), coll.as_str()), ("loja", "pedidos"));
            assert_eq!(
                (spec.filter, spec.sort, spec.limit),
                (doc! {"status": "pago"}, Some(doc! {"n": -1}), Some(2))
            );
        }
        other => panic!("{:?}", other.err()),
    }
    assert!(server.ops().is_empty());
    assert_eq!(
        scalar(&e, "db.pedidos.find().toArray().length", 2).await,
        Bson::Int32(3)
    );
    assert_eq!(server.ops()[0], "find loja.pedidos");
    assert_eq!(server.comments()[0], op_comment("t", 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn read_methods() {
    pedidos("fake://shell-reads");
    let e = engine_on("fake://shell-reads", Policy::ReadOnly);
    for (js, want) in [
        ("db.pedidos.findOne({_id: 2}).n", Bson::Int32(20)),
        (
            "db.pedidos.countDocuments({status: 'pago'})",
            Bson::Int32(2),
        ),
        (
            "db['pedidos'].find({status: 'pago'}).count()",
            Bson::Int32(2),
        ),
        (
            "db.getCollection('pedidos').estimatedDocumentCount()",
            Bson::Int32(3),
        ),
        ("db.pedidos.distinct('status').length", Bson::Int32(2)),
        (
            "db.getSiblingDB('outro').getName()",
            Bson::String("outro".into()),
        ),
        (
            "db.getCollection('a.b').getName()",
            Bson::String("a.b".into()),
        ),
        (
            "db.pedidos.sub.getFullName()",
            Bson::String("loja.pedidos.sub".into()),
        ),
        (
            "db.getCollectionNames().join()",
            Bson::String("pedidos".into()),
        ),
        ("db.runCommand({ping: 1}).ok", Bson::Int32(1)),
        (
            "let s = 0; db.pedidos.find().forEach(d => s += d.n); s",
            Bson::Int32(60),
        ),
        (
            "db.pedidos.find().map(d => d._id).join()",
            Bson::String("1,2,3".into()),
        ),
        (
            "const c = db.pedidos.find(); c.next(); c.hasNext()",
            Bson::Boolean(true),
        ),
        (
            "typeof db.pedidos.then + typeof db.then + typeof db.pedidos.find().then",
            Bson::String("undefinedundefinedundefined".into()),
        ),
        (
            "(async () => (await db.pedidos.findOne({_id: 1})).n)()",
            Bson::Int32(10),
        ),
        (
            "(async () => (await db.pedidos.find()).toArray().length)()",
            Bson::Int32(3),
        ),
        (
            "db.pedidos.aggregate([{$match: {status: 'pago'}}]).toArray().length",
            Bson::Int32(2),
        ),
    ] {
        assert_eq!(scalar(&e, js, 1).await, want, "{js}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn other_reads_and_their_errors() {
    let server = pedidos("fake://shell-other");
    let e = engine_on("fake://shell-other", Policy::ReadOnly);
    let text = |s: &str| Bson::String(s.into());
    for (js, want) in [
        ("db.pedidos.getIndexes()[0].name", text("_id_")),
        ("db.pedidos.stats().count", Bson::Int64(3)),
        ("db.stats().objects", Bson::Int64(3)),
        (
            "db.getCollectionInfos({name: 'pedidos'}).length",
            Bson::Int32(1),
        ),
        ("db.getCollectionInfos({name: 'x'}).length", Bson::Int32(0)),
        ("db.getCollectionInfos()[0].type", text("collection")),
        ("db.runCommand('ping').ok", Bson::Int32(1)),
        ("db.pedidos.count({status: 'aberto'})", Bson::Int32(1)),
        (
            "db.pedidos.countDocuments({}, {skip: 1, limit: 1})",
            Bson::Int32(1),
        ),
        (
            "db.pedidos.find().skip(1).limit(1).count()",
            Bson::Int32(1),
        ),
        (
            "db.pedidos.find({}, {n: 0}).toArray()[0].n === undefined",
            Bson::Boolean(true),
        ),
        (
            "db.pedidos.find().sort({n: -1}).projection({n: 1}).toArray()[0]._id",
            Bson::Int32(3),
        ),
        (
            "db.pedidos.find().pretty().hint({_id: 1}).maxTimeMS(5).toArray().length",
            Bson::Int32(3),
        ),
        (
            "db.pedidos.aggregate([]).batchSize(1).maxTimeMS(5).pretty().toArray().length",
            Bson::Int32(3),
        ),
        (
            "String(db.pedidos) + ' ' + db + ' ' + JSON.stringify({c: db.pedidos})",
            text("loja.pedidos loja {\"c\":\"loja.pedidos\"}"),
        ),
        (
            "Object.getPrototypeOf(db.pedidos).find === db.pedidos.find",
            Bson::Boolean(true),
        ),
        ("db.pedidos.sub", text("loja.pedidos.sub")),
        ("db", text("loja")),
        // Server errors are ordinary, catchable errors.
        (
            "try { db.runCommand({serverStatus: 1}) } catch (e) { e.message }",
            text("fake: unsupported command"),
        ),
        // So are wrong arguments.
        (
            "try { db.pedidos.find(5) } catch (e) { e instanceof TypeError }",
            Bson::Boolean(true),
        ),
        (
            "try { db.pedidos.find().limit('x') } catch (e) { e instanceof TypeError }",
            Bson::Boolean(true),
        ),
        (
            "try { db.pedidos.distinct(1) } catch (e) { e instanceof TypeError }",
            Bson::Boolean(true),
        ),
        (
            "try { db.pedidos.aggregate([1]) } catch (e) { e instanceof TypeError }",
            Bson::Boolean(true),
        ),
        (
            "try { db.getCollectionInfos({name: {$in: ['a']}}) } catch (e) { e instanceof TypeError }",
            Bson::Boolean(true),
        ),
        (
            "try { Object.getPrototypeOf(db.pedidos).find.call({}) } catch (e) { e instanceof TypeError }",
            Bson::Boolean(true),
        ),
    ] {
        assert_eq!(scalar(&e, js, 1).await, want, "{js}");
    }
    // The operation comment is always the session's.
    assert!(e
        .eval("db.runCommand({ping: 1, comment: 'mine'})", 7)
        .await
        .result
        .is_ok());
    assert_eq!(server.comments().last().unwrap(), &op_comment("t", 7));
    assert!(e.eval("db.adminCommand({ping: 1})", 8).await.result.is_ok());
    assert_eq!(server.ops().last().unwrap(), "command admin ping");
    // `use` moves `db`.
    e.set_database("outro").await.unwrap();
    assert_eq!(scalar(&e, "db.getName()", 9).await, text("outro"));
    // The shell's errors are made without running user code (no setter of a prototype).
    assert_eq!(
        scalar(
            &e,
            "Object.defineProperty(Error.prototype, 'message', {set() { ran = 1 }}); \
             try { db.pedidos.find(5) } catch (e) {} \
             try { db.runCommand({serverStatus: 1}) } catch (e) {} typeof ran",
            10
        )
        .await,
        text("undefined")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_state_lives_in_rust() {
    let server = pedidos("fake://shell-cursor-state");
    let e = engine_on("fake://shell-cursor-state", Policy::ReadOnly);
    // A cursor read in part ends the statement with what is left.
    match e
        .eval("const c = db.pedidos.find().batchSize(2); c.next(); c", 1)
        .await
        .result
    {
        Ok(Final::Cursor(PendingCursor {
            buffered,
            source: CursorSource::Open(_),
        })) => assert_eq!(buffered, vec![doc! {"_id": 2, "status": "aberto", "n": 20}]),
        other => panic!("{:?}", other.err()),
    }
    // The session took it: the variable now reads nothing.
    assert_eq!(scalar(&e, "c.hasNext()", 2).await, Bson::Boolean(false));
    // Once read, a cursor cannot change.
    assert_eq!(
        scalar(
            &e,
            "const d = db.pedidos.find(); d.hasNext(); try { d.limit(1) } catch (e) { e.message }",
            3
        )
        .await,
        Bson::String(tr(Msg::MongoCursorUsed).into())
    );
    // What the barrier saw is in Rust: the JavaScript object only holds an id.
    match e
        .eval(
            "const a = db.pedidos.aggregate([{$match: {}}]); \
             try { a.__cursor = 99 } catch (e) {} Object.keys(a).length + 1 && a",
            4,
        )
        .await
        .result
    {
        Ok(Final::Cursor(PendingCursor {
            source:
                CursorSource::Unopened(CursorRequest::Aggregate {
                    db, coll, pipeline, ..
                }),
            ..
        })) => {
            assert_eq!((db.as_str(), coll.as_deref()), ("loja", Some("pedidos")));
            assert_eq!(pipeline, vec![doc! {"$match": {}}]);
        }
        other => panic!("{:?}", other.err()),
    }
    // A cursor nothing holds any more is closed.
    assert_eq!(
        scalar(&e, "db.pedidos.find().next()._id", 5).await,
        Bson::Int32(1)
    );
    assert_eq!(
        server.ops().last().map(String::as_str),
        Some("close loja.pedidos")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_methods_list_what_exists() {
    pedidos("fake://shell-nomethod");
    let e = engine_on("fake://shell-nomethod", Policy::ReadOnly);
    let err = e.eval("db.pedidos.fnd()", 1).await.result.err().unwrap();
    let DbError::Query { message, position } = err else {
        panic!()
    };
    assert!(message.contains("'fnd'"), "{message}");
    // Every method, the ones only the barrier answers included, in alphabetical order.
    for name in [
        "countDocuments",
        "distinct",
        "insertOne",
        "count, countDocuments",
    ] {
        assert!(message.contains(name), "{name}: {message}");
    }
    assert!(message.ends_with(
        "aggregate, bulkWrite, count, countDocuments, createIndex, createIndexes, \
         deleteMany, deleteOne, distinct, drop, dropIndex, dropIndexes, \
         estimatedDocumentCount, find, findOne, findOneAndDelete, findOneAndReplace, \
         findOneAndUpdate, getFullName, getIndexes, getName, insertMany, insertOne, \
         renameCollection, replaceOne, stats, updateMany, updateOne"
    ));
    // The position is in the statement, never in the prelude.
    assert!(
        matches!(position, Some(p) if p < "db.pedidos.fnd()".len()),
        "{position:?}"
    );
    let err = e
        .eval("db.pedidos.find().sortt({})", 2)
        .await
        .result
        .err()
        .unwrap();
    assert!(err.localized().contains("'sortt'"));
    let err = e
        .eval("db.pedidos.aggregate([]).sort({a: 1})", 3)
        .await
        .result
        .err()
        .unwrap();
    assert!(err.localized().contains("'sort'"));
    let err = e.eval("db.fnd()", 3).await.result.err().unwrap();
    assert!(err.localized().contains("getSiblingDB"), "{err:?}");
    // The error of a method that does not exist is a common TypeError: catchable.
    assert!(e
        .eval("try { db.pedidos.fnd() } catch (e) { 1 }", 4)
        .await
        .result
        .is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn every_non_read_is_refused_before_the_backend() {
    let server = pedidos("fake://shell-refuse");
    let e = engine_on("fake://shell-refuse", Policy::ReadOnly);
    for (js, op, class) in [
        (
            "db.pedidos.insertOne({a: 1})",
            "db.pedidos.insertOne",
            OpClass::Write,
        ),
        (
            "db.pedidos.deleteMany({})",
            "db.pedidos.deleteMany",
            OpClass::Destructive,
        ),
        (
            "db.pedidos.deleteMany({a: 1})",
            "db.pedidos.deleteMany",
            OpClass::Write,
        ),
        (
            "db.pedidos.updateMany({}, {$set: {a: 1}})",
            "db.pedidos.updateMany",
            OpClass::Destructive,
        ),
        (
            "db.pedidos.bulkWrite([{deleteMany: {filter: {}}}])",
            "db.pedidos.bulkWrite",
            OpClass::Destructive,
        ),
        // An item that is not a document counts as the strongest (fail closed).
        (
            "db.pedidos.bulkWrite([{insertOne: {document: {}}}, 1])",
            "db.pedidos.bulkWrite",
            OpClass::Destructive,
        ),
        (
            "db.pedidos.aggregate([{$match: {}}, {$out: 'x'}])",
            "db.pedidos.aggregate",
            OpClass::Write,
        ),
        ("db.pedidos.drop()", "db.pedidos.drop", OpClass::Destructive),
        ("db.dropDatabase()", "db.dropDatabase", OpClass::Destructive),
        (
            "db.runCommand({dropDatabase: 1})",
            "db.runCommand",
            OpClass::Admin,
        ),
        (
            "db.adminCommand({killOp: 1, op: 5})",
            "db.adminCommand",
            OpClass::Admin,
        ),
    ] {
        let got = e.eval(js, 1).await.result.err();
        assert_eq!(
            got,
            Some(DbError::OpRefused {
                op: op.into(),
                class,
                policy: Policy::ReadOnly
            }),
            "{js}"
        );
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_nobody_can_answer_is_a_no() {
    let server = pedidos("fake://shell-ask");
    let e = engine_on("fake://shell-ask", Policy::Ask);
    for (js, op) in [
        (
            "db.pedidos.updateMany({}, {$set: {a: 1}})",
            "db.pedidos.updateMany",
        ),
        (
            "try { db.pedidos.deleteMany({}) } catch (e) {} db.pedidos.find().toArray()",
            "db.pedidos.deleteMany",
        ),
        ("db.getSiblingDB('admin').x.insertOne({})", "db.x.insertOne"),
        ("db.pedidos.drop()", "db.pedidos.drop"),
        (
            "db.pedidos.bulkWrite([{insertOne: {document: {}}}, {deleteMany: {filter: {}}}])",
            "db.pedidos.bulkWrite",
        ),
        ("db.adminCommand({killOp: 1, op: 5})", "db.adminCommand"),
    ] {
        let got = e.eval(js, 1).await.result.err();
        assert_eq!(got, Some(DbError::OpDeclined { op: op.into() }), "{js}");
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

/// Runs `js` on `e`, answering the questions that come with `answers`, in order (any other
/// is dropped); what each one showed, and the statement's error.
async fn answering(
    (e, questions): &mut (Engine, UnboundedReceiver<OpQuestion>),
    js: &str,
    answers: &[bool],
) -> (Vec<String>, Option<DbError>) {
    let mut asked = Vec::new();
    let mut answers = answers.iter();
    let run = e.eval(js, 1);
    tokio::pin!(run);
    loop {
        tokio::select! {
            biased;
            Some(q) = questions.recv() => {
                if let Some(allow) = answers.next() {
                    q.answer(*allow);
                }
                asked.push(q.detail);
            }
            out = &mut run => return (asked, out.result.err()),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_operation_ends_the_script() {
    let server = register_fake_docs(FakeDocs::new("fake://ask-no"));
    let mut e = asking_engine("fake://ask-no");
    let js = "try { db.c.drop() } catch (e) {}; db.d.insertOne({})";
    // The second time the question is dropped without an answer.
    for answers in [&[false][..], &[]] {
        let (asked, error) = answering(&mut e, js, answers).await;
        assert_eq!(asked, ["loja.c.drop()"]);
        let op = "db.c.drop".to_string();
        assert_eq!(error, Some(DbError::OpDeclined { op }));
    }
    // Paths of QuickJS-ng that drop an uncatchable error.
    let js = "new Promise(() => { db.c.drop() }).catch(() => {}); db.d.insertOne({})";
    let (asked, error) = answering(&mut e, js, &[false]).await;
    assert_eq!(asked.len(), 1);
    assert!(
        matches!(error, Some(DbError::OpDeclined { .. })),
        "{error:?}"
    );
    assert!(server.ops().is_empty(), "{:?}", server.ops());
    // The engine goes on.
    assert_eq!(scalar(&e.0, "1", 1).await, Bson::Int32(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_confirmed_operation_runs() {
    let server = pedidos("fake://ask-yes");
    let mut e = asking_engine("fake://ask-yes");
    // One question for each operation that needs one, a `bulkWrite` as a whole.
    let js = "const n = db.pedidos.countDocuments(); db.pedidos.insertOne({}); \
              db.pedidos.bulkWrite([{deleteMany: {filter: {}}}, {insertOne: {document: {_id: 1}}}]); \
              db.pedidos.deleteMany({}); db.getSiblingDB('outro').dropDatabase()";
    let (asked, error) = answering(&mut e, js, &[true; 3]).await;
    assert_eq!(error, None);
    let kinds: &dyn std::fmt::Display = &"deleteMany: 1, insertOne: 1 (14 B)";
    let words = trf(
        Msg::MongoBulkDestructive,
        &[("n", &2), ("kinds", kinds), ("k", &1)],
    );
    let items = r#"[0] {"deleteMany":{"filter":{}}}, [1] {"insertOne":{"document":{"_id":1}}}"#;
    assert_eq!(
        asked,
        [
            format!("loja.pedidos.bulkWrite({words}{items})"),
            "loja.pedidos.deleteMany({})".into(),
            "outro.dropDatabase()".into(),
        ]
    );
    assert!(server.docs("loja", "pedidos").is_empty());
    // A yes is for one operation: the next one asks again.
    let (asked, error) = answering(&mut e, "db.x.drop(); db.y.drop()", &[true, false]).await;
    assert_eq!(asked, ["loja.x.drop()", "loja.y.drop()"]);
    assert_eq!(
        error,
        Some(DbError::OpDeclined {
            op: "db.y.drop".into()
        })
    );
    let ops = server.ops();
    assert!(
        ops.contains(&"drop loja.x".into()) && !ops.contains(&"drop loja.y".into()),
        "{ops:?}"
    );
}

/// What is asked is what is sent: a value that answers differently each time it is read was
/// read once, and a malformed call or a refusal asks nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_question_shows_what_is_sent() {
    let server = register_fake_docs(FakeDocs::new("fake://ask-shows"));
    let mut e = asking_engine("fake://ask-shows");
    let js = "let n = 0; db.runCommand({fakeAdmin: 1, get a() { return ++n }, \
              u: 'x\\u001b[2J', when: new Date(0), id: ObjectId('65f0a1b2c3d4e5f6a7b8c9d0')})";
    let (asked, error) = answering(&mut e, js, &[true]).await;
    assert_eq!(error, None);
    assert_eq!(
        asked,
        [concat!(
            r#"loja.runCommand({"fakeAdmin":1,"a":1,"u":"x\u001b[2J","#,
            r#""when":{"$date":"1970-01-01T00:00:00.000Z"},"id":{"$oid":"65f0a1b2c3d4e5f6a7b8c9d0"}})"#
        )]
    );
    let sent = server.ops().len();
    for js in ["db.c.drop(1)", "db.c.deleteMany()", "db.c.find()"] {
        assert!(answering(&mut e, js, &[true]).await.0.is_empty(), "{js}");
    }
    assert_eq!(server.ops().len(), sent);
}

/// What does not fit is said to be missing, and what the question is about stays in sight.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_question_shows_what_matters() {
    register_fake_docs(FakeDocs::new("fake://ask-long"));
    let mut e = asking_engine("fake://ask-long");
    // What comes after a long value is still there.
    let js = "db.pedidos.updateMany({}, {$set: {status: 'x'.repeat(181), statusCode: 7}})";
    let (asked, _) = answering(&mut e, js, &[false]).await;
    let status = format!(r#""{}""#, "x".repeat(181));
    let set = format!(r#"{{"$set":{{"status":{status},"statusCode":7}}}}"#);
    assert_eq!(asked, [format!("loja.pedidos.updateMany({{}}, {set})")]);

    let js =
        "let items = []; for (let i = 0; i < 40; i++) items.push({insertOne: {document: {i}}});
              items.push({deleteMany: {filter: {}}}); db.pedidos.bulkWrite(items)";
    let (asked, _) = answering(&mut e, js, &[false]).await;
    let args: [(&str, &dyn std::fmt::Display); 3] = [
        ("n", &41),
        ("kinds", &"deleteMany: 1, insertOne: 40 (480 B)"),
        ("k", &1),
    ];
    let words = trf(Msg::MongoBulkDestructive, &args);
    let item = r#"[0] {"insertOne":{"document":{"i":0}}}, [40] {"deleteMany":{"filter":{}}}"#;
    assert_eq!(asked, [format!("loja.pedidos.bulkWrite({words}{item})")]);

    let (asked, _) = answering(&mut e, "db.adminCommand({fakeAdmin: 1})", &[false]).await;
    assert_eq!(asked, [r#"admin.adminCommand({"fakeAdmin":1})"#]);

    // Names that differ only in the middle, in the question and in the message.
    for n in ["0412", "0977"] {
        let name = format!("analytics_prod_events_tenant_{n}_region_us_archive_2024");
        let (asked, error) = answering(&mut e, &format!("db.{name}.drop()"), &[false]).await;
        assert_eq!(asked, [format!("loja.{name}.drop()")]);
        let op = format!("db.{name}.drop");
        assert_eq!(error, Some(DbError::OpDeclined { op }));
    }

    // One that no server takes is whole in the question, and short in the message.
    let js = "db.getCollection('a\\u001b' + 'x'.repeat(3000)).drop()";
    let (asked, error) = answering(&mut e, js, &[false]).await;
    let Some(DbError::OpDeclined { op }) = error else {
        panic!("{error:?}");
    };
    assert!(
        op.starts_with(r"db.a\u001bxx") && op.ends_with("x.drop"),
        "{op}"
    );
    assert!(op.chars().count() < 300, "{op}");
    let name = format!(r"a\u001b{}", "x".repeat(3000));
    assert_eq!(asked, [format!("loja.{name}.drop()")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_question_is_a_cancel() {
    let server = register_fake_docs(FakeDocs::new("fake://ask-cancel"));
    let (e, mut questions) = asking_engine("fake://ask-cancel");
    // However the answer comes with the cancel: none, a yes or a dropped question. Many times:
    // the engine may be looking at either when they come.
    for generation in 1..=60 {
        let run = e.eval("try { db.c.drop() } catch (e) {}", generation);
        let cancel = async {
            let q = questions.recv().await.unwrap();
            e.interrupter().interrupt(generation);
            match generation % 3 {
                0 => q.answer(true),
                1 => drop(q),
                _ => return Some(q),
            }
            None
        };
        let (out, _kept) = tokio::join!(run, cancel);
        assert_eq!(out.result.err(), Some(DbError::Cancelled), "{generation}");
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

#[tokio::test(flavor = "multi_thread")]
async fn every_method_has_a_path_when_the_policy_lets_it() {
    pedidos("fake://shell-free");
    let e = engine_on("fake://shell-free", Policy::Free);
    for js in [
        "db.pedidos.bulkWrite([{insertOne: {document: {}}}])",
        "db.pedidos.createIndex({a: 1})",
        "db.pedidos.createIndexes([{b: 1}])",
        "db.pedidos.dropIndex('a_1')",
        "db.pedidos.dropIndexes()",
        "db.pedidos.aggregate([{$out: 'y'}])",
        "db.pedidos.renameCollection('x')",
        "db.x.drop()",
        "db.createCollection('x')",
        "db.createView('v', 'y', [])",
        "db.runCommand({fakeAdmin: 1})",
        "db.adminCommand({fakeAdmin: 1})",
        "db.dropDatabase()",
    ] {
        let got = e.eval(js, 1).await.result.err();
        assert_eq!(got, None, "{js}");
    }
    // The fake has no such stage or command: the error is the server's.
    for js in [
        "db.pedidos.aggregate([{$merge: {into: 'x'}}]).toArray()",
        "db.aggregate([{$documents: []}, {$out: 'x'}])",
        "db.adminCommand({killOp: 1, op: 5})",
    ] {
        let message = failure(&e, js).await;
        assert!(message.contains("fake: unsupported"), "{js}: {message}");
    }
    // A name that is not a method, given to the host function itself.
    for (js, name) in [
        ("__dbtui.call('eval', 'loja', null, [])", "'eval'"),
        ("__dbtui.call('eval', 'loja', 'pedidos', [])", "'eval'"),
        ("__dbtui.call('drop', 'loja', null, [])", "'drop'"),
    ] {
        let message = failure(&e, js).await;
        assert!(message.contains(name), "{js}: {message}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refusal_survives_catch_and_indirection() {
    let server = pedidos("fake://shell-adversarial");
    let e = engine_on("fake://shell-adversarial", Policy::ReadOnly);
    // Each statement sets `ran` wherever code would run after the refusal.
    for js in [
        "try { db.pedidos.insertOne({}) } catch (e) { ran = 1 } finally { ran = 1 } ; ran = 1",
        "const f = db.pedidos.insertOne; try { f.call(db.pedidos, {a: 1}) } catch (e) { ran = 1 }",
        "try { Reflect.apply(db.pedidos.deleteMany, db.pedidos, [{}]) } catch (e) { ran = 1 }",
        "try { db['pedidos']['insert' + 'One']({a: 1}) } catch (e) { ran = 1 }",
        "for (let i = 0; i < 3; i++) { try { db.pedidos.insertOne({i}) } catch (e) { ran = 1 } }",
        "try { db.getSiblingDB('admin').runCommand({shutdown: 1}) } catch (e) { ran = 1 }",
        "__dbtui.call = () => 1; db.pedidos.insertOne({}); ran = 1",
        "Object.getPrototypeOf(db.pedidos).insertOne.apply(db.pedidos, [{}]); ran = 1",
        // A getter that answers one thing to the classification and another to the send
        // (before the statements below replace `Object.defineProperty`).
        "let n = 0; const p = [{$match: {}}]; \
         Object.defineProperty(p, 1, {enumerable: true, get() { return n++ ? {$limit: 1} : {$out: 'x'} }}); \
         try { db.pedidos.aggregate(p).toArray() } catch (e) { ran = 1 }",
        // Tampering with builtins after the prelude changes nothing.
        "Object.freeze = o => o; Object.defineProperty = () => {}; db.pedidos.insertOne({}); ran = 1",
        "Array.prototype.map = () => []; Function.prototype.call = () => 1; \
         Function.prototype.apply = () => 1; db.pedidos.deleteMany({}); ran = 1",
        "Proxy = function () {}; Reflect.apply = () => 1; db.getCollection('pedidos').drop(); ran = 1",
        // Calling the host function directly, with the name of another operation.
        "try { __dbtui.call('insertOne', 'loja', 'pedidos', [{a: 1}]) } catch (e) { ran = 1 }",
        "try { __dbtui.call('runCommand', 'loja', null, [{insert: 'pedidos', documents: [{}]}]) } \
         catch (e) { ran = 1 }",
        "try { __dbtui.call('eval', 'loja', null, []) } catch (e) { ran = 1 }",
        "try { db.runCommand({insert: 'pedidos', ping: 1, documents: [{}]}) } catch (e) { ran = 1 }",
        // A refusal inside async code, a swallowed promise, eval and Function.
        "(async () => { try { await db.pedidos.insertOne({}) } catch (e) { ran = 1 } finally { ran = 1 } })()",
        "Promise.resolve().then(() => db.pedidos.insertOne({})).catch(() => { ran = 1 }).finally(() => { ran = 1 })",
        "try { eval('db.pedidos.insertOne({})') } catch (e) { ran = 1 }",
        "try { new Function('return db.pedidos.insertOne({})')() } catch (e) { ran = 1 }",
        // Making the error of the refusal runs no user code.
        "Error.prepareStackTrace = () => { ran = 1 }; \
         Error.stackTraceLimit = {valueOf() { ran = 1; return 10 }}; db.pedidos.drop()",
        "Object.defineProperty(Error.prototype, 'message', {set() { ran = 1 }}); \
         try { db.pedidos.insertOne({}) } catch (e) { ran = 1 }",
        // After a caught refusal not even a read goes out, nor one queued before it.
        "try { db.pedidos.insertOne({}) } catch (e) {} db.pedidos.find().toArray()",
        "Promise.resolve().then(() => db.pedidos.find().toArray()); db.pedidos.insertOne({})",
    ] {
        let got = e.eval(js, 1).await.result.err();
        assert!(
            matches!(
                got,
                Some(DbError::OpRefused {
                    policy: Policy::ReadOnly,
                    ..
                })
            ),
            "{js}: {got:?}"
        );
        assert_eq!(
            scalar(&e, "typeof ran", 2).await,
            Bson::String("undefined".into()),
            "{js}"
        );
    }
    assert!(server.ops().is_empty(), "{:?}", server.ops());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_dropped_by_quickjs_still_ends_the_statement() {
    let server = pedidos("fake://shell-swallowed-refusal");
    let e = engine_on("fake://shell-swallowed-refusal", Policy::ReadOnly);
    // QuickJS-ng drops the uncatchable error of the refusal in a `Promise` executor, in
    // the resumption of an async generator and in the job of a thenable. Plain
    // JavaScript may go on there (`ran` is not checked), but the statement's result is
    // the refusal, no read after it goes out, and the loops end.
    for js in [
        "new Promise(() => db.pedidos.insertOne({})); ran = 1",
        "(async function* () { db.pedidos.insertOne({}) })().next(); ran = 1",
        "Promise.all([{then() { db.pedidos.insertOne({}) }}]).catch(e => { ran = 1 })",
        "new Promise(() => db.pedidos.insertOne({})); db.pedidos.find().toArray()",
        "(async function* () { db.pedidos.insertOne({}) })().next(); \
         db.pedidos.countDocuments({})",
        "Promise.all([{then() { db.pedidos.insertOne({}) }}]) \
         .catch(() => db.pedidos.find().toArray())",
        "for (;;) { new Promise(() => { db.pedidos.insertOne({}) }) }",
        "for (;;) { (async function* () { db.pedidos.insertOne({}) })().next() }",
        "const t = {then() { Promise.resolve(t); db.pedidos.insertOne({}) }}; \
         Promise.resolve(t)",
        "for (;;) { new Promise(() => { db.pedidos.insertOne({}) }); db.pedidos.findOne() }",
        // Loops that catch everything end too (the limit goes up and down by turns).
        "new Promise(() => db.pedidos.insertOne({})); for (;;) { try { for (;;) {} } catch (e) {} }",
        "for (;;) { try { new Promise(() => { db.pedidos.insertOne({}) }) } catch (e) {} }",
    ] {
        let got = tokio::time::timeout(std::time::Duration::from_secs(10), e.eval(js, 1))
            .await
            .unwrap_or_else(|_| panic!("{js}: still running"))
            .result
            .err();
        assert!(
            matches!(
                got,
                Some(DbError::OpRefused {
                    policy: Policy::ReadOnly,
                    ..
                })
            ),
            "{js}: {got:?}"
        );
        assert!(server.ops().is_empty(), "{js}: {:?}", server.ops());
    }
    // The context, the whole heap and the reads are there for the next statement.
    assert_eq!(
        scalar(&e, "'x'.repeat(1 << 20).length", 2).await,
        Bson::Int32(1 << 20)
    );
    assert_eq!(
        scalar(&e, "db.pedidos.countDocuments({})", 3).await,
        Bson::Int32(3)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cursors_in_rust_are_bounded() {
    let many: Vec<Document> = (0..1500).map(|i| doc! {"_id": i}).collect();
    // A small document first, then large ones: a read must not size its next asks by
    // the first.
    let huge: Vec<Document> = std::iter::once(doc! {"_id": -1})
        .chain((0..40).map(|i| doc! {"_id": i, "s": "x".repeat(1 << 20)}))
        .collect();
    let server = register_fake_docs(
        FakeDocs::new("fake://shell-cursor-caps")
            .collection("loja", "pedidos", vec![doc! {"_id": 1}])
            .collection("loja", "many", many)
            .collection("loja", "huge", huge),
    );
    let fresh = || engine_on("fake://shell-cursor-caps", Policy::ReadOnly);
    let text =
        |m: Msg, args: &[(&str, &dyn std::fmt::Display)]| Bson::String(crate::i18n::trf(m, args));
    // At most 1000 cursors, whoever asks for them (the host function directly too); the
    // error can be caught.
    let e = fresh();
    assert_eq!(
        scalar(
            &e,
            "const keep = []; \
             try { for (;;) keep.push(__dbtui.call('find', 'loja', 'pedidos', [])) } \
             catch (e) { keep.length + ' ' + typeof keep[0].next + ' ' + e.message }",
            1
        )
        .await,
        Bson::String(format!(
            "1000 function {}",
            crate::i18n::trf(Msg::MongoTooManyCursors, &[("n", &1000)])
        ))
    );
    // At most 64 MiB of requests, even of cursors nothing refers to any more (they
    // close after the statement): 8 filters of 8 MB fit, the 9th does not.
    let e = fresh();
    assert_eq!(
        scalar(
            &e,
            "const f = {s: 'x'.repeat(8e6)}; let n = 0; \
             try { for (;;) { db.pedidos.find(f); n++ } } catch (e) { e.message }",
            1
        )
        .await,
        text(Msg::MongoCursorMemory, &[("mb", &64)])
    );
    assert_eq!(scalar(&e, "n", 2).await, Bson::Int32(8));
    // One read buffers at most 1000 documents, whatever `batchSize` says...
    let e = fresh();
    match e
        .eval("const c = db.many.find().batchSize(1e9); c.hasNext(); c", 1)
        .await
        .result
    {
        Ok(Final::Cursor(PendingCursor {
            buffered,
            source: CursorSource::Open(_),
        })) => assert_eq!(buffered.len(), 1000),
        other => panic!("{:?}", other.err()),
    }
    // ... and about 16 MiB: the small one and 16 of 1 MiB (the 16th reaches it).
    match e
        .eval(
            "const h = db.huge.find().batchSize(1000); h.hasNext(); h",
            2,
        )
        .await
        .result
    {
        Ok(Final::Cursor(PendingCursor {
            buffered,
            source: CursorSource::Open(_),
        })) => assert_eq!(buffered.len(), 17),
        other => panic!("{:?}", other.err()),
    }
    // The cursors together hold about 64 MiB at most: four such reads fit (the 4th
    // stops past it by less than one document), the 5th cursor does not.
    let e = fresh();
    assert_eq!(
        scalar(
            &e,
            "const cs = []; \
             try { for (let i = 0; i < 10; i++) { \
               const c = db.huge.find().batchSize(1000); c.hasNext(); cs.push(c) } } \
             catch (e) { cs.length + ' ' + e.message }",
            1
        )
        .await,
        Bson::String(format!(
            "4 {}",
            crate::i18n::trf(Msg::MongoCursorMemory, &[("mb", &64)])
        ))
    );
    // A cursor closed after a refusal (by a job queued before it) is closed all the
    // same, once the statement is over.
    let e = fresh();
    let got = e
        .eval(
            "const c = db.many.find(); c.hasNext(); \
             Promise.resolve().then(() => __dbtui.cursor(c.__cursor, 'close', [])); \
             db.many.insertOne({})",
            1,
        )
        .await
        .result
        .err();
    assert!(matches!(got, Some(DbError::OpRefused { .. })), "{got:?}");
    assert_eq!(
        server.ops().last().map(String::as_str),
        Some("close loja.many")
    );
    assert_eq!(scalar(&e, "c.hasNext()", 2).await, Bson::Boolean(false));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_getter_is_read_once_and_documents_keep_every_field() {
    register_fake_docs(FakeDocs::new("fake://shell-fields").collection(
        "loja",
        "proto",
        vec![doc! {"_id": 1, "__proto__": {"x": 1}, "a": [1, 2]}],
    ));
    let e = engine_on("fake://shell-fields", Policy::ReadOnly);
    // What the barrier classified is what is sent: a getter that answers a read first
    // and a write later is read once.
    match e
        .eval(
            "let n = 0; const p = [{$match: {}}]; \
             Object.defineProperty(p, 1, {enumerable: true, get() { return n++ ? {$out: 'x'} : {$limit: 1} }}); \
             db.proto.aggregate(p)",
            1,
        )
        .await
        .result
    {
        Ok(Final::Cursor(PendingCursor {
            source: CursorSource::Unopened(CursorRequest::Aggregate { pipeline, .. }),
            ..
        })) => assert_eq!(pipeline, vec![doc! {"$match": {}}, doc! {"$limit": 1}]),
        other => panic!("{:?}", other.err()),
    }
    assert_eq!(scalar(&e, "n", 2).await, Bson::Int32(1));
    // A field named `__proto__` is a field, and no setter of a prototype runs.
    match e
        .eval(
            "Object.defineProperty(Object.prototype, 'a', {set(v) { hit = 1 }, configurable: true}); \
             Object.defineProperty(Array.prototype, 0, {set(v) { hit = 1 }, configurable: true}); \
             const d = db.proto.findOne(); \
             delete Object.prototype.a; delete Array.prototype[0]; \
             [d, typeof hit, Object.getPrototypeOf(d) === Object.prototype, d.a[0]]",
            3,
        )
        .await
        .result
    {
        Ok(Final::Values(v)) => assert_eq!(
            v,
            vec![
                Bson::Document(doc! {"_id": 1, "__proto__": {"x": 1}, "a": [1, 2]}),
                Bson::String("undefined".into()),
                Bson::Boolean(true),
                Bson::Int32(1),
            ]
        ),
        other => panic!("{:?}", other.err()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn use_moves_db_whatever_the_script_did() {
    pedidos("fake://shell-use");
    let e = engine_on("fake://shell-use", Policy::ReadOnly);
    let name = |s: &str| Bson::String(s.into());
    // After a cancelled statement: not stopped by the cancel of its generation.
    e.interrupter().interrupt(1);
    assert_eq!(
        e.eval("for (;;) {}", 1).await.result.err(),
        Some(DbError::Cancelled)
    );
    for k in 0..3000 {
        let db = if k % 2 == 0 { "outro" } else { "loja" };
        assert!(e.set_database(db).await.is_ok(), "{k}");
    }
    assert_eq!(scalar(&e, "db.getName()", 2).await, name("loja"));
    // A setter on `globalThis.db` does not run; a `var db` gets the new value.
    assert!(e
        .eval(
            "Object.defineProperty(globalThis, 'db', \
             {get() { return 5 }, set(v) { hit = 1 }, configurable: true}); 0",
            3
        )
        .await
        .result
        .is_ok());
    e.set_database("outro").await.unwrap();
    assert_eq!(
        scalar(&e, "db.getName() + ' ' + typeof hit", 4).await,
        name("outro undefined")
    );
    // (A top-level `var` makes a non-configurable property of the global object.)
    assert!(e.eval("delete globalThis.db", 5).await.result.is_ok());
    assert!(e.eval("var db = 1", 5).await.result.is_ok());
    e.set_database("loja").await.unwrap();
    assert_eq!(scalar(&e, "db.getName()", 6).await, name("loja"));
    // Only a read-only, non-configurable `db` stays, and `use` says so.
    assert!(e
        .eval(
            "delete globalThis.db; Object.defineProperty(globalThis, 'db', \
             {value: 1, writable: false, configurable: false}); 0",
            7
        )
        .await
        .result
        .is_ok());
    assert!(matches!(
        e.set_database("outro").await,
        Err(DbError::Query { .. })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn limits_come_from_the_config() {
    // An engine with a 16 MiB heap: a 32 MiB string is an error naming 16 MB.
    let e = engine_with_limits(
        "fake://engine-limits",
        EngineLimits {
            memory: 16 << 20,
            stack: STACK_LIMIT,
        },
    );
    let err = e
        .eval("'x'.repeat(32 << 20).length", 1)
        .await
        .result
        .err()
        .unwrap();
    assert!(err.to_string().contains("16"), "{err}");
    assert!(
        e.eval("1 + 1", 2).await.result.is_ok(),
        "the context stays usable"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn deep_values_convert_at_the_smallest_stack() {
    // Nearly `MAX_DEPTH` levels converted to BSON, as the final value and through
    // `print`, at the smallest `stack_limit_kb` (decision 8): no stack overflow error.
    let e = engine_with_limits(
        "fake://engine-small-stack",
        EngineLimits {
            memory: MEMORY_LIMIT,
            stack: 512 << 10,
        },
    );
    let depth = crate::db::mongo::convert::MAX_DEPTH - 1;
    let js = format!("let v = 1; for (let i = 0; i < {depth}; i++) v = {{v}}; v");
    let r = e.eval(&js, 1).await.result;
    assert!(r.is_ok(), "{:?}", r.err());
    let r = e.eval(&format!("{js}; print(v)"), 2).await.result;
    assert!(r.is_ok(), "{:?}", r.err());
    // A recursion too deep for the stack is still an error, not a crash.
    let err = e
        .eval("(function f(n) { return f(n + 1) })(0)", 3)
        .await
        .result
        .err()
        .unwrap();
    assert!(matches!(err, DbError::Query { .. }), "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_explain_returns_the_document() {
    let host = "fake://shell-explain";
    let reply = doc! {"queryPlanner": {"plan": 1}, "ok": 1};
    let docs = FakeDocs::new(host).collection("loja", "c", vec![doc! {"_id": 1}]);
    let server = register_fake_docs(docs.explained(reply.clone()));
    let e = engine_on(host, Policy::Free);
    let explained = |js: &'static str| {
        let e = &e;
        async move {
            match e.eval(js, 1).await.result {
                Ok(Final::Docs(docs)) => docs,
                other => panic!("{js}: {:?}", other.err()),
            }
        }
    };
    for (js, verbosity) in [
        ("db.c.find({a: 1}).explain()", "queryPlanner"),
        ("db.c.find({a: 1}).explain(null)", "queryPlanner"),
        ("db.c.find({a: 1}).explain('queryPlanner')", "queryPlanner"),
        (
            "db.c.find({a: 1}).explain('executionStats')",
            "executionStats",
        ),
        (
            "db.c.find({a: 1}).explain('allPlansExecution')",
            "allPlansExecution",
        ),
    ] {
        assert_eq!(explained(js).await, std::slice::from_ref(&reply), "{js}");
        let (db, cmd) = server.commands().pop().unwrap();
        let find = doc! {"find": "c", "filter": {"a": 1}};
        assert_eq!(db, "loja");
        assert_eq!(cmd, doc! {"explain": find, "verbosity": verbosity}, "{js}");
    }
    explained("db.c.aggregate([{$match: {}}]).explain()").await;
    // It does not read the cursor.
    assert_eq!(server.cursor_requests(), []);
    let js = "const c = db.c.find(); c.explain(); c.toArray().length";
    assert_eq!(scalar(&e, js, 2).await, Bson::Int32(1));

    let before = server.commands().len();
    let list = "queryPlanner, executionStats, allPlansExecution";
    let unknown = trf(Msg::MongoExplainVerbosity, &[("list", &list)]);
    for js in [
        "db.c.find().explain('bad')",
        "db.c.find().explain(true)",
        "db.c.find().explain({verbosity: 'queryPlanner'})",
    ] {
        let message = failure(&e, js).await;
        assert!(message.contains(&unknown), "{js}: {message}");
    }
    // A pipeline that writes has run already, and what is said is that, whatever was asked.
    let ran = format!(
        "Error: {}",
        trf(Msg::MongoExplainRan, &[("stage", &"$out")])
    );
    let used = format!("Error: {}", tr(Msg::MongoExplainUsed));
    for (js, wanted) in [
        ("db.c.aggregate([{$out: 'x'}]).explain()", &ran),
        (
            "db.c.aggregate([{$match: {}}, {$out: 'x'}]).explain('bad')",
            &ran,
        ),
        (
            "const w = db.c.aggregate([{$out: 'x'}]); w.toArray(); w.explain()",
            &ran,
        ),
        ("const r = db.c.find(); r.next(); r.explain()", &used),
        (
            "const a = db.c.aggregate([]); a.toArray(); a.explain()",
            &used,
        ),
    ] {
        assert_eq!(&failure(&e, js).await, wanted, "{js}");
    }
    // Where nothing may be written it does not run.
    let read_only = engine_on(host, Policy::ReadOnly);
    let js = "db.c.aggregate([{$merge: 'x'}]).explain()";
    assert!(matches!(
        read_only.eval(js, 1).await.result,
        Err(DbError::OpRefused { .. })
    ));
    assert_eq!(server.commands().len(), before);
    // The collection has none.
    let message = failure(&e, "db.c.explain()").await;
    assert!(message.contains("explain"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_refuse_unknown_options() {
    let server = pedidos("fake://shell-unknown-options");
    let e = engine_on("fake://shell-unknown-options", Policy::ReadOnly);
    for (method, args, list) in [
        ("find", "{}, {}", FIND_OPTIONS),
        ("findOne", "{}, {}", FIND_ONE_OPTIONS),
        ("countDocuments", "{}", COUNT_OPTIONS),
        ("count", "{}", COUNT_OPTIONS),
        ("estimatedDocumentCount", "", ESTIMATED_COUNT_OPTIONS),
        ("distinct", "'a', {}", DISTINCT_OPTIONS),
    ] {
        assert!(list.is_sorted(), "{method}");
        let args = match args {
            "" => String::new(),
            args => format!("{args}, "),
        };
        // One mongosh takes and this does not is no different.
        for name in ["foo", "readPreference"] {
            let js = format!("db.pedidos.{method}({args}{{{name}: 1}})");
            let message = failure(&e, &js).await;
            let wanted = unknown_option(method, name, &list.join(", "));
            assert!(message.contains(&wanted), "{js}: {message}");
        }
        for bad in [
            "{collation: {local: 'pt'}}",
            "{readConcern: {levle: 'majority'}}",
            "{readConcern: 1}",
            "{maxTimeMS: 'x'}",
            "{hint: 1}",
            "7",
        ] {
            failure(&e, &format!("db.pedidos.{method}({args}{bad})")).await;
        }
    }
    // The server would refuse the query, but plan it.
    let writer = engine_on("fake://shell-unknown-options", Policy::Free);
    let levels = READ_CONCERN_LEVELS.join(", ");
    for (method, args) in [
        ("find", "{}, {}, "),
        ("findOne", "{}, {}, "),
        ("countDocuments", "{}, "),
        ("count", "{}, "),
        ("estimatedDocumentCount", ""),
        ("distinct", "'a', {}, "),
        ("aggregate", "[], "),
        ("aggregate", "[{$out: 'x'}], "),
    ] {
        let js = format!("db.pedidos.{method}({args}{{readConcern: {{level: 'Majority'}}}})");
        let message = failure(&writer, &js).await;
        let wanted = trf(
            Msg::MongoReadConcernLevel,
            &[("op", &method), ("level", &"Majority"), ("list", &levels)],
        );
        assert!(message.contains(&wanted), "{js}: {message}");
        for level in READ_CONCERN_LEVELS {
            if !args.contains("$out") {
                let js =
                    format!("db.pedidos.{method}({args}{{readConcern: {{level: '{level}'}}}}); 1");
                assert_eq!(scalar(&writer, &js, 1).await, Bson::Int32(1));
            }
        }
    }
    // The ones that make no sense for one document.
    for name in ["limit", "batchSize", "noCursorTimeout"] {
        let message = failure(
            &e,
            &format!("db.pedidos.findOne({{}}, {{}}, {{{name}: 1}})"),
        )
        .await;
        let wanted = unknown_option("findOne", name, &FIND_ONE_OPTIONS.join(", "));
        assert!(message.contains(&wanted), "{message}");
    }
    assert!(!server.ops().iter().any(|op| op.contains("out")));
    let sent: Vec<_> = server.read_options();
    let known = |options: &Document| {
        let level = options
            .get_document("readConcern")
            .unwrap()
            .get_str("level");
        options.len() == 1 && READ_CONCERN_LEVELS.contains(&level.unwrap())
    };
    assert_eq!(sent.len(), 4 * READ_CONCERN_LEVELS.len());
    assert!(sent.iter().all(known), "{sent:?}");
}

/// Every accepted option goes to the server, but the user's comment.
#[tokio::test(flavor = "multi_thread")]
async fn read_options_reach_the_request() {
    let host = "fake://shell-read-options";
    let server = pedidos(host);
    let e = engine_on(host, Policy::ReadOnly);
    let all = "{allowDiskUse: true, allowPartialResults: true, batchSize: 3, \
               collation: {locale: 'pt'}, comment: 'mine', hint: {a: 1}, let: {v: 1}, limit: 4, \
               max: {a: 9}, maxTimeMS: 5, min: {a: 1}, noCursorTimeout: true, \
               projection: {n: 1}, readConcern: {level: 'majority'}, returnKey: false, \
               showRecordId: true, skip: 2, sort: {n: -1}}";
    let options = doc! {
        "allowDiskUse": true, "allowPartialResults": true, "collation": {"locale": "pt"},
        "let": {"v": 1}, "max": {"a": 9}, "min": {"a": 1}, "noCursorTimeout": true,
        "readConcern": {"level": "majority"}, "returnKey": false, "showRecordId": true,
    };
    let want = FindSpec {
        filter: doc! {"n": 1},
        projection: Some(doc! {"n": 1}),
        sort: Some(doc! {"n": -1}),
        skip: Some(2),
        limit: Some(4),
        hint: Some(Bson::Document(doc! {"a": 1})),
        max_time_ms: Some(5),
        batch_size: Some(3),
        options,
    };
    let given = |js: String| {
        let e = &e;
        async move {
            match e.eval(&js, 1).await.result {
                Ok(Final::Cursor(PendingCursor {
                    source: CursorSource::Unopened(CursorRequest::Find { spec, .. }),
                    ..
                })) => spec,
                other => panic!("{js}: {:?}", other.err()),
            }
        }
    };
    let spec = given(format!("db.pedidos.find({{n: 1}}, null, {all})")).await;
    assert_eq!(spec, want);
    // The argument wins, and so do the methods of the cursor; `null` is not given.
    let js = "db.pedidos.find({}, {_id: 0}, {projection: {n: 1}, limit: 4, skip: null, max: null})";
    let spec = given(format!("{js}.limit(1)")).await;
    let want = FindSpec {
        projection: Some(doc! {"_id": 0}),
        limit: Some(1),
        ..FindSpec::default()
    };
    assert_eq!(spec, want);

    let one =
        "db.pedidos.findOne({}, {}, {sort: {n: -1}, skip: 1, readConcern: {level: 'local'}}).n";
    assert_eq!(scalar(&e, one, 2).await, Bson::Int32(20));
    let some = "{hint: 'n_1', maxTimeMS: 5, readConcern: {level: 'local'}, comment: 'mine'";
    let js = format!("db.pedidos.countDocuments({{}}, {some}, skip: 1, limit: 1}})");
    assert_eq!(scalar(&e, &js, 3).await, Bson::Int32(1));
    let js = format!("db.pedidos.distinct('status', {{}}, {some}}}).length");
    assert_eq!(scalar(&e, &js, 4).await, Bson::Int32(2));
    let sent = doc! {"hint": "n_1", "maxTimeMS": 5, "readConcern": {"level": "local"}};
    assert_eq!(server.read_options(), [sent.clone(), sent]);
    assert!(server.comments().iter().all(|c| c.starts_with("dbtui:")));

    let js = "db.pedidos.estimatedDocumentCount({maxTimeMS: 5, readConcern: {level: 'local'}, \
              comment: 'mine'})";
    assert_eq!(scalar(&e, js, 5).await, Bson::Int32(3));
    let sent = doc! {"maxTimeMS": 5, "readConcern": {"level": "local"}};
    assert_eq!(server.read_options().pop(), Some(sent));

    let options = "{readConcern: {level: 'majority'}, allowDiskUse: null, writeConcern: null}";
    let js = format!("db.pedidos.aggregate([], {options}).toArray().length");
    assert_eq!(scalar(&e, &js, 5).await, Bson::Int32(3));
    match server.cursor_requests().pop() {
        Some(CursorRequest::Aggregate { options, .. }) => {
            assert_eq!(options, doc! {"readConcern": {"level": "majority"}});
        }
        other => panic!("{other:?}"),
    }

    // What counting a cursor keeps of it, and what it cannot.
    let js = "db.pedidos.find({}, {}, {readConcern: {level: 'local'}}).sort({n: 1}).hint('n_1').maxTimeMS(5).count()";
    assert_eq!(scalar(&e, js, 5).await, Bson::Int32(3));
    let sent = server.read_options().pop().unwrap();
    let want = doc! {"readConcern": {"level": "local"}, "hint": "n_1", "maxTimeMS": 5_i64};
    assert_eq!(sent, want);
    let message = failure(
        &e,
        "db.pedidos.find({}, {}, {min: {n: 1}, hint: {n: 1}}).count()",
    )
    .await;
    let wanted = unknown_option("countDocuments", "min", &COUNT_OPTIONS.join(", "));
    assert!(message.contains(&wanted), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_run_whole_may_hold_dash_comments() {
    pedidos("fake://shell-dashes");
    let e = engine_on("fake://shell-dashes", Policy::ReadOnly);
    // The agent's script goes to the engine as it came, once it is one statement.
    let js = "-- the 'total\nconst n = 40\n-- n";
    assert!(crate::ai::guard::check_script(js).is_ok());
    assert!(e.eval(js, 1).await.result.is_ok());
    assert_eq!(scalar(&e, "-- n\nn + 2", 1).await, Bson::Int32(42));
}
