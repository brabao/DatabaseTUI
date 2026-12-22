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
//! [`DbError::Query`]. [`FakeDocsServer`] records every operation, its comment and the
//! comments `kill_ops` was asked to kill.
//!
//! [`open_session`]: super::open_session
//! [`driver_for_config`]: super::driver_for_config

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use async_trait::async_trait;
use bson::{doc, Bson, Document};
use tokio::sync::Notify;

use super::mongo::backend::{CursorRequest, DatabaseEntry, DocStream, FindSpec, MongoBackend};
use super::mongo::writes::{WriteError, WriteOp, WriteReply};
use super::mongo::MongoDriver;
use super::types::{
    Column, ColumnInfo, DriverKind, ExecSummary, ForeignKey, Product, RowSink, SchemaInfo,
    ServerVersion, SinkMsg, StatementKind, TableColumns, TableDetail, TableInfo, TableType, TxMode,
    TxState, Value,
};
use super::worker::MetadataRequest;
use super::{CancelHandle, ConnectTarget, DbError, Driver, Release, Session};
use crate::config::connections::{
    ConnectionConfig, ConnectionParams, PasswordMode, TlsMode, TxDefault,
};
use crate::plan::{PlanFormat, PlanNote, RawPlan};
use crate::ssh::{PromptRequest, SshError};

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
        }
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
        lock(&self.server.0.executed).push(text.clone());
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
        CancelHandle::new(move || {
            server.0.cancels.fetch_add(1, Ordering::SeqCst);
            cancel.requested.store(true, Ordering::SeqCst);
            cancel.notify.notify_waiters();
            Box::pin(std::future::ready(Ok(())))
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

// ---------------------------------------------------------------------------
// Fake document server (the "document mode")
// ---------------------------------------------------------------------------

/// One collection (or view) of a [`FakeDocs`] server.
#[derive(Clone)]
struct DocColl {
    db: String,
    name: String,
    docs: Vec<Document>,
    view: bool,
}

/// A fake document server (see the module docs). Build it, then
/// [`register_fake_docs`] it.
#[derive(Clone)]
pub struct FakeDocs {
    host: String,
    version: String,
    colls: Vec<DocColl>,
    hold_reads: bool,
    deny_list_databases: bool,
    /// What `kill_ops` fails with, if anything.
    kill_ops_error: Option<DbError>,
    /// What `list_indexes` answers per `(database, collection)`.
    indexes: Vec<(String, String, Vec<Document>)>,
    /// The error every `aggregate` cursor of a `(database, collection)` opens with.
    aggregate_failures: Vec<(String, String, DbError)>,
    /// The error `list_indexes` fails with per `(database, collection)`.
    list_indexes_failures: Vec<(String, String, DbError)>,
    /// Whether `$sample` answers every document, whatever its `size`.
    oversample: bool,
}

impl FakeDocs {
    /// A server at `host` (by convention `fake://<test-name>`) with no collections, version
    /// `8.0.4`.
    pub fn new(host: &str) -> Self {
        Self {
            host: host.to_owned(),
            version: "8.0.4".to_owned(),
            colls: Vec::new(),
            hold_reads: false,
            deny_list_databases: false,
            kill_ops_error: None,
            indexes: Vec::new(),
            aggregate_failures: Vec::new(),
            list_indexes_failures: Vec::new(),
            oversample: false,
        }
    }

    /// The version `server_version` reports.
    pub fn version(mut self, version: &str) -> Self {
        self.version = version.to_owned();
        self
    }

    /// Adds a collection holding `docs`; collections list in the order they were added.
    pub fn collection(mut self, db: &str, name: &str, docs: Vec<Document>) -> Self {
        self.colls.push(DocColl {
            db: db.to_owned(),
            name: name.to_owned(),
            docs,
            view: false,
        });
        self
    }

    /// Adds an empty view, which `listCollections` reports with type `view`.
    pub fn view(mut self, db: &str, name: &str) -> Self {
        self.colls.push(DocColl {
            db: db.to_owned(),
            name: name.to_owned(),
            docs: Vec::new(),
            view: true,
        });
        self
    }

    /// Makes every `next_batch`, `count_documents` and `distinct` stay pending forever (a
    /// server operation that runs until it is killed).
    pub fn hold_reads(mut self) -> Self {
        self.hold_reads = true;
        self
    }

    /// Makes `listDatabases` fail with a permission error.
    pub fn deny_list_databases(mut self) -> Self {
        self.deny_list_databases = true;
        self
    }

    /// Makes `kill_ops` fail with a permission error (it still records the comment), as a
    /// backend reports the server's refusal (see `MongoBackend::kill_ops`).
    pub fn deny_kill_ops(self) -> Self {
        let denied =
            DbError::CancelFailed(crate::i18n::tr(crate::i18n::Msg::MongoKillOpDenied).to_owned());
        self.fail_kill_ops(denied)
    }

    /// Makes `kill_ops` fail with `error` (it still records the comment).
    pub fn fail_kill_ops(mut self, error: DbError) -> Self {
        self.kill_ops_error = Some(error);
        self
    }

    /// What `list_indexes` answers for `db.coll`; without a call it answers the `_id_` index
    /// alone.
    pub fn indexes(mut self, db: &str, coll: &str, docs: Vec<Document>) -> Self {
        self.indexes.retain(|(d, c, _)| !(d == db && c == coll));
        self.indexes.push((db.to_owned(), coll.to_owned(), docs));
        self
    }

    /// Makes every `aggregate` cursor on `db.coll` fail with `error` (the operation is
    /// recorded first).
    pub fn fail_aggregate(mut self, db: &str, coll: &str, error: DbError) -> Self {
        self.aggregate_failures
            .push((db.to_owned(), coll.to_owned(), error));
        self
    }

    /// Makes `list_indexes` on `db.coll` fail with `error` (the operation is recorded
    /// first).
    pub fn fail_list_indexes(mut self, db: &str, coll: &str, error: DbError) -> Self {
        self.list_indexes_failures
            .push((db.to_owned(), coll.to_owned(), error));
        self
    }

    /// Makes `$sample` answer every document of the collection, whatever its `size` (a
    /// broken server).
    pub fn oversample(mut self) -> Self {
        self.oversample = true;
        self
    }
}

#[derive(Default)]
struct DocsLog {
    ops: Vec<String>,
    comments: Vec<String>,
    killed: Vec<String>,
    cursors: Vec<CursorRequest>,
    /// Batches with at least one document served, per namespace (`db.coll`); kept apart
    /// from `ops` because tests assert its exact lists.
    batches: HashMap<String, usize>,
}

struct DocsState {
    spec: FakeDocs,
    log: Mutex<DocsLog>,
}

impl DocsState {
    /// Records an operation; an empty `comment` records none.
    fn record(&self, op: String, comment: &str) {
        let mut log = lock(&self.log);
        log.ops.push(op);
        if !comment.is_empty() {
            log.comments.push(comment.to_owned());
        }
    }

    fn docs_of(&self, db: &str, coll: &str) -> Vec<Document> {
        self.spec
            .colls
            .iter()
            .find(|c| c.db == db && c.name == coll)
            .map(|c| c.docs.clone())
            .unwrap_or_default()
    }

    /// Pends forever when the server holds reads.
    async fn maybe_hold(&self) {
        if self.spec.hold_reads {
            std::future::pending::<()>().await;
        }
    }
}

/// Observer of a registered [`FakeDocs`] server.
#[derive(Clone)]
pub struct FakeDocsServer(Arc<DocsState>);

impl FakeDocsServer {
    /// Every operation the server ran, in order: `find db.coll`, `aggregate db.coll`
    /// (`aggregate db` for a database-level one), `count db.coll`, `distinct db.coll`,
    /// `listIndexes db.coll`, `listCollections db`, `listDatabases`, `command db name`, and
    /// `close db.coll` when a cursor is dropped.
    pub fn ops(&self) -> Vec<String> {
        lock(&self.0.log).ops.clone()
    }

    /// The comment of each operation that carried one, in order.
    pub fn comments(&self) -> Vec<String> {
        lock(&self.0.log).comments.clone()
    }

    /// Every [`CursorRequest`] `open_cursor` received, in order (refused ones included).
    pub fn cursor_requests(&self) -> Vec<CursorRequest> {
        lock(&self.0.log).cursors.clone()
    }

    /// How many times `next_batch` of a cursor over `ns` (`db.coll`) returned at least one
    /// document.
    pub fn batches(&self, ns: &str) -> usize {
        lock(&self.0.log).batches.get(ns).copied().unwrap_or(0)
    }

    /// The comments `kill_ops` was asked to kill, in order.
    pub fn killed(&self) -> Vec<String> {
        lock(&self.0.log).killed.clone()
    }
}

fn docs_registry() -> &'static Mutex<HashMap<String, Arc<DocsState>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Arc<DocsState>>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// Registers `docs` under its host (process-global, like [`register_fake`]); a later
/// registration of the same host replaces it. Returns its observer.
pub fn register_fake_docs(docs: FakeDocs) -> FakeDocsServer {
    let state = Arc::new(DocsState {
        spec: docs,
        log: Mutex::default(),
    });
    lock(docs_registry()).insert(state.spec.host.clone(), state.clone());
    FakeDocsServer(state)
}

/// The backend of the document server registered at `host`, if any.
pub fn fake_docs_backend(host: &str) -> Option<Arc<dyn MongoBackend>> {
    let state = lock(docs_registry()).get(host)?.clone();
    Some(Arc::new(FakeDocsBackend(state)))
}

/// A MongoDB connection to the fake document server at `host`, without a password or a
/// database (its home database is the default one).
pub fn fake_mongo_config(host: &str) -> ConnectionConfig {
    ConnectionConfig {
        id: host.into(),
        name: "mongo".into(),
        group: None,
        kind: DriverKind::Mongodb,
        production: false,
        transactions: TxDefault::Default,
        ai_notice_accepted: false,
        params: ConnectionParams::Network {
            host: host.into(),
            port: 27017,
            user: String::new(),
            database: None,
            password: PasswordMode::None,
            tls: TlsMode::Prefer,
            tls_ca: None,
            ssh: None,
            docker: None,
            mongo: None,
        },
    }
}

fn fake_query(message: &str) -> DbError {
    DbError::Query {
        message: message.to_owned(),
        position: None,
    }
}

fn as_f64(b: &Bson) -> Option<f64> {
    match b {
        Bson::Int32(n) => Some(f64::from(*n)),
        Bson::Int64(n) => Some(*n as f64),
        Bson::Double(n) => Some(*n),
        _ => None,
    }
}

/// Refuses what the fake cannot answer: only equality on first-level keys without `.` or
/// `$`, against values that are not `null`, a regex, an array nor an operator document.
fn check_filter(filter: &Document) -> Result<(), DbError> {
    let supported = filter.iter().all(|(k, v)| {
        !k.contains('.')
            && !k.starts_with('$')
            && match v {
                Bson::Null | Bson::RegularExpression(_) | Bson::Array(_) => false,
                Bson::Document(d) => d.keys().next().is_none_or(|first| !first.starts_with('$')),
                _ => true,
            }
    });
    if supported {
        Ok(())
    } else {
        Err(fake_query("fake: unsupported filter"))
    }
}

/// Refuses a filter key whose field is an array in any of `docs`: the server matches
/// equality against array elements, which the fake does not model.
fn check_array_equality(filter: &Document, docs: &[Document]) -> Result<(), DbError> {
    let on_array = docs.iter().any(|d| {
        filter
            .keys()
            .any(|k| matches!(d.get(k), Some(Bson::Array(_))))
    });
    if on_array {
        Err(fake_query("fake: unsupported filter"))
    } else {
        Ok(())
    }
}

/// The whole strict filter check, for the documents the filter is about to run over.
fn check_filter_over(filter: &Document, docs: &[Document]) -> Result<(), DbError> {
    check_filter(filter)?;
    check_array_equality(filter, docs)
}

/// Refuses projections other than first-level keys without `.` or `$` set to a number or
/// a boolean.
fn check_projection(projection: &Document) -> Result<(), DbError> {
    let supported = projection.iter().all(|(k, v)| {
        !k.contains('.')
            && !k.starts_with('$')
            && matches!(
                v,
                Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) | Bson::Boolean(_)
            )
    });
    if supported {
        Ok(())
    } else {
        Err(fake_query("fake: unsupported projection"))
    }
}

/// Equality as the server sees it: numbers compare by value across types.
fn bson_eq(a: &Bson, b: &Bson) -> bool {
    match (as_f64(a), as_f64(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

fn matches_filter(doc: &Document, filter: &Document) -> bool {
    filter
        .iter()
        .all(|(k, want)| doc.get(k).is_some_and(|have| bson_eq(have, want)))
}

fn sort_cmp(a: Option<&Bson>, b: Option<&Bson>) -> std::cmp::Ordering {
    use std::cmp::Ordering::{Equal, Greater, Less};
    match (a, b) {
        (None, None) => Equal,
        (None, Some(_)) => Less,
        (Some(_), None) => Greater,
        (Some(x), Some(y)) => match (as_f64(x), as_f64(y)) {
            (Some(p), Some(q)) => p.partial_cmp(&q).unwrap_or(Equal),
            _ => match (x, y) {
                (Bson::String(p), Bson::String(q)) => p.cmp(q),
                _ => Equal,
            },
        },
    }
}

fn truthy(b: &Bson) -> bool {
    as_f64(b).map_or(!matches!(b, Bson::Boolean(false) | Bson::Null), |n| {
        n != 0.0
    })
}

fn project(doc: Document, projection: &Document) -> Document {
    let id_kept = projection.get("_id").is_none_or(truthy);
    let others: Vec<_> = projection.iter().filter(|(k, _)| *k != "_id").collect();
    // `{_id: 1}` alone is an inclusion of `_id` only.
    let inclusion = others.iter().any(|(_, v)| truthy(v))
        || (others.is_empty() && projection.get("_id").is_some_and(truthy));
    let mut out = Document::new();
    for (k, v) in doc {
        let keep = if k == "_id" {
            id_kept
        } else if inclusion {
            others.iter().any(|(pk, pv)| *pk == &k && truthy(pv))
        } else {
            !others.iter().any(|(pk, _)| *pk == &k)
        };
        if keep {
            out.insert(k, v);
        }
    }
    out
}

fn run_find(mut docs: Vec<Document>, spec: &FindSpec) -> Result<Vec<Document>, DbError> {
    check_filter_over(&spec.filter, &docs)?;
    if let Some(p) = &spec.projection {
        check_projection(p)?;
    }
    docs.retain(|d| matches_filter(d, &spec.filter));
    if let Some((key, dir)) = spec.sort.as_ref().and_then(|s| s.iter().next()) {
        let desc = as_f64(dir).is_some_and(|n| n < 0.0);
        docs.sort_by(|a, b| {
            let o = sort_cmp(a.get(key), b.get(key));
            if desc {
                o.reverse()
            } else {
                o
            }
        });
    }
    let skip = usize::try_from(spec.skip.unwrap_or(0)).unwrap_or(usize::MAX);
    let mut docs: Vec<Document> = docs.into_iter().skip(skip).collect();
    if let Some(limit) = spec.limit.filter(|n| *n != 0) {
        docs.truncate(usize::try_from(limit.unsigned_abs()).unwrap_or(usize::MAX));
    }
    Ok(match &spec.projection {
        Some(p) => docs.into_iter().map(|d| project(d, p)).collect(),
        None => docs,
    })
}

/// `pipeline` over `docs`; with `oversample`, `$sample` keeps every document.
fn run_pipeline(
    mut docs: Vec<Document>,
    pipeline: &[Document],
    oversample: bool,
) -> Result<Vec<Document>, DbError> {
    for stage in pipeline {
        let mut it = stage.iter();
        match (it.next(), it.next()) {
            (Some((name, Bson::Document(f))), None) if name == "$match" => {
                check_filter_over(f, &docs)?;
                docs.retain(|d| matches_filter(d, f));
            }
            (Some((name, n)), None) if name == "$limit" => {
                let n = as_f64(n).unwrap_or(0.0).max(0.0) as usize;
                docs.truncate(n);
            }
            (Some((name, Bson::Document(f))), None) if name == "$sample" => {
                let size = f.get("size").filter(|_| f.len() == 1).and_then(as_f64);
                match size {
                    Some(_) if oversample => {}
                    Some(n) if n >= 1.0 && n.fract() == 0.0 => docs.truncate(n as usize),
                    _ => return Err(fake_query("fake: unsupported stage")),
                }
            }
            _ => return Err(fake_query("fake: unsupported stage")),
        }
    }
    Ok(docs)
}

/// The error `failures` holds for `db.coll`, if any.
fn failure<'f>(
    failures: &'f [(String, String, DbError)],
    db: &str,
    coll: &str,
) -> Option<&'f DbError> {
    failures
        .iter()
        .find(|(d, c, _)| d == db && c == coll)
        .map(|(_, _, error)| error)
}

struct FakeDocsBackend(Arc<DocsState>);

#[async_trait]
impl MongoBackend for FakeDocsBackend {
    async fn server_version(&self) -> Result<String, DbError> {
        Ok(self.0.spec.version.clone())
    }

    async fn list_databases(&self, comment: &str) -> Result<Vec<DatabaseEntry>, DbError> {
        self.0.record("listDatabases".into(), comment);
        if self.0.spec.deny_list_databases {
            return Err(fake_query(
                "not authorized on admin to execute command { listDatabases: 1 }",
            ));
        }
        let mut out: Vec<DatabaseEntry> = Vec::new();
        for c in &self.0.spec.colls {
            match out.iter_mut().find(|e| e.name == c.db) {
                Some(e) => e.empty &= c.docs.is_empty(),
                None => out.push(DatabaseEntry {
                    name: c.db.clone(),
                    size_on_disk: 8192,
                    empty: c.docs.is_empty(),
                }),
            }
        }
        Ok(out)
    }

    async fn list_collections(&self, db: &str, comment: &str) -> Result<Vec<Document>, DbError> {
        self.0.record(format!("listCollections {db}"), comment);
        Ok(self
            .0
            .spec
            .colls
            .iter()
            .filter(|c| c.db == db)
            .map(|c| {
                doc! {
                    "name": c.name.clone(),
                    "type": if c.view { "view" } else { "collection" },
                    "options": {},
                }
            })
            .collect())
    }

    async fn open_cursor(
        &self,
        req: &CursorRequest,
        comment: &str,
    ) -> Result<Box<dyn DocStream>, DbError> {
        lock(&self.0.log).cursors.push(req.clone());
        let (ns, docs) = match req {
            CursorRequest::Find { db, coll, spec } => {
                self.0.record(format!("find {db}.{coll}"), comment);
                (
                    format!("{db}.{coll}"),
                    run_find(self.0.docs_of(db, coll), spec)?,
                )
            }
            CursorRequest::Aggregate {
                db, coll, pipeline, ..
            } => {
                let (ns, docs) = match coll {
                    Some(c) => (format!("{db}.{c}"), self.0.docs_of(db, c)),
                    None => (db.clone(), Vec::new()),
                };
                self.0.record(format!("aggregate {ns}"), comment);
                if let Some(error) = coll
                    .as_ref()
                    .and_then(|c| failure(&self.0.spec.aggregate_failures, db, c))
                {
                    return Err(error.clone());
                }
                (ns, run_pipeline(docs, pipeline, self.0.spec.oversample)?)
            }
        };
        Ok(Box::new(FakeDocStream::new(&self.0, ns, docs)))
    }

    async fn count_documents(
        &self,
        db: &str,
        coll: &str,
        filter: Document,
        skip: Option<u64>,
        limit: Option<u64>,
        comment: &str,
    ) -> Result<u64, DbError> {
        self.0.record(format!("count {db}.{coll}"), comment);
        self.0.maybe_hold().await;
        let spec = FindSpec {
            filter,
            skip,
            limit: limit.map(|n| i64::try_from(n).unwrap_or(i64::MAX)),
            ..Default::default()
        };
        Ok(run_find(self.0.docs_of(db, coll), &spec)?.len() as u64)
    }

    async fn estimated_count(&self, db: &str, coll: &str, comment: &str) -> Result<u64, DbError> {
        self.0.record(format!("count {db}.{coll}"), comment);
        Ok(self.0.docs_of(db, coll).len() as u64)
    }

    async fn distinct(
        &self,
        db: &str,
        coll: &str,
        key: &str,
        filter: Document,
        comment: &str,
    ) -> Result<Vec<Bson>, DbError> {
        self.0.record(format!("distinct {db}.{coll}"), comment);
        self.0.maybe_hold().await;
        let docs = self.0.docs_of(db, coll);
        check_filter_over(&filter, &docs)?;
        let mut out: Vec<Bson> = Vec::new();
        for d in docs {
            if !matches_filter(&d, &filter) {
                continue;
            }
            if let Some(v) = d.get(key) {
                if !out.iter().any(|o| bson_eq(o, v)) {
                    out.push(v.clone());
                }
            }
        }
        Ok(out)
    }

    async fn list_indexes(
        &self,
        db: &str,
        coll: &str,
        comment: &str,
    ) -> Result<Vec<Document>, DbError> {
        self.0.record(format!("listIndexes {db}.{coll}"), comment);
        if let Some(error) = failure(&self.0.spec.list_indexes_failures, db, coll) {
            return Err(error.clone());
        }
        let custom = self
            .0
            .spec
            .indexes
            .iter()
            .find(|(d, c, _)| d == db && c == coll);
        Ok(match custom {
            Some((_, _, docs)) => docs.clone(),
            None => vec![doc! {"v": 2, "key": {"_id": 1}, "name": "_id_"}],
        })
    }

    async fn run_command(&self, db: &str, cmd: Document) -> Result<Document, DbError> {
        let name = cmd.keys().next().cloned().unwrap_or_default();
        let comment = cmd.get_str("comment").unwrap_or_default().to_owned();
        self.0.record(format!("command {db} {name}"), &comment);
        let target = cmd.get_str(&name).unwrap_or_default().to_owned();
        match name.as_str() {
            // `ok` is an Int32 here: the plan wants `runCommand({ping: 1}).ok` to round-trip so.
            "ping" => Ok(doc! {"ok": 1}),
            "buildInfo" => Ok(doc! {"version": self.0.spec.version.clone(), "ok": 1.0}),
            "hello" => Ok(doc! {"isWritablePrimary": true, "maxWireVersion": 25, "ok": 1.0}),
            "dbStats" => {
                let colls = self.0.spec.colls.iter().filter(|c| c.db == db);
                let (n, objects) = colls.fold((0, 0), |(n, o), c| (n + 1, o + c.docs.len() as i64));
                Ok(doc! {"db": db, "collections": n, "objects": objects, "ok": 1.0})
            }
            "collStats" => Ok(doc! {
                "ns": format!("{db}.{target}"),
                "count": self.0.docs_of(db, &target).len() as i64,
                "ok": 1.0,
            }),
            _ => Err(fake_query("fake: unsupported command")),
        }
    }

    async fn write(&self, _op: WriteOp, _comment: &str) -> Result<WriteReply, WriteError> {
        Err(fake_query("fake: unsupported write").into())
    }

    async fn kill_ops(&self, comment: &str) -> Result<usize, DbError> {
        lock(&self.0.log).killed.push(comment.to_owned());
        if let Some(e) = &self.0.spec.kill_ops_error {
            return Err(e.clone());
        }
        Ok(0)
    }
}

/// A cursor over documents computed when it opened; dropping it records `close <ns>`.
struct FakeDocStream {
    state: Arc<DocsState>,
    ns: String,
    docs: std::vec::IntoIter<Document>,
}

impl FakeDocStream {
    fn new(state: &Arc<DocsState>, ns: String, docs: Vec<Document>) -> Self {
        Self {
            state: state.clone(),
            ns,
            docs: docs.into_iter(),
        }
    }
}

#[async_trait]
impl DocStream for FakeDocStream {
    async fn next_batch(&mut self, max: usize) -> Result<Vec<Document>, DbError> {
        self.state.maybe_hold().await;
        let batch: Vec<Document> = self.docs.by_ref().take(max).collect();
        if !batch.is_empty() {
            *lock(&self.state.log)
                .batches
                .entry(self.ns.clone())
                .or_default() += 1;
        }
        Ok(batch)
    }
}

impl Drop for FakeDocStream {
    fn drop(&mut self) {
        self.state.record(format!("close {}", self.ns), "");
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

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_find_filters_sorts_and_pages() {
        let server = register_fake_docs(
            FakeDocs::new("fake://docs-find").collection(
                "loja",
                "p",
                (1..=5)
                    .map(|n| doc! {"_id": n, "par": n % 2 == 0})
                    .collect(),
            ),
        );
        let b = fake_docs_backend("fake://docs-find").unwrap();
        let spec = FindSpec {
            filter: doc! {"par": false},
            sort: Some(doc! {"_id": -1}),
            skip: Some(1),
            limit: Some(5),
            ..Default::default()
        };
        let req = CursorRequest::Find {
            db: "loja".into(),
            coll: "p".into(),
            spec,
        };
        let mut cur = b.open_cursor(&req, "dbtui:t:1").await.unwrap();
        assert_eq!(
            cur.next_batch(1).await.unwrap(),
            vec![doc! {"_id": 3, "par": false}]
        );
        assert_eq!(
            cur.next_batch(10).await.unwrap(),
            vec![doc! {"_id": 1, "par": false}]
        );
        assert!(cur.next_batch(10).await.unwrap().is_empty());
        drop(cur);
        assert_eq!(server.ops(), ["find loja.p", "close loja.p"]);
        assert_eq!(server.comments(), ["dbtui:t:1"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_counts_lists_and_kills() {
        let server = register_fake_docs(
            FakeDocs::new("fake://docs-misc")
                .collection(
                    "loja",
                    "a",
                    vec![doc! {"k": 1}, doc! {"k": 1}, doc! {"k": 2}],
                )
                .view("loja", "v"),
        );
        let b = fake_docs_backend("fake://docs-misc").unwrap();
        assert_eq!(
            b.count_documents("loja", "a", doc! {"k": 1}, None, None, "c")
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            b.distinct("loja", "a", "k", doc! {}, "c").await.unwrap(),
            vec![Bson::Int32(1), Bson::Int32(2)]
        );
        let names: Vec<_> = b
            .list_collections("loja", "c")
            .await
            .unwrap()
            .iter()
            .map(|d| d.get_str("name").unwrap().to_string())
            .collect();
        assert_eq!(names, ["a", "v"]);
        assert_eq!(b.list_databases("c").await.unwrap()[0].name, "loja");
        assert_eq!(b.kill_ops("dbtui:t:9").await.unwrap(), 0);
        assert_eq!(server.killed(), ["dbtui:t:9"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_pipeline_projection_commands_and_denials() {
        let server = register_fake_docs(
            FakeDocs::new("fake://docs-pipe")
                .version("7.0.1")
                .collection(
                    "d",
                    "c",
                    (1..=4)
                        .map(|n| doc! {"_id": n, "x": n * 10, "y": "z"})
                        .collect(),
                )
                .deny_list_databases(),
        );
        let b = fake_docs_backend("fake://docs-pipe").unwrap();
        assert_eq!(b.server_version().await.unwrap(), "7.0.1");
        let agg = CursorRequest::Aggregate {
            db: "d".into(),
            coll: Some("c".into()),
            pipeline: vec![doc! {"$match": {"y": "z"}}, doc! {"$limit": 2}],
            batch_size: None,
            max_time_ms: None,
            hint: None,
        };
        let mut cur = b.open_cursor(&agg, "k").await.unwrap();
        assert_eq!(cur.next_batch(10).await.unwrap().len(), 2);
        let bad = CursorRequest::Aggregate {
            db: "d".into(),
            coll: Some("c".into()),
            pipeline: vec![doc! {"$group": {"_id": 1}}],
            batch_size: None,
            max_time_ms: None,
            hint: None,
        };
        let err = b.open_cursor(&bad, "k").await.err().unwrap();
        assert!(err.to_string().contains("fake: unsupported stage"), "{err}");
        let spec = FindSpec {
            projection: Some(doc! {"x": 1, "_id": 0}),
            limit: Some(1),
            ..Default::default()
        };
        let find = CursorRequest::Find {
            db: "d".into(),
            coll: "c".into(),
            spec,
        };
        let mut cur = b.open_cursor(&find, "k").await.unwrap();
        assert_eq!(cur.next_batch(10).await.unwrap(), vec![doc! {"x": 10}]);
        let ping = b.run_command("d", doc! {"ping": 1}).await.unwrap();
        assert_eq!(ping.get("ok"), Some(&Bson::Int32(1)));
        assert!(b.run_command("d", doc! {"drop": "c"}).await.is_err());
        assert!(b.list_databases("k").await.is_err());
        assert!(server.ops().contains(&"command d ping".to_string()));
        assert!(server.ops().contains(&"listDatabases".to_string()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_equality_on_an_array_field() {
        register_fake_docs(FakeDocs::new("fake://docs-array").collection(
            "loja",
            "p",
            vec![
                doc! {"_id": 1, "tags": ["x", "y"]},
                doc! {"_id": 2, "tags": "x"},
            ],
        ));
        let b = fake_docs_backend("fake://docs-array").unwrap();
        let err = b
            .count_documents("loja", "p", doc! {"tags": "x"}, None, None, "c")
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("fake: unsupported filter"),
            "{err}"
        );
        // A field that is never an array still filters.
        assert_eq!(
            b.count_documents("loja", "p", doc! {"_id": 2}, None, None, "c")
                .await
                .unwrap(),
            1
        );
        let err = b
            .distinct("loja", "p", "_id", doc! {"tags": "x"}, "c")
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("fake: unsupported filter"),
            "{err}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_counts_batches_per_namespace() {
        let docs: Vec<Document> = (0..250).map(|i| doc! {"_id": i}).collect();
        let srv =
            register_fake_docs(FakeDocs::new("fake://docs-batches").collection("loja", "p", docs));
        let b = fake_docs_backend("fake://docs-batches").unwrap();
        let req = CursorRequest::Find {
            db: "loja".into(),
            coll: "p".into(),
            spec: FindSpec::default(),
        };
        let mut stream = b.open_cursor(&req, "c").await.unwrap();
        assert_eq!(stream.next_batch(100).await.unwrap().len(), 100);
        assert_eq!(stream.next_batch(100).await.unwrap().len(), 100);
        assert_eq!(srv.batches("loja.p"), 2);
        assert_eq!(srv.batches("loja.q"), 0);
        drop(stream);
        assert_eq!(srv.ops(), ["find loja.p", "close loja.p"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_what_it_cannot_answer() {
        register_fake_docs(FakeDocs::new("fake://docs-strict").collection(
            "loja",
            "p",
            vec![doc! {"_id": 1, "a": {"b": 1}}],
        ));
        let b = fake_docs_backend("fake://docs-strict").unwrap();
        for filter in [
            doc! {"a": {"$gt": 1}},
            doc! {"$or": [{"a": 1}]},
            doc! {"a.b": 1},
            doc! {"a": null},
            doc! {"a": Bson::RegularExpression(bson::Regex {
                pattern: "^x".try_into().unwrap(),
                options: "".try_into().unwrap(),
            })},
            doc! {"a": [1, 2]},
        ] {
            let spec = FindSpec {
                filter: filter.clone(),
                ..Default::default()
            };
            let req = CursorRequest::Find {
                db: "loja".into(),
                coll: "p".into(),
                spec,
            };
            let err = b.open_cursor(&req, "c").await.err().expect("refused");
            assert!(
                err.to_string().contains("fake: unsupported filter"),
                "{filter}: {err}"
            );
            let err = b
                .count_documents("loja", "p", filter.clone(), None, None, "c")
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("fake: unsupported filter"),
                "{filter}: {err}"
            );
        }
        for projection in [doc! {"a.b": 1}, doc! {"a": {"$slice": 1}}] {
            let spec = FindSpec {
                projection: Some(projection.clone()),
                ..Default::default()
            };
            let req = CursorRequest::Find {
                db: "loja".into(),
                coll: "p".into(),
                spec,
            };
            let err = b.open_cursor(&req, "c").await.err().expect("refused");
            assert!(
                err.to_string().contains("fake: unsupported projection"),
                "{projection}"
            );
        }
        // Equality on a plain subdocument is still understood.
        let spec = FindSpec {
            filter: doc! {"a": {"b": 1}},
            ..Default::default()
        };
        let req = CursorRequest::Find {
            db: "loja".into(),
            coll: "p".into(),
            spec,
        };
        assert_eq!(
            b.open_cursor(&req, "c")
                .await
                .unwrap()
                .next_batch(9)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_sample_indexes_and_failures() {
        let server = register_fake_docs(
            FakeDocs::new("fake://docs-sample")
                .collection(
                    "loja",
                    "p",
                    (1..=5).map(|n| doc! {"_id": n, "k": n}).collect(),
                )
                .indexes(
                    "loja",
                    "p",
                    vec![doc! {"v": 2, "key": {"k": 1}, "name": "k_1", "unique": true}],
                )
                .collection("loja", "q", vec![doc! {"_id": 1}])
                .fail_aggregate(
                    "loja",
                    "q",
                    DbError::Query {
                        message: "boom".into(),
                        position: None,
                    },
                ),
        );
        let b = fake_docs_backend("fake://docs-sample").unwrap();
        let sample = CursorRequest::Aggregate {
            db: "loja".into(),
            coll: Some("p".into()),
            pipeline: vec![doc! {"$sample": {"size": 2}}],
            batch_size: Some(2),
            max_time_ms: Some(15_000),
            hint: None,
        };
        let docs = b
            .open_cursor(&sample, "c")
            .await
            .unwrap()
            .next_batch(10)
            .await
            .unwrap();
        assert_eq!(docs, vec![doc! {"_id": 1, "k": 1}, doc! {"_id": 2, "k": 2}]);
        assert_eq!(
            b.list_indexes("loja", "p", "c").await.unwrap()[0]
                .get_str("name")
                .unwrap(),
            "k_1"
        );
        let failing = CursorRequest::Aggregate {
            db: "loja".into(),
            coll: Some("q".into()),
            pipeline: vec![doc! {"$sample": {"size": 2}}],
            batch_size: None,
            max_time_ms: None,
            hint: None,
        };
        assert!(b
            .open_cursor(&failing, "c")
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("boom"));
        assert_eq!(server.cursor_requests(), vec![sample, failing]);
        let only_id = FindSpec {
            projection: Some(doc! {"_id": 1}),
            ..Default::default()
        };
        let req = CursorRequest::Find {
            db: "loja".into(),
            coll: "p".into(),
            spec: only_id,
        };
        assert_eq!(
            b.open_cursor(&req, "c")
                .await
                .unwrap()
                .next_batch(1)
                .await
                .unwrap(),
            vec![doc! {"_id": 1}]
        );
        // A collection without `indexes(..)` keeps the default `_id_` index; a malformed
        // `$sample` is an unsupported stage.
        assert_eq!(
            b.list_indexes("loja", "q", "c").await.unwrap(),
            vec![doc! {"v": 2, "key": {"_id": 1}, "name": "_id_"}]
        );
        let bad = CursorRequest::Aggregate {
            db: "loja".into(),
            coll: Some("p".into()),
            pipeline: vec![doc! {"$sample": {"size": 0}}],
            batch_size: None,
            max_time_ms: None,
            hint: None,
        };
        let err = b.open_cursor(&bad, "c").await.err().unwrap();
        assert!(err.to_string().contains("fake: unsupported stage"), "{err}");
    }
}
