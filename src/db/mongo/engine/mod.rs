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
//! let through before any I/O (the writes are in `engine/writes.rs`, with `engine/bulk.rs` and
//! `engine/ddl.rs`; the question to a person is in `engine/question.rs`). The prelude also hangs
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
//!
//! **Errors nobody handled.** What fails in a callback nobody waits for (an `async` one of a
//! `forEach`) rejects a promise with no handler. Once the statement's queued jobs ran, one
//! that is left is the statement's error (`engine/rejections.rs`), unless it has its own: a
//! success would confirm what a script wrote before it failed.

mod bulk;
pub mod convert;
mod ddl;
mod question;
mod rejections;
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
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};

use self::convert::{construct, to_bson, ConvertError, Limits};
use self::rejections::{Rejections, Unhandled};
use self::shell::{current_db, is_reply, point_db, shell_name, Cursors};
use crate::config::settings::MongoSettings;
use crate::db::mongo::backend::{CursorRequest, DocStream, MongoBackend};
use crate::db::mongo::barrier::Policy;
use crate::db::mongo::convert::relaxed_json;
use crate::db::mongo::tx::TxControl;
use crate::db::types::OpQuestion;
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
    /// What the barrier lets through, in the statements of [`Engine::eval`].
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
    /// Sends the writes and the reads a transaction takes, and counts the writes; the session
    /// takes the counts, and ends the transaction.
    pub tx: TxControl,
    /// Where the questions of the policies that ask go. The engine thread waits for the answer; one
    /// that is dropped, or that finds the channel closed, is a no.
    pub questions: UnboundedSender<OpQuestion>,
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
    /// The database the global `db` is on now, whatever the result; `None` when `db` is not a
    /// database.
    pub database: Option<String>,
}

/// The operation comment of generation `generation` (`dbtui:<tag>:<generation>`).
pub fn op_comment(tag: &str, generation: u64) -> String {
    format!("dbtui:{tag}:{generation}")
}

/// The comment of the reads that ask whether the transaction is still there: the session's, as
/// [`op_comment`], but of no generation, so that no cancel kills one.
pub fn check_comment(tag: &str) -> String {
    format!("dbtui:{tag}:check")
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
        /// `None` for the engine's own.
        policy: Option<Policy>,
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
        self.request(stmt, generation, None).await
    }

    /// [`Engine::eval`] with `policy` in place of the engine's, for this statement only.
    ///
    /// Under [`Policy::Explain`] the statement's reads go outside the transaction, and the
    /// cursor it ends with stays as it was: the [`PendingCursor`] is a copy of its request,
    /// [`CursorSource::Exhausted`] once something read from it.
    pub async fn eval_with(&self, stmt: &str, generation: u64, policy: Policy) -> Evaluated {
        self.request(stmt, generation, Some(policy)).await
    }

    async fn request(&self, stmt: &str, generation: u64, policy: Option<Policy>) -> Evaluated {
        let (reply, rx) = oneshot::channel();
        let sent = self.requests.send(Request::Eval {
            stmt: stmt.to_string(),
            generation,
            policy,
            reply,
        });
        let lost = || Evaluated {
            log: Vec::new(),
            result: Err(engine_lost("the JavaScript engine stopped")),
            database: None,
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
/// MCP server never get it: `reset_context` clears it. The session's `MongoWritesKept`,
/// `MongoWritesKeptInFlight` and `MongoMayBePartial` go after them all, and pass for the cut
/// line when the engine's log is already full: whoever calls this looks for them first.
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
    /// What the barrier lets through in the running statement.
    policy: Cell<Policy>,
    /// Where the writes go, and the reads a transaction takes ([`Shared::reads`]).
    tx: TxControl,
    /// Where the questions to a person go.
    questions: UnboundedSender<OpQuestion>,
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
    /// The failures of the running statement nothing handled so far. Emptied before the
    /// runtime goes ([`Worker`]'s drop): it holds values of it.
    rejections: RefCell<Rejections>,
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
            policy: Cell::new(cfg.policy),
            tx: cfg.tx.clone(),
            questions: cfg.questions.clone(),
            tag: cfg.tag.clone(),
            runtime: cfg.runtime.clone(),
            cursors: RefCell::default(),
            rt: Cell::new(std::ptr::null_mut()),
            stops: Cell::new(0),
            clamped: Cell::new(None),
            closing: RefCell::default(),
            rejections: RefCell::default(),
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

    /// The garbage collection threshold that tells of a full heap ([`Shared::heap_filled`]).
    fn full_mark(&self) -> qjs::size_t {
        let limit = self.memory_limit();
        limit - limit / 8
    }

    /// Prepares [`Shared::heap_filled`] for a statement.
    fn mark_heap(&self) {
        // SAFETY: as in `clamp`.
        unsafe {
            if qjs::JS_GetGCThreshold(self.rt.get()) >= self.full_mark() {
                qjs::JS_SetGCThreshold(self.rt.get(), self.memory_limit() / 2);
            }
        }
    }

    /// Whether the running statement came to the heap limit, or close. With no room for the
    /// error of an out of memory QuickJS throws `null`, which a script can throw as well.
    /// What tells them apart is the garbage collection threshold: every new object, the one
    /// of that error included, collects first when the heap is past it, and leaves it at one
    /// and a half times what is in use. [`Shared::mark_heap`] lowers what an earlier
    /// statement left. A heap that was full when the statement began may have no room for a
    /// new object at all, so what is in use counts too.
    fn heap_filled(&self) -> bool {
        let rt = self.rt.get();
        // SAFETY: as in `clamp`; `JS_ComputeMemoryUsage` fills the structure whole.
        let (threshold, used) = unsafe {
            let mut usage = std::mem::MaybeUninit::<qjs::JSMemoryUsage>::zeroed();
            qjs::JS_ComputeMemoryUsage(rt, usage.as_mut_ptr());
            (qjs::JS_GetGCThreshold(rt), usage.assume_init().malloc_size)
        };
        threshold >= self.full_mark()
            || qjs::size_t::try_from(used).is_ok_and(|used| used >= self.full_mark())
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

    /// The rejection tracker: `promise` was rejected with no handler, or got one after.
    fn rejection<'js>(
        &self,
        ctx: &Ctx<'js>,
        promise: &Value<'js>,
        reason: Value<'js>,
        is_handled: bool,
    ) {
        if is_handled {
            // Dropped past the borrow: it can free a whole graph of values.
            let reason = self.rejections.borrow_mut().handled(promise);
            drop(reason);
        } else {
            self.rejections.borrow_mut().rejected(ctx, promise, reason);
        }
    }

    /// Forgets the rejections recorded.
    fn forget_rejections(&self) {
        let old = std::mem::take(&mut *self.rejections.borrow_mut());
        drop(old);
    }

    /// Runs every queued job, whatever each one throws; what one throws is an error nobody
    /// handled.
    fn drain_jobs(&self, ctx: &Ctx<'_>) {
        while let Err(e) = ctx.drain_jobs() {
            if let Ok(value) = e.into_value(ctx) {
                self.rejections.borrow_mut().thrown(ctx, value);
            }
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
    /// What the barrier lets through when a statement does not say.
    policy: Policy,
    // Declared before `_runtime`: the context goes first.
    context: Context,
    _runtime: Runtime,
}

impl Drop for Worker {
    /// A value held past its runtime aborts the process. A panic in a statement can leave some.
    fn drop(&mut self) {
        self.shared.forget_rejections();
    }
}

impl Worker {
    fn new(cfg: EngineConfig) -> Result<Worker, DbError> {
        let shared = Rc::new(Shared::new(&cfg));
        let policy = cfg.policy;
        let failed = |e: rquickjs::Error| engine_lost(&format!("cannot start the engine: {e}"));
        let runtime = Runtime::new().map_err(failed)?;
        runtime.set_memory_limit(cfg.limits.memory);
        runtime.set_max_stack_size(cfg.limits.stack);
        let watch = shared.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || watch.should_stop())));
        let seen = shared.clone();
        runtime.set_host_promise_rejection_tracker(Some(Box::new(
            move |ctx, promise, reason, is_handled| {
                seen.rejection(&ctx, &promise, reason, is_handled)
            },
        )));
        let context = Context::full(&runtime).map_err(failed)?;
        context
            .with(|ctx| install(&ctx, &shared, &cfg.database))
            .map_err(failed)?;
        Ok(Worker {
            shared,
            policy,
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
                    policy,
                    reply,
                } => {
                    self.shared.policy.set(policy.unwrap_or(self.policy));
                    let out = self.eval(&stmt, generation);
                    let _ = reply.send(out);
                }
                Request::SetDatabase { db, reply } => {
                    self.own_code();
                    let out = self.context.with(|ctx| {
                        point_db(&ctx, &db)
                            .map_err(|e| self.error(&ctx, &Rewritten::unchanged(""), e))
                    });
                    self.shared.forget_rejections();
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
            self.shared.mark_heap();
            let result = self.statement(&ctx, &stmt);
            // Nothing of this statement is the next one's.
            self.shared.forget_rejections();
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
        self.own_code();
        let database = self.context.with(|ctx| {
            current_db(&ctx).unwrap_or_else(|_| {
                // No room left for it: the next statement asks again.
                drop(ctx.catch());
                None
            })
        });
        Evaluated {
            log,
            result,
            database,
        }
    }

    /// What runs next is the engine's, not under the last statement's generation, which a cancel
    /// may have interrupted: only the engine's drop stops it.
    fn own_code(&self) {
        self.shared.generation.set(u64::MAX);
        self.shared.stops.set(0);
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
        self.shared.drain_jobs(ctx);
        // A cancel that came while they ran is the statement's outcome too.
        self.not_interrupted()?;
        let value = outcome?;
        self.nothing_unhandled(ctx, stmt)?;
        let value = self.final_value(ctx, stmt, value)?;
        // The conversion ran the getters of the value, which can start more.
        self.shared.drain_jobs(ctx);
        self.not_interrupted()?;
        self.nothing_unhandled(ctx, stmt)?;
        Ok(value)
    }

    /// A cancel, once the running statement was interrupted.
    fn not_interrupted(&self) -> Result<(), DbError> {
        let generation = self.shared.generation.get();
        if self.shared.interrupter.is_interrupted(generation) {
            return Err(DbError::Cancelled);
        }
        Ok(())
    }

    /// The first failure of the statement that nothing handled, as its error.
    fn nothing_unhandled(&self, ctx: &Ctx<'_>, stmt: &Rewritten) -> Result<(), DbError> {
        // Out of the borrow: reading an error runs JavaScript, which can reject more.
        let first = self.shared.rejections.borrow().first(ctx);
        match first {
            None => Ok(()),
            Some(Unhandled::Reason(reason)) => Err(self.error(ctx, stmt, ctx.throw(reason))),
            Some(Unhandled::Unknown) => Err(DbError::Query {
                message: tr(Msg::MongoUnhandledRejection).into(),
                position: None,
            }),
        }
    }

    /// The final value of a statement.
    fn final_value<'js>(
        &self,
        ctx: &Ctx<'js>,
        stmt: &Rewritten,
        value: Value<'js>,
    ) -> Result<Final, DbError> {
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
        if value.is_null() && self.shared.heap_filled() {
            return out_of_memory(ctx, self.shared.memory);
        }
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

/// The out-of-memory error; collects the garbage the statement left.
fn out_of_memory(ctx: &Ctx<'_>, memory: usize) -> DbError {
    ctx.run_gc();
    DbError::Query {
        message: trf(Msg::MongoOutOfMemory, &[("mb", &(memory >> 20))]),
        position: None,
    }
}

/// `b` as indented relaxed Extended JSON.
pub(super) fn pretty(b: &Bson) -> String {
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
mod tests;
