//! The embedded JavaScript engine of MongoDB connections (QuickJS-ng through `rquickjs`).
//!
//! **Thread.** Each session that runs a statement owns one [`Engine`]: an OS thread whose
//! stack is the configured JavaScript stack limit plus 7 MiB (8 MiB at the default), that
//! owns the QuickJS runtime and context (neither is `Send`) and takes requests over a
//! channel. The context persists across statements, so variables a statement defines are
//! there for the next one. Before the evaluation, a top-level `const`/`let` becomes a `var`
//! of the same length and a top-level `class X` becomes `var X = class X`
//! ([`rewrite_declarations`], which maps error positions back to the text typed), or
//! running the same statement twice would fail with "redeclaration". Backend calls (from
//! the shell API) run on the session's tokio runtime with `Handle::block_on` from this
//! thread.
//!
//! **Sandbox.** The context has the standard intrinsics only: no `quickjs-libc` (no `std`,
//! `os`, `scriptArgs`), no module loader (`import()` rejects), no timers, no network. The
//! only way out is the frozen, non-writable, non-configurable host object `__dbtui`, whose
//! plain Rust functions the prelude (`prelude.js`) wraps into the shell API. User code can
//! replace anything the prelude defines; it cannot get past the Rust functions, which are
//! where every check lives: the barrier of the shell API is in `__dbtui.call`
//! (`engine/shell.rs`), which classifies every operation and refuses what the policy does not
//! let through before any I/O (the writes are in `engine/writes.rs`). The prelude also hangs
//! on it, read-only, the record of the BSON types (`__dbtui.types`: the prototypes of
//! `ObjectId`, `NumberLong`, ... and helpers over builtins saved before any user code ran),
//! which the conversions in [`convert`] read, and the constructor of `db` and the mark of the
//! replies of writes (`__dbtui.shell`). A script can call these too: marking a value of its
//! own only sends it to the log. The prelude is evaluated as `prelude.js`, so an error's
//! position (the first `eval_script` frame of its stack) is always in the statement.
//!
//! **Limits.** The configured [`EngineLimits`] (by default [`MEMORY_LIMIT`] of heap and
//! [`STACK_LIMIT`] of QuickJS stack) per engine; an
//! out-of-memory or a stack overflow is an error of the statement and the context stays
//! usable. Statements are evaluated in sloppy mode, as in mongosh. Every statement runs
//! under a generation number: the [`Interrupter`] holds the highest interrupted generation,
//! QuickJS's interrupt handler compares it with the running one (an infinite loop stops
//! with [`DbError::Cancelled`]), and so do the conversions every 1024 values. What a
//! statement prints is kept up to [`LOG_LIMIT`] bytes.
//!
//! **Errors that JavaScript cannot catch.** A host function that must abort the statement
//! (a refusal of the barrier, a cancel seen during a conversion or a backend call, a lost
//! connection) keeps the error in the engine and throws an `InternalError`, which
//! QuickJS-ng makes uncatchable (`catch`, `finally`, `async` functions and promise
//! reactions skip it). A few paths of QuickJS-ng drop it all the same (a `Promise`
//! executor, the resumption of an async generator, the job of a thenable), and the
//! uncatchable error of an interrupt too. What holds whatever JavaScript does: no I/O after
//! a refusal (every host function first rethrows a kept error, but a cursor's `close`,
//! whose stream is then dropped after the statement) and the statement's result is the
//! kept error. Plain JavaScript may still run until the next interrupt check or
//! allocation: the interrupt handler stops the statement while an error is kept, and once
//! it stops it a second time (the first stop's error was dropped) the engine lowers the
//! heap limit below what is in use (`Shared::clamp`), so the next allocation fails too.
//! While it is low QuickJS throws `null` (catchable) for any error, so the limit goes back
//! up at the next stop and down again at the one after, by turns: every other stop throws
//! an uncatchable error again. The limit comes back for good before the next statement.
//! Tested against those paths with and without a `catch` around them; nothing proves it
//! for every program (where each stop falls depends on the loop), so the session's
//! watchdog is the last resort.

pub mod convert;
mod shell;
mod writes;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{mpsc, Arc};

use bson::{Bson, Document};
use rquickjs::context::EvalOptions;
use rquickjs::function::{Opt, Rest};
use rquickjs::{qjs, Coerced, Context, Ctx, Exception, Function, Object, Runtime, Value};
use tokio::runtime::Handle;
use tokio::sync::{oneshot, watch};

use self::convert::{construct, to_bson, ConvertError, Limits};
use self::shell::{is_reply, point_db, shell_name, Cursors};
use crate::config::settings::MongoSettings;
use crate::db::mongo::backend::{CursorRequest, DocStream, MongoBackend};
use crate::db::mongo::barrier::Policy;
use crate::db::mongo::convert::relaxed_json;
use crate::db::mongo::writes::WriteLog;
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::mongo::{rewrite_declarations, Rewritten};

/// The default heap limit (plan decision 14); `[mongodb] memory_limit_mb` overrides it.
pub const MEMORY_LIMIT: usize = 256 << 20;
/// The default QuickJS stack limit (plan decision 14); `[mongodb] stack_limit_kb` overrides it.
pub const STACK_LIMIT: usize = 1 << 20;
/// The most bytes of `print` output kept per statement (plan decision 13).
pub const LOG_LIMIT: usize = 1 << 20;

/// What the engine thread's stack has beyond the JavaScript stack limit: room for the
/// recursion of the bounded conversions (8 MiB in all at the default limit).
const THREAD_STACK_EXTRA: usize = 7 << 20;

/// The limits of one engine (plan decision 8 of stage 2b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineLimits {
    /// Heap limit in bytes.
    pub memory: usize,
    /// QuickJS stack limit in bytes.
    pub stack: usize,
}

impl Default for EngineLimits {
    fn default() -> Self {
        EngineLimits {
            memory: MEMORY_LIMIT,
            stack: STACK_LIMIT,
        }
    }
}

impl From<&MongoSettings> for EngineLimits {
    fn from(s: &MongoSettings) -> Self {
        EngineLimits {
            memory: (s.memory_limit_mb as usize) << 20,
            stack: (s.stack_limit_kb as usize) << 10,
        }
    }
}

/// The shell prelude: a function expression called once with the host object.
const PRELUDE: &str = include_str!("prelude.js");

/// What an engine needs from its session.
pub struct EngineConfig {
    /// Where the shell API's operations go.
    pub backend: Arc<dyn MongoBackend>,
    /// What the barrier lets through.
    pub policy: Policy,
    /// The database `db` starts on.
    pub database: String,
    /// The session's random tag in operation comments.
    pub tag: String,
    /// The runtime the backend futures run on (`Handle::block_on` from the engine thread).
    pub runtime: Handle,
    /// The session's interrupter; the engine checks it, cancel handles hold clones.
    pub interrupter: Interrupter,
    /// The heap and stack limits.
    pub limits: EngineLimits,
    /// Where the writes of each statement are counted; the session takes the counts.
    pub writes: WriteLog,
}

/// The statement's final value (plan decision 23).
#[allow(clippy::large_enum_variant)] // One per statement, moved once; boxing buys nothing.
pub enum Final {
    /// `undefined`, or the reply of a write, which is the last line of the log: no result.
    Nothing,
    /// A cursor, read page by page.
    Cursor(PendingCursor),
    /// A document, or an array made only of documents.
    Docs(Vec<Document>),
    /// An array with at least one value that is not a document.
    Values(Vec<Bson>),
    /// Any other value, `null` included.
    Scalar(Bson),
}

/// A cursor the statement ended with: what JS already read and did not consume, then the rest.
pub struct PendingCursor {
    /// Documents already fetched and not consumed by the script.
    pub buffered: Vec<Document>,
    /// Where the rest comes from.
    pub source: CursorSource,
}

/// Where the rest of a [`PendingCursor`] comes from.
#[allow(clippy::large_enum_variant)] // Same as `CursorRequest` in `backend`.
pub enum CursorSource {
    /// The script never read from it: open it with this request.
    Unopened(CursorRequest),
    /// Open on the server.
    Open(Box<dyn DocStream>),
    /// Nothing is left on the server.
    Exhausted,
}

/// What one statement produced: its printed lines, then its result.
pub struct Evaluated {
    /// One entry per `print`/`printjson` call, then the reply of a write the statement ended
    /// with, capped at [`LOG_LIMIT`] bytes.
    pub log: Vec<String>,
    /// The final value, or why the statement failed.
    pub result: Result<Final, DbError>,
}

/// The operation comment of generation `generation` (`dbtui:<tag>:<generation>`).
pub fn op_comment(tag: &str, generation: u64) -> String {
    format!("dbtui:{tag}:{generation}")
}

/// The highest interrupted generation, in a `tokio::sync::watch` (plan decision 15): the
/// QuickJS interrupt handler reads it, and the `select!` around backend calls waits on it.
///
/// Generations start at 1: a fresh interrupter has interrupted none.
#[derive(Clone)]
pub struct Interrupter(Arc<watch::Sender<u64>>);

impl Interrupter {
    /// An interrupter with no generation interrupted.
    pub fn new() -> Self {
        Self(Arc::new(watch::Sender::new(0)))
    }

    /// Interrupts generation `generation` and every older one.
    pub fn interrupt(&self, generation: u64) {
        self.0.send_if_modified(|g| {
            let newer = generation > *g;
            if newer {
                *g = generation;
            }
            newer
        });
    }

    /// Whether generation `generation` was interrupted.
    pub fn is_interrupted(&self, generation: u64) -> bool {
        *self.0.borrow() >= generation
    }

    /// Completes once generation `generation` is interrupted.
    pub async fn interrupted(&self, generation: u64) {
        let mut rx = self.0.subscribe();
        // The sender lives in `self`, so the channel cannot close while this waits.
        let _ = rx.wait_for(|g| *g >= generation).await;
    }
}

impl Default for Interrupter {
    fn default() -> Self {
        Self::new()
    }
}

/// A request to the engine thread.
enum Request {
    Eval {
        stmt: String,
        generation: u64,
        reply: oneshot::Sender<Evaluated>,
    },
    SetDatabase {
        db: String,
        reply: oneshot::Sender<Result<(), DbError>>,
    },
}

/// A session's JavaScript engine: the handle of its thread.
///
/// Dropping it interrupts every generation and closes the channel without joining the
/// thread (plan decision 17): the thread ends on its own once the running statement stops.
pub struct Engine {
    requests: mpsc::Sender<Request>,
    interrupter: Interrupter,
}

impl Engine {
    /// Starts the engine thread (its stack is the configured stack limit plus 7 MiB) with a
    /// fresh runtime and context.
    pub fn start(cfg: EngineConfig) -> Result<Engine, DbError> {
        let interrupter = cfg.interrupter.clone();
        let thread_stack = cfg.limits.stack + THREAD_STACK_EXTRA;
        let (requests, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("dbtui-js".into())
            .stack_size(thread_stack)
            .spawn(move || match Worker::new(cfg) {
                Ok(worker) => {
                    let _ = ready_tx.send(Ok(()));
                    worker.run(rx);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            })
            .map_err(|e| engine_lost(&e.to_string()))?;
        ready_rx
            .recv()
            .map_err(|_| engine_lost("the engine thread stopped while starting"))??;
        Ok(Engine {
            requests,
            interrupter,
        })
    }

    /// Runs one statement of the script (already split) in the persistent context.
    ///
    /// `generation` identifies the statement for [`Interrupter::interrupt`]. A lost reply
    /// (the engine thread panicked) is [`DbError::ConnectionLost`].
    pub async fn eval(&self, stmt: &str, generation: u64) -> Evaluated {
        let (reply, rx) = oneshot::channel();
        let sent = self.requests.send(Request::Eval {
            stmt: stmt.to_string(),
            generation,
            reply,
        });
        let lost = || Evaluated {
            log: Vec::new(),
            result: Err(engine_lost("the JavaScript engine stopped")),
        };
        if sent.is_err() {
            return lost();
        }
        rx.await.unwrap_or_else(|_| lost())
    }

    /// Makes `db` point at another database (`use`). Fails when a script made the global
    /// `db` something that cannot be replaced (a read-only, non-configurable property), or
    /// the engine stopped ([`DbError::ConnectionLost`]).
    pub async fn set_database(&self, db: &str) -> Result<(), DbError> {
        let (reply, rx) = oneshot::channel();
        let lost = || engine_lost("the JavaScript engine stopped");
        self.requests
            .send(Request::SetDatabase {
                db: db.to_string(),
                reply,
            })
            .map_err(|_| lost())?;
        rx.await.unwrap_or_else(|_| Err(lost()))
    }

    /// A handle that interrupts generation `generation` and every older one.
    pub fn interrupter(&self) -> Interrupter {
        self.interrupter.clone()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.interrupter.interrupt(u64::MAX);
    }
}

fn engine_lost(why: &str) -> DbError {
    DbError::ConnectionLost(why.to_string())
}

/// Printed lines kept up to [`LOG_LIMIT`] bytes: what a statement printed so far in the
/// engine, or what all the statements of a script printed in the CLI and the MCP server.
#[derive(Debug, Default)]
pub(crate) struct Log {
    lines: Vec<String>,
    bytes: usize,
    cut: bool,
}

impl Log {
    /// Adds a line; past [`LOG_LIMIT`] keeps what fits and ends with one cut line, and adds
    /// nothing after it.
    pub(crate) fn push(&mut self, mut line: String) {
        if self.cut {
            return;
        }
        let room = LOG_LIMIT - self.bytes;
        if line.len() <= room {
            self.bytes += line.len();
            self.lines.push(line);
            return;
        }
        line.truncate(line.floor_char_boundary(room));
        if !line.is_empty() {
            self.bytes += line.len();
            self.lines.push(line);
        }
        self.cut();
    }

    /// Ends the log with the cut line (once): nothing is added after it.
    pub(crate) fn cut(&mut self) {
        if !self.cut {
            self.lines.push(tr(Msg::MongoOutputCut).to_string());
            self.cut = true;
        }
    }

    /// Whether the log was cut.
    pub(crate) fn is_cut(&self) -> bool {
        self.cut
    }

    /// The lines kept.
    pub(crate) fn into_lines(self) -> Vec<String> {
        self.lines
    }
}

/// Whether `line`, sent after `before` bytes of one statement's log, is the cut line the
/// engine ended that statement's log with. The engine never sends a printed line that goes
/// past [`LOG_LIMIT`] (it cuts it to fit), so the only line that does is its cut line.
///
/// `before` counts every log line of the statement, so a line sent outside the engine's
/// `Log` ahead of the engine's own inflates it, and a printed line can then pass for the cut
/// line. Today only the session's `MongoContextLost` notice does that, and the CLI and the
/// MCP server never get it: `reset_context` clears it.
pub(crate) fn is_cut_line(line: &str, before: usize) -> bool {
    before + line.len() > LOG_LIMIT
}

/// The engine state host functions share. No borrow of it is held while JavaScript runs
/// (a conversion can run getters, which can call host functions again).
struct Shared {
    interrupter: Interrupter,
    /// The running statement's generation.
    generation: Cell<u64>,
    log: RefCell<Log>,
    /// The error that aborts the running statement whatever JavaScript does (plan decision 7).
    kept: RefCell<Option<DbError>>,
    /// Where the shell API's operations go.
    backend: Arc<dyn MongoBackend>,
    /// What the barrier lets through.
    policy: Policy,
    /// Where writes are counted.
    writes: WriteLog,
    /// The session's tag in operation comments.
    tag: String,
    /// The runtime of the backend calls.
    runtime: Handle,
    /// The cursors `find` and `aggregate` made (plan decision 39).
    cursors: RefCell<Cursors>,
    /// The QuickJS runtime, for [`Shared::clamp`] (set by [`install`]).
    rt: Cell<*mut qjs::JSRuntime>,
    /// How many times the interrupt handler stopped the running statement.
    stops: Cell<u32>,
    /// While the heap limit is lowered: the garbage collection threshold to restore.
    clamped: Cell<Option<qjs::size_t>>,
    /// Cursors closed while an error was kept: dropped (closed on the server) once the
    /// statement is over, so that no I/O follows a refusal.
    closing: RefCell<Vec<shell::Cursor>>,
    /// The heap limit, for [`Shared::unclamp`] and the out-of-memory message.
    memory: usize,
}

impl Shared {
    fn new(cfg: &EngineConfig) -> Self {
        Shared {
            interrupter: cfg.interrupter.clone(),
            // Until the first statement only the engine's drop interrupts.
            generation: Cell::new(u64::MAX),
            log: RefCell::default(),
            kept: RefCell::default(),
            backend: cfg.backend.clone(),
            policy: cfg.policy,
            writes: cfg.writes.clone(),
            tag: cfg.tag.clone(),
            runtime: cfg.runtime.clone(),
            cursors: RefCell::default(),
            rt: Cell::new(std::ptr::null_mut()),
            stops: Cell::new(0),
            clamped: Cell::new(None),
            closing: RefCell::default(),
            memory: cfg.limits.memory,
        }
    }

    /// The interrupt handler: whether to stop the running statement (a cancel, or a kept
    /// error should code still run after it). Code that runs into a second stop got past
    /// the first one's uncatchable error (a path of QuickJS-ng dropped it, or a queued job
    /// runs): the heap limit comes down then ([`Shared::clamp`]), not before, while the
    /// errors of the first stop and of a refusal are still being made.
    fn should_stop(&self) -> bool {
        let stop = self.interrupter.is_interrupted(self.generation.get())
            || self.kept.try_borrow().map_or(true, |k| k.is_some());
        if stop {
            let n = self.stops.get().saturating_add(1);
            self.stops.set(n);
            match n {
                0 | 1 => {}
                // On at the even stops, off at the odd ones: the error of the stop after
                // one that lowered the limit is made again, uncatchable.
                n if n % 2 == 0 => self.clamp(),
                _ => self.lift(),
            }
        }
        stop
    }

    /// Lowers the heap limit below what is in use, to one byte, and stops the automatic
    /// garbage collection, so that every allocation fails: the outer frames of the paths
    /// of QuickJS-ng that drop an uncatchable error (`new Promise`, `.next()`, a new job)
    /// allocate. Not "what is in use": QuickJS counts the usable size of each block and
    /// checks the size asked for, so a loop that frees what each turn allocates finds room
    /// below that limit again (an async generator loop ran forever so). While the limit is
    /// low QuickJS cannot make any error either (the one of a failed allocation, of an
    /// interrupt) and throws `null`, which a `catch` can take: so the next stop lifts it
    /// again ([`Shared::lift`]), and the stop after that one throws an uncatchable error
    /// again (a loop that catches everything around a path that drops it ends there).
    /// Only for a statement that is over (a cancel, a kept error); [`Shared::unclamp`]
    /// undoes it all before the next one.
    fn clamp(&self) {
        let rt = self.rt.get();
        if rt.is_null() {
            return;
        }
        // SAFETY: `rt` is the live runtime of this thread's context (set by `install`; the
        // runtime outlives every call of the engine); these calls only read and set fields
        // of it.
        unsafe {
            if self.clamped.get().is_none() {
                self.clamped.set(Some(qjs::JS_GetGCThreshold(rt)));
                qjs::JS_SetGCThreshold(rt, qjs::size_t::MAX);
            }
            // Not 0, which is "no limit".
            qjs::JS_SetMemoryLimit(rt, 1);
        }
    }

    /// The heap limit as QuickJS takes it.
    fn memory_limit(&self) -> qjs::size_t {
        qjs::size_t::try_from(self.memory).unwrap_or(qjs::size_t::MAX)
    }

    /// Puts back the heap limit [`Shared::clamp`] lowered (the garbage collection stays
    /// off until [`Shared::unclamp`]).
    fn lift(&self) {
        if self.clamped.get().is_some() {
            // SAFETY: as in `clamp`.
            unsafe { qjs::JS_SetMemoryLimit(self.rt.get(), self.memory_limit()) };
        }
    }

    /// Undoes [`Shared::clamp`], collecting what the stopped statement left.
    fn unclamp(&self, ctx: &Ctx<'_>) {
        if let Some(threshold) = self.clamped.take() {
            // SAFETY: as in `clamp`.
            unsafe {
                qjs::JS_SetMemoryLimit(self.rt.get(), self.memory_limit());
                qjs::JS_SetGCThreshold(self.rt.get(), threshold);
            }
            ctx.run_gc();
        }
    }

    /// Rethrows the kept error, if any, as an uncatchable exception.
    fn rethrow_kept(&self, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
        if self.kept.borrow().is_some() {
            return Err(Exception::throw_internal(ctx, "aborted"));
        }
        Ok(())
    }

    /// Keeps `err` and throws an uncatchable exception.
    fn abort(&self, ctx: &Ctx<'_>, err: DbError) -> rquickjs::Error {
        self.kept.borrow_mut().get_or_insert(err);
        Exception::throw_internal(ctx, "aborted")
    }

    /// Turns a failed conversion inside a host function into the exception to throw: a
    /// `RangeError` for a number that does not fit, a `TypeError` for any other value
    /// error, an abort for a cancel.
    fn throw(&self, ctx: &Ctx<'_>, err: ConvertError) -> rquickjs::Error {
        match err {
            ConvertError::Js(e) => e,
            ConvertError::Cancelled => self.abort(ctx, DbError::Cancelled),
            e @ ConvertError::OutOfRange(..) => {
                Exception::throw_range(ctx, &e.message().unwrap_or_default())
            }
            other => Exception::throw_type(ctx, &other.message().unwrap_or_default()),
        }
    }

    /// A conversion budget for the running statement.
    fn limits(&self) -> Limits<'_> {
        Limits::new(&self.interrupter, self.generation.get())
    }

    /// Converts `v` to BSON for the running statement; `None` for `undefined`.
    fn to_bson(&self, ctx: &Ctx<'_>, v: &Value<'_>) -> rquickjs::Result<Option<Bson>> {
        to_bson(v, &mut self.limits()).map_err(|e| self.throw(ctx, e))
    }

    /// `__dbtui.bson`: the value of the shell constructor `name` (`ObjectId`, `NumberLong`,
    /// ...) from its arguments, as JavaScript.
    fn construct<'js>(
        &self,
        ctx: &Ctx<'js>,
        name: &str,
        args: &[Value<'js>],
    ) -> rquickjs::Result<Value<'js>> {
        self.rethrow_kept(ctx)?;
        construct(ctx, name, args, &mut self.limits()).map_err(|e| self.throw(ctx, e))
    }

    /// `__dbtui.extjson`: a value as compact relaxed Extended JSON (`toString` and `toJSON`
    /// of the BSON types).
    fn extjson<'js>(&self, ctx: &Ctx<'js>, v: &Value<'js>) -> rquickjs::Result<String> {
        self.rethrow_kept(ctx)?;
        Ok(match self.to_bson(ctx, v)? {
            Some(b) => relaxed_json(&b),
            None => "undefined".to_string(),
        })
    }

    /// `print`: the arguments joined by a space; strings as they are, `undefined` as
    /// `undefined`, the rest in relaxed Extended JSON.
    fn print<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> rquickjs::Result<()> {
        self.rethrow_kept(ctx)?;
        if self.log.borrow().is_cut() {
            return Ok(());
        }
        let mut parts = Vec::with_capacity(args.len());
        for v in args {
            if let Some(s) = v.as_string() {
                parts.push(s.to_string()?);
                continue;
            }
            parts.push(match self.to_bson(ctx, v)? {
                Some(b) => relaxed_json(&b),
                None => "undefined".to_string(),
            });
        }
        self.log.borrow_mut().push(parts.join(" "));
        Ok(())
    }

    /// `printjson`: one value as indented relaxed Extended JSON.
    fn printjson<'js>(&self, ctx: &Ctx<'js>, v: &Value<'js>) -> rquickjs::Result<()> {
        self.rethrow_kept(ctx)?;
        if self.log.borrow().is_cut() {
            return Ok(());
        }
        let text = match self.to_bson(ctx, v)? {
            Some(b) => pretty(&b),
            None => "undefined".to_string(),
        };
        self.log.borrow_mut().push(text);
        Ok(())
    }
}

/// The engine thread's state.
struct Worker {
    shared: Rc<Shared>,
    // Declared before `_runtime`: the context goes first.
    context: Context,
    _runtime: Runtime,
}

impl Worker {
    fn new(cfg: EngineConfig) -> Result<Worker, DbError> {
        let shared = Rc::new(Shared::new(&cfg));
        let failed = |e: rquickjs::Error| engine_lost(&format!("cannot start the engine: {e}"));
        let runtime = Runtime::new().map_err(failed)?;
        runtime.set_memory_limit(cfg.limits.memory);
        runtime.set_max_stack_size(cfg.limits.stack);
        let watch = shared.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || watch.should_stop())));
        let context = Context::full(&runtime).map_err(failed)?;
        context
            .with(|ctx| install(&ctx, &shared, &cfg.database))
            .map_err(failed)?;
        Ok(Worker {
            shared,
            context,
            _runtime: runtime,
        })
    }

    fn run(self, requests: mpsc::Receiver<Request>) {
        while let Ok(req) = requests.recv() {
            match req {
                Request::Eval {
                    stmt,
                    generation,
                    reply,
                } => {
                    let out = self.eval(&stmt, generation);
                    let _ = reply.send(out);
                }
                Request::SetDatabase { db, reply } => {
                    // Not under the last statement's generation, which a cancel may have
                    // interrupted: only the engine's drop stops this.
                    self.shared.generation.set(u64::MAX);
                    self.shared.stops.set(0);
                    let out = self.context.with(|ctx| {
                        point_db(&ctx, &db)
                            .map_err(|e| self.error(&ctx, &Rewritten::unchanged(""), e))
                    });
                    let _ = reply.send(out);
                }
            }
        }
    }

    fn eval(&self, stmt: &str, generation: u64) -> Evaluated {
        self.shared.generation.set(generation);
        self.shared.stops.set(0);
        *self.shared.kept.borrow_mut() = None;
        *self.shared.log.borrow_mut() = Log::default();
        let stmt = rewrite_declarations(stmt);
        let result = self.context.with(|ctx| {
            let result = self.statement(&ctx, &stmt);
            // The next statement has the whole heap again.
            self.shared.unclamp(&ctx);
            result
        });
        // Cursors closed while an error was kept close now, past the statement.
        drop(std::mem::take(&mut *self.shared.closing.borrow_mut()));
        // A kept error wins over the statement's own outcome.
        let result = match self.shared.kept.borrow_mut().take() {
            Some(err) => Err(err),
            None => result,
        };
        let log = std::mem::take(&mut *self.shared.log.borrow_mut()).into_lines();
        Evaluated { log, result }
    }

    fn statement<'js>(&self, ctx: &Ctx<'js>, stmt: &Rewritten) -> Result<Final, DbError> {
        let mut opts = EvalOptions::default();
        opts.strict = false;
        let outcome = ctx
            .eval_with_options::<Value, _>(stmt.src.as_str(), opts)
            .and_then(|v| match v.as_promise() {
                Some(p) => p.finish::<Value>(),
                None => Ok(v),
            });
        // Read the exception first: a job that throws would replace it.
        let outcome = outcome.map_err(|e| self.error(ctx, stmt, e));
        // Reactions the statement queued and did not wait for run now, not in the next one.
        drain_jobs(ctx);
        // A cancel that came while they ran is the statement's outcome too.
        if self
            .shared
            .interrupter
            .is_interrupted(self.shared.generation.get())
        {
            return Err(DbError::Cancelled);
        }
        let value = outcome?;
        if value.is_undefined() {
            return Ok(Final::Nothing);
        }
        let failed = |e: ConvertError| {
            e.into_db_error()
                .unwrap_or_else(|e| self.error(ctx, stmt, e))
        };
        if let Some(cursor) = self.shared.final_cursor(&value).map_err(failed)? {
            return Ok(Final::Cursor(cursor));
        }
        // `db` and a collection show their name, as in mongosh.
        if let Some(name) = shell_name(&value).map_err(|e| self.error(ctx, stmt, e))? {
            return Ok(Final::Scalar(Bson::String(name)));
        }
        let reply = is_reply(&value).map_err(|e| self.error(ctx, stmt, e))?;
        match to_bson(&value, &mut self.shared.limits()) {
            // The reply of a write is text, not rows (spec §7.5).
            Ok(Some(b)) if reply => {
                self.shared.log.borrow_mut().push(pretty(&b));
                Ok(Final::Nothing)
            }
            Ok(Some(b)) => Ok(classify(b)),
            Ok(None) => Ok(Final::Nothing),
            Err(e) => Err(failed(e)),
        }
    }

    /// The statement error of a failed evaluation.
    fn error<'js>(&self, ctx: &Ctx<'js>, stmt: &Rewritten, err: rquickjs::Error) -> DbError {
        let exception = match err {
            rquickjs::Error::Exception => Some(ctx.catch()),
            _ => None,
        };
        if self
            .shared
            .interrupter
            .is_interrupted(self.shared.generation.get())
        {
            return DbError::Cancelled;
        }
        let query = |message: String, position: Option<usize>| DbError::Query { message, position };
        let Some(value) = exception else {
            return match err {
                rquickjs::Error::WouldBlock => query(tr(Msg::MongoPromisePending).into(), None),
                rquickjs::Error::Allocation => out_of_memory(ctx, self.shared.memory),
                other => query(other.to_string(), None),
            };
        };
        let Some(ex) = value.as_exception() else {
            let text = value
                .get::<Coerced<String>>()
                .map(|c| c.0)
                .unwrap_or_else(|_| value.type_name().to_string());
            return query(text, None);
        };
        let message = ex.message().unwrap_or_default();
        if value.is_uncatchable_error() && message == "out of memory" {
            return out_of_memory(ctx, self.shared.memory);
        }
        let name = ex
            .get::<_, Coerced<String>>("name")
            .map(|c| c.0)
            .unwrap_or_else(|_| "Error".into());
        let text = if message.is_empty() {
            name
        } else {
            format!("{name}: {message}")
        };
        let position = ex.stack().and_then(|s| stack_position(stmt, &s));
        query(text, position)
    }
}

/// Defines the host object, runs the prelude and points `db` at `database`.
fn install<'js>(ctx: &Ctx<'js>, shared: &Rc<Shared>, database: &str) -> rquickjs::Result<()> {
    // SAFETY: a live context; its runtime outlives it.
    shared
        .rt
        .set(unsafe { qjs::JS_GetRuntime(ctx.as_raw().as_ptr()) });
    let host = Object::new(ctx.clone())?;
    let s = shared.clone();
    host.set(
        "print",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            s.print(&ctx, &args.0)
        })?
        .with_name("print")?,
    )?;
    let s = shared.clone();
    host.set(
        "printjson",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, v: Opt<Value<'js>>| {
            let v = v.0.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
            s.printjson(&ctx, &v)
        })?
        .with_name("printjson")?,
    )?;
    let s = shared.clone();
    host.set(
        "bson",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, name: Coerced<String>, args: Rest<Value<'js>>| {
                s.construct(&ctx, &name.0, &args.0)
            },
        )?
        .with_name("bson")?,
    )?;
    let s = shared.clone();
    host.set(
        "extjson",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, v: Opt<Value<'js>>| {
            let v = v.0.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
            s.extjson(&ctx, &v)
        })?
        .with_name("extjson")?,
    )?;
    let s = shared.clone();
    host.set(
        "call",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            s.call(&ctx, &args.0)
        })?
        .with_name("call")?,
    )?;
    let s = shared.clone();
    host.set(
        "cursor",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            s.cursor(&ctx, &args.0)
        })?
        .with_name("cursor")?,
    )?;
    let s = shared.clone();
    host.set(
        "noMethod",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  kind: Coerced<String>,
                  name: Coerced<String>,
                  names: Vec<String>| {
                Err::<(), _>(s.no_method(&ctx, &kind.0, &name.0, &names))
            },
        )?
        .with_name("noMethod")?,
    )?;
    let s = shared.clone();
    host.set(
        "notBound",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, kind: Coerced<String>, name: Coerced<String>| {
                Err::<(), _>(s.not_bound(&ctx, &kind.0, &name.0))
            },
        )?
        .with_name("notBound")?,
    )?;
    // Its own file name: the first `eval_script` frame of a stack is always the statement's.
    let mut opts = EvalOptions::default();
    opts.filename = Some("prelude.js".into());
    let prelude: Function = ctx.eval_with_options(PRELUDE, opts)?;
    prelude.call::<_, ()>((host,))?;
    point_db(ctx, database)
}

/// Runs every queued job, whatever each one throws.
fn drain_jobs(ctx: &Ctx<'_>) {
    while ctx.drain_jobs().is_err() {}
}

/// The out-of-memory error; collects the garbage the statement left.
fn out_of_memory(ctx: &Ctx<'_>, memory: usize) -> DbError {
    ctx.run_gc();
    DbError::Query {
        message: trf(Msg::MongoOutOfMemory, &[("mb", &(memory >> 20))]),
        position: None,
    }
}

/// `b` as indented relaxed Extended JSON.
fn pretty(b: &Bson) -> String {
    crate::export::pretty_json(&relaxed_json(b))
}

/// The statement's final value as a result (plan decision 23, by BSON type).
fn classify(b: Bson) -> Final {
    match b {
        Bson::Document(d) => Final::Docs(vec![d]),
        Bson::Array(items) if items.iter().all(|i| matches!(i, Bson::Document(_))) => Final::Docs(
            items
                .into_iter()
                .filter_map(|i| match i {
                    Bson::Document(d) => Some(d),
                    _ => None,
                })
                .collect(),
        ),
        Bson::Array(items) => Final::Values(items),
        other => Final::Scalar(other),
    }
}

/// The byte offset in the statement typed of the first `eval_script:LINE:COLUMN` of a
/// QuickJS stack (plan decision 26); lines and columns count from 1, columns in UTF-8 bytes
/// (as QuickJS-ng counts them). They point into [`Rewritten::src`], the text evaluated, and
/// [`Rewritten::original`] takes the byte back to the original.
fn stack_position(stmt: &Rewritten, stack: &str) -> Option<usize> {
    const MARK: &str = "eval_script:";
    let at = stack.find(MARK)? + MARK.len();
    let mut nums = stack[at..]
        .split(|c: char| !c.is_ascii_digit())
        .take(2)
        .map(|n| n.parse::<usize>().ok());
    let line = nums.next()??;
    let column = nums.next()??;
    let src = &stmt.src;
    let line_start = if line <= 1 {
        0
    } else {
        src.match_indices('\n').nth(line - 2)?.0 + 1
    };
    let rest = &src[line_start..];
    let line_text = &rest[..rest.find('\n').unwrap_or(rest.len())];
    let offset = line_text.floor_char_boundary(column.saturating_sub(1));
    Some(stmt.original(line_start + offset))
}

#[cfg(test)]
mod test_support {
    use super::*;
    use crate::db::testing::{fake_docs_backend, register_fake_docs, FakeDocs};

    /// The configuration of an engine on the fake document server at `host`.
    fn config(
        host: &str,
        policy: Policy,
        database: &str,
        runtime: Handle,
        limits: EngineLimits,
    ) -> EngineConfig {
        EngineConfig {
            backend: fake_docs_backend(host).unwrap(),
            policy,
            database: database.into(),
            tag: "t".into(),
            runtime,
            interrupter: Interrupter::new(),
            limits,
            writes: WriteLog::default(),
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
        let cfg = config(host, policy, "loja", Handle::current(), limits);
        let writes = cfg.writes.clone();
        (Engine::start(cfg).unwrap(), writes)
    }

    /// Like [`engine`] (a read-only engine on `test`), with `limits`.
    pub(super) fn engine_with_limits(host: &str, limits: EngineLimits) -> Engine {
        register_fake_docs(FakeDocs::new(host));
        start_with(host, Policy::ReadOnly, "test", limits)
    }

    /// Runs `f` in a fresh context with the host object and the prelude, on this thread
    /// (with no server: the shell API is there, its I/O is not).
    pub(super) fn with_prelude<R>(f: impl for<'js> FnOnce(Ctx<'js>) -> R) -> R {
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
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bson::doc;

    use super::test_support::{engine, scalar};
    use super::*;
    use crate::mongo::methods;

    #[tokio::test(flavor = "multi_thread")]
    async fn values_and_the_persistent_context() {
        let e = engine("fake://engine-ctx", Policy::ReadsOnly);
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
        let e = engine("fake://engine-redecl", Policy::ReadsOnly);
        for n in 1..=2 {
            assert!(e.eval("const ids = [1, 2]", n).await.result.is_ok());
            assert!(e.eval("let k = 1", n).await.result.is_ok());
        }
        assert_eq!(scalar(&e, "ids.length + k", 3).await, Bson::Int32(3));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rerunning_a_class_works() {
        let e = engine("fake://engine-class", Policy::ReadsOnly);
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
        let e = engine("fake://engine-print", Policy::ReadsOnly);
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
        let e = engine("fake://engine-sandbox", Policy::ReadsOnly);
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
        let e = engine("fake://engine-loop", Policy::ReadsOnly);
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
        let e = engine("fake://engine-kept", Policy::ReadsOnly);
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
        let e = engine("fake://engine-cancel-jobs", Policy::ReadsOnly);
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
        let e = engine("fake://engine-swallowed-cancel", Policy::ReadsOnly);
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
        let e = engine("fake://engine-oom", Policy::ReadsOnly);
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
        let e = engine("fake://engine-deep", Policy::ReadsOnly);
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
        let e = engine("fake://engine-pos", Policy::ReadsOnly);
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
        let e = engine("fake://engine-methods", Policy::ReadsOnly);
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
}

#[cfg(test)]
mod bson_tests {
    use bson::spec::BinarySubtype;
    use bson::{doc, Binary};

    use super::test_support::{engine, scalar};
    use super::*;

    const HEX: &str = "65f0a1b2c3d4e5f6a7b8c9d0";

    #[tokio::test(flavor = "multi_thread")]
    async fn bson_types_round_trip() {
        let e = engine("fake://engine-bson", Policy::ReadsOnly);
        let oid = bson::oid::ObjectId::parse_str("65f0a1b2c3d4e5f6a7b8c9d0").unwrap();
        let re = bson::Regex {
            pattern: "ab".try_into().unwrap(),
            options: "i".try_into().unwrap(),
        };
        for (js, want) in [
            (
                "NumberLong('9007199254740993')",
                Bson::Int64(9007199254740993),
            ),
            ("NumberInt(5)", Bson::Int32(5)),
            (
                "NumberDecimal('10.50')",
                Bson::Decimal128("10.50".parse().unwrap()),
            ),
            ("ObjectId('65f0a1b2c3d4e5f6a7b8c9d0')", Bson::ObjectId(oid)),
            (
                "ISODate('2026-12-12T10:00:00Z')",
                Bson::DateTime(bson::DateTime::from_millis(1_797_069_600_000)),
            ),
            (
                "Timestamp(1, 2)",
                Bson::Timestamp(bson::Timestamp {
                    time: 1,
                    increment: 2,
                }),
            ),
            ("MinKey()", Bson::MinKey),
            ("/ab/gi", Bson::RegularExpression(re)),
            ("10n", Bson::Int64(10)),
        ] {
            assert_eq!(scalar(&e, js, 1).await, want, "{js}");
        }
        match e
            .eval("({b: 1, a: {d: NumberLong(2), c: [1, 'x']}})", 9)
            .await
            .result
        {
            Ok(Final::Docs(d)) => {
                assert_eq!(d, vec![doc! {"b": 1, "a": {"d": 2i64, "c": [1, "x"]}}])
            }
            _ => panic!(),
        }
        assert!(e
            .eval("({__bson: 'oid', value: 'zz'})", 10)
            .await
            .result
            .is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn printing_typed_values() {
        let e = engine("fake://engine-print-types", Policy::ReadsOnly);
        let out = e
            .eval(
                "print({b: NumberLong(2)}); printjson({c: ObjectId('65f0a1b2c3d4e5f6a7b8c9d0')})",
                1,
            )
            .await;
        assert_eq!(
            out.log,
            vec![
                "{\"b\":2}".to_string(),
                "{\n  \"c\": {\n    \"$oid\": \"65f0a1b2c3d4e5f6a7b8c9d0\"\n  }\n}".to_string(),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_other_constructors() {
        let e = engine("fake://engine-ctors", Policy::ReadsOnly);
        let uuid = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            scalar(&e, &format!("UUID('{uuid}')"), 1).await,
            Bson::Binary(Binary {
                subtype: BinarySubtype::Uuid,
                bytes: (0..16)
                    .map(|i| u8::from_str_radix(&uuid[i * 2..i * 2 + 2], 16).unwrap())
                    .collect(),
            })
        );
        assert_eq!(
            scalar(&e, "BinData(0, 'AQI=')", 2).await,
            Bson::Binary(Binary {
                subtype: BinarySubtype::Generic,
                bytes: vec![1, 2],
            })
        );
        assert_eq!(scalar(&e, "MaxKey()", 3).await, Bson::MaxKey);
        assert_eq!(
            scalar(&e, &format!("new ObjectId('{HEX}').toHexString()"), 4).await,
            Bson::String(HEX.into())
        );
        assert_eq!(
            scalar(&e, "ISODate('2026-12-12')", 5).await,
            Bson::DateTime(bson::DateTime::from_millis(1_797_033_600_000))
        );
        // Fresh values: a random id, a random UUID, now.
        for js in [
            "ObjectId().toHexString().length === 24",
            "UUID() instanceof BinData && UUID().subtype === 4",
            "ISODate() instanceof Date && Math.abs(ISODate() - Date.now()) < 60000",
            "NumberLong() + NumberInt() === 0",
        ] {
            assert_eq!(scalar(&e, js, 6).await, Bson::Boolean(true), "{js}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn typed_values_behave_in_javascript() {
        let e = engine("fake://engine-typed-js", Policy::ReadsOnly);
        for (js, want) in [
            (
                format!("ObjectId('{HEX}') instanceof ObjectId"),
                Bson::Boolean(true),
            ),
            (
                format!("String(ObjectId('{HEX}'))"),
                Bson::String(format!("{{\"$oid\":\"{HEX}\"}}")),
            ),
            (
                "JSON.stringify({a: NumberLong(5), t: Timestamp(1, 2)})".into(),
                Bson::String(r#"{"a":5,"t":{"$timestamp":{"t":1,"i":2}}}"#.into()),
            ),
            ("NumberLong(5) + 1".into(), Bson::Int32(6)),
            // The payload is read-only and not enumerable.
            (
                format!(
                    "const o = ObjectId('{HEX}'); o.value = 'x'; \
                     o.value === '{HEX}' && Object.keys(o).length === 0"
                ),
                Bson::Boolean(true),
            ),
            (format!("ObjectId('{HEX}').value"), Bson::String(HEX.into())),
        ] {
            assert_eq!(scalar(&e, &js, 1).await, want, "{js}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_constructor_works_with_new() {
        let e = engine("fake://engine-new", Policy::ReadsOnly);
        let oid = bson::oid::ObjectId::parse_str(HEX).unwrap();
        match e
            .eval(
                &format!(
                    "({{i: new NumberInt(5), l: new NumberLong(6), d: new NumberDecimal('1.5'), \
                     o: new ObjectId('{HEX}'), b: new BinData(0, 'AQI='), \
                     u: new UUID('0123456789abcdef0123456789abcdef'), t: new Timestamp(1, 2), \
                     lo: new MinKey(), hi: new MaxKey(), \
                     at: new ISODate('2026-12-12T10:00:00Z')}})"
                ),
                1,
            )
            .await
            .result
        {
            Ok(Final::Docs(d)) => {
                let d = &d[0];
                assert_eq!(d.get("i"), Some(&Bson::Int32(5)));
                assert_eq!(d.get("l"), Some(&Bson::Int64(6)));
                assert_eq!(d.get("d"), Some(&Bson::Decimal128("1.5".parse().unwrap())));
                assert_eq!(d.get("o"), Some(&Bson::ObjectId(oid)));
                assert!(matches!(d.get("b"), Some(Bson::Binary(b)) if b.bytes == [1, 2]));
                assert!(
                    matches!(d.get("u"), Some(Bson::Binary(b)) if b.subtype == BinarySubtype::Uuid)
                );
                assert_eq!(
                    d.get("t"),
                    Some(&Bson::Timestamp(bson::Timestamp {
                        time: 1,
                        increment: 2
                    }))
                );
                assert_eq!(d.get("lo"), Some(&Bson::MinKey));
                assert_eq!(d.get("hi"), Some(&Bson::MaxKey));
                assert_eq!(
                    d.get("at"),
                    Some(&Bson::DateTime(bson::DateTime::from_millis(
                        1_797_069_600_000
                    )))
                );
            }
            other => panic!("{:?}", other.err()),
        }
        // The boxed int behaves as a number and keeps the range check.
        for js in [
            "new NumberInt(5) + 1 === 6 && new NumberInt(5) instanceof NumberInt",
            "String(new NumberInt(-7)) === '-7'",
            "try { new NumberInt(2 ** 40) } catch (e) { e instanceof RangeError }",
        ] {
            assert_eq!(scalar(&e, js, 2).await, Bson::Boolean(true), "{js}");
        }
        assert!(e
            .eval("({__bson: 'int', value: 2 ** 40})", 3)
            .await
            .result
            .is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn brands_are_own_properties_and_forgeries_are_checked() {
        let e = engine("fake://engine-forged", Policy::ReadsOnly);
        let oid = bson::oid::ObjectId::parse_str(HEX).unwrap();
        // Any own `__bson`, enumerable or not, is a brand.
        assert_eq!(
            scalar(&e, &format!("({{__bson: 'oid', value: '{HEX}'}})"), 1).await,
            Bson::ObjectId(oid)
        );
        assert_eq!(
            scalar(
                &e,
                &format!("Object.defineProperty({{value: '{HEX}'}}, '__bson', {{value: 'oid'}})"),
                2
            )
            .await,
            Bson::ObjectId(oid)
        );
        // An inherited one is not.
        match e
            .eval(&format!("Object.create(ObjectId('{HEX}'))"), 3)
            .await
            .result
        {
            Ok(Final::Docs(d)) => assert_eq!(d, vec![doc! {}]),
            other => panic!("{:?}", other.err()),
        }
        for js in [
            "({__bson: 'oid', value: 'zz'})",
            "({__bson: 'nope'})",
            "({__bson: 1})",
            "({__bson: 'long', value: 5})",
            "({__bson: 'timestamp', t: -1, i: 0})",
            "({__bson: 'binary', subtype: 0, base64: '%%'})",
            "({__bson: 'regex', pattern: 'a\\u0000', options: ''})",
            "({__bson: 'other', value: '{\"a\": 1}'})",
            "new Date(NaN)",
            "2n ** 64n",
        ] {
            match e.eval(js, 4).await.result {
                Err(DbError::Query { .. }) => {}
                other => panic!("{js}: {:?}", other.err()),
            }
        }
        // Inside host functions and constructors the errors are catchable TypeErrors, and
        // RangeErrors for numbers that do not fit.
        for js in [
            "try { print({__bson: 'oid', value: 'zz'}) } catch (e) { e instanceof TypeError }",
            "try { ObjectId('zz') } catch (e) { e instanceof TypeError }",
            "try { NumberDecimal('ten') } catch (e) { e instanceof TypeError }",
            "try { BinData(0, '%%') } catch (e) { e instanceof TypeError }",
            "try { ISODate('yesterday') } catch (e) { e instanceof TypeError }",
            "try { print(2n ** 64n) } catch (e) { e instanceof RangeError }",
            "try { NumberInt(2 ** 40) } catch (e) { e instanceof RangeError }",
            "try { NumberLong('99999999999999999999') } catch (e) { e instanceof RangeError }",
            "try { Timestamp(2 ** 32, 0) } catch (e) { e instanceof RangeError }",
            "try { BinData(256, '') } catch (e) { e instanceof RangeError }",
        ] {
            assert_eq!(scalar(&e, js, 5).await, Bson::Boolean(true), "{js}");
        }
    }
}

#[cfg(test)]
mod shell_tests {
    use bson::doc;

    use super::test_support::{engine_on, engine_with_limits, scalar};
    use super::*;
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
        let e = engine_on("fake://shell-find", Policy::ReadsOnly);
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
        let e = engine_on("fake://shell-reads", Policy::ReadsOnly);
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
        let e = engine_on("fake://shell-other", Policy::ReadsOnly);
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
        let e = engine_on("fake://shell-cursor-state", Policy::ReadsOnly);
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
        let e = engine_on("fake://shell-nomethod", Policy::ReadsOnly);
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
        let e = engine_on("fake://shell-refuse", Policy::ReadsOnly);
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
                    policy: Policy::ReadsOnly
                }),
                "{js}"
            );
        }
        assert!(server.ops().is_empty(), "{:?}", server.ops());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_question_is_a_no_until_someone_can_be_asked() {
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
        ] {
            let got = e.eval(js, 1).await.result.err();
            assert_eq!(got, Some(DbError::OpDeclined { op: op.into() }), "{js}");
        }
        // With no way to run it, there is nothing to ask.
        for js in ["db.pedidos.drop()", "db.adminCommand({killOp: 1, op: 5})"] {
            let got = e.eval(js, 1).await.result.err();
            assert!(
                matches!(got, Some(DbError::OpRefused { .. })),
                "{js}: {got:?}"
            );
        }
        assert!(server.ops().is_empty(), "{:?}", server.ops());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_is_written_yet_even_when_the_policy_lets_it() {
        let server = pedidos("fake://shell-free");
        let e = engine_on("fake://shell-free", Policy::Free);
        for js in [
            "db.pedidos.bulkWrite([{insertOne: {document: {}}}])",
            "db.pedidos.createIndex({a: 1})",
            "db.pedidos.createIndexes([{a: 1}])",
            "db.pedidos.dropIndex('a_1')",
            "db.pedidos.dropIndexes()",
            "db.pedidos.drop()",
            "db.pedidos.renameCollection('x')",
            "db.createCollection('x')",
            "db.createView('x', 'pedidos', [])",
            "db.dropDatabase()",
            "db.pedidos.aggregate([{$out: 'x'}])",
            "db.pedidos.aggregate([{$merge: {into: 'x'}}]).toArray()",
            "db.aggregate([{$documents: []}, {$out: 'x'}])",
            "db.runCommand({insert: 'pedidos', documents: [{}]})",
            "db.adminCommand({killOp: 1, op: 5})",
            "__dbtui.call('eval', 'loja', null, [])",
        ] {
            let got = e.eval(js, 1).await.result.err();
            assert!(
                matches!(
                    got,
                    Some(DbError::OpRefused {
                        policy: Policy::Free,
                        ..
                    })
                ),
                "{js}: {got:?}"
            );
        }
        assert!(server.ops().is_empty(), "{:?}", server.ops());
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
        let fresh = || engine_on("fake://shell-cursor-caps", Policy::ReadsOnly);
        let text = |m: Msg, args: &[(&str, &dyn std::fmt::Display)]| {
            Bson::String(crate::i18n::trf(m, args))
        };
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
        let e = engine_on("fake://shell-fields", Policy::ReadsOnly);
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
        let e = engine_on("fake://shell-use", Policy::ReadsOnly);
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
}

#[cfg(test)]
mod write_tests {
    use bson::doc;

    use super::test_support::{engine_and_log, engine_on, scalar};
    use super::*;
    use crate::db::mongo::barrier::OpClass;
    use crate::db::mongo::writes::WriteCounts;
    use crate::db::testing::{register_fake_docs, FakeDocs};
    use crate::db::types::StatementKind;

    /// The document `js` ends with, seen from a variable: a final reply goes to the log.
    async fn reply(e: &Engine, js: &str) -> Document {
        match e.eval(&format!("[{js}]"), 1).await.result {
            Ok(Final::Docs(mut docs)) if docs.len() == 1 => docs.remove(0),
            Ok(_) => panic!("{js}: not a document"),
            Err(err) => panic!("{js}: {err}"),
        }
    }

    /// The message of the error `js` ends with.
    async fn failure(e: &Engine, js: &str) -> String {
        match e.eval(js, 1).await.result {
            Err(DbError::Query { message, .. }) => message,
            Err(other) => panic!("{js}: {other:?}"),
            Ok(_) => panic!("{js}: no error"),
        }
    }

    fn unknown_option(op: &str, name: &str, list: &str) -> String {
        trf(
            Msg::MongoUnknownOption,
            &[("op", &op), ("name", &name), ("list", &list)],
        )
    }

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
            let js = format!(
                "let m; try {{ db.c.{call} }} catch (e) {{ m = e instanceof TypeError }}; m"
            );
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
        let js =
            "let hit = ''; try { db.c.insertOne({_id: 1}) } catch (e) { hit = e.message }; hit";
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
}
