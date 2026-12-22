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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use async_trait::async_trait;
use bson::oid::ObjectId;
use bson::{doc, Bson, Document};
use tokio::sync::Notify;

use super::mongo::backend::{CursorRequest, DatabaseEntry, DocStream, FindSpec, MongoBackend};
use super::mongo::writes::{options_of, Change, UpdateSpec, WriteError, WriteOp, WriteReply};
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
use crate::i18n::{tr, trf, Msg};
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
    /// A view made by a command, whose pipeline the fake cannot answer: reading it fails.
    unreadable: bool,
}

/// What a fake document server holds: all that a write changes, in one value.
#[derive(Clone, Default)]
struct DocsData {
    colls: Vec<DocColl>,
    /// What `list_indexes` answers per `(database, collection)`; `_id_` alone elsewhere.
    indexes: Vec<(String, String, Vec<Document>)>,
}

/// What the nth write on a collection does instead of running.
#[derive(Clone)]
struct WriteFault {
    db: String,
    coll: String,
    nth: usize,
    /// The error it fails with; `None` holds it forever.
    error: Option<DbError>,
}

/// A fake document server (see the module docs). Build it, then
/// [`register_fake_docs`] it.
///
/// # Writes
///
/// Every [`WriteOp`] is recorded in the operations when it starts, and changes all of what it
/// says or nothing (an `insertMany` apart). Anything not listed here is an error that says
/// `fake: unsupported ...`.
///
/// - `insertOne` and `insertMany` (`ordered`): a document without an `_id` gets an `ObjectId`,
///   and a repeated `_id` is the server's `E11000`.
/// - `updateOne`, `updateMany` and `findOneAndUpdate`: `$set`, `$inc` and `$unset` on plain
///   first-level keys; `upsert`.
/// - `replaceOne` and `findOneAndReplace`: `upsert`.
/// - `deleteOne`, `deleteMany`, `findOneAndDelete` and `drop`.
/// - `findOneAnd*`: a one-key `sort` over numbers or strings, `projection`, `returnDocument`
///   and `returnNewDocument`.
/// - `aggregate` ending in `$out`, after the stages reads take; no `$merge`.
/// - Commands: `create` (also a view, which the fake cannot read: every read of it is
///   `fake: unsupported view read`, unlike a view declared with [`FakeDocs::view`], which is
///   empty), `createIndexes`, `dropIndexes`, `renameCollection` (on `admin`, `dropTarget`),
///   `dropDatabase`, and any `fakeAdmin...`, which does nothing; each answers `{ok: 1.0}`.
///
/// Filters are the ones reads take. The options `hint`, `maxTimeMS`, `writeConcern`,
/// `bypassDocumentValidation`, `allowDiskUse`, `batchSize` and `comment` change nothing here;
/// `arrayFilters`, `collation` and `let` are unsupported. A unique index other than `_id_` is
/// not enforced: documents cannot be written to its collection, nor can it be created over
/// documents.
#[derive(Clone)]
pub struct FakeDocs {
    host: String,
    version: String,
    /// The data the server starts with.
    data: DocsData,
    write_faults: Vec<WriteFault>,
    hold_reads: bool,
    deny_list_databases: bool,
    /// What `kill_ops` fails with, if anything.
    kill_ops_error: Option<DbError>,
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
            data: DocsData::default(),
            write_faults: Vec::new(),
            hold_reads: false,
            deny_list_databases: false,
            kill_ops_error: None,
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
        self.data.colls.push(DocColl {
            db: db.to_owned(),
            name: name.to_owned(),
            docs,
            view: false,
            unreadable: false,
        });
        self
    }

    /// Adds an empty view, which `listCollections` reports with type `view`.
    pub fn view(mut self, db: &str, name: &str) -> Self {
        self.data.colls.push(DocColl {
            db: db.to_owned(),
            name: name.to_owned(),
            docs: Vec::new(),
            view: true,
            unreadable: false,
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
        self.data.set_indexes(db, coll, docs);
        self
    }

    /// Makes the `nth` write on `db.coll` (from 1) fail with `error`, changing nothing. The
    /// writes on a collection are the operations on its documents, its `drop`, the `$out`
    /// into it and the commands that name it.
    pub fn fail_write(mut self, db: &str, coll: &str, nth: usize, error: DbError) -> Self {
        self.write_faults.push(WriteFault {
            db: db.to_owned(),
            coll: coll.to_owned(),
            nth,
            error: Some(error),
        });
        self
    }

    /// Makes the `nth` write on `db.coll` (from 1, as in [`FakeDocs::fail_write`]) stay
    /// pending forever, changing nothing.
    pub fn hold_write(mut self, db: &str, coll: &str, nth: usize) -> Self {
        self.write_faults.push(WriteFault {
            db: db.to_owned(),
            coll: coll.to_owned(),
            nth,
            error: None,
        });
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
    /// Writes started, per `(database, collection)`.
    writes: HashMap<(String, String), usize>,
}

struct DocsState {
    spec: FakeDocs,
    data: Mutex<DocsData>,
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
        lock(&self.data).docs_of(db, coll)
    }

    /// The documents a read of `db.coll` answers from.
    fn read(&self, db: &str, coll: &str) -> Result<Vec<Document>, DbError> {
        lock(&self.data).read(db, coll)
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
    /// The documents `db.coll` holds now.
    pub fn docs(&self, db: &str, coll: &str) -> Vec<Document> {
        self.0.docs_of(db, coll)
    }

    /// Every operation the server ran, in order: `find db.coll`, `aggregate db.coll`
    /// (`aggregate db` for a database-level one), `count db.coll`, `distinct db.coll`,
    /// `listIndexes db.coll`, `listCollections db`, `listDatabases`, `command db name`,
    /// `close db.coll` when a cursor is dropped, and for writes `insertOne db.coll` (likewise
    /// `insertMany`, `updateOne`, `updateMany`, `replaceOne`, `deleteOne`, `deleteMany`,
    /// `findOneAndUpdate`, `findOneAndReplace`, `findOneAndDelete`, `drop`), `out db.coll`
    /// (the target of a `$out`) and `command db name`.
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
        data: Mutex::new(docs.data.clone()),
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

/// Whether two documents are the same down to the order of their fields, which `==` ignores
/// and the server does not.
fn same_doc(a: &Document, b: &Document) -> bool {
    matches!(
        (bson::serialize_to_vec(a), bson::serialize_to_vec(b)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// Equality as the server sees it: numbers compare by value across types, and the order of
/// the fields of a subdocument counts.
fn bson_eq(a: &Bson, b: &Bson) -> bool {
    match (as_f64(a), as_f64(b)) {
        (Some(x), Some(y)) => x == y,
        _ => same_doc(&doc! {"v": a.clone()}, &doc! {"v": b.clone()}),
    }
}

/// Whether two index keys are the same: the same fields, in order, with equal values.
fn same_key(a: &Document, b: &Document) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|((k, v), (j, w))| k == j && bson_eq(v, w))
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
        for c in &lock(&self.0.data).colls {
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
        Ok(lock(&self.0.data)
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
                    run_find(self.0.read(db, coll)?, spec)?,
                )
            }
            CursorRequest::Aggregate {
                db, coll, pipeline, ..
            } => {
                let (ns, docs) = match coll {
                    Some(c) => (format!("{db}.{c}"), self.0.read(db, c)),
                    None => (db.clone(), Ok(Vec::new())),
                };
                self.0.record(format!("aggregate {ns}"), comment);
                let docs = docs?;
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
        Ok(run_find(self.0.read(db, coll)?, &spec)?.len() as u64)
    }

    async fn estimated_count(&self, db: &str, coll: &str, comment: &str) -> Result<u64, DbError> {
        self.0.record(format!("count {db}.{coll}"), comment);
        Ok(self.0.read(db, coll)?.len() as u64)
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
        let docs = self.0.read(db, coll)?;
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
        let data = lock(&self.0.data);
        data.read(db, coll)?;
        Ok(data.indexes_of(db, coll))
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
                let data = lock(&self.0.data);
                let colls = data.colls.iter().filter(|c| c.db == db);
                let (n, objects) = colls.fold((0, 0), |(n, o), c| (n + 1, o + c.docs.len() as i64));
                Ok(doc! {"db": db, "collections": n, "objects": objects, "ok": 1.0})
            }
            "collStats" => Ok(doc! {
                "ns": format!("{db}.{target}"),
                "count": self.0.read(db, &target)?.len() as i64,
                "ok": 1.0,
            }),
            _ => Err(fake_query("fake: unsupported command")),
        }
    }

    async fn write(&self, op: WriteOp, comment: &str) -> Result<WriteReply, WriteError> {
        check_options(&op)?;
        let (record, target) = describe_write(&op)?;
        self.0.record(record, comment);
        if let Some(target) = target {
            let nth = {
                let mut log = lock(&self.0.log);
                let n = log.writes.entry(target.clone()).or_default();
                *n += 1;
                *n
            };
            let fault = self
                .0
                .spec
                .write_faults
                .iter()
                .find(|f| (&f.db, &f.coll) == (&target.0, &target.1) && f.nth == nth);
            match fault.map(|f| &f.error) {
                Some(Some(error)) => return Err(error.clone().into()),
                Some(None) => std::future::pending::<()>().await,
                None => {}
            }
        }
        let oversample = self.0.spec.oversample;
        lock(&self.0.data).write(op, oversample)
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

// ---------------------------------------------------------------------------
// Writes of the fake document server
// ---------------------------------------------------------------------------

/// Refuses an option `op` does not take, as the driver backend does, and one the fake cannot
/// honor.
fn check_options(op: &WriteOp) -> Result<(), DbError> {
    let accepted = options_of(op);
    for (name, value) in op.options().into_iter().flatten() {
        if !accepted.contains(&name.as_str()) {
            return Err(fake_query(&trf(
                Msg::MongoUnknownOption,
                &[
                    ("op", &op.name()),
                    ("name", name),
                    ("list", &accepted.join(", ")),
                ],
            )));
        }
        let supported = match name.as_str() {
            "comment" => true,
            "upsert"
            | "ordered"
            | "returnNewDocument"
            | "bypassDocumentValidation"
            | "allowDiskUse" => matches!(value, Bson::Boolean(_)),
            "maxTimeMS" | "batchSize" => as_f64(value).is_some_and(|n| n >= 0.0),
            "hint" => matches!(value, Bson::String(_) | Bson::Document(_)),
            "writeConcern" | "sort" | "projection" => matches!(value, Bson::Document(_)),
            "returnDocument" => matches!(value.as_str(), Some("before" | "after")),
            _ => false,
        };
        if !supported {
            return Err(fake_query(&format!("fake: unsupported option {name}")));
        }
    }
    if let Some(options) = op.options() {
        let new = options.get_bool("returnNewDocument").ok();
        let named = options.get_str("returnDocument").ok();
        if new.zip(named).is_some_and(|(n, d)| n != (d == "after")) {
            return Err(fake_query(tr(Msg::MongoReturnDocumentConflict)));
        }
    }
    Ok(())
}

/// The database and collection a `$out` stage names, run from `db`.
fn out_target(db: &str, stage: Option<&Document>) -> Result<(String, String), DbError> {
    let target = stage.filter(|s| s.len() == 1).and_then(|s| s.get("$out"));
    match target {
        Some(Bson::String(coll)) => Ok((db.to_owned(), coll.clone())),
        Some(Bson::Document(d)) if d.len() == 2 => match (d.get_str("db"), d.get_str("coll")) {
            (Ok(db), Ok(coll)) => Ok((db.to_owned(), coll.to_owned())),
            _ => Err(fake_query("fake: unsupported stage")),
        },
        _ => Err(fake_query("fake: unsupported stage")),
    }
}

/// The line `op` leaves in the operations, and the collection it writes to, if it names one.
#[allow(clippy::type_complexity)]
fn describe_write(op: &WriteOp) -> Result<(String, Option<(String, String)>), DbError> {
    let target = match op {
        WriteOp::InsertOne { ns, .. }
        | WriteOp::InsertMany { ns, .. }
        | WriteOp::Update { ns, .. }
        | WriteOp::Replace { ns, .. }
        | WriteOp::Delete { ns, .. }
        | WriteOp::FindAndModify { ns, .. }
        | WriteOp::Drop { ns } => (ns.db.clone(), ns.coll.clone()),
        WriteOp::Aggregate { db, pipeline, .. } => {
            let (db, coll) = out_target(db, pipeline.last())?;
            let line = format!("out {db}.{coll}");
            return Ok((line, Some((db, coll))));
        }
        WriteOp::Command { db, cmd } => {
            let name = op.name();
            let target = match name {
                "create" | "createIndexes" | "dropIndexes" => {
                    cmd.get_str(name).ok().map(|c| (db.clone(), c.to_owned()))
                }
                "renameCollection" => cmd
                    .get_str(name)
                    .ok()
                    .and_then(|ns| ns.split_once('.'))
                    .map(|(d, c)| (d.to_owned(), c.to_owned())),
                _ => None,
            };
            return Ok((format!("command {db} {name}"), target));
        }
    };
    let line = format!("{} {}.{}", op.name(), target.0, target.1);
    Ok((line, Some(target)))
}

/// What changes a document: update operators or a whole replacement.
#[derive(Clone, Copy)]
enum Modify<'a> {
    Operators(&'a Document),
    Replacement(&'a Document),
}

fn plain_key(key: &str) -> bool {
    !key.contains('.') && !key.starts_with('$')
}

fn immutable_id() -> DbError {
    fake_query("Performing an update on the path '_id' would modify the immutable field '_id'")
}

impl<'a> Modify<'a> {
    fn update(update: &'a UpdateSpec) -> Result<Self, DbError> {
        match update {
            UpdateSpec::Document(d) => {
                let mut seen: Vec<&str> = Vec::new();
                let supported = !d.is_empty()
                    && d.iter().all(|(op, fields)| {
                        matches!(op.as_str(), "$set" | "$inc" | "$unset")
                            && fields.as_document().is_some_and(|fields| {
                                fields.iter().all(|(k, v)| {
                                    let new = !seen.contains(&k.as_str());
                                    seen.push(k);
                                    new && plain_key(k) && (op != "$inc" || as_f64(v).is_some())
                                })
                            })
                    });
                if supported {
                    Ok(Modify::Operators(d))
                } else {
                    Err(fake_query("fake: unsupported update"))
                }
            }
            UpdateSpec::Pipeline(_) => Err(fake_query("fake: unsupported update")),
        }
    }

    fn replacement(replacement: &'a Document) -> Result<Self, DbError> {
        if replacement.keys().any(|k| k.starts_with('$')) {
            return Err(fake_query("fake: unsupported replacement"));
        }
        Ok(Modify::Replacement(replacement))
    }

    /// `doc` as it is after the change; its `_id`, if it has one, stays.
    fn apply(self, doc: &Document) -> Result<Document, DbError> {
        let old_id = doc.get("_id");
        let new = match self {
            Modify::Replacement(r) => {
                let mut new = Document::new();
                if let Some(id) = old_id.or_else(|| r.get("_id")) {
                    new.insert("_id", id.clone());
                }
                if old_id
                    .zip(r.get("_id"))
                    .is_some_and(|(a, b)| !bson_eq(a, b))
                {
                    return Err(immutable_id());
                }
                for (k, v) in r.iter().filter(|(k, _)| *k != "_id") {
                    new.insert(k, v.clone());
                }
                new
            }
            Modify::Operators(update) => {
                let mut new = doc.clone();
                for (op, fields) in update {
                    for (k, v) in fields.as_document().into_iter().flatten() {
                        match op.as_str() {
                            "$set" => {
                                new.insert(k, v.clone());
                            }
                            "$inc" => {
                                let sum = add(new.get(k), v)?;
                                new.insert(k, sum);
                            }
                            _ => {
                                new.remove(k);
                            }
                        }
                    }
                }
                if old_id.is_some_and(|old| new.get("_id").is_none_or(|id| !bson_eq(old, id))) {
                    return Err(immutable_id());
                }
                new
            }
        };
        Ok(new)
    }
}

/// `$inc`: the wider of the two number types, as the server keeps it.
fn add(old: Option<&Bson>, by: &Bson) -> Result<Bson, DbError> {
    let int = |b: &Bson| match b {
        Bson::Int32(n) => Some(i64::from(*n)),
        Bson::Int64(n) => Some(*n),
        _ => None,
    };
    let Some(old) = old else {
        return Ok(by.clone());
    };
    let (Some(x), Some(y)) = (as_f64(old), as_f64(by)) else {
        return Err(fake_query("fake: unsupported update: $inc of a non-number"));
    };
    Ok(match (int(old), int(by)) {
        (Some(a), Some(b)) => {
            let sum = a
                .checked_add(b)
                .ok_or_else(|| fake_query("fake: unsupported update: $inc overflows"))?;
            match (old, by, i32::try_from(sum)) {
                (Bson::Int32(_), Bson::Int32(_), Ok(small)) => Bson::Int32(small),
                _ => Bson::Int64(sum),
            }
        }
        _ => Bson::Double(x + y),
    })
}

/// `doc` with `_id` first, as the server stores it, and a new one when it has none.
fn with_id(doc: Document) -> Result<Document, DbError> {
    let id = match doc.get("_id") {
        Some(Bson::Array(_) | Bson::RegularExpression(_) | Bson::Undefined) => {
            return Err(fake_query("fake: unsupported _id"))
        }
        Some(id) => id.clone(),
        None => Bson::ObjectId(ObjectId::new()),
    };
    let mut out = doc! {"_id": id};
    out.extend(doc.into_iter().filter(|(k, _)| k != "_id"));
    Ok(out)
}

/// The document an upsert inserts: the filter's equalities (only its `_id` for a
/// replacement), then the change.
fn upserted(filter: &Document, change: Modify<'_>) -> Result<Document, DbError> {
    let seed = match change {
        Modify::Operators(_) => filter.clone(),
        Modify::Replacement(_) => filter
            .iter()
            .filter(|(k, _)| *k == "_id")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    };
    with_id(change.apply(&seed)?)
}

fn duplicate_key(db: &str, coll: &str, id: &Bson) -> DbError {
    fake_query(&format!(
        "E11000 duplicate key error collection: {db}.{coll} index: _id_ dup key: {{ _id: {id} }}"
    ))
}

fn default_index() -> Document {
    doc! {"v": 2, "key": {"_id": 1}, "name": "_id_"}
}

fn is_unique(index: &Document) -> bool {
    index.get("unique").is_some_and(truthy)
}

impl DocsData {
    fn coll(&self, db: &str, coll: &str) -> Option<&DocColl> {
        self.colls.iter().find(|c| c.db == db && c.name == coll)
    }

    fn docs_of(&self, db: &str, coll: &str) -> Vec<Document> {
        self.coll(db, coll)
            .map(|c| c.docs.clone())
            .unwrap_or_default()
    }

    /// Like [`DocsData::docs_of`], for a read: a view made by a command has no answer.
    fn read(&self, db: &str, coll: &str) -> Result<Vec<Document>, DbError> {
        if self.coll(db, coll).is_some_and(|c| c.unreadable) {
            return Err(fake_query("fake: unsupported view read"));
        }
        Ok(self.docs_of(db, coll))
    }

    /// The documents of `db.coll`, which is created when it is not there.
    fn docs_mut(&mut self, db: &str, coll: &str) -> &mut Vec<Document> {
        let found = self.colls.iter().position(|c| c.db == db && c.name == coll);
        let at = found.unwrap_or_else(|| {
            self.colls.push(DocColl {
                db: db.to_owned(),
                name: coll.to_owned(),
                docs: Vec::new(),
                view: false,
                unreadable: false,
            });
            self.colls.len() - 1
        });
        &mut self.colls[at].docs
    }

    fn indexes_of(&self, db: &str, coll: &str) -> Vec<Document> {
        self.indexes
            .iter()
            .find(|(d, c, _)| d == db && c == coll)
            .map_or_else(|| vec![default_index()], |(_, _, docs)| docs.clone())
    }

    fn set_indexes(&mut self, db: &str, coll: &str, docs: Vec<Document>) {
        self.indexes.retain(|(d, c, _)| !(d == db && c == coll));
        self.indexes.push((db.to_owned(), coll.to_owned(), docs));
    }

    /// Removes `db.coll` and its indexes; whether it existed.
    fn remove(&mut self, db: &str, coll: &str) -> bool {
        let existed = self.coll(db, coll).is_some();
        self.colls.retain(|c| !(c.db == db && c.name == coll));
        self.indexes.retain(|(d, c, _)| !(d == db && c == coll));
        existed
    }

    fn check_not_view(&self, db: &str, coll: &str) -> Result<(), DbError> {
        if self.coll(db, coll).is_some_and(|c| c.view) {
            return Err(fake_query("fake: unsupported write to a view"));
        }
        Ok(())
    }

    /// Refuses to write documents to a view or under a unique index the fake would not
    /// enforce.
    fn check_writable(&self, db: &str, coll: &str) -> Result<(), DbError> {
        self.check_not_view(db, coll)?;
        let unique = self
            .indexes_of(db, coll)
            .iter()
            .any(|i| is_unique(i) && i.get_str("name").ok() != Some("_id_"));
        if unique {
            return Err(fake_query("fake: unsupported unique index"));
        }
        Ok(())
    }

    /// Where the documents `filter` matches are, in the order of `sort`.
    fn matching(
        &self,
        db: &str,
        coll: &str,
        filter: &Document,
        sort: Option<&Document>,
    ) -> Result<Vec<usize>, DbError> {
        let docs = self.coll(db, coll).map_or(&[][..], |c| &c.docs);
        check_filter_over(filter, docs)?;
        let mut found: Vec<usize> = (0..docs.len())
            .filter(|i| matches_filter(&docs[*i], filter))
            .collect();
        let Some(sort) = sort.filter(|s| !s.is_empty()) else {
            return Ok(found);
        };
        let unsupported = || fake_query("fake: unsupported sort");
        let (key, dir) = sort.iter().next().ok_or_else(unsupported)?;
        let dir = as_f64(dir).filter(|n| n.abs() == 1.0);
        let values = || found.iter().filter_map(|i| docs[*i].get(key));
        let comparable =
            values().all(|v| as_f64(v).is_some()) || values().all(|v| matches!(v, Bson::String(_)));
        if sort.len() != 1 || !plain_key(key) || dir.is_none() || !comparable {
            return Err(unsupported());
        }
        found.sort_by(|a, b| {
            let order = sort_cmp(docs[*a].get(key), docs[*b].get(key));
            if dir == Some(-1.0) {
                order.reverse()
            } else {
                order
            }
        });
        Ok(found)
    }

    /// Inserts a document that has its `_id`.
    fn insert(&mut self, db: &str, coll: &str, doc: Document) -> Result<Bson, DbError> {
        let id = doc.get("_id").cloned().unwrap_or(Bson::Null);
        let docs = self.docs_mut(db, coll);
        if docs
            .iter()
            .any(|d| d.get("_id").is_some_and(|have| bson_eq(have, &id)))
        {
            return Err(duplicate_key(db, coll, &id));
        }
        docs.push(doc);
        Ok(id)
    }

    /// `updateOne`, `updateMany` and `replaceOne`.
    fn modify(
        &mut self,
        db: &str,
        coll: &str,
        filter: &Document,
        change: Modify<'_>,
        many: bool,
        upsert: bool,
    ) -> Result<WriteReply, DbError> {
        self.check_writable(db, coll)?;
        let mut found = self.matching(db, coll, filter, None)?;
        if !many {
            found.truncate(1);
        }
        let mut upserted_id = None;
        let mut modified = 0;
        if found.is_empty() {
            if upsert {
                upserted_id = Some(self.insert(db, coll, upserted(filter, change)?)?);
            }
        } else {
            let docs = self.docs_mut(db, coll);
            let changed = found
                .iter()
                .map(|i| Ok((*i, change.apply(&docs[*i])?)))
                .collect::<Result<Vec<_>, DbError>>()?;
            for (i, new) in changed {
                if !same_doc(&docs[i], &new) {
                    docs[i] = new;
                    modified += 1;
                }
            }
        }
        Ok(WriteReply::Updated {
            matched: found.len() as u64,
            modified,
            upserted_id,
        })
    }

    /// `findOneAnd*`.
    fn find_and_modify(
        &mut self,
        db: &str,
        coll: &str,
        filter: &Document,
        change: &Change,
        options: &Document,
    ) -> Result<Option<Document>, DbError> {
        let change = match change {
            Change::Update(update) => Some(Modify::update(update)?),
            Change::Replace(replacement) => Some(Modify::replacement(replacement)?),
            Change::Delete => None,
        };
        let projection = options.get_document("projection").ok();
        if let Some(p) = projection {
            check_projection(p)?;
        }
        match change {
            Some(_) => self.check_writable(db, coll)?,
            None => self.check_not_view(db, coll)?,
        }
        let sort = options.get_document("sort").ok();
        let found = self.matching(db, coll, filter, sort)?.first().copied();
        let after = options.get_str("returnDocument").ok() == Some("after")
            || options.get_bool("returnNewDocument").ok() == Some(true);
        let upsert = options.get_bool("upsert").ok() == Some(true);
        let returned = match (found, change) {
            (Some(i), None) => Some(self.docs_mut(db, coll).remove(i)),
            (Some(i), Some(change)) => {
                let docs = self.docs_mut(db, coll);
                let new = change.apply(&docs[i])?;
                let old = std::mem::replace(&mut docs[i], new.clone());
                Some(if after { new } else { old })
            }
            (None, Some(change)) if upsert => {
                let new = upserted(filter, change)?;
                self.insert(db, coll, new.clone())?;
                after.then_some(new)
            }
            (None, _) => None,
        };
        Ok(match projection {
            Some(p) => returned.map(|d| project(d, p)),
            None => returned,
        })
    }

    fn insert_many(
        &mut self,
        db: &str,
        coll: &str,
        docs: Vec<Document>,
        ordered: bool,
    ) -> Result<WriteReply, WriteError> {
        self.check_writable(db, coll)?;
        if docs.is_empty() {
            return Err(fake_query("fake: unsupported insertMany of no documents").into());
        }
        let docs = docs
            .into_iter()
            .map(with_id)
            .collect::<Result<Vec<_>, _>>()?;
        let mut ids = Vec::new();
        let mut failed = None;
        for doc in docs {
            match self.insert(db, coll, doc) {
                Ok(id) => ids.push(id),
                Err(e) => {
                    failed.get_or_insert(e);
                    if ordered {
                        break;
                    }
                }
            }
        }
        match failed {
            None => Ok(WriteReply::InsertedMany(ids)),
            Some(error) => Err(WriteError {
                error,
                applied: !ids.is_empty(),
                inserted: ids.len() as u64,
            }),
        }
    }

    /// Runs a write whose options [`check_options`] took.
    fn write(&mut self, op: WriteOp, oversample: bool) -> Result<WriteReply, WriteError> {
        let reply = match op {
            WriteOp::InsertOne { ns, doc, .. } => {
                self.check_writable(&ns.db, &ns.coll)?;
                let id = self.insert(&ns.db, &ns.coll, with_id(doc)?)?;
                WriteReply::InsertedOne(id)
            }
            WriteOp::InsertMany { ns, docs, options } => {
                let ordered = options.get_bool("ordered").ok() != Some(false);
                return self.insert_many(&ns.db, &ns.coll, docs, ordered);
            }
            WriteOp::Update {
                ns,
                filter,
                update,
                many,
                options,
            } => {
                let change = Modify::update(&update)?;
                let upsert = options.get_bool("upsert").ok() == Some(true);
                self.modify(&ns.db, &ns.coll, &filter, change, many, upsert)?
            }
            WriteOp::Replace {
                ns,
                filter,
                replacement,
                options,
            } => {
                let change = Modify::replacement(&replacement)?;
                let upsert = options.get_bool("upsert").ok() == Some(true);
                self.modify(&ns.db, &ns.coll, &filter, change, false, upsert)?
            }
            WriteOp::Delete {
                ns, filter, many, ..
            } => {
                self.check_not_view(&ns.db, &ns.coll)?;
                let mut found = self.matching(&ns.db, &ns.coll, &filter, None)?;
                if !many {
                    found.truncate(1);
                }
                for i in found.iter().rev() {
                    self.docs_mut(&ns.db, &ns.coll).remove(*i);
                }
                WriteReply::Deleted(found.len() as u64)
            }
            WriteOp::FindAndModify {
                ns,
                filter,
                change,
                options,
            } => WriteReply::Found(
                self.find_and_modify(&ns.db, &ns.coll, &filter, &change, &options)?,
            ),
            WriteOp::Aggregate {
                db,
                coll,
                mut pipeline,
                ..
            } => {
                let (to_db, to_coll) = out_target(&db, pipeline.pop().as_ref())?;
                let Some(from) = coll else {
                    return Err(fake_query("fake: unsupported stage").into());
                };
                self.check_writable(&to_db, &to_coll)?;
                let docs = run_pipeline(self.read(&db, &from)?, &pipeline, oversample)?
                    .into_iter()
                    .map(with_id)
                    .collect::<Result<Vec<_>, _>>()?;
                *self.docs_mut(&to_db, &to_coll) = docs;
                WriteReply::Ran
            }
            WriteOp::Drop { ns } => WriteReply::Dropped(self.remove(&ns.db, &ns.coll)),
            WriteOp::Command { db, cmd } => {
                self.command(&db, &cmd)?;
                WriteReply::Command(doc! {"ok": 1.0})
            }
        };
        Ok(reply)
    }

    /// The effect of a command on the collections and indexes.
    fn command(&mut self, db: &str, cmd: &Document) -> Result<(), DbError> {
        let unsupported = || fake_query("fake: unsupported command");
        let name = cmd.keys().next().ok_or_else(unsupported)?.as_str();
        if name.starts_with("fakeAdmin") {
            return Ok(());
        }
        let takes: &[&str] = match name {
            "create" => &["viewOn", "pipeline"],
            "createIndexes" => &["indexes"],
            "dropIndexes" => &["index"],
            "renameCollection" => &["to", "dropTarget"],
            "dropDatabase" => &[],
            _ => return Err(unsupported()),
        };
        if let Some(key) = cmd
            .keys()
            .skip(1)
            .find(|k| !takes.contains(&k.as_str()) && *k != "comment" && *k != "writeConcern")
        {
            return Err(fake_query(&format!(
                "fake: unsupported command option {key}"
            )));
        }
        match name {
            "create" => {
                let coll = cmd.get_str(name).map_err(|_| unsupported())?;
                if cmd.contains_key("pipeline") && !cmd.contains_key("viewOn") {
                    return Err(unsupported());
                }
                if self.coll(db, coll).is_some() {
                    return Err(fake_query(&format!(
                        "Collection {db}.{coll} already exists."
                    )));
                }
                self.docs_mut(db, coll);
                if let Some(c) = self.colls.last_mut() {
                    c.view = cmd.contains_key("viewOn");
                    c.unreadable = c.view;
                }
            }
            "createIndexes" => {
                let coll = cmd.get_str(name).map_err(|_| unsupported())?;
                self.create_indexes(db, coll, cmd.get_array("indexes").ok())?;
            }
            "dropIndexes" => {
                let coll = cmd.get_str(name).map_err(|_| unsupported())?;
                self.drop_indexes(db, coll, cmd.get("index").ok_or_else(unsupported)?)?;
            }
            "renameCollection" => self.rename(db, cmd)?,
            _ => {
                self.colls.retain(|c| c.db != db);
                self.indexes.retain(|(d, _, _)| d != db);
            }
        }
        Ok(())
    }

    fn create_indexes(
        &mut self,
        db: &str,
        coll: &str,
        specs: Option<&Vec<Bson>>,
    ) -> Result<(), DbError> {
        let unsupported = || fake_query("fake: unsupported index");
        self.check_not_view(db, coll)?;
        let mut indexes = self.indexes_of(db, coll);
        for spec in specs.filter(|s| !s.is_empty()).ok_or_else(unsupported)? {
            let spec = spec.as_document().ok_or_else(unsupported)?;
            let (Ok(key), Ok(name)) = (spec.get_document("key"), spec.get_str("name")) else {
                return Err(unsupported());
            };
            let same_keys = |i: &Document| i.get_document("key").is_ok_and(|k| same_key(k, key));
            let clash = indexes
                .iter()
                .find(|i| i.get_str("name").ok() == Some(name) || same_keys(i));
            if let Some(old) = clash {
                // Asking again for the very index that is there changes nothing.
                let options = |d: &Document| d.keys().filter(|k| *k != "v").count();
                let same = options(old) == options(spec)
                    && same_keys(old)
                    && spec
                        .iter()
                        .filter(|(k, _)| *k != "v" && *k != "key")
                        .all(|(k, v)| old.get(k).is_some_and(|have| bson_eq(have, v)));
                if !same {
                    return Err(fake_query("fake: unsupported index conflict"));
                }
                continue;
            }
            if is_unique(spec) && !self.docs_of(db, coll).is_empty() {
                return Err(fake_query("fake: unsupported unique index"));
            }
            let mut index = doc! {"v": 2};
            index.extend(spec.clone());
            indexes.push(index);
        }
        self.docs_mut(db, coll);
        self.set_indexes(db, coll, indexes);
        Ok(())
    }

    /// `index` is a name, a key, a list of names or `"*"` (every index but `_id_`).
    fn drop_indexes(&mut self, db: &str, coll: &str, index: &Bson) -> Result<(), DbError> {
        if self.coll(db, coll).is_none() {
            return Err(fake_query(&format!("ns not found {db}.{coll}")));
        }
        self.check_not_view(db, coll)?;
        let mut indexes = self.indexes_of(db, coll);
        let wanted = match index {
            Bson::Array(names) => names.clone(),
            one => vec![one.clone()],
        };
        for want in wanted {
            if want.as_str() == Some("*") {
                indexes.retain(|i| i.get_str("name").ok() == Some("_id_"));
                continue;
            }
            let at = indexes
                .iter()
                .position(|i| match &want {
                    Bson::String(name) => i.get_str("name").ok() == Some(name.as_str()),
                    Bson::Document(key) => i.get_document("key").is_ok_and(|k| same_key(k, key)),
                    _ => false,
                })
                .ok_or_else(|| fake_query(&format!("index not found with name [{want}]")))?;
            if indexes[at].get_str("name").ok() == Some("_id_") {
                return Err(fake_query("cannot drop _id index"));
            }
            indexes.remove(at);
        }
        self.set_indexes(db, coll, indexes);
        Ok(())
    }

    fn rename(&mut self, db: &str, cmd: &Document) -> Result<(), DbError> {
        let unsupported = || fake_query("fake: unsupported command");
        let ns = |key: &str| cmd.get_str(key).ok().and_then(|ns| ns.split_once('.'));
        let (Some(from), Some(to), "admin") = (ns("renameCollection"), ns("to"), db) else {
            return Err(unsupported());
        };
        if self.coll(from.0, from.1).is_none() {
            return Err(fake_query("source namespace does not exist"));
        }
        if from == to || self.coll(from.0, from.1).is_some_and(|c| c.view) {
            return Err(unsupported());
        }
        if self.coll(to.0, to.1).is_some() {
            if cmd.get_bool("dropTarget").ok() != Some(true) {
                return Err(fake_query("target namespace exists"));
            }
            self.remove(to.0, to.1);
        }
        for c in &mut self.colls {
            if c.db == from.0 && c.name == from.1 {
                (c.db, c.name) = (to.0.to_owned(), to.1.to_owned());
            }
        }
        for (d, c, _) in &mut self.indexes {
            if d == from.0 && c == from.1 {
                (*d, *c) = (to.0.to_owned(), to.1.to_owned());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{PasswordMode, TlsMode, TxDefault};
    use crate::db::mongo::writes::Ns;
    use crate::db::{open_session, ConnectContext};
    use crate::i18n::{trf, Msg};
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

    fn ns(coll: &str) -> Ns {
        Ns {
            db: "loja".into(),
            coll: coll.into(),
        }
    }

    fn insert_one(coll: &str, doc: Document) -> WriteOp {
        WriteOp::InsertOne {
            ns: ns(coll),
            doc,
            options: Document::new(),
        }
    }

    fn insert_many(coll: &str, docs: Vec<Document>, options: Document) -> WriteOp {
        WriteOp::InsertMany {
            ns: ns(coll),
            docs,
            options,
        }
    }

    fn update(filter: Document, update: Document, many: bool, options: Document) -> WriteOp {
        WriteOp::Update {
            ns: ns("p"),
            filter,
            update: UpdateSpec::Document(update),
            many,
            options,
        }
    }

    fn find_and(filter: Document, change: Change, options: Document) -> WriteOp {
        WriteOp::FindAndModify {
            ns: ns("p"),
            filter,
            change,
            options,
        }
    }

    fn command(db: &str, cmd: Document) -> WriteOp {
        WriteOp::Command { db: db.into(), cmd }
    }

    fn updated(matched: u64, modified: u64, upserted_id: Option<Bson>) -> WriteReply {
        WriteReply::Updated {
            matched,
            modified,
            upserted_id,
        }
    }

    /// The error of a write that changed nothing, as text.
    async fn refused(b: &Arc<dyn MongoBackend>, op: WriteOp) -> String {
        let name = op.name().to_owned();
        let e = b.write(op, "c").await.expect_err(&name);
        assert!(!e.applied && e.inserted == 0, "{name}: {e:?}");
        e.error.to_string()
    }

    fn fake(host: &str, docs: Vec<Document>) -> (FakeDocsServer, Arc<dyn MongoBackend>) {
        let server = register_fake_docs(FakeDocs::new(host).collection("loja", "p", docs));
        (server, fake_docs_backend(host).unwrap())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_write_and_read_back() {
        let (server, b) = fake(
            "fake://docs-write",
            vec![
                doc! {"_id": 1, "k": "a", "n": 1, "x": 1},
                doc! {"_id": 2, "k": "a", "n": 5},
            ],
        );
        let reply = b
            .write(insert_one("p", doc! {"k": "b"}), "c1")
            .await
            .unwrap();
        let WriteReply::InsertedOne(Bson::ObjectId(id)) = reply else {
            panic!("{reply:?}")
        };
        assert_eq!(server.docs("loja", "p")[2], doc! {"_id": id, "k": "b"});

        let change = doc! {"$set": {"n": 5}, "$unset": {"x": ""}};
        let op = update(doc! {"k": "a"}, change, true, doc! {});
        // The second document already is as asked.
        assert_eq!(b.write(op, "c").await.unwrap(), updated(2, 1, None));
        let op = update(
            doc! {"k": "a"},
            doc! {"$inc": {"n": 2, "m": 1}},
            true,
            doc! {},
        );
        assert_eq!(b.write(op, "c").await.unwrap(), updated(2, 2, None));
        assert_eq!(
            server.docs("loja", "p")[..2],
            [
                doc! {"_id": 1, "k": "a", "n": 7, "m": 1},
                doc! {"_id": 2, "k": "a", "n": 7, "m": 1},
            ]
        );

        let op = update(
            doc! {"_id": 9},
            doc! {"$set": {"k": "u"}},
            false,
            doc! {"upsert": true},
        );
        assert_eq!(
            b.write(op, "c").await.unwrap(),
            updated(0, 0, Some(Bson::Int32(9)))
        );
        assert_eq!(server.docs("loja", "p")[3], doc! {"_id": 9, "k": "u"});

        let op = WriteOp::Replace {
            ns: ns("p"),
            filter: doc! {"_id": 9},
            replacement: doc! {"z": 1},
            options: doc! {},
        };
        assert_eq!(b.write(op, "c").await.unwrap(), updated(1, 1, None));
        assert_eq!(server.docs("loja", "p")[3], doc! {"_id": 9, "z": 1});

        let op = WriteOp::Delete {
            ns: ns("p"),
            filter: doc! {"k": "a"},
            many: false,
            options: doc! {},
        };
        assert_eq!(b.write(op, "c").await.unwrap(), WriteReply::Deleted(1));
        assert_eq!(server.docs("loja", "p")[0].get_i32("_id").ok(), Some(2));

        let op = find_and(
            doc! {"_id": 2},
            Change::Update(UpdateSpec::Document(doc! {"$set": {"n": 0}})),
            doc! {"returnDocument": "after", "projection": {"n": 1}},
        );
        assert_eq!(
            b.write(op, "c").await.unwrap(),
            WriteReply::Found(Some(doc! {"_id": 2, "n": 0}))
        );
        let op = find_and(
            doc! {},
            Change::Replace(doc! {"r": true}),
            doc! {"sort": {"_id": -1}, "returnNewDocument": false, "upsert": true},
        );
        // The ObjectId inserted above cannot be ordered against the numbers.
        assert!(refused(&b, op).await.contains("fake: unsupported sort"));
        let op = find_and(doc! {"_id": 9}, Change::Delete, doc! {});
        assert_eq!(
            b.write(op, "c").await.unwrap(),
            WriteReply::Found(Some(doc! {"_id": 9, "z": 1}))
        );
        let op = find_and(doc! {"_id": 9}, Change::Delete, doc! {});
        assert_eq!(b.write(op, "c").await.unwrap(), WriteReply::Found(None));

        let out = WriteOp::Aggregate {
            db: "loja".into(),
            coll: Some("p".into()),
            pipeline: vec![doc! {"$match": {"_id": 2}}, doc! {"$out": "q"}],
            options: doc! {},
        };
        assert_eq!(b.write(out, "c").await.unwrap(), WriteReply::Ran);
        assert_eq!(
            server.docs("loja", "q"),
            [doc! {"_id": 2, "k": "a", "n": 0, "m": 1}]
        );
        // Reads see what was written.
        assert_eq!(b.estimated_count("loja", "q", "c").await.unwrap(), 1);

        let drop = || WriteOp::Drop { ns: ns("q") };
        assert_eq!(
            b.write(drop(), "c").await.unwrap(),
            WriteReply::Dropped(true)
        );
        assert_eq!(
            b.write(drop(), "c").await.unwrap(),
            WriteReply::Dropped(false)
        );
        assert!(server.docs("loja", "q").is_empty());

        assert_eq!(server.comments()[0], "c1");
        let ops = server.ops();
        for op in [
            "insertOne loja.p",
            "updateMany loja.p",
            "updateOne loja.p",
            "replaceOne loja.p",
            "deleteOne loja.p",
            "findOneAndUpdate loja.p",
            "findOneAndReplace loja.p",
            "findOneAndDelete loja.p",
            "out loja.q",
            "drop loja.q",
        ] {
            assert!(ops.iter().any(|o| o == op), "{op}: {ops:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_a_duplicate_id() {
        let (server, b) = fake("fake://docs-duplicate", vec![doc! {"_id": 1}]);
        let message = refused(&b, insert_one("p", doc! {"_id": 1.0})).await;
        assert!(message.starts_with("E11000"), "{message}");

        let docs = vec![doc! {"_id": 2}, doc! {"_id": 1}, doc! {"_id": 3}];
        let e = b
            .write(insert_many("p", docs, doc! {}), "c")
            .await
            .unwrap_err();
        assert!(matches!(&e.error, DbError::Query { message, .. } if message.contains("E11000")));
        assert_eq!((e.applied, e.inserted), (true, 1));
        assert_eq!(server.docs("loja", "p"), [doc! {"_id": 1}, doc! {"_id": 2}]);

        let docs = vec![doc! {"_id": 1}, doc! {"_id": 3}, doc! {"v": 1, "_id": 4}];
        let e = b
            .write(insert_many("p", docs, doc! {"ordered": false}), "c")
            .await
            .unwrap_err();
        assert_eq!((e.applied, e.inserted), (true, 2));
        assert_eq!(server.docs("loja", "p").len(), 4);
        // `_id` goes first, as the server stores it.
        assert_eq!(server.docs("loja", "p")[3].keys().next().unwrap(), "_id");
        let reply = b
            .write(insert_many("new", vec![doc! {"_id": 7}], doc! {}), "c")
            .await
            .unwrap();
        assert_eq!(reply, WriteReply::InsertedMany(vec![Bson::Int32(7)]));
        assert_eq!(server.docs("loja", "new"), [doc! {"_id": 7}]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_an_unknown_operator() {
        let seed = vec![doc! {"_id": 1, "a": [1], "s": "x"}];
        let (server, b) = fake("fake://docs-operator", seed.clone());
        for change in [
            doc! {"$push": {"a": 2}},
            doc! {"a": 2},
            doc! {},
            doc! {"$set": {"a.0": 2}},
            doc! {"$set": {"s": 1}, "$unset": {"s": ""}},
            doc! {"$inc": {"s": 1}},
        ] {
            for filter in [doc! {"_id": 1}, doc! {"_id": 8}] {
                // A non-number is only found out on a document.
                if change.contains_key("$inc") && filter == doc! {"_id": 8} {
                    continue;
                }
                let op = update(filter, change.clone(), false, doc! {});
                let message = refused(&b, op).await;
                assert!(message.contains("fake: unsupported update"), "{message}");
            }
        }
        let op = update(doc! {}, doc! {"$set": {"_id": 2}}, false, doc! {});
        assert!(refused(&b, op).await.contains("immutable field '_id'"));
        let op = WriteOp::Update {
            ns: ns("p"),
            filter: doc! {},
            update: UpdateSpec::Pipeline(vec![doc! {"$set": {"s": 1}}]),
            many: false,
            options: doc! {},
        };
        assert!(refused(&b, op).await.contains("fake: unsupported update"));
        let op = find_and(doc! {}, Change::Replace(doc! {"$set": {"s": 1}}), doc! {});
        assert!(refused(&b, op)
            .await
            .contains("fake: unsupported replacement"));
        let op = update(
            doc! {"a": {"$gt": 1}},
            doc! {"$set": {"s": 1}},
            true,
            doc! {},
        );
        assert!(refused(&b, op).await.contains("fake: unsupported filter"));
        let op = find_and(doc! {}, Change::Delete, doc! {"sort": {"a.b": 1}});
        assert!(refused(&b, op).await.contains("fake: unsupported sort"));
        let op = update(
            doc! {},
            doc! {"$set": {"s": 1}},
            false,
            doc! {"collation": {}},
        );
        assert!(refused(&b, op).await.contains("fake: unsupported option"));
        let merge = WriteOp::Aggregate {
            db: "loja".into(),
            coll: Some("p".into()),
            pipeline: vec![doc! {"$merge": "q"}],
            options: doc! {},
        };
        assert!(refused(&b, merge).await.contains("fake: unsupported stage"));
        assert_eq!(server.docs("loja", "p"), seed);

        let ran = server.ops().len();
        let op = update(
            doc! {},
            doc! {"$set": {"s": 1}},
            false,
            doc! {"upsret": true},
        );
        let list = options_of(&op).join(", ");
        assert_eq!(
            refused(&b, op).await,
            trf(
                Msg::MongoUnknownOption,
                &[("op", &"updateOne"), ("name", &"upsret"), ("list", &list)]
            )
        );
        assert_eq!(server.ops().len(), ran, "nothing was sent");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_commands_change_collections_and_indexes() {
        let (server, b) = fake("fake://docs-ddl", vec![doc! {"_id": 1}]);
        let ok = WriteReply::Command(doc! {"ok": 1.0});
        let names = || async {
            b.list_collections("loja", "c")
                .await
                .unwrap()
                .iter()
                .map(|d| {
                    let name = d.get_str("name").unwrap();
                    format!("{name}:{}", d.get_str("type").unwrap())
                })
                .collect::<Vec<_>>()
        };
        let indexes = |coll: &'static str| {
            let b = b.clone();
            async move {
                b.list_indexes("loja", coll, "c")
                    .await
                    .unwrap()
                    .iter()
                    .map(|d| d.get_str("name").unwrap().to_owned())
                    .collect::<Vec<_>>()
            }
        };
        for cmd in [
            doc! {"create": "a"},
            doc! {"create": "v", "viewOn": "p", "pipeline": []},
            doc! {"createIndexes": "p", "indexes": [
                {"key": {"k": 1}, "name": "k_1"},
                {"key": {"j": -1}, "name": "j_-1"},
                {"key": {"h": 1}, "name": "h_1"},
            ]},
        ] {
            assert_eq!(b.write(command("loja", cmd), "c").await.unwrap(), ok);
        }
        assert_eq!(names().await, ["p:collection", "a:collection", "v:view"]);
        assert_eq!(indexes("p").await, ["_id_", "k_1", "j_-1", "h_1"]);
        for index in [Bson::from("k_1"), Bson::from(doc! {"j": -1})] {
            let cmd = doc! {"dropIndexes": "p", "index": index};
            assert_eq!(b.write(command("loja", cmd), "c").await.unwrap(), ok);
        }
        assert_eq!(indexes("p").await, ["_id_", "h_1"]);
        let cmd = doc! {"dropIndexes": "p", "index": "*"};
        assert_eq!(b.write(command("loja", cmd), "c").await.unwrap(), ok);
        assert_eq!(indexes("p").await, ["_id_"]);

        let rename = doc! {"renameCollection": "loja.p", "to": "loja.a"};
        assert!(refused(&b, command("admin", rename.clone()))
            .await
            .contains("target namespace exists"));
        let mut rename = rename;
        rename.insert("dropTarget", true);
        assert_eq!(b.write(command("admin", rename), "c").await.unwrap(), ok);
        assert_eq!(names().await, ["a:collection", "v:view"]);
        assert_eq!(server.docs("loja", "a"), [doc! {"_id": 1}]);

        for (cmd, why) in [
            (doc! {"create": "a"}, "already exists"),
            (doc! {"create": "b", "capped": true}, "fake: unsupported"),
            (
                doc! {"dropIndexes": "a", "index": "nope"},
                "index not found",
            ),
            (doc! {"compact": "a"}, "fake: unsupported command"),
        ] {
            let message = refused(&b, command("loja", cmd)).await;
            assert!(message.contains(why), "{message}");
        }
        let delete = WriteOp::FindAndModify {
            ns: ns("v"),
            filter: doc! {},
            change: Change::Delete,
            options: doc! {},
        };
        for op in [insert_one("v", doc! {}), delete] {
            assert!(refused(&b, op)
                .await
                .contains("fake: unsupported write to a view"));
        }

        let unique = doc! {"createIndexes": "u", "indexes": [
            {"key": {"k": 1}, "name": "k_1", "unique": true},
        ]};
        assert_eq!(b.write(command("loja", unique), "c").await.unwrap(), ok);
        assert!(refused(&b, insert_one("u", doc! {"k": 1}))
            .await
            .contains("fake: unsupported unique index"));

        let admin = doc! {"fakeAdminThing": 1};
        assert_eq!(b.write(command("admin", admin), "c").await.unwrap(), ok);
        let drop_db = doc! {"dropDatabase": 1};
        assert_eq!(b.write(command("loja", drop_db), "c").await.unwrap(), ok);
        assert!(b.list_databases("c").await.unwrap().is_empty());
        for op in ["command loja create", "command admin renameCollection"] {
            assert!(server.ops().iter().any(|o| o == op), "{op}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_fails_and_holds_the_nth_write() {
        let server = register_fake_docs(
            FakeDocs::new("fake://docs-nth")
                .fail_write("loja", "p", 2, fake_query("boom"))
                .hold_write("loja", "p", 3),
        );
        let b = fake_docs_backend("fake://docs-nth").unwrap();
        b.write(insert_one("p", doc! {"_id": 1}), "c")
            .await
            .unwrap();
        // Another collection has its own count.
        b.write(insert_one("q", doc! {"_id": 1}), "c")
            .await
            .unwrap();
        assert_eq!(refused(&b, insert_one("p", doc! {"_id": 2})).await, "boom");
        let held = b.write(insert_one("p", doc! {"_id": 3}), "c");
        assert!(tokio::time::timeout(Duration::from_millis(50), held)
            .await
            .is_err());
        assert_eq!(server.docs("loja", "p"), [doc! {"_id": 1}]);
        assert_eq!(server.ops().len(), 4);
        b.write(insert_one("p", doc! {"_id": 4}), "c")
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_keeps_field_order() {
        let (server, b) = fake(
            "fake://docs-order",
            vec![doc! {"_id": 1, "s": {"a": 1, "b": 2}}],
        );
        let order = || {
            let doc = server.docs("loja", "p").remove(0);
            let sub = doc.get_document("s").unwrap();
            sub.keys().cloned().collect::<Vec<_>>()
        };
        let set = doc! {"$set": {"s": {"b": 2, "a": 1}}};
        let op = update(doc! {}, set, false, doc! {});
        assert_eq!(b.write(op, "c").await.unwrap(), updated(1, 1, None));
        assert_eq!(order(), ["b", "a"]);
        let op = WriteOp::Replace {
            ns: ns("p"),
            filter: doc! {},
            replacement: doc! {"s": {"a": 1, "b": 2}},
            options: doc! {},
        };
        assert_eq!(b.write(op, "c").await.unwrap(), updated(1, 1, None));
        assert_eq!(order(), ["a", "b"]);
        // Equality of subdocuments minds the order too.
        let filter = doc! {"s": {"b": 2, "a": 1}};
        let count = b.count_documents("loja", "p", filter, None, None, "c");
        assert_eq!(count.await.unwrap(), 0);

        let create = doc! {"createIndexes": "p", "indexes": [
            {"key": {"a": 1, "b": 1}, "name": "ab"},
        ]};
        b.write(command("loja", create), "c").await.unwrap();
        let reordered = doc! {"createIndexes": "p", "indexes": [
            {"key": {"b": 1, "a": 1}, "name": "ab"},
        ]};
        assert!(refused(&b, command("loja", reordered))
            .await
            .contains("fake: unsupported index conflict"));
        let drop = doc! {"dropIndexes": "p", "index": {"b": 1, "a": 1}};
        assert!(refused(&b, command("loja", drop))
            .await
            .contains("index not found"));
        let drop = doc! {"dropIndexes": "p", "index": {"a": 1, "b": 1}};
        b.write(command("loja", drop), "c").await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_to_recreate_an_index_without_its_options() {
        let (_, b) = fake("fake://docs-index-options", vec![]);
        for option in [
            doc! {"unique": true},
            doc! {"sparse": true},
            doc! {"expireAfterSeconds": 60},
        ] {
            let mut index = doc! {"key": {"k": 1}, "name": "k_1"};
            let plain = doc! {"createIndexes": "p", "indexes": [index.clone()]};
            index.extend(option.clone());
            let full = doc! {"createIndexes": "p", "indexes": [index]};
            b.write(command("loja", full.clone()), "c").await.unwrap();
            // The same index again changes nothing.
            b.write(command("loja", full), "c").await.unwrap();
            let message = refused(&b, command("loja", plain)).await;
            assert!(
                message.contains("fake: unsupported index conflict"),
                "{option}: {message}"
            );
            let drop = doc! {"dropIndexes": "p", "index": "*"};
            b.write(command("loja", drop), "c").await.unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_refuses_to_read_a_created_view() {
        register_fake_docs(
            FakeDocs::new("fake://docs-made-view")
                .collection("loja", "p", vec![doc! {"_id": 1}])
                .view("loja", "declared"),
        );
        let b = fake_docs_backend("fake://docs-made-view").unwrap();
        let create = doc! {"create": "v", "viewOn": "p", "pipeline": []};
        b.write(command("loja", create), "c").await.unwrap();
        let find = |coll: &str| CursorRequest::Find {
            db: "loja".into(),
            coll: coll.into(),
            spec: FindSpec::default(),
        };
        let aggregate = CursorRequest::Aggregate {
            db: "loja".into(),
            coll: Some("v".into()),
            pipeline: vec![],
            batch_size: None,
            max_time_ms: None,
            hint: None,
        };
        let out = WriteOp::Aggregate {
            db: "loja".into(),
            coll: Some("v".into()),
            pipeline: vec![doc! {"$out": "q"}],
            options: doc! {},
        };
        let errors = [
            b.open_cursor(&find("v"), "c").await.err().unwrap(),
            b.open_cursor(&aggregate, "c").await.err().unwrap(),
            b.count_documents("loja", "v", doc! {}, None, None, "c")
                .await
                .unwrap_err(),
            b.estimated_count("loja", "v", "c").await.unwrap_err(),
            b.distinct("loja", "v", "_id", doc! {}, "c")
                .await
                .unwrap_err(),
            b.list_indexes("loja", "v", "c").await.unwrap_err(),
            b.run_command("loja", doc! {"collStats": "v"})
                .await
                .unwrap_err(),
            b.write(out, "c").await.unwrap_err().error,
        ];
        for e in errors {
            assert!(e.to_string().contains("fake: unsupported view read"), "{e}");
        }
        // A view the test declared stays an empty one.
        assert!(b.open_cursor(&find("declared"), "c").await.is_ok());
        for coll in ["v", "declared"] {
            let drop = doc! {"dropIndexes": coll, "index": "*"};
            assert!(refused(&b, command("loja", drop))
                .await
                .contains("fake: unsupported write to a view"));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fake_docs_find_one_and_picks_by_sort_and_returns_as_asked() {
        let (server, b) = fake(
            "fake://docs-find-and",
            vec![
                doc! {"_id": 1, "n": 2},
                doc! {"_id": 2, "n": 3},
                doc! {"_id": 3, "n": 1},
            ],
        );
        let inc = || Change::Update(UpdateSpec::Document(doc! {"$inc": {"n": 10}}));
        let found = |doc: Document| WriteReply::Found(Some(doc));
        let op = find_and(doc! {}, inc(), doc! {"sort": {"n": -1}});
        assert_eq!(
            b.write(op, "c").await.unwrap(),
            found(doc! {"_id": 2, "n": 3})
        );
        let op = find_and(
            doc! {},
            inc(),
            doc! {"sort": {"n": 1}, "returnNewDocument": true},
        );
        assert_eq!(
            b.write(op, "c").await.unwrap(),
            found(doc! {"_id": 3, "n": 11})
        );
        let op = find_and(doc! {}, Change::Delete, doc! {"sort": {"n": 1}});
        assert_eq!(
            b.write(op, "c").await.unwrap(),
            found(doc! {"_id": 1, "n": 2})
        );
        assert_eq!(server.docs("loja", "p").len(), 2);

        let upsert = |id: i32, returned: &str| {
            find_and(
                doc! {"_id": id},
                inc(),
                doc! {"upsert": true, "returnDocument": returned},
            )
        };
        assert_eq!(
            b.write(upsert(8, "before"), "c").await.unwrap(),
            WriteReply::Found(None)
        );
        assert_eq!(
            b.write(upsert(9, "after"), "c").await.unwrap(),
            found(doc! {"_id": 9, "n": 10})
        );
        assert_eq!(server.docs("loja", "p").len(), 4);
    }
}
