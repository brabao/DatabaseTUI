//! What the tests of the engine share.

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use super::*;
use crate::db::mongo::tx::OpensOn;
use crate::db::mongo::writes::WriteLog;
use crate::db::testing::{fake_docs_backend, register_fake_docs, FakeDocs};

/// The configuration of an engine on the fake document server at `host`, with nobody to
/// answer its questions.
fn config(
    host: &str,
    policy: Policy,
    database: &str,
    runtime: Handle,
    limits: EngineLimits,
) -> EngineConfig {
    let backend = fake_docs_backend(host).unwrap();
    EngineConfig {
        tx: TxControl::new(backend.clone(), WriteLog::default(), OpensOn::AnyOperation),
        backend,
        policy,
        database: database.into(),
        tag: "t".into(),
        runtime,
        interrupter: Interrupter::new(),
        limits,
        questions: unbounded_channel().0,
    }
}

/// An engine on an empty fake document server registered at `host`.
pub(super) fn engine(host: &str, policy: Policy) -> Engine {
    register_fake_docs(FakeDocs::new(host));
    start(host, policy, "test")
}

/// An engine on the fake document server already registered at `host`, with `db` on
/// the database `loja`.
pub(super) fn engine_on(host: &str, policy: Policy) -> Engine {
    start(host, policy, "loja")
}

fn start(host: &str, policy: Policy, database: &str) -> Engine {
    start_with(host, policy, database, EngineLimits::default())
}

fn start_with(host: &str, policy: Policy, database: &str, limits: EngineLimits) -> Engine {
    Engine::start(config(host, policy, database, Handle::current(), limits)).unwrap()
}

/// Like [`engine_on`], with the log its writes are counted in.
pub(super) fn engine_and_log(host: &str, policy: Policy) -> (Engine, WriteLog) {
    let limits = EngineLimits::default();
    let mut cfg = config(host, policy, "loja", Handle::current(), limits);
    let writes = WriteLog::default();
    cfg.tx = TxControl::new(cfg.backend.clone(), writes.clone(), OpensOn::AnyOperation);
    (Engine::start(cfg).unwrap(), writes)
}

/// Like [`engine_on`], under [`Policy::Ask`], with the questions it asks.
pub(super) fn asking_engine(host: &str) -> (Engine, UnboundedReceiver<OpQuestion>) {
    let limits = EngineLimits::default();
    let mut cfg = config(host, Policy::Ask, "loja", Handle::current(), limits);
    let (tx, questions) = unbounded_channel();
    cfg.questions = tx;
    (Engine::start(cfg).unwrap(), questions)
}

/// Like [`engine`] (a read-only engine on `test`), with `limits`.
pub(super) fn engine_with_limits(host: &str, limits: EngineLimits) -> Engine {
    register_fake_docs(FakeDocs::new(host));
    start_with(host, Policy::ReadOnly, "test", limits)
}

/// Runs `f` in a fresh context with the host object and the prelude, on this thread
/// (with no server: the shell API is there, its I/O is not).
pub(in crate::db::mongo::engine) fn with_prelude<R>(f: impl for<'js> FnOnce(Ctx<'js>) -> R) -> R {
    const HOST: &str = "fake://with-prelude";
    register_fake_docs(FakeDocs::new(HOST));
    let tokio = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let cfg = config(
        HOST,
        Policy::ReadOnly,
        "test",
        tokio.handle().clone(),
        EngineLimits::default(),
    );
    let rt = Runtime::new().unwrap();
    let ctx = Context::full(&rt).unwrap();
    let shared = Rc::new(Shared::new(&cfg));
    ctx.with(|ctx| {
        install(&ctx, &shared, "test").unwrap();
        f(ctx)
    })
}

/// The scalar final value of `js`; panics on anything else.
pub(super) async fn scalar(e: &Engine, js: &str, generation: u64) -> Bson {
    match e.eval(js, generation).await.result {
        Ok(Final::Scalar(b)) => b,
        Ok(_) => panic!("{js}: not a scalar"),
        Err(err) => panic!("{js}: {err}"),
    }
}

/// The document `js` ends with, seen from a variable: a final reply goes to the log.
pub(super) async fn reply(e: &Engine, js: &str) -> Document {
    match e.eval(&format!("[{js}]"), 1).await.result {
        Ok(Final::Docs(mut docs)) if docs.len() == 1 => docs.remove(0),
        Ok(_) => panic!("{js}: not a document"),
        Err(err) => panic!("{js}: {err}"),
    }
}

/// The message of the error `js` ends with.
pub(super) async fn failure(e: &Engine, js: &str) -> String {
    match e.eval(js, 1).await.result {
        Err(DbError::Query { message, .. }) => message,
        Err(other) => panic!("{js}: {other:?}"),
        Ok(_) => panic!("{js}: no error"),
    }
}

/// The message of an option `op` does not take.
pub(super) fn unknown_option(op: &str, name: &str, list: &str) -> String {
    trf(
        Msg::MongoUnknownOption,
        &[("op", &op), ("name", &name), ("list", &list)],
    )
}
