//! The tunnels (design §6.4): one shared tunnel per saved connection and
//! destination, reached through a private Unix socket (`socket`), each
//! connection to it forwarded over its own `direct-tcpip` channel
//! (`serve`).
//!
//! - **Tunnel key**: the connection's id, its `ssh` block and the
//!   database's host and port. Editing the connection makes another
//!   tunnel; the old one closes after its last lease.
//! - **Single flight**: concurrent [`Tunnels::lease`] calls for one key
//!   wait for the same establishment, which runs in a task of its own: one
//!   login, each question asked once, the same error for all. When a
//!   caller gives up (its future is dropped) the others keep waiting; when
//!   the last one does, the establishment stops (its question goes away,
//!   nothing is left behind).
//! - **Establishment**: the chain of hops (`hop::chain`), with
//!   progress before each hop; the verified secrets of the last hop go to
//!   the keyring when the connection keeps them there, all the others stay
//!   in memory; a probe channel to the database before the lease is handed
//!   out ([`SshError::ForwardRefused`]); then the socket.
//! - **Life**: a tunnel closes [`IDLE_CLOSE`] after its last lease is
//!   dropped, at once on [`Tunnels::shutdown`], and when an SSH connection
//!   of it ends ([`TunnelLease::lost_reason`] then says why).

#[cfg(any(test, feature = "testing"))]
mod fake;
mod serve;
mod socket;
pub mod socks;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::config::{Overrides, ResolvedHost};
use super::deadline::{Deadline, Elapsed};
use super::hop::chain::{self, PlannedHop};
use super::hop::{blocking, step_limit, timed_out, EstablishCtx, Login, TrustedKeys};
use super::prompt::Prompter;
use super::{HopLabel, SshEnv, SshError};
use crate::config::connections::{ConnectionConfig, ConnectionParams, PasswordMode, SshParams};
use crate::i18n::{tr, Msg};
use crate::secrets::{Secret, Secrets, SshSecretKind};

pub(crate) use socket::remove_ca_leftovers;
pub use socket::socket_root;
use socket::{Listener, TunnelDir};

/// How long a tunnel stays open after its last lease is dropped, so a
/// quick reconnect does not log in again.
pub const IDLE_CLOSE: Duration = Duration::from_secs(60);

/// What a connection attempt is doing, for the tab's status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectStage {
    /// Logging in to this SSH hop.
    Ssh(HopLabel),
    /// Connecting to the database.
    Database,
    /// The tunnel was just established and these (localized) warnings came
    /// with it; sent once per tunnel, to the first connection through it.
    Warnings(Vec<String>),
}

/// What [`Tunnels::lease`] needs from the caller.
pub struct LeaseRequest<'a> {
    /// Stored SSH passwords and passphrases, and where verified ones go.
    pub secrets: &'a Secrets,
    /// Asks the user (host keys, passphrases, passwords, codes).
    pub prompter: Arc<dyn Prompter>,
    /// The limit of each network step when `ssh_config` sets no
    /// `ConnectTimeout` (the app's `connect_timeout`).
    pub timeout: Duration,
    /// Told before each hop's login.
    pub progress: Option<&'a (dyn Fn(ConnectStage) + Send + Sync)>,
}

/// What a tunnel went through, for "Test connection" and the Output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelSummary {
    /// The hops, first to last.
    pub hops: Vec<HopLabel>,
    /// The last hop's host key algorithm (`ssh-ed25519`).
    pub host_key_algorithm: String,
    /// Localized warnings: `ssh_config` lines ignored or only partly
    /// understood (every hop's), and the logins' (agent unavailable, host
    /// key not saved, key files that could not be used).
    pub warnings: Vec<String>,
}

/// A hold on a live tunnel: while any clone of it exists, the tunnel stays
/// open. Clones share one hold.
#[derive(Clone)]
pub struct TunnelLease {
    hold: Arc<Hold>,
}

/// Releases its tunnel when dropped.
struct Hold {
    tunnel: Arc<Shared>,
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.tunnel.release();
    }
}

impl TunnelLease {
    /// A lease on a hold already counted.
    fn counted(tunnel: Arc<Shared>) -> TunnelLease {
        TunnelLease {
            hold: Arc::new(Hold { tunnel }),
        }
    }

    /// The tunnel's socket (`…/t<pid>-<n>/.s.PGSQL.<db_port>`).
    pub fn endpoint(&self) -> &Path {
        &self.hold.tunnel.endpoint
    }

    /// The directory holding the socket (PostgreSQL's `host`).
    pub fn socket_dir(&self) -> &Path {
        &self.hold.tunnel.dir
    }

    /// The warnings of a tunnel just established, to the first caller
    /// only: later leases (a second tab on the same tunnel) get none, so
    /// the user sees them once.
    pub fn take_new_warnings(&self) -> Vec<String> {
        if self
            .hold
            .tunnel
            .warnings_pending
            .swap(false, Ordering::SeqCst)
        {
            self.hold.tunnel.summary.warnings.clone()
        } else {
            Vec::new()
        }
    }

    /// The hops, the host key algorithm and the warnings.
    pub fn summary(&self) -> &TunnelSummary {
        &self.hold.tunnel.summary
    }

    /// Localized: why the tunnel went down, or why the last connection
    /// through it could not be opened (the last hop refused the channel to
    /// the database); `None` while all is well.
    pub fn lost_reason(&self) -> Option<String> {
        self.hold.tunnel.lost.borrow().reason()
    }

    /// [`TunnelLease::lost_reason`] as the error itself: an
    /// [`SshError::Lost`] once the tunnel went down, else what kept the
    /// last connection through it from opening.
    pub fn lost_error(&self) -> Option<SshError> {
        self.hold.tunnel.lost.borrow().error.clone()
    }

    /// [`TunnelLease::lost_reason`], waiting up to `limit` for one: a
    /// connection through the tunnel can see its end a moment before the
    /// tunnel has noticed why.
    pub async fn lost_reason_within(&self, limit: Duration) -> Option<String> {
        let mut rx = self.hold.tunnel.lost.subscribe();
        let found = tokio::time::timeout(limit, rx.wait_for(|l| l.error.is_some())).await;
        match found {
            Ok(Ok(lost)) => lost.reason(),
            // Timed out (or, impossibly, the sender is gone: it lives in
            // the tunnel this lease holds).
            _ => self.lost_reason(),
        }
    }
}

impl fmt::Debug for TunnelLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunnelLease")
            .field("endpoint", &self.endpoint())
            .field("hops", &self.summary().hops)
            .finish_non_exhaustive()
    }
}

/// The tunnels of the app: one per connection key, shared by every
/// session on it. Clones share the tunnels.
#[derive(Clone)]
pub struct Tunnels {
    inner: Arc<Manager>,
}

impl fmt::Debug for Tunnels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tunnels")
            .field("tunnels", &lock(&self.inner.slots).len())
            .finish_non_exhaustive()
    }
}

struct Manager {
    env: SshEnv,
    /// Host keys trusted until the process exits, for every tunnel.
    trusted: TrustedKeys,
    /// How long a tunnel without leases stays open.
    idle: Duration,
    /// Establishing and live tunnels.
    slots: Mutex<Vec<Slot>>,
    /// Tasks of tunnels still cleaning up after leaving `slots`.
    closing: Mutex<Vec<JoinHandle<()>>>,
    /// Set once the leftovers of dead processes were removed (at the first
    /// lease; shared with [`Tunnels::scratch`]).
    leftovers: Arc<tokio::sync::OnceCell<()>>,
}

/// What makes two leases share a tunnel (design §6.4).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TunnelKey {
    conn_id: String,
    ssh: SshParams,
    db_host: String,
    db_port: u16,
}

struct Slot {
    key: TunnelKey,
    /// Tells this slot from a later one of the same key.
    id: u64,
    state: SlotState,
    /// The task that establishes the tunnel, then serves it.
    task: Option<JoinHandle<()>>,
}

enum SlotState {
    /// Being established.
    Flight {
        /// For new waiters to follow the flight.
        view: watch::Receiver<View>,
        /// Callers waiting for it.
        waiters: usize,
    },
    /// Open.
    Live(Arc<Shared>),
}

/// What waiters see of a flight: the hops started so far, then the
/// outcome.
#[derive(Clone, Default)]
struct View {
    stages: Vec<HopLabel>,
    outcome: Option<Result<Arc<Shared>, SshError>>,
}

/// The state of a live tunnel that its leases and its task share.
struct Shared {
    endpoint: PathBuf,
    dir: PathBuf,
    summary: TunnelSummary,
    /// See [`TunnelLease::lost_reason`]; a watch, so a lease can wait
    /// for a reason ([`TunnelLease::lost_reason_within`]).
    lost: watch::Sender<Lost>,
    life: Mutex<Life>,
    /// The summary's warnings were not handed out yet
    /// ([`TunnelLease::take_new_warnings`]).
    warnings_pending: AtomicBool,
    /// Wakes the tunnel's task: a lease came or went, or close was asked.
    changed: Notify,
    /// Becomes `true` when the last hop's connection has ended (any hop
    /// ending ends it too).
    last_ended: watch::Receiver<bool>,
}

/// Why connections through the tunnel fail.
#[derive(Default)]
struct Lost {
    /// What [`TunnelLease::lost_error`] gives: an [`SshError::Lost`] once
    /// the tunnel went down.
    error: Option<SshError>,
    /// The tunnel went down: the reason is final.
    dead: bool,
}

impl Lost {
    /// The text [`TunnelLease::lost_reason`] gives: the bare reason the
    /// tunnel went down, or the localized error that kept a connection
    /// from opening.
    fn reason(&self) -> Option<String> {
        self.error.as_ref().map(|e| match e {
            SshError::Lost { message } => message.clone(),
            e => e.localized(),
        })
    }
}

struct Life {
    leases: usize,
    /// Since when there is no lease.
    idle_since: Instant,
    /// No new lease may come (closing or closed).
    closed: bool,
    /// [`Tunnels::shutdown`] asked it to close now.
    close_now: bool,
}

impl Shared {
    /// A new lease, unless the tunnel is closing or its connection has
    /// already ended (its task has not noticed yet).
    fn acquire(self: &Arc<Shared>) -> Option<TunnelLease> {
        let mut life = lock(&self.life);
        if life.closed || *self.last_ended.borrow() {
            return None;
        }
        life.leases += 1;
        drop(life);
        self.changed.notify_one();
        Some(TunnelLease::counted(self.clone()))
    }

    /// A lease was dropped.
    fn release(&self) {
        let mut life = lock(&self.life);
        life.leases = life.leases.saturating_sub(1);
        if life.leases == 0 {
            life.idle_since = Instant::now();
        }
        drop(life);
        self.changed.notify_one();
    }

    /// The tunnel went down because of `reason`.
    fn set_dead(&self, reason: String) {
        self.lost.send_modify(|lost| {
            lost.error = Some(SshError::Lost { message: reason });
            lost.dead = true;
        });
    }

    /// A connection through the tunnel could not be opened because of `e`
    /// (the tunnel itself is up); kept until one opens again.
    fn set_forward_failed(&self, e: SshError) {
        self.lost.send_if_modified(|lost| {
            let change = !lost.dead;
            if change {
                lost.error = Some(e);
            }
            change
        });
    }

    /// A connection through the tunnel opened: an earlier failure to open
    /// one no longer explains anything.
    fn forward_opened(&self) {
        self.lost.send_if_modified(|lost| {
            let change = !lost.dead && lost.error.is_some();
            if change {
                lost.error = None;
            }
            change
        });
    }
}

/// Everything an establishment needs, owned (it runs in a task of its
/// own).
struct Job {
    ctx: EstablishCtx,
    host: String,
    overrides: Overrides,
    db_host: String,
    db_port: u16,
}

/// A tunnel ready to serve.
pub(super) struct Established {
    logins: Vec<Login>,
    listener: Listener,
    dir: TunnelDir,
    endpoint: PathBuf,
    summary: TunnelSummary,
    /// The last hop's step limit (opening a forwarding channel).
    limit: Duration,
}

/// What the leases of a new tunnel see of it.
struct Ready {
    endpoint: PathBuf,
    dir: PathBuf,
    summary: TunnelSummary,
    last_ended: watch::Receiver<bool>,
}

impl Tunnels {
    /// The tunnels of this process, with the environment `env`. Touches
    /// nothing on disk: the socket directories left by processes that no
    /// longer run are removed by the first [`Tunnels::lease`].
    pub fn new(env: SshEnv) -> Tunnels {
        Tunnels::with_idle(env, IDLE_CLOSE)
    }

    /// Like [`Tunnels::new`], closing tunnels `idle` after their last
    /// lease instead of [`IDLE_CLOSE`] (tests).
    pub fn with_idle(env: SshEnv, idle: Duration) -> Tunnels {
        Tunnels {
            inner: Arc::new(Manager {
                env,
                trusted: TrustedKeys::default(),
                idle,
                slots: Mutex::new(Vec::new()),
                closing: Mutex::new(Vec::new()),
                leftovers: Arc::default(),
            }),
        }
    }

    /// The SSH environment the tunnels resolve `ssh_config` in.
    pub fn env(&self) -> &SshEnv {
        &self.inner.env
    }

    /// Tunnels shared with nobody, with their own run-only host key trust,
    /// for "Test connection": each closes as soon as its last lease is
    /// dropped.
    pub fn scratch(&self) -> Tunnels {
        Tunnels {
            inner: Arc::new(Manager {
                env: self.inner.env.clone(),
                trusted: TrustedKeys::default(),
                idle: Duration::ZERO,
                slots: Mutex::new(Vec::new()),
                closing: Mutex::new(Vec::new()),
                leftovers: self.inner.leftovers.clone(),
            }),
        }
    }

    /// A lease on the tunnel of `cfg`: the live one, the one being
    /// established, or a new one. Dropping the returned future gives up
    /// waiting (see the module docs). `cfg` must be a network connection
    /// with an `ssh` block.
    ///
    /// A shared establishment runs with the prompter, secrets and timeout
    /// of the call that started it: later callers only wait for it (their
    /// `progress` still hears every hop). Callers must therefore pass the
    /// app-wide prompter, not one of their own.
    pub async fn lease(
        &self,
        cfg: &ConnectionConfig,
        req: LeaseRequest<'_>,
    ) -> Result<TunnelLease, SshError> {
        let key = key_of(cfg)?;
        self.remove_leftovers_once().await;
        let waiter = match self.join(key, &req) {
            Joined::Lease(lease) => return Ok(lease),
            Joined::Waiter(waiter) => waiter,
        };
        waiter.wait(req.progress).await
    }

    /// A lease on the tunnel of `cfg` only if it is open now: live, not
    /// closing, and not gone down. Never starts or joins an establishment
    /// and does no I/O, so it never asks anything: for loads that may not
    /// prompt (design §6.2). [`SshError::NotEstablished`] when there is no
    /// such tunnel. `cfg` must be a network connection with an `ssh` block.
    pub fn lease_existing(&self, cfg: &ConnectionConfig) -> Result<TunnelLease, SshError> {
        let key = key_of(cfg)?;
        let slots = lock(&self.inner.slots);
        let live = slots.iter().find_map(|s| match &s.state {
            SlotState::Live(tunnel) if s.key == key => Some(tunnel.clone()),
            _ => None,
        });
        drop(slots);
        live.filter(|t| !t.lost.borrow().dead)
            .and_then(|t| t.acquire())
            .ok_or(SshError::NotEstablished)
    }

    /// The leases held now on the open tunnels of this process (for
    /// diagnostics and tests: a tunnel closes once idle without leases).
    pub fn leases(&self) -> usize {
        let slots = lock(&self.inner.slots);
        slots
            .iter()
            .map(|s| match &s.state {
                SlotState::Live(tunnel) => lock(&tunnel.life).leases,
                SlotState::Flight { .. } => 0,
            })
            .sum()
    }

    /// Removes the socket directories of processes that no longer run, once
    /// per process (blocking file work, and `kill -0` where there is no
    /// `/proc`), before the first tunnel creates its own.
    async fn remove_leftovers_once(&self) {
        let env = self.inner.env.clone();
        self.inner
            .leftovers
            .get_or_init(|| async move {
                let _ = blocking(move || socket::remove_leftovers_of(&env)).await;
            })
            .await;
    }

    /// Closes every tunnel now and stops the establishments; returns once
    /// they are closed (sockets removed, connections ended).
    pub async fn shutdown(&self) {
        let mut tasks: Vec<JoinHandle<()>> = {
            let mut slots = lock(&self.inner.slots);
            slots
                .drain(..)
                .filter_map(|mut slot| {
                    match &slot.state {
                        SlotState::Flight { .. } => {
                            if let Some(task) = &slot.task {
                                task.abort();
                            }
                        }
                        SlotState::Live(tunnel) => {
                            lock(&tunnel.life).close_now = true;
                            tunnel.changed.notify_one();
                        }
                    }
                    slot.task.take()
                })
                .collect()
        };
        tasks.append(&mut lock(&self.inner.closing));
        for task in tasks {
            let _ = task.await;
        }
    }

    /// The live tunnel of `key` (a new lease on it), or a waiter on its
    /// flight (started now when there is none).
    fn join(&self, key: TunnelKey, req: &LeaseRequest<'_>) -> Joined {
        let mut slots = lock(&self.inner.slots);
        if let Some(i) = slots.iter().position(|s| s.key == key) {
            let id = slots[i].id;
            match &mut slots[i].state {
                SlotState::Live(tunnel) => match tunnel.acquire() {
                    Some(lease) => return Joined::Lease(lease),
                    // Closing (or its connection ended): a new one takes
                    // its place now; shutdown still waits for the old
                    // one's cleanup.
                    None => {
                        let old = slots.remove(i);
                        self.inner.closing(old.task);
                    }
                },
                SlotState::Flight { view, waiters } => {
                    *waiters += 1;
                    return Joined::Waiter(Waiter {
                        manager: self.inner.clone(),
                        id,
                        view: view.clone(),
                        done: false,
                    });
                }
            }
        }
        let id = next_id();
        let (tx, view) = watch::channel(View::default());
        let job = Job {
            ctx: EstablishCtx {
                trusted: self.inner.trusted.clone(),
                ..EstablishCtx::new(
                    self.inner.env.clone(),
                    req.secrets.clone(),
                    &key.conn_id,
                    key.ssh.secrets,
                    req.prompter.clone(),
                    req.timeout,
                )
            },
            host: key.ssh.host.clone(),
            overrides: Overrides {
                user: key.ssh.user.clone(),
                port: key.ssh.port,
                identity_file: key.ssh.identity_file.clone(),
            },
            db_host: key.db_host.clone(),
            db_port: key.db_port,
        };
        let task = tokio::spawn(run(Arc::downgrade(&self.inner), id, tx, job));
        slots.push(Slot {
            key,
            id,
            state: SlotState::Flight {
                view: view.clone(),
                waiters: 1,
            },
            task: Some(task),
        });
        Joined::Waiter(Waiter {
            manager: self.inner.clone(),
            id,
            view,
            done: false,
        })
    }
}

enum Joined {
    Lease(TunnelLease),
    Waiter(Waiter),
}

/// A caller waiting for a flight. Dropped before it got the outcome, it
/// leaves the flight (the last one to leave stops it); dropped after a
/// success it did not take, it gives back the lease kept for it.
struct Waiter {
    manager: Arc<Manager>,
    id: u64,
    view: watch::Receiver<View>,
    done: bool,
}

impl Waiter {
    async fn wait(
        mut self,
        progress: Option<&(dyn Fn(ConnectStage) + Send + Sync)>,
    ) -> Result<TunnelLease, SshError> {
        let mut reported = 0;
        loop {
            let (stages, outcome) = {
                let view = self.view.borrow_and_update();
                (
                    view.stages.get(reported..).unwrap_or_default().to_vec(),
                    view.outcome.clone(),
                )
            };
            reported += stages.len();
            if let Some(progress) = progress {
                for hop in stages {
                    progress(ConnectStage::Ssh(hop));
                }
            }
            if let Some(outcome) = outcome {
                self.done = true;
                // A success holds a lease kept for each waiter.
                return outcome.map(TunnelLease::counted);
            }
            if self.view.changed().await.is_err() {
                // The flight was stopped (shutdown).
                self.done = true;
                return Err(SshError::Lost {
                    message: tr(Msg::SshTunnelClosed).to_string(),
                });
            }
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let mut slots = lock(&self.manager.slots);
        // Read under the slots' lock, like the flight's completion writes
        // it: either it is done (and counted this waiter) or it is not.
        let outcome = self.view.borrow().outcome.clone();
        match outcome {
            Some(Ok(tunnel)) => {
                drop(slots);
                tunnel.release();
            }
            Some(Err(_)) => {}
            None => {
                let Some(i) = slots.iter().position(|s| s.id == self.id) else {
                    return;
                };
                if let SlotState::Flight { waiters, .. } = &mut slots[i].state {
                    *waiters -= 1;
                    if *waiters == 0 {
                        // Nobody waits any more: stop it. Dropping its
                        // future drops the question, the connections, the
                        // socket directory and any ProxyCommand.
                        let slot = slots.remove(i);
                        if let Some(task) = &slot.task {
                            task.abort();
                        }
                        drop(slots);
                        self.manager.closing(slot.task);
                    }
                }
            }
        }
    }
}

impl Manager {
    /// Ends flight `id`: a live tunnel taking the place of the flight,
    /// with a lease kept for each waiter, or the error for them all.
    /// `None` when the flight was abandoned meanwhile (or failed).
    fn complete(
        &self,
        id: u64,
        tx: &watch::Sender<View>,
        result: Result<Ready, SshError>,
    ) -> Option<Arc<Shared>> {
        let mut slots = lock(&self.slots);
        let i = slots.iter().position(|s| s.id == id)?;
        let SlotState::Flight { waiters, .. } = slots[i].state else {
            return None;
        };
        match result {
            Ok(ready) => {
                let tunnel = Arc::new(Shared {
                    endpoint: ready.endpoint,
                    dir: ready.dir,
                    summary: ready.summary,
                    last_ended: ready.last_ended,
                    lost: watch::Sender::new(Lost::default()),
                    life: Mutex::new(Life {
                        leases: waiters,
                        idle_since: Instant::now(),
                        closed: false,
                        close_now: false,
                    }),
                    changed: Notify::new(),
                    warnings_pending: AtomicBool::new(true),
                });
                slots[i].state = SlotState::Live(tunnel.clone());
                tx.send_modify(|v| v.outcome = Some(Ok(tunnel.clone())));
                Some(tunnel)
            }
            Err(e) => {
                // The task ends right after; its handle is not needed.
                slots.remove(i);
                tx.send_modify(|v| v.outcome = Some(Err(e)));
                None
            }
        }
    }

    /// Forgets tunnel `id` (it has closed).
    fn remove(&self, id: u64) {
        lock(&self.slots).retain(|s| s.id != id);
    }

    /// Keeps the task of a tunnel that is closing (or a flight that was
    /// stopped) for [`Tunnels::shutdown`] to wait for.
    fn closing(&self, task: Option<JoinHandle<()>>) {
        let mut closing = lock(&self.closing);
        closing.retain(|t| !t.is_finished());
        closing.extend(task);
    }
}

/// The task of one tunnel: establishes it, then serves it. A fake
/// registered by a test for the SSH host (`db::testing::register_fake_ssh`)
/// takes the place of both, before any I/O.
async fn run(manager: Weak<Manager>, id: u64, tx: watch::Sender<View>, job: Job) {
    #[cfg(any(test, feature = "testing"))]
    if let Some((fake, server)) = crate::db::testing::fake_ssh(&job.host) {
        return fake::run(manager, id, tx, job, fake, server).await;
    }
    let result = establish(&job, |hop| {
        tx.send_modify(|v| v.stages.push(hop.clone()));
    })
    .await;
    let Some(m) = manager.upgrade() else {
        // Nobody can lease it any more; dropping it closes it.
        return;
    };
    let idle = m.idle;
    match result {
        Ok(est) => {
            let ready = Ready {
                endpoint: est.endpoint.clone(),
                dir: est.dir.path().to_path_buf(),
                summary: est.summary.clone(),
                last_ended: est.logins.last().map_or_else(
                    // Invariant: a chain has at least one hop.
                    || watch::channel(true).1,
                    Login::ended,
                ),
            };
            let tunnel = m.complete(id, &tx, Ok(ready));
            drop(m);
            if let Some(tunnel) = tunnel {
                let served = serve::Served {
                    manager,
                    id,
                    tunnel,
                    idle,
                    db_host: job.db_host,
                    db_port: job.db_port,
                };
                serve::serve(served, est).await;
            }
        }
        Err(e) => {
            m.complete(id, &tx, Err(e));
        }
    }
}

/// Logs in through every hop, checks the last one reaches the database,
/// and opens the socket. `on_hop` is told before each hop.
async fn establish(job: &Job, on_hop: impl FnMut(&HopLabel)) -> Result<Established, SshError> {
    let env = job.ctx.env.clone();
    let root = blocking(move || socket_root(&env))
        .await
        .map_err(|message| SshError::LocalSocket {
            path: PathBuf::new(),
            message,
        })??;
    let (host, ov, env) = (job.host.clone(), job.overrides.clone(), job.ctx.env.clone());
    let hops = blocking(move || chain::plan(&host, &ov, &env))
        .await
        .map_err(|message| SshError::Config {
            file: job.ctx.env.user_config.clone(),
            line: None,
            message,
        })??;
    let mut warnings = config_warnings(&hops);
    let ctx = &job.ctx;
    let logins = chain::establish(&hops, ctx, on_hop, |_, last, login| {
        keep_secrets(ctx, last, login.take_secrets());
    })
    .await?;
    for login in &logins {
        for w in login.warnings() {
            if !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }
    }
    let labels = chain::labels(&hops);
    let (Some(last), Some(last_hop), Some(last_label)) =
        (logins.last(), hops.last(), labels.last())
    else {
        // Invariant of `chain::plan`: at least the target itself.
        return Err(SshError::Unsupported("an empty chain of hops"));
    };
    probe(
        last,
        &last_hop.host,
        last_label,
        ctx,
        &job.db_host,
        job.db_port,
    )
    .await?;
    let host_key_algorithm = last.host_key_algorithm().to_owned();
    let limit = step_limit(&last_hop.host, ctx);
    let dir = TunnelDir::create(&root)?;
    let (endpoint, listener) = dir.listen(job.db_port)?;
    Ok(Established {
        logins,
        listener,
        dir,
        endpoint,
        limit,
        summary: TunnelSummary {
            hops: labels,
            host_key_algorithm,
            warnings,
        },
    })
}

/// Every hop's `ssh_config` warnings, as `SSH: file:line: message`, each
/// once.
fn config_warnings(hops: &[PlannedHop]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in hops.iter().flat_map(|h| &h.host.warnings) {
        let text = if w.line == 0 {
            format!("SSH: {}: {}", w.file.display(), w.message)
        } else {
            format!("SSH: {}:{}: {}", w.file.display(), w.line, w.message)
        };
        if !out.contains(&text) {
            out.push(text);
        }
    }
    out
}

/// Where the verified secrets of a hop go (design §6.9): the last hop's to
/// the keyring when the connection keeps its secrets there; the others,
/// and every one of an `ask` connection or whose owner cannot be written,
/// to memory only; none with `secrets = none`. The keyring write runs in
/// the background (the secret is in memory at once).
fn keep_secrets(ctx: &EstablishCtx, last: bool, secrets: Vec<(SshSecretKind, String, Secret)>) {
    for (kind, owner, secret) in secrets {
        match ctx.mode {
            PasswordMode::None => {}
            PasswordMode::Keyring if last && !owner.contains('\n') => {
                let write = ctx.secrets.ssh_store_at(
                    &ctx.conn_id,
                    kind,
                    &owner,
                    secret,
                    Some(ctx.generation),
                );
                tokio::spawn(async move {
                    // A failure switches the keyring off; the secret stays
                    // in memory.
                    let _ = write.await;
                });
            }
            PasswordMode::Keyring | PasswordMode::Ask => {
                if ctx.secrets.generation(&ctx.conn_id) != ctx.generation {
                    continue;
                }
                ctx.secrets.ssh_remember(&ctx.conn_id, kind, &owner, secret);
            }
        }
    }
}

/// Opens and closes a channel from the last hop to the database, so "the
/// bastion cannot reach the database" is a clear error now, not a vague
/// one from the driver later.
async fn probe(
    last: &Login,
    r: &ResolvedHost,
    hop: &HopLabel,
    ctx: &EstablishCtx,
    db_host: &str,
    db_port: u16,
) -> Result<(), SshError> {
    let limit = step_limit(r, ctx);
    match Deadline::new(limit)
        .run(last.open_direct(db_host, db_port))
        .await
    {
        Ok(Ok(channel)) => {
            let _ = channel.close().await;
            Ok(())
        }
        Ok(Err(russh::Error::ChannelOpenFailure(failure))) => Err(SshError::ForwardRefused {
            db_host: db_host.to_owned(),
            db_port,
            reason: failure.description().to_owned(),
        }),
        Ok(Err(e)) => Err(SshError::Connect {
            hop: hop.clone(),
            message: e.to_string(),
        }),
        Err(Elapsed) => Err(timed_out(hop, limit)),
    }
}

/// The tunnel key of `cfg`.
fn key_of(cfg: &ConnectionConfig) -> Result<TunnelKey, SshError> {
    match &cfg.params {
        ConnectionParams::Network {
            host,
            port,
            ssh: Some(ssh),
            ..
        } => Ok(TunnelKey {
            conn_id: cfg.id.clone(),
            ssh: ssh.clone(),
            db_host: host.clone(),
            db_port: *port,
        }),
        _ => Err(SshError::Unsupported("a connection without an SSH tunnel")),
    }
}

/// A lease on a tunnel that is only its paths (`dir/.s.PGSQL.<db_port>`):
/// nothing listens there. For the drivers' option tests.
#[cfg(test)]
pub(crate) fn paths_only_lease(dir: &Path, db_port: u16) -> TunnelLease {
    let tunnel = Arc::new(Shared {
        endpoint: dir.join(format!(".s.PGSQL.{db_port}")),
        dir: dir.to_path_buf(),
        summary: TunnelSummary {
            hops: Vec::new(),
            host_key_algorithm: String::new(),
            warnings: Vec::new(),
        },
        lost: watch::Sender::new(Lost::default()),
        life: Mutex::new(Life {
            leases: 1,
            idle_since: Instant::now(),
            closed: false,
            close_now: false,
        }),
        changed: Notify::new(),
        warnings_pending: AtomicBool::new(true),
        last_ended: watch::channel(false).1,
    });
    TunnelLease::counted(tunnel)
}

#[cfg(test)]
impl TunnelLease {
    /// Marks the tunnel as gone for `reason` (tests).
    pub(crate) fn kill_for_tests(&self, reason: &str) {
        self.hold.tunnel.set_dead(reason.to_owned());
    }

    /// Marks the last connection through the tunnel as not opened because
    /// of `e` (tests).
    pub(crate) fn forward_failed_for_tests(&self, e: SshError) {
        self.hold.tunnel.set_forward_failed(e);
    }
}

/// A process-wide number for flights.
fn next_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A connection through the fake SSH server `host`.
    fn fake_tunneled(host: &str) -> ConnectionConfig {
        use crate::config::connections::{PasswordMode, TlsMode, TxDefault};
        use crate::db::types::DriverKind;
        ConnectionConfig {
            id: host.into(),
            name: host.into(),
            group: None,
            kind: DriverKind::Postgres,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: "fake://db".into(),
                port: 5432,
                user: "u".into(),
                database: None,
                password: PasswordMode::None,
                tls: TlsMode::Prefer,
                tls_ca: None,
                ssh: Some(SshParams {
                    host: host.into(),
                    user: Some("dbtui".into()),
                    port: Some(2222),
                    identity_file: None,
                    secrets: PasswordMode::Ask,
                }),
                docker: None,
                mongo: None,
            },
        }
    }

    #[tokio::test]
    async fn new_touches_no_disk() {
        use crate::db::testing::{register_fake_ssh, FakeSsh};
        use crate::secrets::{MemorySecretStore, Secrets};
        use crate::ssh::prompt::DenyPrompter;
        let d = socket::tests::short_tempdir();
        let env = SshEnv::isolated(d.path());
        std::fs::create_dir(env.runtime_dir.as_ref().unwrap()).unwrap();
        let root = env.runtime_dir.as_ref().unwrap().join("databasetui");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let dead = root.join(format!("t{}-1", socket::tests::dead_pid()));
        std::fs::create_dir(&dead).unwrap();
        let listing = || {
            let mut names: Vec<_> = std::fs::read_dir(d.path())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            names.sort();
            names
        };
        let before = listing();

        let tunnels = Tunnels::with_idle(env, Duration::from_secs(60));
        assert!(dead.exists(), "left alone until the first lease");
        assert_eq!(listing(), before);

        register_fake_ssh("fake-ssh://new-touches-no-disk", FakeSsh::default());
        let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
        let req = LeaseRequest {
            secrets: &secrets,
            prompter: Arc::new(DenyPrompter),
            timeout: Duration::from_secs(10),
            progress: None,
        };
        let cfg = fake_tunneled("fake-ssh://new-touches-no-disk");
        let lease = tunnels.lease(&cfg, req).await.expect("fake tunnel");
        assert!(!dead.exists(), "the first lease removes the leftovers");
        drop(lease);
        tunnels.shutdown().await;
    }

    fn shared(last_ended: watch::Receiver<bool>) -> Arc<Shared> {
        Arc::new(Shared {
            endpoint: PathBuf::from("/nowhere/.s.PGSQL.5432"),
            dir: PathBuf::from("/nowhere"),
            summary: TunnelSummary {
                hops: Vec::new(),
                host_key_algorithm: String::new(),
                warnings: Vec::new(),
            },
            lost: watch::Sender::new(Lost::default()),
            life: Mutex::new(Life {
                leases: 0,
                idle_since: Instant::now(),
                closed: false,
                close_now: false,
            }),
            changed: Notify::new(),
            warnings_pending: AtomicBool::new(true),
            last_ended,
        })
    }

    #[tokio::test]
    async fn a_tunnel_whose_connection_ended_gives_no_lease() {
        let (ended, rx) = watch::channel(false);
        let tunnel = shared(rx);
        let lease = tunnel.acquire().expect("live");
        assert_eq!(lock(&tunnel.life).leases, 1);
        drop(lease);
        assert_eq!(lock(&tunnel.life).leases, 0);
        // Its task has not noticed yet (not closed), but the connection is
        // gone.
        ended.send_replace(true);
        assert!(tunnel.acquire().is_none());
        assert_eq!(lock(&tunnel.life).leases, 0);
    }

    #[tokio::test]
    async fn forward_failures_clear_but_a_death_stays() {
        let (_ended, rx) = watch::channel(false);
        let tunnel = shared(rx);
        let lease = tunnel.acquire().unwrap();
        let refused = SshError::ForwardRefused {
            db_host: "db".into(),
            db_port: 5432,
            reason: "refused".into(),
        };
        tunnel.set_forward_failed(refused.clone());
        assert_eq!(lease.lost_reason(), Some(refused.localized()));
        assert_eq!(lease.lost_error(), Some(refused.clone()));
        tunnel.forward_opened();
        assert_eq!(lease.lost_reason(), None);
        assert_eq!(lease.lost_error(), None);
        tunnel.set_dead("gone".into());
        tunnel.set_forward_failed(refused);
        tunnel.forward_opened();
        assert_eq!(lease.lost_reason().as_deref(), Some("gone"));
        assert_eq!(
            lease.lost_error(),
            Some(SshError::Lost {
                message: "gone".into()
            })
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_lease_waits_a_moment_for_the_reason() {
        let (_ended, rx) = watch::channel(false);
        let tunnel = shared(rx);
        let lease = tunnel.acquire().unwrap();
        let limit = Duration::from_millis(300);
        let started = Instant::now();
        assert_eq!(lease.lost_reason_within(limit).await, None);
        assert!(started.elapsed() >= limit);
        let dying = tunnel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            dying.set_dead("gone".into());
        });
        let started = Instant::now();
        assert_eq!(
            lease.lost_reason_within(limit).await.as_deref(),
            Some("gone")
        );
        assert!(started.elapsed() < limit);
        // Known already: no wait.
        assert_eq!(
            lease.lost_reason_within(Duration::ZERO).await.as_deref(),
            Some("gone")
        );
    }

    #[tokio::test]
    async fn lease_existing_needs_ready_tunnel() {
        use crate::db::testing::{register_fake_ssh, FakeSsh};
        use crate::secrets::{MemorySecretStore, Secrets};
        use crate::ssh::prompt::DenyPrompter;
        let d = socket::tests::short_tempdir();
        let tunnels = Tunnels::with_idle(SshEnv::isolated(d.path()), Duration::from_secs(60));
        let host = "fake-ssh://lease-existing-needs-ready-tunnel";
        let hold = Arc::new(Notify::new());
        let server = register_fake_ssh(
            host,
            FakeSsh {
                hold: Some(hold.clone()),
                ..FakeSsh::default()
            },
        );
        let cfg = fake_tunneled(host);
        // Nothing open: refused, and nothing is started.
        assert_eq!(
            tunnels.lease_existing(&cfg).err(),
            Some(SshError::NotEstablished)
        );
        assert_eq!(server.establishments(), 0);

        // Being established: still refused (it would wait for questions).
        let secrets = Secrets::new(Arc::new(MemorySecretStore::new()));
        let flight = {
            let tunnels = tunnels.clone();
            let cfg = cfg.clone();
            tokio::spawn(async move {
                let req = LeaseRequest {
                    secrets: &secrets,
                    prompter: Arc::new(DenyPrompter),
                    timeout: Duration::from_secs(10),
                    progress: None,
                };
                tunnels.lease(&cfg, req).await
            })
        };
        while server.establishments() == 0 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            tunnels.lease_existing(&cfg).err(),
            Some(SshError::NotEstablished)
        );
        hold.notify_one();
        let first = flight.await.unwrap().expect("fake tunnel");

        // Live: a lease on the same tunnel, without another login.
        let second = tunnels.lease_existing(&cfg).expect("live tunnel");
        assert_eq!(second.endpoint(), first.endpoint());
        assert_eq!(server.establishments(), 1);
        drop(second);

        // Gone down: refused.
        first.hold.tunnel.set_dead("gone".into());
        assert_eq!(
            tunnels.lease_existing(&cfg).err(),
            Some(SshError::NotEstablished)
        );
        // Another connection's tunnel never serves this one.
        let mut other = cfg.clone();
        other.id = "other".into();
        assert_eq!(
            tunnels.lease_existing(&other).err(),
            Some(SshError::NotEstablished)
        );
        drop(first);
        tunnels.shutdown().await;
    }

    #[test]
    fn idle_close_is_sixty_seconds() {
        assert_eq!(IDLE_CLOSE, Duration::from_secs(60));
    }
}
