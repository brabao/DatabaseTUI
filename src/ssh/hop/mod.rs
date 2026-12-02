//! The login to one SSH server (one hop): the transport (TCP, a channel of
//! the hop before it, or a `ProxyCommand`), the handshake with the host key
//! check (design §6.7) and the authentication ([`super::auth`]); and the
//! chain of hops `ProxyJump` and `ProxyCommand` make (`chain`, design
//! §6.5).

mod abandon;
pub(crate) mod chain;
mod proxy_command;

use std::borrow::Cow;
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use russh::client;
use russh::keys::{Algorithm, PublicKey, PublicKeyOrCertificate};
use russh::{Channel, ChannelStream, Disconnect, Preferred};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::watch;

use abandon::{Cut, Handshake};
use proxy_command::ProxyCommand;

use super::auth::{self, AuthCtx};
use super::config::{ResolvedHost, StrictMode};
use super::deadline::{Deadline, Elapsed};
use super::known_hosts::{self, HostKeyStatus};
use super::prompt::{PromptAnswer, PromptRequest, Prompter};
use super::{HopLabel, HostKeyChange, Method, SshEnv, SshError};
use crate::config::connections::PasswordMode;
use crate::i18n::{tr, trf, Msg};
use crate::secrets::{Secret, Secrets, SshSecretKind};

/// Host keys trusted until the process exits: keys the user trusted (or
/// `accept-new` took) that could not be written to `known_hosts`. Clones
/// share the list.
#[derive(Debug, Clone, Default)]
pub struct TrustedKeys {
    keys: Arc<Mutex<Vec<(String, PublicKey)>>>,
}

impl TrustedKeys {
    fn contains(&self, name: &str, key: &PublicKey) -> bool {
        self.lock()
            .iter()
            .any(|(n, k)| n == name && k.key_data() == key.key_data())
    }

    fn add(&self, name: &str, key: &PublicKey) {
        if !self.contains(name, key) {
            self.lock().push((name.to_owned(), key.clone()));
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(String, PublicKey)>> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What logging in to a hop needs besides the hop's config.
#[derive(Clone)]
pub struct EstablishCtx {
    /// The process environment (the agent socket among it).
    pub env: SshEnv,
    /// Where stored passwords and passphrases come from, and where a
    /// passphrase that decrypts a key is kept at once (in memory).
    pub secrets: Secrets,
    /// The connection the secrets belong to.
    pub conn_id: String,
    /// How the connection keeps SSH secrets (`keyring`, `ask` or `none`).
    pub mode: PasswordMode,
    /// Asks the user (host keys, passphrases, passwords and
    /// keyboard-interactive rounds).
    pub prompter: Arc<dyn Prompter>,
    /// The limit of each network step when the config sets no
    /// `ConnectTimeout` (the app's `connect_timeout`).
    pub timeout: Duration,
    /// Host keys trusted for this run only.
    pub trusted: TrustedKeys,
    /// The connection's secrets generation when the login started: secrets
    /// obtained after a forget (an edit to `secrets = none`, say) are
    /// dropped, never stored.
    pub generation: u64,
}

impl EstablishCtx {
    /// A context with no host keys trusted for this run yet.
    pub fn new(
        env: SshEnv,
        secrets: Secrets,
        conn_id: &str,
        mode: PasswordMode,
        prompter: Arc<dyn Prompter>,
        timeout: Duration,
    ) -> EstablishCtx {
        EstablishCtx {
            generation: secrets.generation(conn_id),
            env,
            secrets,
            conn_id: conn_id.to_owned(),
            mode,
            prompter,
            timeout,
            trusted: TrustedKeys::default(),
        }
    }
}

/// A logged-in connection to one SSH server. Dropping it closes the
/// connection.
pub struct Login {
    conn: HopConn,
    method: Option<Method>,
    to_store: Vec<(SshSecretKind, String, Secret)>,
    warnings: Vec<String>,
    host_key_algorithm: String,
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Login")
            .field("method", &self.method)
            .field("secrets", &self.to_store.len())
            .field("warnings", &self.warnings)
            .field("host_key_algorithm", &self.host_key_algorithm)
            .finish_non_exhaustive()
    }
}

impl Login {
    /// The method that let the user in; `None` when the server asked for
    /// none.
    pub fn method(&self) -> Option<&Method> {
        self.method.as_ref()
    }

    /// The algorithm of the server's host key (`ssh-ed25519`).
    pub fn host_key_algorithm(&self) -> &str {
        &self.host_key_algorithm
    }

    /// Localized warnings (agent unavailable, host key not saved, key
    /// files that could not be used).
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The secrets that worked and have to be stored (`kind`, owner,
    /// secret): typed by the user, or so far only in memory; a secret that
    /// worked as the keyring holds it is not among them, and one-time codes
    /// never are. Taken once.
    pub fn take_secrets(&mut self) -> Vec<(SshSecretKind, String, Secret)> {
        std::mem::take(&mut self.to_store)
    }

    /// Whether the server closed the connection.
    pub fn is_closed(&self) -> bool {
        self.conn.handle.is_closed()
    }

    /// Opens a `direct-tcpip` channel from this hop to `host:port`.
    pub(crate) async fn open_direct(
        &self,
        host: &str,
        port: u16,
    ) -> Result<Channel<client::Msg>, russh::Error> {
        self.conn
            .handle
            .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
            .await
    }

    /// Says goodbye to the server; the connection ends once nothing uses
    /// it any more.
    pub(crate) async fn disconnect(&self) {
        let _ = self
            .conn
            .handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await;
    }

    /// Becomes `true` when the connection has ended.
    pub(crate) fn ended(&self) -> watch::Receiver<bool> {
        self.conn.state.closed.subscribe()
    }

    /// Why the connection ended, localized, when it ended on its own (the
    /// server closed it, keepalives went unanswered, the transport broke).
    pub(crate) fn end_reason(&self) -> Option<String> {
        self.conn.state.lock().ended.clone()
    }
}

/// Connects straight over TCP to the host `r` describes and logs in:
/// host key check, then authentication. `r.proxy` is not followed (the
/// tunnel follows it, `chain`). Each network step gets `r`'s
/// `ConnectTimeout` (else `ctx.timeout`); time spent waiting for the user
/// does not count. An agent that cannot be reached is a warning.
pub async fn login(r: &ResolvedHost, ctx: &EstablishCtx) -> Result<Login, SshError> {
    login_over(Transport::Tcp, r, &label(r, None), ctx).await
}

/// The label of the hop `r` describes, with the first hop in front of it.
pub(crate) fn label(r: &ResolvedHost, via: Option<String>) -> HopLabel {
    HopLabel {
        user: r.user.clone(),
        host: r.hostname.clone(),
        port: r.port,
        via,
    }
}

/// Logs in to the hop `r` describes over `transport`: agent, handshake
/// with the host key check, then authentication. The one login step of
/// every hop, alone ([`login`]) or in a chain (`chain::establish`).
pub(crate) async fn login_over(
    transport: Transport,
    r: &ResolvedHost,
    hop: &HopLabel,
    ctx: &EstablishCtx,
) -> Result<Login, SshError> {
    let hop = hop.clone();
    let limit = step_limit(r, ctx);
    let mut warnings = Vec::new();
    let mut agent = match auth::connect_agent(r, &ctx.env, limit).await {
        Ok(agent) => agent,
        Err(e) => {
            warnings.push(e.localized());
            None
        }
    };
    let mut conn = connect_hop(transport, r, &hop, ctx).await?;
    let deadline = Deadline::new(limit);
    let mut actx = AuthCtx {
        secrets: &ctx.secrets,
        conn_id: &ctx.conn_id,
        mode: ctx.mode,
        prompter: ctx.prompter.as_ref(),
        deadline: &deadline,
        agent: agent.as_mut(),
    };
    let outcome = auth::authenticate(&mut conn, &hop, r, &mut actx).await?;
    warnings.extend(conn.state.take_warnings());
    warnings.extend(outcome.warnings);
    Ok(Login {
        host_key_algorithm: conn.state.host_key_algorithm(),
        conn,
        method: outcome.method,
        to_store: outcome.to_store,
        warnings,
    })
}

/// How the SSH connection of a hop is carried.
pub(crate) enum Transport {
    /// A TCP connection to the hop's host and port.
    Tcp,
    /// A `direct-tcpip` channel the hop before this one opened to it
    /// (`ProxyJump`).
    Stream(ChannelStream<client::Msg>),
    /// The stdin and stdout of this command, run with `sh -c`
    /// (`ProxyCommand`, tokens already expanded).
    Command(String),
}

/// A byte stream an SSH session can run over.
trait Duplex: AsyncRead + AsyncWrite + Unpin + Send + 'static {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Duplex for T {}

/// A hop's SSH connection, before or after authentication.
pub(crate) struct HopConn {
    /// The `russh` session.
    pub(crate) handle: client::Handle<HopHandler>,
    /// What the session's handler learned.
    pub(crate) state: Arc<HopState>,
    /// The `ProxyCommand` carrying the connection, killed when the
    /// connection is dropped.
    _proxy: Option<ProxyCommand>,
}

/// What a [`HopHandler`] records while the session runs (it lives in
/// `russh`'s session task).
pub(crate) struct HopState {
    inner: Mutex<Shared>,
    /// Becomes `true` when the session has ended (its handler is dropped
    /// with it).
    closed: watch::Sender<bool>,
}

impl Default for HopState {
    fn default() -> HopState {
        HopState {
            inner: Mutex::default(),
            closed: watch::Sender::new(false),
        }
    }
}

#[derive(Default)]
struct Shared {
    warnings: Vec<String>,
    host_key_algorithm: String,
    /// The user was asked about the host key.
    prompted: bool,
    /// The server's message when it closed the connection.
    disconnect: Option<String>,
    /// Why the session ended, localized, once it has.
    ended: Option<String>,
}

impl HopState {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The warnings so far, taken.
    pub(crate) fn take_warnings(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().warnings)
    }

    /// The accepted host key's algorithm.
    pub(crate) fn host_key_algorithm(&self) -> String {
        self.lock().host_key_algorithm.clone()
    }

    /// The server's message when it closed the connection, if it sent one.
    pub(crate) fn disconnect_reason(&self) -> Option<String> {
        self.lock().disconnect.clone()
    }
}

/// Why the handshake stopped: `russh`'s own error, or ours from the host
/// key check.
#[derive(Debug)]
pub(crate) enum HopError {
    Russh(russh::Error),
    Ssh(SshError),
}

impl From<russh::Error> for HopError {
    fn from(e: russh::Error) -> HopError {
        HopError::Russh(e)
    }
}

/// The `russh` handler of one hop: checks the host key against
/// `known_hosts` (asking the user when allowed) and records what the
/// session reports.
pub(crate) struct HopHandler {
    hop: HopLabel,
    /// The name the host key is filed under.
    name: String,
    /// The user's then the system's `known_hosts` files.
    files: Vec<PathBuf>,
    /// Where a new host key is written (the first user file).
    save_to: Option<PathBuf>,
    strict: StrictMode,
    hashed: bool,
    prompter: Arc<dyn Prompter>,
    deadline: Deadline,
    trusted: TrustedKeys,
    state: Arc<HopState>,
    /// Whether the caller abandoned the handshake (`abandon`).
    abandon: watch::Receiver<Option<bool>>,
}

impl client::Handler for HopHandler {
    type Error = HopError;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, HopError> {
        // Host certificates are never negotiated (empty
        // `host_key_certificates`); should one come anyway, its key is
        // checked like a plain one.
        let key = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(cert) => {
                PublicKey::new(cert.public_key().clone(), "")
            }
        };
        // A caller that went away takes its question with it.
        tokio::select! {
            verified = self.verify(&key) => verified.map_err(HopError::Ssh)?,
            () = abandon::abandoned(self.abandon.clone()) => {
                return Err(HopError::Ssh(SshError::HostKeyRejected {
                    hop: self.hop.clone(),
                }))
            }
        }
        self.state.lock().host_key_algorithm = key.algorithm().as_str().to_owned();
        Ok(true)
    }

    async fn disconnected(
        &mut self,
        reason: client::DisconnectReason<HopError>,
    ) -> Result<(), HopError> {
        match reason {
            client::DisconnectReason::ReceivedDisconnect(info) => {
                let mut shared = self.state.lock();
                shared.ended = Some(trf(Msg::SshClosedByServer, &[("msg", &info.message)]));
                shared.disconnect = Some(info.message);
                Ok(())
            }
            client::DisconnectReason::Error(e) => {
                let reason = match &e {
                    HopError::Russh(russh::Error::KeepaliveTimeout) => {
                        tr(Msg::SshKeepaliveTimeout).to_string()
                    }
                    HopError::Russh(e) => trf(Msg::SshConnectionClosed, &[("msg", e)]),
                    HopError::Ssh(e) => e.localized(),
                };
                self.state.lock().ended = Some(reason);
                Err(e)
            }
        }
    }
}

impl Drop for HopHandler {
    /// The handler lives in `russh`'s session task: it is dropped when the
    /// session ends, however it ends.
    fn drop(&mut self) {
        self.state.closed.send_replace(true);
    }
}

impl HopHandler {
    /// Design §6.7: trusted goes on, changed and revoked are errors, and
    /// an unknown key follows `StrictHostKeyChecking`.
    async fn verify(&self, key: &PublicKey) -> Result<(), SshError> {
        let fingerprint = known_hosts::fingerprint(key);
        let (files, name, k) = (self.files.clone(), self.name.clone(), key.clone());
        let status = blocking(move || known_hosts::check(&files, &name, &k))
            .await
            .map_err(|message| SshError::Connect {
                hop: self.hop.clone(),
                message,
            })?;
        match status {
            HostKeyStatus::Trusted => Ok(()),
            HostKeyStatus::Revoked { .. } => Err(SshError::HostKeyRevoked {
                hop: self.hop.clone(),
                fingerprint,
            }),
            HostKeyStatus::Changed { file, line, known } => Err(SshError::HostKeyChanged {
                hop: self.hop.clone(),
                change: Box::new(HostKeyChange {
                    file,
                    line,
                    fingerprint,
                    known,
                }),
            }),
            HostKeyStatus::Unknown if self.trusted.contains(&self.name, key) => Ok(()),
            HostKeyStatus::Unknown => match self.strict {
                StrictMode::Yes => Err(SshError::HostKeyUnknown {
                    hop: self.hop.clone(),
                    fingerprint,
                }),
                StrictMode::AcceptNew => {
                    self.save(key).await;
                    Ok(())
                }
                StrictMode::Ask => {
                    let req = PromptRequest::HostKey {
                        hop: self.hop.clone(),
                        host_key_name: self.name.clone(),
                        algorithm: key.algorithm().as_str().to_owned(),
                        fingerprint_sha256: fingerprint,
                        save_to: self.save_to.clone().unwrap_or_default(),
                    };
                    self.state.lock().prompted = true;
                    let answer = {
                        let _asking = self.deadline.pause();
                        self.prompter.ask(req).await
                    };
                    match answer {
                        PromptAnswer::Trust => {
                            self.save(key).await;
                            Ok(())
                        }
                        _ => Err(SshError::HostKeyRejected {
                            hop: self.hop.clone(),
                        }),
                    }
                }
            },
        }
    }

    /// Writes the trusted key to `known_hosts`; when that fails, the key is
    /// trusted for this run only and a warning says why.
    async fn save(&self, key: &PublicKey) {
        let written = match &self.save_to {
            Some(file) => {
                let (file, name, key, hashed) =
                    (file.clone(), self.name.clone(), key.clone(), self.hashed);
                blocking(move || known_hosts::append(&file, &name, &key, hashed))
                    .await
                    .unwrap_or_else(|message| Err(io::Error::other(message)))
            }
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "UserKnownHostsFile none",
            )),
        };
        if let Err(e) = written {
            self.trusted.add(&self.name, key);
            let file = match &self.save_to {
                Some(file) => file.display().to_string(),
                None => "UserKnownHostsFile".to_owned(),
            };
            let text = trf(Msg::SshHostKeyNotSaved, &[("file", &file), ("msg", &e)]);
            self.state.lock().warnings.push(warning(&self.hop, &text));
        }
    }
}

/// Opens the hop's SSH connection over `transport` and checks its host
/// key. The connection is not authenticated yet ([`auth::authenticate`]).
pub(crate) async fn connect_hop(
    transport: Transport,
    r: &ResolvedHost,
    hop: &HopLabel,
    ctx: &EstablishCtx,
) -> Result<HopConn, SshError> {
    let limit = step_limit(r, ctx);
    let (stream, mut proxy): (Box<dyn Duplex>, Option<ProxyCommand>) = match transport {
        Transport::Tcp => (Box::new(tcp(r, hop, limit).await?), None),
        Transport::Stream(stream) => (Box::new(stream), None),
        Transport::Command(command) => {
            let (process, stream) = ProxyCommand::spawn(&command, hop)?;
            (Box::new(stream), Some(process))
        }
    };
    let name = known_hosts::lookup_name(r);
    let files: Vec<PathBuf> = r
        .user_known_hosts
        .iter()
        .chain(&r.global_known_hosts)
        .cloned()
        .collect();
    let known = {
        let (files, name) = (files.clone(), name.clone());
        // Without the list the handshake only loses its preference.
        blocking(move || known_hosts::known_algorithms(&files, &name))
            .await
            .unwrap_or_default()
    };
    let deadline = Deadline::new(limit);
    let state = Arc::new(HopState::default());
    let (handshake, abandon) = Handshake::start();
    let stream = Cut::new(stream, abandon.clone());
    let handler = HopHandler {
        hop: hop.clone(),
        name,
        files,
        save_to: r.user_known_hosts.first().cloned(),
        strict: r.strict,
        hashed: r.hash_known_hosts,
        prompter: ctx.prompter.clone(),
        deadline: deadline.clone(),
        trusted: ctx.trusted.clone(),
        state: state.clone(),
        abandon,
    };
    let config = Arc::new(client_config(r, &known));
    let result = deadline
        .run(client::connect_stream(config, stream, handler))
        .await;
    // A `ProxyCommand` that failed explains a broken transport better
    // than the broken pipe the handshake saw. Only then: our own errors
    // (a changed host key, a declined one, a server that gave up while the
    // user was asked) always win, and a command ending once its stdin
    // closed is their consequence, not their cause.
    let transport_broke = matches!(&result, Ok(Err(HopError::Russh(_))) if !state.lock().prompted);
    if transport_broke {
        if let Some(e) = match proxy.as_mut() {
            Some(p) => p.exit_error(hop).await,
            None => None,
        } {
            return Err(e);
        }
    }
    match result {
        Ok(Ok(handle)) => {
            handshake.finished();
            Ok(HopConn {
                handle,
                state,
                _proxy: proxy,
            })
        }
        Ok(Err(HopError::Ssh(e))) => Err(e),
        Ok(Err(HopError::Russh(_))) if state.lock().prompted => {
            Err(SshError::ServerGaveUp { hop: hop.clone() })
        }
        Ok(Err(HopError::Russh(e))) => Err(SshError::Connect {
            hop: hop.clone(),
            message: e.to_string(),
        }),
        Err(Elapsed) => Err(timed_out(hop, limit)),
    }
}

/// The `russh` client settings of a hop: the host key algorithms
/// `known_hosts` already has for it first (as OpenSSH), no host
/// certificates, and the config's keepalives. No inactivity timeout: a
/// question may hold the login for a while; keepalives and the step
/// limits bound the waits instead.
fn client_config(r: &ResolvedHost, known: &[Algorithm]) -> client::Config {
    let mut preferred = Preferred::default();
    preferred.key = Cow::Owned(preferred_keys(known, &preferred.key));
    preferred.host_key_certificates = Cow::Borrowed(&[]);
    client::Config {
        preferred,
        inactivity_timeout: None,
        keepalive_interval: (!r.alive_interval.is_zero()).then_some(r.alive_interval),
        keepalive_max: r.alive_count as usize,
        nodelay: true,
        ..Default::default()
    }
}

/// `defaults` with the algorithms of `known` moved to the front, in
/// `known`'s order (RSA keys bring every RSA signature algorithm).
fn preferred_keys(known: &[Algorithm], defaults: &[Algorithm]) -> Vec<Algorithm> {
    let rsa = |a: &Algorithm| matches!(a, Algorithm::Rsa { .. });
    let mut keys: Vec<Algorithm> = Vec::new();
    for k in known {
        for d in defaults {
            if (d == k || (rsa(d) && rsa(k))) && !keys.contains(d) {
                keys.push(d.clone());
            }
        }
    }
    for d in defaults {
        if !keys.contains(d) {
            keys.push(d.clone());
        }
    }
    keys
}

/// Resolves the hop's host name and connects to the first address that
/// answers, within `limit`.
async fn tcp(r: &ResolvedHost, hop: &HopLabel, limit: Duration) -> Result<TcpStream, SshError> {
    let deadline = Deadline::new(limit);
    let addrs: Vec<SocketAddr> = match deadline
        .run(tokio::net::lookup_host((r.hostname.as_str(), r.port)))
        .await
    {
        Err(Elapsed) => return Err(timed_out(hop, limit)),
        Ok(Err(e)) => {
            return Err(SshError::Resolve {
                hop: hop.clone(),
                message: e.to_string(),
            })
        }
        Ok(Ok(addrs)) => addrs.collect(),
    };
    let mut last = None;
    for addr in addrs {
        match deadline.run(TcpStream::connect(addr)).await {
            Err(Elapsed) => return Err(timed_out(hop, limit)),
            Ok(Ok(stream)) => {
                // Small packets (keystrokes, queries) should not wait.
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Ok(Err(e)) => last = Some(e),
        }
    }
    Err(match last {
        Some(e) => SshError::Connect {
            hop: hop.clone(),
            message: e.to_string(),
        },
        None => SshError::Resolve {
            hop: hop.clone(),
            message: "no address".to_owned(),
        },
    })
}

/// The limit of each network step of the hop.
pub(crate) fn step_limit(r: &ResolvedHost, ctx: &EstablishCtx) -> Duration {
    r.connect_timeout.unwrap_or(ctx.timeout)
}

/// A network step of `hop` that did not finish within `limit`.
pub(crate) fn timed_out(hop: &HopLabel, limit: Duration) -> SshError {
    SshError::Connect {
        hop: hop.clone(),
        message: trf(Msg::SshTimedOut, &[("secs", &limit.as_secs_f32())]),
    }
}

/// A warning about `hop`, as the Output shows it.
pub(crate) fn warning(hop: &HopLabel, text: &str) -> String {
    format!("SSH {hop}: {text}")
}

/// Runs blocking file work off the async threads; a panic becomes its
/// message.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::{EcdsaCurve, HashAlg};

    #[test]
    fn known_algorithms_go_first() {
        let defaults = Preferred::default().key.to_vec();
        let p256 = Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        };
        let keys = preferred_keys(std::slice::from_ref(&p256), &defaults);
        assert_eq!(keys[0], p256);
        assert_eq!(keys.len(), defaults.len());
        assert_eq!(keys[1], Algorithm::Ed25519);

        let keys = preferred_keys(&[Algorithm::Rsa { hash: None }], &defaults);
        assert_eq!(
            keys[..3],
            [
                Algorithm::Rsa {
                    hash: Some(HashAlg::Sha512)
                },
                Algorithm::Rsa {
                    hash: Some(HashAlg::Sha256)
                },
                Algorithm::Rsa { hash: None },
            ]
        );
        assert_eq!(preferred_keys(&[], &defaults), defaults);
    }

    #[test]
    fn client_config_has_no_host_certificates_and_keepalives_from_the_config() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".ssh")).unwrap();
        std::fs::write(
            d.path().join(".ssh/config"),
            "Host h\n  ServerAliveInterval 7\n  ServerAliveCountMax 4\n",
        )
        .unwrap();
        let r =
            super::super::config::resolve("h", &Default::default(), &SshEnv::isolated(d.path()))
                .unwrap();
        let c = client_config(&r, &[]);
        assert!(c.preferred.host_key_certificates.is_empty());
        assert_eq!(c.keepalive_interval, Some(Duration::from_secs(7)));
        assert_eq!(c.keepalive_max, 4);
        assert_eq!(c.inactivity_timeout, None);
    }
}
