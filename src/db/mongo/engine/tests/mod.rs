//! The tests of the engine: the statements and the sandbox here, the rest by subject.

mod bson_tests;
mod bulk_tests;
mod ddl_tests;
mod shell_tests;
mod sql_tests;
pub(super) mod test_support;
mod write_tests;

use std::time::Duration;

use bson::doc;

use self::test_support::{engine, engine_with_limits, failure, scalar};
use super::*;
use crate::mongo::methods;

#[tokio::test(flavor = "multi_thread")]
async fn values_and_the_persistent_context() {
    let e = engine("fake://engine-ctx", Policy::ReadOnly);
    assert_eq!(scalar(&e, "1 + 1", 1).await, Bson::Int32(2));
    assert!(matches!(
        e.eval("const x = 40", 2).await.result,
        Ok(Final::Nothing)
    ));
    assert_eq!(scalar(&e, "x + 2", 3).await, Bson::Int32(42));
    // Sloppy mode: an undeclared assignment creates a global.
    assert_eq!(scalar(&e, "y = 1; y", 4).await, Bson::Int32(1));
    assert_eq!(scalar(&e, "2 ** 31", 5).await, Bson::Double(2147483648.0));
    assert_eq!(scalar(&e, "-0", 5).await, Bson::Double(-0.0));
    assert_eq!(scalar(&e, "'é'", 5).await, Bson::String("é".into()));
    assert_eq!(scalar(&e, "null", 6).await, Bson::Null);
    assert_eq!(scalar(&e, "(async () => 7)()", 7).await, Bson::Int32(7));
    match e.eval("new Promise(() => {})", 8).await.result {
        Err(DbError::Query { message, .. }) => {
            assert_eq!(
                message,
                crate::i18n::tr(crate::i18n::Msg::MongoPromisePending)
            )
        }
        other => panic!("{:?}", other.err()),
    }
    assert!(matches!(
        e.eval("Promise.reject(new Error('no'))", 8).await.result,
        Err(DbError::Query { .. })
    ));
    match e
        .eval("({b: 1, u: undefined, a: {c: [1, 'x', undefined]}})", 9)
        .await
        .result
    {
        Ok(Final::Docs(d)) => {
            assert_eq!(d, vec![doc! {"b": 1, "a": {"c": [1, "x", null]}}])
        }
        other => panic!("{:?}", other.err()),
    }
    match e.eval("[1, {a: 1}]", 10).await.result {
        Ok(Final::Values(v)) => {
            assert_eq!(v, vec![Bson::Int32(1), Bson::Document(doc! {"a": 1})])
        }
        other => panic!("{:?}", other.err()),
    }
    match e.eval("[{a: 1}, {a: 2}]", 11).await.result {
        Ok(Final::Docs(d)) => assert_eq!(d, vec![doc! {"a": 1}, doc! {"a": 2}]),
        other => panic!("{:?}", other.err()),
    }
    assert!(matches!(
        e.eval("undefined", 12).await.result,
        Ok(Final::Nothing)
    ));
    assert!(matches!(
        e.eval("(function () {})", 13).await.result,
        Err(DbError::Query { .. })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn rerunning_a_declaration_works() {
    let e = engine("fake://engine-redecl", Policy::ReadOnly);
    for n in 1..=2 {
        assert!(e.eval("const ids = [1, 2]", n).await.result.is_ok());
        assert!(e.eval("let k = 1", n).await.result.is_ok());
    }
    assert_eq!(scalar(&e, "ids.length + k", 3).await, Bson::Int32(3));
}

#[tokio::test(flavor = "multi_thread")]
async fn rerunning_a_class_works() {
    let e = engine("fake://engine-class", Policy::ReadOnly);
    assert!(e
        .eval("class A { m() { return 1 } }", 1)
        .await
        .result
        .is_ok());
    assert!(e
        .eval("class A { m() { return 2 } }", 2)
        .await
        .result
        .is_ok());
    assert_eq!(scalar(&e, "new A().m()", 3).await, Bson::Int32(2));
    assert!(e.eval("class B {} B.x = 7", 4).await.result.is_ok());
    assert_eq!(scalar(&e, "B.x", 5).await, Bson::Int32(7));
    // The error position points into the text typed: the same statement in parentheses is
    // not rewritten, and its position is one byte further.
    let pos = |r: Option<DbError>| match r {
        Some(DbError::Query {
            position: Some(p), ..
        }) => p,
        other => panic!("{other:?}"),
    };
    let declared = pos(e
        .eval("class E { static x = noSuch() }", 6)
        .await
        .result
        .err());
    let wrapped = pos(e
        .eval("(class E { static x = noSuch() })", 7)
        .await
        .result
        .err());
    assert_eq!(declared + 1, wrapped);
    assert!(declared >= "class E { static x = ".len());
    // Past the `;` inserted after the body too.
    let src = "class F {} nope";
    let after = pos(e.eval(src, 8).await.result.err());
    assert_eq!(after, src.find("nope").unwrap());
    assert!(e
        .eval("class C extends class {} {}", 9)
        .await
        .result
        .is_ok());
    assert!(e
        .eval("class C extends class {} {}", 10)
        .await
        .result
        .is_ok());
    assert!(e.eval("let static = 1", 11).await.result.is_ok());
    assert!(e.eval("let static = 2", 12).await.result.is_ok());
    assert_eq!(scalar(&e, "static", 13).await, Bson::Int32(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn print_and_printjson_go_to_the_log() {
    let e = engine("fake://engine-print", Policy::ReadOnly);
    let out = e
        .eval(
            "print('a', 1, {b: 2, a: 1}); printjson({c: [1]}); console.log(undefined)",
            1,
        )
        .await;
    assert_eq!(
        out.log,
        vec![
            "a 1 {\"b\":2,\"a\":1}".to_string(),
            "{\n  \"c\": [\n    1\n  ]\n}".to_string(),
            "undefined".to_string(),
        ]
    );
    let big = e
        .eval("for (let i = 0; i < 3000; i++) print('x'.repeat(1000))", 2)
        .await;
    assert!(big.log.iter().map(String::len).sum::<usize>() <= LOG_LIMIT + 100);
    assert_eq!(
        big.log.last().unwrap(),
        crate::i18n::tr(crate::i18n::Msg::MongoOutputCut)
    );
    // The cap is per statement.
    assert_eq!(
        e.eval("print('again')", 3).await.log,
        vec!["again".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_sandbox_has_no_host_access() {
    let e = engine("fake://engine-sandbox", Policy::ReadOnly);
    for name in [
        "require",
        "std",
        "os",
        "process",
        "fetch",
        "XMLHttpRequest",
        "Deno",
        "scriptArgs",
    ] {
        let js = format!("try {{ typeof {name} }} catch (e) {{ 'undefined' }}");
        assert_eq!(
            scalar(&e, &js, 1).await,
            Bson::String("undefined".into()),
            "{name}"
        );
    }
    assert!(e.eval("import('x')", 1).await.result.is_err());
    assert_eq!(
        scalar(
            &e,
            "__dbtui = 1; delete globalThis.__dbtui; typeof __dbtui",
            2
        )
        .await,
        Bson::String("object".into())
    );
    assert_eq!(
        scalar(&e, "__dbtui.x = 1; __dbtui.x === undefined", 3).await,
        Bson::Boolean(true)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn infinite_loop_is_interrupted() {
    let e = engine("fake://engine-loop", Policy::ReadOnly);
    for (n, js) in [
        (1, "try { while (true) {} } catch (e) {}"),
        (2, "(async () => { for (;;) await null })()"),
    ] {
        let stop = e.interrupter();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.interrupt(n)
        });
        let out = tokio::time::timeout(Duration::from_secs(5), e.eval(js, n))
            .await
            .unwrap();
        assert_eq!(out.result.err(), Some(DbError::Cancelled), "{js}");
    }
    assert_eq!(scalar(&e, "1", 3).await, Bson::Int32(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_seen_by_a_conversion_cannot_be_caught() {
    let e = engine("fake://engine-kept", Policy::ReadOnly);
    // `fill` is native: the conversion inside `print` is what sees the interrupt.
    e.interrupter().interrupt(1);
    let out = e
        .eval(
            "const big = new Array(5000).fill(1); \
             try { print(big) } catch (e) { globalThis.ran = 1 } finally { globalThis.ran = 1 } \
             globalThis.ran = 1",
            1,
        )
        .await;
    assert_eq!(out.result.err(), Some(DbError::Cancelled));
    assert!(out.log.is_empty());
    // Nothing after the conversion ran: not the `catch`, not the `finally`, not the rest.
    assert_eq!(
        scalar(&e, "typeof ran", 2).await,
        Bson::String("undefined".into())
    );
    assert_eq!(scalar(&e, "big.length", 2).await, Bson::Int32(5000));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_during_the_queued_jobs_is_a_cancel() {
    let e = engine("fake://engine-cancel-jobs", Policy::ReadOnly);
    let stop = e.interrupter();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        stop.interrupt(1)
    });
    // The statement's value is ready before the job that never ends runs.
    let out = tokio::time::timeout(
        Duration::from_secs(5),
        e.eval("Promise.resolve().then(() => { for (;;) {} }); 1", 1),
    )
    .await
    .unwrap();
    assert_eq!(out.result.err(), Some(DbError::Cancelled));
    assert_eq!(scalar(&e, "2", 2).await, Bson::Int32(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_dropped_by_quickjs_still_ends_the_statement() {
    let e = engine("fake://engine-swallowed-cancel", Policy::ReadOnly);
    // QuickJS-ng drops the uncatchable interrupt in a `Promise` executor, in the
    // resumption of an async generator and in the job of a thenable; the outer loop
    // would start the inner one again forever.
    for (n, js) in [
        (1, "for (;;) { new Promise(() => { for (;;) {} }) }"),
        (
            2,
            "for (;;) { (async function* () { for (;;) {} })().next() }",
        ),
        (
            3,
            "const t = {then() { Promise.resolve(t); for (;;) {} }}; Promise.resolve(t)",
        ),
        // Past a dropped stop, a loop that catches everything still ends: the limit
        // goes back up at the next stop, whose error is uncatchable again.
        (
            4,
            "new Promise(() => { for (;;) {} }); for (;;) { try { for (;;) {} } catch (e) {} }",
        ),
        (
            5,
            "for (;;) { try { new Promise(() => { for (;;) {} }) } catch (e) {} }",
        ),
    ] {
        let stop = e.interrupter();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.interrupt(n)
        });
        let out = tokio::time::timeout(Duration::from_secs(10), e.eval(js, n))
            .await
            .unwrap_or_else(|_| panic!("{js}: still running"));
        assert_eq!(out.result.err(), Some(DbError::Cancelled), "{js}");
        // The context, and the whole heap, are there for the next statement.
        assert_eq!(
            scalar(&e, "'x'.repeat(1 << 20).length", 10 + n).await,
            Bson::Int32(1 << 20),
            "{js}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_interrupter_tracks_the_highest_generation() {
    let stop = Interrupter::new();
    assert!(!stop.is_interrupted(1));
    stop.interrupt(3);
    stop.interrupt(2);
    assert!(stop.is_interrupted(3) && stop.is_interrupted(1) && !stop.is_interrupted(4));
    let waiting = stop.clone();
    let waiter = tokio::spawn(async move { waiting.interrupted(5).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!waiter.is_finished());
    stop.interrupt(5);
    tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(op_comment("ab12", 7), "dbtui:ab12:7");
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_limit_is_an_error_of_the_statement() {
    let e = engine("fake://engine-oom", Policy::ReadOnly);
    // Inside a function: the memory comes back when the statement ends.
    let err = e
        .eval(
            "(() => { const a = []; while (true) a.push('x'.repeat(1e6)) })()",
            1,
        )
        .await
        .result
        .err()
        .unwrap();
    assert!(
        matches!(&err, DbError::Query { message, .. } if message.contains("256")),
        "{err:?}"
    );
    assert_eq!(scalar(&e, "'still here'.length", 2).await, Bson::Int32(10));
}

#[tokio::test(flavor = "multi_thread")]
async fn cyclic_and_deep_values_are_errors() {
    let e = engine("fake://engine-deep", Policy::ReadOnly);
    for js in [
        "const a = {}; a.a = a; print(a)",
        "(() => { let o = {}; for (let i = 0; i < 1e5; i++) o = {o}; return o })()",
        "print((() => { let v = []; for (let i = 0; i < 1e5; i++) v = [v]; return v })())",
    ] {
        assert!(
            matches!(e.eval(js, 1).await.result, Err(DbError::Query { .. })),
            "{js}"
        );
    }
    assert!(e.eval("'x'.repeat(17 << 20)", 2).await.result.is_err());
    assert_eq!(scalar(&e, "1", 3).await, Bson::Int32(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_carry_their_position() {
    let e = engine("fake://engine-pos", Policy::ReadOnly);
    let src = "db_x.find(\n  {a: }";
    match e.eval(src, 1).await.result {
        Err(DbError::Query {
            position: Some(p), ..
        }) => assert_eq!(p, src.find('}').unwrap()),
        other => panic!("{:?}", other.err()),
    }
    // A job that throws after the statement failed does not replace its error.
    match e
        .eval("Promise.resolve().then(() => { throw 1 }); nope", 2)
        .await
        .result
    {
        Err(DbError::Query { message, .. }) => {
            assert_eq!(message, "ReferenceError: nope is not defined")
        }
        other => panic!("{:?}", other.err()),
    }
    // Columns count bytes: the `n` after a two-byte character.
    let src = "'é';  nope";
    match e.eval(src, 2).await.result {
        Err(DbError::Query {
            message,
            position: Some(p),
        }) => {
            assert_eq!(p, src.find('n').unwrap());
            assert_eq!(message, "ReferenceError: nope is not defined");
        }
        other => panic!("{:?}", other.err()),
    }
}

/// The "not a method" error lists the methods of `mongo::methods`, and the globals are
/// functions.
#[tokio::test(flavor = "multi_thread")]
async fn method_lists_match_the_shell() {
    /// The names a "not a method" message lists: the text after its last ": ", split on
    /// ", ".
    fn listed(msg: &Bson) -> Vec<String> {
        let text = msg.as_str().expect("a message");
        let names = &text[text.rfind(": ").expect("a list") + 2..];
        names.split(", ").map(str::to_owned).collect()
    }
    let e = engine("fake://engine-methods", Policy::ReadOnly);
    for (js, want) in [
        ("db.zz()", methods::DATABASE),
        ("db.c.zz()", methods::COLLECTION),
        ("db.c.find().zz()", methods::FIND_CURSOR),
        ("db.c.aggregate([]).zz()", methods::AGGREGATE_CURSOR),
    ] {
        let msg = scalar(&e, &format!("try {{ {js} }} catch (e) {{ e.message }}"), 1).await;
        assert_eq!(listed(&msg), want, "{js}");
    }
    for g in methods::GLOBALS {
        assert_eq!(
            scalar(&e, &format!("typeof {g}"), 2).await,
            Bson::String("function".into()),
            "{g}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejection_nobody_handles_is_the_statement_s_error() {
    let e = engine("fake://engine-unhandled", Policy::ReadOnly);
    // A callback nobody waits for, a promise with no `catch`, a job, and what a `throw` of
    // something that is not an `Error` gives.
    for (js, wanted) in [
        (
            "[1, 2, 3].forEach(async i => { if (i > 1) throw new Error('bad row ' + i) })",
            "Error: bad row 2",
        ),
        (
            "[1, 2, 3].forEach(async i => { await null; if (i > 1) throw new Error('late ' + i) }); 7",
            "Error: late 2",
        ),
        ("Promise.reject(new TypeError('no')).then(() => 1); 7", "TypeError: no"),
        ("queueMicrotask(() => { throw new Error('job') }); 7", "Error: job"),
        ("(async () => { throw 'text' })(); 7", "text"),
        ("(async () => { throw undefined })(); 7", "undefined"),
        ("(async () => { throw 42 })(); 7", "42"),
        // The value of the statement is converted after its jobs: what that starts counts.
        ("({get a() { (async () => { throw new Error('getter') })(); return 1 }})", "Error: getter"),
        // A handler that throws is a rejection of its own.
        ("Promise.reject(1).catch(() => { throw new Error('again') }); 7", "Error: again"),
    ] {
        assert_eq!(failure(&e, js).await, wanted, "{js}");
        // It ends with its statement.
        assert_eq!(scalar(&e, "1", 2).await, Bson::Int32(1), "{js}");
    }
    // The statement's own error wins, and what it printed stays.
    let own = "print('here'); (async () => { throw new Error('lost') })(); throw new Error('own')";
    let out = e.eval(own, 3).await;
    assert_eq!(out.log, vec!["here".to_string()]);
    assert!(
        matches!(&out.result, Err(DbError::Query { message, .. }) if message == "Error: own"),
        "{:?}",
        out.result.err()
    );
    // The position is the one of the `throw`.
    let js = "(async () => { throw new Error('at') })(); 7";
    match e.eval(js, 4).await.result {
        Err(DbError::Query { position, .. }) => assert_eq!(position, js.find("Error(")),
        other => panic!("{:?}", other.err()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejection_handled_in_its_statement_is_no_error() {
    let e = engine("fake://engine-handled", Policy::ReadOnly);
    for js in [
        "{ const p = (async () => { throw new Error('x') })(); p.catch(() => {}) } 7",
        // The handler comes in a later job.
        "{ const p = Promise.reject(1); Promise.resolve().then(() => p.catch(() => {})) } 7",
        "(async () => { const fail = async i => { throw i }; \
          await Promise.allSettled([1, 2, 3].map(fail)); return 7 })()",
        "(async () => { const fail = async i => { throw i }; \
          for (let i = 0; i < 500; i++) { try { await fail(i) } catch (e) {} } return 7 })()",
        // More of them at once than the engine holds.
        "(async () => { const all = []; for (let i = 0; i < 5000; i++) all.push(Promise.reject(i)); \
          await Promise.allSettled(all); return 7 })()",
        "(async () => { try { await Promise.all([Promise.reject(1), Promise.reject(2)]) } \
          catch (e) {} return 7 })()",
    ] {
        assert_eq!(scalar(&e, js, 1).await, Bson::Int32(7), "{js}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejection_does_not_cross_to_the_next_statement() {
    let e = engine("fake://engine-crossing", Policy::ReadOnly);
    assert_eq!(
        failure(&e, "var p = Promise.reject(new Error('one'))").await,
        "Error: one"
    );
    assert_eq!(scalar(&e, "7", 2).await, Bson::Int32(7));
    // A handler for the promise of another statement takes back nothing of this one.
    let js = "(async () => { throw new Error('two') })(); p.catch(() => {}); 7";
    assert_eq!(failure(&e, js).await, "Error: two");
    let many = "for (let i = 0; i < 100; i++) Promise.reject(i); p = Promise.reject(1); 7";
    assert_eq!(failure(&e, many).await, "0");
    assert_eq!(scalar(&e, "p.catch(() => {}); 7", 3).await, Bson::Int32(7));
}

#[tokio::test(flavor = "multi_thread")]
async fn rejections_in_a_long_loop_stay_small() {
    let e = engine_with_limits(
        "fake://engine-many-rejections",
        EngineLimits {
            memory: 16 << 20,
            stack: STACK_LIMIT,
        },
    );
    // Held, their errors would take some 200 MB.
    let js = "for (let i = 0; i < 20000; i++) \
              (async () => { throw new Error(i + 'x'.repeat(10000)) })(); 7";
    let message = failure(&e, js).await;
    assert!(message.starts_with("Error: 0xxx"), "{:.80}", message);
    // Past what is held, only that there was one is known.
    let js = "(async () => { const all = []; for (let i = 0; i < 1000; i++) all.push(Promise.reject(i)); \
              await Promise.allSettled(all.slice(0, 999)); return 7 })()";
    assert_eq!(
        failure(&e, js).await,
        crate::i18n::tr(crate::i18n::Msg::MongoUnhandledRejection)
    );
    assert_eq!(scalar(&e, "7", 2).await, Bson::Int32(7));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_or_a_cancel_wins_over_a_rejection() {
    let e = engine("fake://engine-rejection-refused", Policy::ReadOnly);
    for js in [
        "(async () => { throw new Error('x') })(); db.c.insertOne({})",
        "(async () => { throw new Error('x') })(); (async () => { await null; db.c.insertOne({}) })(); 7",
    ] {
        assert!(
            matches!(
                e.eval(js, 1).await.result,
                Err(DbError::OpRefused { .. })
            ),
            "{js}"
        );
    }
    let stop = e.interrupter();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        stop.interrupt(2);
    });
    let js = "(async () => { throw new Error('x') })(); for (;;) {}";
    assert!(matches!(
        e.eval(js, 2).await.result,
        Err(DbError::Cancelled)
    ));
    assert_eq!(scalar(&e, "7", 3).await, Bson::Int32(7));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_out_of_memory_with_no_room_for_its_error_says_so() {
    let e = engine_with_limits(
        "fake://engine-oom-null",
        EngineLimits {
            memory: 16 << 20,
            stack: STACK_LIMIT,
        },
    );
    let oom = trf(Msg::MongoOutOfMemory, &[("mb", &16)]);
    // Small values fill the heap to the last byte: QuickJS cannot make the error and
    // throws `null`.
    for js in [
        "(() => { const a = []; while (true) a.push({}) })()",
        "(() => { let a = null; while (true) a = {a} })()",
        "(() => { let a = null; while (true) a = [a] })()",
        "(async () => { let a = null; while (true) a = {a} })(); 7",
        "(async () => { await null; let a = null; while (true) a = {a} })()",
    ] {
        assert_eq!(failure(&e, js).await, oom, "{js}");
        // A script's own `null` is not one, whatever ran before it.
        assert_eq!(failure(&e, "throw null").await, "null", "after {js}");
    }
    // What stays in a global fills the heap for the next statement too.
    let js = "var keep = null; while (true) keep = {keep}";
    for js in [js, "keep = null"] {
        assert_eq!(failure(&e, js).await, oom, "{js}");
    }
}
