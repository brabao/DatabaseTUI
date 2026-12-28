//! Fake database servers for app-level tests (hidden from the docs; the
//! app never registers one).
//!
//! A test describes a server with a [`FakeBehaviour`] and registers it with
//! [`register_fake`]. From then on every connection of that kind whose host
//! is the behaviour's host (by convention `fake://<test-name>`) reaches an
//! in-process scripted session instead of the network: [`open_session`]
//! (through [`driver_for_config`]) consults the registry for hosts starting
//! with `fake://`, which no real host name does.
//!
//! The registry is **process-global** and tests in one binary run in
//! parallel, so each test must use its own host. Registering the same kind
//! and host again replaces the earlier fake; nothing is ever unregistered.
//!
//! What a fake can do (all optional, see the builder methods):
//! - require a password ([`FakeBehaviour::password`]): no password or a
//!   different one fails with [`DbError::AuthFailed`];
//! - fail, hang or panic while connecting ([`FakeBehaviour::connect`]),
//!   or wait for the test before answering ([`FakeBehaviour::hold`]);
//! - report a server version and whether it has a database level;
//! - answer `list_databases`, `list_schemas` and `list_tables`;
//! - answer statements by their text ([`FakeBehaviour::respond`]): rows
//!   (also rows whose columns grow midway, as a document database's do), a
//!   row count, an error (e.g. [`DbError::ConnectionLost`]), a panic,
//!   running until cancelled (after some rows, or none), or waiting for
//!   the test, optionally setting the transaction state.
//!   Statements without an answer return one row: the statement itself,
//!   in a column named `sql`;
//! - answer EXPLAINs by their text ([`FakeBehaviour::plan`]): a plan, an
//!   error, running until cancelled, or waiting for the test. Statements
//!   without an answer get a fixed one-node SQLite plan;
//! - track transactions roughly like a server (`begin`/`commit`/`rollback`,
//!   the manual mode opening one before other statements) and fail
//!   commits ([`FakeBehaviour::commit_error`]);
//! - answer [`Session::release_policy`] ([`FakeBehaviour::release`]);
//! - open read-only sessions ([`ConnectTarget::read_only`]) that keep the
//!   transaction contract of one: no manual mode, `commit`/`rollback`
//!   are no-ops (not counted), and the state stays idle whatever the
//!   statements or the script say ([`FakeServer::read_only_seen`] tells
//!   the test one was opened);
//! - describe columns ([`FakeBehaviour::columns`]), foreign keys
//!   ([`FakeBehaviour::foreign_key`]) and the search path
//!   ([`FakeBehaviour::search_path`]), and hold every metadata answer until
//!   the test lets it go ([`FakeBehaviour::meta_hold`]).
//!
//! [`register_fake`] returns a [`FakeServer`] to observe the server:
//! connection attempts, sessions opened (and still open), statements run,
//! statements explained, metadata requests, commits, rollbacks and
//! whether a session was read-only.
//!
//! SSH tunnels have fakes too ([`register_fake_ssh`], keyed by the `ssh`
//! block's host, by convention `fake-ssh://<test-name>`): the real
//! [`Tunnels`](crate::ssh::Tunnels) runs a [`FakeSsh`] in place of logging
//! in, inside its single flight, asking the fake's questions through the
//! real prompter. The lease it gives has no socket; pair it with a fake
//! database server, which ignores it. A fake tunnel is a real tunnel slot,
//! so [`Tunnels::lease_existing`](crate::ssh::Tunnels::lease_existing)
//! (the background loads that may not ask anything) leases it only once
//! it is up, and never starts one: [`FakeSshServer::establishments`]
//! counts only the tunnels an interactive connection started.
//!
//! A document database has its own fake, the "document mode": [`FakeDocs`] describes
//! collections of BSON documents, [`register_fake_docs`] registers it by host, and
//! [`fake_docs_backend`] gives the [`MongoBackend`] the engine and session tests run against;
//! a `mongodb` connection to its host opens a real `MongoSession` over it.
//! It is strict: it answers only equality filters on plain first-level keys (no operators,
//! dotted paths or `null`), one-key sorts, `skip`, `limit`, inclusion and exclusion
//! projections, `$match`/`$limit`/`$sample` pipelines; anything else is a
//! [`DbError::Query`]. It writes too (what it takes is listed on [`FakeDocs`]), just as
//! strictly. [`FakeDocsServer`] records every operation, its comment and the comments
//! `kill_ops` was asked to kill, and shows the documents as they are.
//!
//! [`open_session`]: super::open_session
//! [`driver_for_config`]: super::driver_for_config

use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use async_trait::async_trait;
use tokio::sync::Notify;

use super::mongo::MongoDriver;
use super::types::{
    Column, ColumnInfo, DriverKind, ExecSummary, ForeignKey, Product, RowSink, SchemaInfo,
    ServerVersion, SinkMsg, StatementKind, SyncedState, TableColumns, TableDetail, TableInfo,
    TableType, TxMode, TxState, Value,
};
use super::worker::MetadataRequest;
use super::{CancelHandle, ConnectTarget, DbError, Driver, Release, Session};
use crate::config::connections::{ConnectionConfig, ConnectionParams};
use crate::plan::{PlanFormat, PlanNote, RawPlan};
use crate::ssh::{PromptRequest, SshError};

mod docs;

pub use docs::{
    fake_docs_backend, fake_mongo_config, register_fake_docs, FakeDocs, FakeDocsServer,
};

/// The host prefix that marks a fake server.
pub const FAKE_HOST_PREFIX: &str = "fake://";

/// The `ssh.host` prefix that marks a fake SSH server.
pub const FAKE_SSH_PREFIX: &str = "fake-ssh://";

/// A fake SSH tunnel (see the module docs). Establishing it reports one
/// hop (`{ssh.user or the local user}@{ssh.host}:{ssh.port or 22}`), waits
/// for `hold`, asks `prompts` in order, then ends with `outcome`. A
/// declined question ends it at once: [`SshError::HostKeyRejected`] for a
/// host key, [`SshError::Declined`] for the others. A tunnel that comes up
/// keeps the passphrases (owner: the key path as asked) and passwords
/// (owner: `user@host:port`) typed, as a real login keeps its last hop's.
#[derive(Debug, Clone)]
pub struct FakeSsh {
    /// The questions asked, in order (any answer but `Declined` goes on).
    pub prompts: Vec<PromptRequest>,
    /// How the establishment ends after the questions.
    pub outcome: Result<(), SshError>,
    /// When set, the establishment waits until the test signals it
    /// (`notify_one`) before asking anything.
    pub hold: Option<Arc<Notify>>,
    /// The (localized) warnings the established tunnel carries.
    pub warnings: Vec<String>,
}

impl Default for FakeSsh {
    /// A tunnel that comes up at once, asking nothing.
    fn default() -> FakeSsh {
        FakeSsh {
            prompts: Vec::new(),
            outcome: Ok(()),
            hold: None,
            warnings: Vec::new(),
        }
    }
}

/// Observes a registered fake SSH server. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct FakeSshServer(Arc<AtomicUsize>);

impl FakeSshServer {
    /// Tunnel establishments started (one per single flight, however many
    /// callers wait for it).
    pub fn establishments(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }

    /// Counts an establishment.
    pub(crate) fn attempted(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

type SshRegistry = HashMap<String, (FakeSsh, FakeSshServer)>;

fn ssh_registry() -> &'static Mutex<SshRegistry> {
    static REGISTRY: OnceLock<Mutex<SshRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// Makes tunnels whose `ssh.host` is `host` (use `fake-ssh://<test-name>`)
/// run `fake` instead of logging in (process-global, like
/// [`register_fake`]; registering a host again replaces its fake). Returns
/// its observer.
pub fn register_fake_ssh(host: &str, fake: FakeSsh) -> FakeSshServer {
    let server = FakeSshServer::default();
    lock(ssh_registry()).insert(host.to_owned(), (fake, server.clone()));
    server
}

/// The fake SSH server registered for `host`, if any.
pub(crate) fn fake_ssh(host: &str) -> Option<(FakeSsh, FakeSshServer)> {
    if !host.starts_with(FAKE_SSH_PREFIX) {
        return None;
    }
    lock(ssh_registry()).get(host).cloned()
}

/// How a fake server answers a connection attempt (after the password
/// check, when it requires one).
#[derive(Debug, Clone)]
pub enum FakeConnect {
    /// Opens a session.
    Accept,
    /// Never answers (until the caller gives up).
    Hang,
    /// Fails with this error.
    Fail(DbError),
    /// Panics.
    Panic,
}

/// What a statement does on a fake server.
#[derive(Debug, Clone)]
pub enum FakeExec {
    /// A result set (streamed in batches of 100 rows).
    Rows {
        /// Column names.
        columns: Vec<String>,
        /// The rows.
        rows: Vec<Vec<Value>>,
    },
    /// A data change of this many rows, without a result set.
    Affected(u64),
    /// A schema change ([`StatementKind::Ddl`]), without a result set.
    Ddl,
    /// Fails with this error.
    Fail(DbError),
    /// Panics (the worker running it dies).
    Panic,
    /// Runs until cancelled, then fails with [`DbError::Cancelled`].
    UntilCancelled,
    /// Streams a result set like [`FakeExec::Rows`], then runs until
    /// cancelled (the rest of the result never comes), then fails with
    /// [`DbError::Cancelled`]. Draining it lasts until a cancel.
    RowsUntilCancelled {
        /// Column names.
        columns: Vec<String>,
        /// The rows streamed first.
        rows: Vec<Vec<Value>>,
    },
    /// Waits until the test signals this `Notify` (`notify_one`, which
    /// also lets through a statement that starts later), then answers
    /// like a statement without an answer.
    Gated(Arc<Notify>),
    /// Sends each of `lines` as a [`SinkMsg::Log`], then continues as
    /// `then`.
    LogThen {
        /// The text sent first, one entry per line.
        lines: Vec<String>,
        /// What the statement does after printing.
        then: Box<FakeExec>,
    },
    /// A result set whose columns grow while it streams, as a document
    /// database's do: sends [`SinkMsg::Columns`] of `columns`, `rows`,
    /// [`SinkMsg::MoreColumns`] of `more`, then `later` (rows in batches
    /// of 100).
    RowsThenColumns {
        /// Column names sent first.
        columns: Vec<String>,
        /// The rows sent before the new columns (one value per column).
        rows: Vec<Vec<Value>>,
        /// Column names that appear after `rows`.
        more: Vec<String>,
        /// The rows sent after the new columns (`columns.len() +
        /// more.len()` values each).
        later: Vec<Vec<Value>>,
    },
}

/// What an EXPLAIN does on a fake server.
#[derive(Debug, Clone)]
pub enum FakePlan {
    /// Answers this plan.
    Plan(RawPlan),
    /// Fails with this error.
    Fail(DbError),
    /// Runs until cancelled, then fails with [`DbError::Cancelled`].
    UntilCancelled,
    /// Waits until the test signals this `Notify` (`notify_one`), then
    /// answers like a statement without an answer.
    Gated(Arc<Notify>),
}

/// A scripted answer to one statement text.
#[derive(Debug, Clone)]
struct FakeStep {
    exec: FakeExec,
    /// Transaction state after the statement, when the script sets it.
    tx_after: Option<TxState>,
}

/// The description of a fake server; a small builder.
#[derive(Debug, Clone)]
pub struct FakeBehaviour {
    host: String,
    password: Option<String>,
    connect: FakeConnect,
    hold: Option<Arc<Notify>>,
    version: Option<ServerVersion>,
    has_database_level: Option<bool>,
    databases: Vec<String>,
    schemas: Option<Vec<String>>,
    tables: HashMap<String, Vec<String>>,
    /// Columns per schema, per table (in the order declared).
    columns: HashMap<String, Vec<(String, Vec<ColumnInfo>)>>,
    foreign_keys: Vec<ForeignKey>,
    search_path: Option<Vec<String>>,
    meta_hold: Option<Arc<Notify>>,
    responses: HashMap<String, FakeStep>,
    plans: HashMap<String, FakePlan>,
    release: Release,
    commit_error: Option<DbError>,
    use_error: Option<DbError>,
    cancel_hold: Option<Arc<Notify>>,
    state_hold: Option<Arc<Notify>>,
    failed_state_reads: Range<usize>,
    commit_hold: Option<Arc<Notify>>,
}

impl FakeBehaviour {
    /// A server at `host` (use `fake://<test-name>`): accepts any password,
    /// has one database `app`, the engine's usual first schema and no
    /// tables, and echoes every statement.
    pub fn new(host: &str) -> FakeBehaviour {
        FakeBehaviour {
            host: host.to_owned(),
            password: None,
            connect: FakeConnect::Accept,
            hold: None,
            version: None,
            has_database_level: None,
            databases: vec!["app".into()],
            schemas: None,
            tables: HashMap::new(),
            columns: HashMap::new(),
            foreign_keys: Vec::new(),
            search_path: None,
            meta_hold: None,
            responses: HashMap::new(),
            plans: HashMap::new(),
            release: Release::CancelThenDrain,
            commit_error: None,
            use_error: None,
            cancel_hold: None,
            state_hold: None,
            failed_state_reads: 0..0,
            commit_hold: None,
        }
    }

    /// A commit waits until the test signals `hold` (`notify_one`).
    pub fn hold_commit(mut self, hold: Arc<Notify>) -> Self {
        self.commit_hold = Some(hold);
        self
    }

    /// After a `use X` the state that the statement left is known once the
    /// test signals `hold` (`notify_one`): the worker reports `Done` before,
    /// and `DatabaseChanged` after.
    pub fn hold_state(mut self, hold: Arc<Notify>) -> Self {
        self.state_hold = Some(hold);
        self
    }

    /// The server answers with an error to `reads` of the times a session asks
    /// where a `use X` left it, the first one being 0; until it tells, the
    /// session does not know its database and asks again whenever the worker
    /// does.
    pub fn fail_state_reads(mut self, reads: Range<usize>) -> Self {
        self.failed_state_reads = reads;
        self
    }

    /// Only `password` is accepted.
    pub fn password(mut self, password: &str) -> Self {
        self.password = Some(password.to_owned());
        self
    }

    /// How connecting ends (after the password check).
    pub fn connect(mut self, connect: FakeConnect) -> Self {
        self.connect = connect;
        self
    }

    /// Every connection attempt waits until the test signals `hold`
    /// (`notify_one`: one attempt goes on per signal, even one that starts
    /// after it), then ends as [`FakeBehaviour::connect`] says. An attempt
    /// waits from before [`FakeServer::attempts`] counts it.
    pub fn hold(mut self, hold: Arc<Notify>) -> Self {
        self.hold = Some(hold);
        self
    }

    /// The server product and version reported (default: the kind's
    /// product at a current version).
    pub fn version(mut self, product: Product, version: &str) -> Self {
        self.version = Some(ServerVersion::new(product, version.to_owned()));
        self
    }

    /// Whether the server has a database level above schemas (default:
    /// PostgreSQL only).
    pub fn has_database_level(mut self, yes: bool) -> Self {
        self.has_database_level = Some(yes);
        self
    }

    /// The answer to `list_databases`; the first one is the default
    /// database.
    pub fn databases(mut self, names: &[&str]) -> Self {
        self.databases = names.iter().map(|s| (*s).to_owned()).collect();
        self
    }

    /// The answer to `list_schemas` (default: `public` on PostgreSQL, the
    /// current database elsewhere).
    pub fn schemas(mut self, names: &[&str]) -> Self {
        self.schemas = Some(names.iter().map(|s| (*s).to_owned()).collect());
        self
    }

    /// The tables `list_tables(schema)` answers.
    pub fn tables(mut self, schema: &str, names: &[&str]) -> Self {
        self.tables.insert(
            schema.to_owned(),
            names.iter().map(|s| (*s).to_owned()).collect(),
        );
        self
    }

    /// The columns of `schema`.`table`, as `(name, type_name)` pairs, all
    /// nullable and neither key nor generated. The table also shows in
    /// `list_tables` when it is not there yet.
    pub fn columns(mut self, schema: &str, table: &str, columns: &[(&str, &str)]) -> Self {
        let list = self.tables.entry(schema.to_owned()).or_default();
        if !list.iter().any(|t| t == table) {
            list.push(table.to_owned());
        }
        let infos = columns
            .iter()
            .map(|(name, type_name)| ColumnInfo {
                name: (*name).to_owned(),
                type_name: (*type_name).to_owned(),
                nullable: true,
                primary_key: false,
                generated: false,
            })
            .collect();
        let tables = self.columns.entry(schema.to_owned()).or_default();
        match tables.iter_mut().find(|(t, _)| t == table) {
            Some((_, existing)) => *existing = infos,
            None => tables.push((table.to_owned(), infos)),
        }
        self
    }

    /// A foreign key `foreign_keys(schema)` answers for its `from_schema`
    /// (and `describe_table` for its `from_table`).
    pub fn foreign_key(mut self, fk: ForeignKey) -> Self {
        self.foreign_keys.push(fk);
        self
    }

    /// The answer to `search_path` (default: `public` on PostgreSQL, none
    /// on MySQL and MariaDB, `main` on SQLite).
    pub fn search_path(mut self, names: &[&str]) -> Self {
        self.search_path = Some(names.iter().map(|s| (*s).to_owned()).collect());
        self
    }

    /// Every metadata answer waits until the test signals `hold`
    /// (`notify_one`: one answer goes on per signal, even one that comes
    /// after it). The request is recorded when it arrives, before the wait.
    pub fn meta_hold(mut self, hold: Arc<Notify>) -> Self {
        self.meta_hold = Some(hold);
        self
    }

    /// What the statement `sql` does (matched after trimming spaces and a
    /// trailing `;`).
    pub fn respond(mut self, sql: &str, exec: FakeExec) -> Self {
        self.responses.insert(
            normalize(sql),
            FakeStep {
                exec,
                tx_after: None,
            },
        );
        self
    }

    /// Like [`FakeBehaviour::respond`], leaving the transaction in `tx`.
    pub fn respond_tx(mut self, sql: &str, exec: FakeExec, tx: TxState) -> Self {
        self.responses.insert(
            normalize(sql),
            FakeStep {
                exec,
                tx_after: Some(tx),
            },
        );
        self
    }

    /// What an EXPLAIN of `sql` does, with or without ANALYZE (matched
    /// like [`FakeBehaviour::respond`]).
    pub fn plan(mut self, sql: &str, plan: FakePlan) -> Self {
        self.plans.insert(normalize(sql), plan);
        self
    }

    /// What [`Session::release_policy`] answers.
    pub fn release(mut self, release: Release) -> Self {
        self.release = release;
        self
    }

    /// Every commit fails with `error` (the transaction stays as it was).
    pub fn commit_error(mut self, error: DbError) -> Self {
        self.commit_error = Some(error);
        self
    }

    /// Makes every `USE` of a session fail with `error`.
    pub fn use_error(mut self, error: DbError) -> Self {
        self.use_error = Some(error);
        self
    }

    /// Every cancel reaches the server, and completes, only when the test
    /// signals `hold` (`notify_one`: one cancel per signal).
    pub fn cancel_hold(mut self, hold: Arc<Notify>) -> Self {
        self.cancel_hold = Some(hold);
        self
    }
}

/// Counters of one fake server, shared with its sessions.
#[derive(Debug, Default)]
struct Stats {
    attempts: AtomicUsize,
    held: AtomicUsize,
    connections: AtomicUsize,
    open: AtomicUsize,
    commits: AtomicUsize,
    rollbacks: AtomicUsize,
    cancels: AtomicUsize,
    read_only_seen: AtomicBool,
    executed: Mutex<Vec<String>>,
    executed_in: Mutex<Vec<Option<String>>>,
    explained: Mutex<Vec<(String, bool)>>,
    connected_to: Mutex<Vec<Option<String>>>,
    metadata: Mutex<Vec<MetadataRequest>>,
}

/// Counts an attempt waiting on the hold in [`Stats::held`] until dropped:
/// when the hold is signalled, or when the attempt is given up.
struct Held<'a>(&'a AtomicUsize);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Observes a registered fake server. Cheap to clone.
#[derive(Debug, Clone)]
pub struct FakeServer(Arc<Stats>);

impl FakeServer {
    /// Connection attempts that reached the server (a missing password
    /// stops before, in `open_session`).
    pub fn attempts(&self) -> usize {
        self.0.attempts.load(Ordering::SeqCst)
    }

    /// Connection attempts waiting on [`FakeBehaviour::hold`] now: one
    /// given up (its worker closed) no longer counts, so a test can wait
    /// for it to be gone before it signals the hold.
    pub fn held(&self) -> usize {
        self.0.held.load(Ordering::SeqCst)
    }

    /// Sessions opened.
    pub fn connections(&self) -> usize {
        self.0.connections.load(Ordering::SeqCst)
    }

    /// Statements run, in order.
    pub fn executed(&self) -> Vec<String> {
        lock(&self.0.executed).clone()
    }

    /// The database that each statement ran in (where the session was before
    /// it), in the order of [`FakeServer::executed`].
    pub fn executed_in(&self) -> Vec<(Option<String>, String)> {
        let databases = lock(&self.0.executed_in).clone();
        databases.into_iter().zip(self.executed()).collect()
    }

    /// Statements explained, in order, each with whether it was an
    /// ANALYZE.
    pub fn explained(&self) -> Vec<(String, bool)> {
        lock(&self.0.explained).clone()
    }

    /// The database each session opened asked for (`None`: the
    /// connection's default), in order.
    pub fn connected_to(&self) -> Vec<Option<String>> {
        lock(&self.0.connected_to).clone()
    }

    /// Metadata requests the sessions received, in the order they arrived.
    pub fn metadata_requests(&self) -> Vec<MetadataRequest> {
        lock(&self.0.metadata).clone()
    }

    /// Sessions opened and not closed yet (dropped by their worker).
    pub fn open_sessions(&self) -> usize {
        self.0.open.load(Ordering::SeqCst)
    }

    /// Successful commits.
    pub fn commits(&self) -> usize {
        self.0.commits.load(Ordering::SeqCst)
    }

    /// Rollbacks.
    pub fn rollbacks(&self) -> usize {
        self.0.rollbacks.load(Ordering::SeqCst)
    }

    /// Cancel requests that reached the server's sessions (the worker
    /// repeats one that came before its statement started).
    pub fn cancels(&self) -> usize {
        self.0.cancels.load(Ordering::SeqCst)
    }

    /// Whether any session was opened read-only
    /// ([`ConnectTarget::read_only`]).
    pub fn read_only_seen(&self) -> bool {
        self.0.read_only_seen.load(Ordering::SeqCst)
    }
}

type Registry = HashMap<(DriverKind, String), (Arc<FakeBehaviour>, FakeServer)>;

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Test data only; valid after any panic.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Makes connections of `kind` to `behaviour`'s host reach a fake server
/// (process-global; see the module docs). Returns its observer.
pub fn register_fake(kind: DriverKind, behaviour: FakeBehaviour) -> FakeServer {
    let server = FakeServer(Arc::default());
    let key = (kind, behaviour.host.clone());
    lock(registry()).insert(key, (Arc::new(behaviour), server.clone()));
    server
}

/// The fake driver registered for `cfg`'s kind and host, if any: a MongoDB connection to a
/// host [`register_fake_docs`] registered gets the real [`MongoDriver`] over its document
/// server.
pub(super) fn fake_driver(cfg: &ConnectionConfig) -> Option<Box<dyn Driver>> {
    let ConnectionParams::Network { host, .. } = &cfg.params else {
        return None;
    };
    if !host.starts_with(FAKE_HOST_PREFIX) {
        return None;
    }
    if cfg.kind == DriverKind::Mongodb {
        if let Some(backend) = fake_docs_backend(host) {
            return Some(Box::new(MongoDriver::with_backend(backend)));
        }
    }
    let (behaviour, server) = lock(registry()).get(&(cfg.kind, host.clone()))?.clone();
    Some(Box::new(FakeDriver {
        kind: cfg.kind,
        behaviour,
        server,
    }))
}

/// Statement text as matched against [`FakeBehaviour::respond`].
fn normalize(sql: &str) -> String {
    sql.trim().trim_end_matches(';').trim().to_owned()
}

struct FakeDriver {
    kind: DriverKind,
    behaviour: Arc<FakeBehaviour>,
    server: FakeServer,
}

#[async_trait]
impl Driver for FakeDriver {
    fn kind(&self) -> DriverKind {
        self.kind
    }

    async fn connect(&self, target: &ConnectTarget) -> Result<Box<dyn Session>, DbError> {
        let b = &self.behaviour;
        // Waits on `hold` from before the attempt counts: once the test
        // sees `attempts() == n`, n waiters are registered and none of its
        // notifications is lost.
        let mut held = b.hold.as_ref().map(|h| {
            self.server.0.held.fetch_add(1, Ordering::SeqCst);
            (Box::pin(h.notified()), Held(&self.server.0.held))
        });
        if let Some((n, _)) = held.as_mut() {
            n.as_mut().enable();
        }
        self.server.0.attempts.fetch_add(1, Ordering::SeqCst);
        if let Some(want) = &b.password {
            let user = match &target.config.params {
                ConnectionParams::Network { user, .. } => user.as_str(),
                ConnectionParams::Sqlite { .. } => "",
            };
            match &target.password {
                Some(p) if p.expose() == want => {}
                Some(_) => {
                    return Err(DbError::AuthFailed(format!(
                        "password authentication failed for user \"{user}\""
                    )))
                }
                None => return Err(DbError::AuthFailed("no password supplied".into())),
            }
        }
        if let Some((n, waiting)) = held {
            n.await;
            drop(waiting);
        }
        match &b.connect {
            FakeConnect::Accept => {}
            FakeConnect::Hang => std::future::pending::<()>().await,
            FakeConnect::Fail(e) => return Err(e.clone()),
            FakeConnect::Panic => panic!("fake server panicked while connecting"),
        }
        self.server.0.connections.fetch_add(1, Ordering::SeqCst);
        self.server.0.open.fetch_add(1, Ordering::SeqCst);
        lock(&self.server.0.connected_to).push(target.database.clone());
        if target.read_only {
            self.server.0.read_only_seen.store(true, Ordering::SeqCst);
        }
        let version = b.version.clone().unwrap_or_else(|| {
            let v = match self.kind {
                DriverKind::Sqlite => "3.45.0",
                DriverKind::Postgres => "16.4",
                DriverKind::Mysql => "8.0.40",
                DriverKind::Mariadb => "11.4.2-MariaDB",
                DriverKind::Mongodb => "8.0.4",
            };
            ServerVersion::new(self.kind.product(), v.to_owned())
        });
        let database = target
            .database
            .clone()
            .or_else(|| match &target.config.params {
                ConnectionParams::Network { database, .. } => database.clone(),
                ConnectionParams::Sqlite { .. } => None,
            })
            .or_else(|| b.databases.first().cloned());
        Ok(Box::new(FakeSession {
            behaviour: self.behaviour.clone(),
            server: self.server.clone(),
            version,
            database,
            tx: TxState::Idle,
            mode: TxMode::Auto,
            moved: false,
            state_reads: 0,
            unknown_database: None,
            cancel: Arc::default(),
            read_only: target.read_only,
        }))
    }
}

/// The cancellation state of a fake session.
#[derive(Default)]
struct Cancel {
    requested: AtomicBool,
    notify: Notify,
}

struct FakeSession {
    behaviour: Arc<FakeBehaviour>,
    server: FakeServer,
    version: ServerVersion,
    database: Option<String>,
    /// The last statement was a `use`.
    moved: bool,
    /// How many times it asked for its state.
    state_reads: usize,
    /// The database it is in, when it does not know it.
    unknown_database: Option<String>,
    tx: TxState,
    mode: TxMode,
    cancel: Arc<Cancel>,
    read_only: bool,
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        self.server.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

impl FakeSession {
    /// Records a metadata request and waits for the test when the fake
    /// holds its answers.
    async fn meta(&self, request: MetadataRequest) {
        lock(&self.server.0.metadata).push(request);
        if let Some(hold) = &self.behaviour.meta_hold {
            hold.notified().await;
        }
    }

    fn summary(kind: StatementKind, rows_affected: Option<u64>) -> ExecSummary {
        ExecSummary {
            kind,
            rows_affected,
            extra_results: 0,
        }
    }

    /// Columns of type `text` named `names`.
    fn text_columns(names: &[String]) -> Vec<Column> {
        names
            .iter()
            .map(|c| Column {
                name: c.clone(),
                type_name: "text".into(),
            })
            .collect()
    }

    /// Streams `rows` under `columns`; a closed sink drops the rest.
    /// Returns whether the sink is still open.
    async fn stream(columns: &[String], rows: &[Vec<Value>], sink: &RowSink) -> bool {
        let cols = Self::text_columns(columns);
        sink.send(SinkMsg::Columns(cols)).await.is_ok() && Self::send_rows(rows, sink).await
    }

    /// Sends `rows` in batches of 100; returns whether the sink is still
    /// open.
    async fn send_rows(rows: &[Vec<Value>], sink: &RowSink) -> bool {
        for batch in rows.chunks(100) {
            if sink.send(SinkMsg::Rows(batch.to_vec())).await.is_err() {
                return false;
            }
        }
        true
    }

    async fn until_cancelled(&self) {
        loop {
            let notified = self.cancel.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.cancel.requested.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

/// The first word of `sql`, lowercased.
fn first_word(sql: &str) -> String {
    sql.split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

#[async_trait]
impl Session for FakeSession {
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
        self.cancel.requested.store(false, Ordering::SeqCst);
        let text = normalize(sql);
        let here = self.unknown_database.as_ref().or(self.database.as_ref());
        lock(&self.server.0.executed_in).push(here.cloned());
        lock(&self.server.0.executed).push(text.clone());
        self.moved = false;
        let word = first_word(&text);
        let control = matches!(
            word.as_str(),
            "begin" | "start" | "commit" | "rollback" | "end"
        );
        if self.mode == TxMode::Manual && self.tx == TxState::Idle && !control {
            self.tx = TxState::Open;
        }
        let step = self.behaviour.responses.get(&text).cloned();
        // `LogThen` prints its lines and goes on as what it wraps.
        let mut exec = step.as_ref().map(|s| &s.exec);
        while let Some(FakeExec::LogThen { lines, then }) = exec {
            for line in lines {
                let _ = sink.send(SinkMsg::Log(line.clone())).await;
            }
            exec = Some(&**then);
        }
        let result = match exec {
            None => {
                Self::stream(&["sql".into()], &[vec![Value::Text(text.clone())]], &sink).await;
                match word.as_str() {
                    "begin" | "start" => self.tx = TxState::Open,
                    "commit" | "rollback" | "end" => self.tx = TxState::Idle,
                    _ => {}
                }
                Ok(Self::summary(StatementKind::Select, None))
            }
            Some(FakeExec::Rows { columns, rows }) => {
                Self::stream(columns, rows, &sink).await;
                Ok(Self::summary(StatementKind::Select, None))
            }
            Some(FakeExec::RowsThenColumns {
                columns,
                rows,
                more,
                later,
            }) => {
                let _ = Self::stream(columns, rows, &sink).await
                    && sink
                        .send(SinkMsg::MoreColumns(Self::text_columns(more)))
                        .await
                        .is_ok()
                    && Self::send_rows(later, &sink).await;
                Ok(Self::summary(StatementKind::Select, None))
            }
            Some(FakeExec::LogThen { .. }) => unreachable!("peeled above"),
            Some(FakeExec::Affected(n)) => Ok(Self::summary(StatementKind::Other, Some(*n))),
            Some(FakeExec::Ddl) => Ok(Self::summary(StatementKind::Ddl, None)),
            Some(FakeExec::Fail(e)) => Err(e.clone()),
            Some(FakeExec::Panic) => panic!("fake server panicked running {text}"),
            Some(FakeExec::UntilCancelled) => {
                self.until_cancelled().await;
                Err(DbError::Cancelled)
            }
            Some(FakeExec::RowsUntilCancelled { columns, rows }) => {
                Self::stream(columns, rows, &sink).await;
                self.until_cancelled().await;
                Err(DbError::Cancelled)
            }
            Some(FakeExec::Gated(gate)) => {
                gate.notified().await;
                Self::stream(&["sql".into()], &[vec![Value::Text(text.clone())]], &sink).await;
                Ok(Self::summary(StatementKind::Select, None))
            }
        };
        if let Some(tx) = step.and_then(|s| s.tx_after) {
            self.tx = tx;
        }
        if let ("use", Ok(_), Some(db)) = (&*word, &result, text.split(' ').nth(1)) {
            match &mut self.unknown_database {
                Some(unknown) => db.clone_into(unknown),
                None => self.database = Some(db.to_owned()),
            }
            self.moved = true;
        }
        if self.read_only {
            // Whatever ran was undone.
            self.tx = TxState::Idle;
        }
        result
    }

    /// Answers as [`FakeBehaviour::plan`] says; without an answer, a fixed
    /// one-node SQLite plan (an ANALYZE gets the estimate and
    /// [`PlanNote::NoAnalyze`]). Nothing runs, and the transaction state
    /// never changes.
    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError> {
        self.cancel.requested.store(false, Ordering::SeqCst);
        let text = normalize(sql);
        lock(&self.server.0.explained).push((text.clone(), analyze));
        let fixed = || RawPlan {
            format: PlanFormat::SqliteRows,
            text: "2|0|SCAN fake".into(),
            analyzed: false,
            notes: if analyze {
                vec![PlanNote::NoAnalyze]
            } else {
                Vec::new()
            },
        };
        match self.behaviour.plans.get(&text) {
            None => Ok(fixed()),
            Some(FakePlan::Plan(raw)) => Ok(raw.clone()),
            Some(FakePlan::Fail(e)) => Err(e.clone()),
            Some(FakePlan::UntilCancelled) => {
                self.until_cancelled().await;
                Err(DbError::Cancelled)
            }
            Some(FakePlan::Gated(gate)) => {
                gate.notified().await;
                Ok(fixed())
            }
        }
    }

    /// A cancel that reaches the session before `execute` (or `explain`)
    /// started is wiped by it (a statement begins uncancelled), like an interrupt
    /// that comes too early: the worker repeats it.
    fn cancel_retry(&self) -> Option<std::time::Duration> {
        Some(std::time::Duration::from_millis(20))
    }

    fn cancel_handle(&self) -> CancelHandle {
        let cancel = self.cancel.clone();
        let server = self.server.clone();
        let hold = self.behaviour.cancel_hold.clone();
        CancelHandle::new(move || {
            let (cancel, server) = (cancel.clone(), server.clone());
            let deliver = move || {
                server.0.cancels.fetch_add(1, Ordering::SeqCst);
                cancel.requested.store(true, Ordering::SeqCst);
                cancel.notify.notify_waiters();
                Ok(())
            };
            match hold.clone() {
                None => Box::pin(std::future::ready(deliver())),
                Some(hold) => Box::pin(async move {
                    hold.notified().await;
                    deliver()
                }),
            }
        })
    }

    fn server_version(&self) -> &ServerVersion {
        &self.version
    }

    fn has_database_level(&self) -> bool {
        self.behaviour
            .has_database_level
            .unwrap_or(self.version.product == Product::Postgres)
    }

    fn tx_state(&self) -> TxState {
        self.tx
    }

    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError> {
        if self.read_only && mode == TxMode::Manual {
            return Err(DbError::Unsupported(super::net::READ_ONLY_MANUAL));
        }
        self.mode = mode;
        Ok(())
    }

    async fn commit(&mut self) -> Result<(), DbError> {
        if self.read_only {
            return Ok(());
        }
        if let Some(hold) = &self.behaviour.commit_hold {
            hold.notified().await;
        }
        if let Some(e) = &self.behaviour.commit_error {
            return Err(e.clone());
        }
        self.server.0.commits.fetch_add(1, Ordering::SeqCst);
        self.tx = TxState::Idle;
        Ok(())
    }

    async fn rollback(&mut self) -> Result<(), DbError> {
        if self.read_only {
            return Ok(());
        }
        self.server.0.rollbacks.fetch_add(1, Ordering::SeqCst);
        self.tx = TxState::Idle;
        Ok(())
    }

    async fn use_database(&mut self, db: &str) -> Result<(), DbError> {
        if let Some(e) = &self.behaviour.use_error {
            return Err(e.clone());
        }
        if !self.behaviour.databases.iter().any(|d| d == db) {
            return Err(DbError::Query {
                message: format!("unknown database '{db}'"),
                position: None,
            });
        }
        self.database = Some(db.to_owned());
        Ok(())
    }

    fn current_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    fn sync_after(&self) -> bool {
        let asks = !self.behaviour.failed_state_reads.is_empty();
        self.unknown_database.is_some()
            || self.moved && (asks || self.behaviour.state_hold.is_some())
    }

    async fn sync_state(&mut self) -> Result<SyncedState, DbError> {
        if let Some(hold) = &self.behaviour.state_hold {
            hold.notified().await;
        }
        self.moved = false;
        let read = self.state_reads;
        self.state_reads += 1;
        if self.behaviour.failed_state_reads.contains(&read) {
            self.unknown_database = self.unknown_database.take().or(self.database.take());
            return Err(DbError::Query {
                message: "the server does not say".into(),
                position: None,
            });
        }
        self.database = self.unknown_database.take().or(self.database.take());
        Ok(SyncedState::default())
    }

    fn release_policy(&self, _sql: &str) -> Release {
        self.behaviour.release
    }

    async fn list_databases(&mut self) -> Result<Vec<String>, DbError> {
        self.meta(MetadataRequest::Databases).await;
        Ok(self.behaviour.databases.clone())
    }

    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        self.meta(MetadataRequest::Schemas).await;
        let names = match &self.behaviour.schemas {
            Some(s) => s.clone(),
            None if self.version.product == Product::Postgres => vec!["public".into()],
            None => self.database.iter().cloned().collect(),
        };
        Ok(names.into_iter().map(|name| SchemaInfo { name }).collect())
    }

    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError> {
        self.meta(MetadataRequest::Tables {
            schema: schema.to_owned(),
        })
        .await;
        let names = self
            .behaviour
            .tables
            .get(schema)
            .cloned()
            .unwrap_or_default();
        Ok(names
            .into_iter()
            .map(|name| TableInfo {
                schema: schema.to_owned(),
                name,
                kind: TableType::Table,
                partition_of: None,
            })
            .collect())
    }

    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError> {
        self.meta(MetadataRequest::Table {
            schema: schema.to_owned(),
            table: table.to_owned(),
        })
        .await;
        let columns = self
            .behaviour
            .columns
            .get(schema)
            .and_then(|tables| tables.iter().find(|(t, _)| t == table))
            .map(|(_, columns)| columns.clone())
            .unwrap_or_default();
        let foreign_keys = self
            .behaviour
            .foreign_keys
            .iter()
            .filter(|fk| fk.from_schema == schema && fk.from_table == table)
            .cloned()
            .collect();
        Ok(TableDetail {
            table: TableInfo {
                schema: schema.to_owned(),
                name: table.to_owned(),
                kind: TableType::Table,
                partition_of: None,
            },
            columns,
            indexes: Vec::new(),
            foreign_keys,
        })
    }

    async fn foreign_keys(&mut self, schema: &str) -> Result<Vec<ForeignKey>, DbError> {
        self.meta(MetadataRequest::ForeignKeys {
            schema: schema.to_owned(),
        })
        .await;
        Ok(self
            .behaviour
            .foreign_keys
            .iter()
            .filter(|fk| fk.from_schema == schema)
            .cloned()
            .collect())
    }

    async fn search_path(&mut self) -> Result<Vec<String>, DbError> {
        self.meta(MetadataRequest::SearchPath).await;
        Ok(match &self.behaviour.search_path {
            Some(path) => path.clone(),
            None => match self.version.product {
                Product::Postgres => vec!["public".into()],
                Product::Sqlite => vec!["main".into()],
                _ => Vec::new(),
            },
        })
    }

    async fn schema_columns(&mut self, schema: &str) -> Result<Vec<TableColumns>, DbError> {
        self.meta(MetadataRequest::Columns {
            schema: schema.to_owned(),
        })
        .await;
        let mut tables: Vec<TableColumns> = self
            .behaviour
            .columns
            .get(schema)
            .map(|tables| {
                tables
                    .iter()
                    .map(|(table, columns)| TableColumns {
                        table: table.clone(),
                        columns: columns.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        tables.sort_by(|a, b| a.table.cmp(&b.table));
        Ok(tables)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{PasswordMode, TlsMode, TxDefault};
    use crate::db::{open_session, ConnectContext};
    use crate::secrets::{MemorySecretStore, Secret, Secrets};
    use crate::ssh::{SshEnv, Tunnels};
    use std::time::Duration;

    fn conn(host: &str, mode: PasswordMode) -> ConnectionConfig {
        ConnectionConfig {
            id: host.into(),
            name: "fake".into(),
            group: None,
            kind: DriverKind::Postgres,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: host.into(),
                port: 5432,
                user: "u".into(),
                database: None,
                password: mode,
                tls: TlsMode::Prefer,
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        }
    }

    #[tokio::test]
    async fn fake_server_checks_the_password_and_runs_scripts() {
        let host = "fake://testing-unit";
        let server = register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new(host)
                .password("ok")
                .databases(&["app", "other"])
                .respond(
                    "lost",
                    FakeExec::Fail(DbError::ConnectionLost("eof".into())),
                ),
        );
        let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
        let env = SshEnv::isolated(std::path::Path::new("/nonexistent/dbtui-tests"));
        let ctx = ConnectContext::headless(secrets.clone(), Tunnels::new(env));
        let t = Duration::from_secs(5);
        let cfg = conn(host, PasswordMode::Ask);
        assert!(matches!(
            open_session(&cfg, None, &ctx, t, false).await,
            Err(DbError::PasswordRequired)
        ));
        secrets.remember(host, Secret::new("no".into()));
        assert!(matches!(
            open_session(&cfg, None, &ctx, t, false).await,
            Err(DbError::AuthFailed(_))
        ));
        secrets.remember(host, Secret::new("ok".into()));
        let mut s = open_session(&cfg, None, &ctx, t, false).await.unwrap();
        assert_eq!(server.attempts(), 2);
        assert_eq!(server.connections(), 1);
        assert!(s.has_database_level());
        assert_eq!(s.current_database(), Some("app"));
        assert_eq!(s.list_databases().await.unwrap(), ["app", "other"]);
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        s.execute("select 1;", tx).await.unwrap();
        assert!(matches!(rx.recv().await, Some(SinkMsg::Columns(_))));
        assert_eq!(
            rx.recv().await,
            Some(SinkMsg::Rows(vec![vec![Value::Text("select 1".into())]]))
        );
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        assert!(matches!(
            s.execute("lost", tx).await,
            Err(DbError::ConnectionLost(_))
        ));
        assert_eq!(server.executed(), ["select 1", "lost"]);
    }

    #[test]
    fn real_hosts_never_reach_a_fake() {
        let host = "fake://testing-real-host";
        register_fake(DriverKind::Postgres, FakeBehaviour::new(host));
        assert!(fake_driver(&conn(host, PasswordMode::None)).is_some());
        assert!(fake_driver(&conn("localhost", PasswordMode::None)).is_none());
        let mut mysql = conn(host, PasswordMode::None);
        mysql.kind = DriverKind::Mysql;
        assert!(fake_driver(&mysql).is_none(), "keyed by kind too");
    }
}
