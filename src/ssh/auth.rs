//! Authentication of one hop: the order of the attempts ([`plan`], OpenSSH's
//! order within the methods the server offers) and the login loop.
//!
//! Public key authentication uses the agent's identities (certificates
//! included), then the identity files, each with its certificate. An
//! encrypted key's passphrase comes from [`Secrets`] when one is stored
//! for that very key (owner: its canonical path), else from the user, at
//! most [`PASSPHRASE_TRIES`] times; a passphrase that decrypts the key is
//! kept in memory at once.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use russh::client::AuthResult;
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::agent::AgentIdentity;
use russh::keys::{Algorithm, Certificate, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey};
use russh::MethodSet;
use zeroize::Zeroizing;

use super::config::{AgentSource, ResolvedHost};
use super::deadline::{Deadline, Elapsed};
use super::hop::{blocking, timed_out, warning, HopConn};
use super::prompt::{PromptAnswer, PromptRequest, Prompter};
use super::{HopLabel, Method, SshEnv, SshError};
use crate::config::connections::PasswordMode;
use crate::i18n::{trf, Msg};
use crate::secrets::{Secret, Secrets, SshSecretKind};

/// How many passphrases the user may type for one key.
pub const PASSPHRASE_TRIES: usize = 3;

/// The first line of a key in OpenSSH's own format.
const OPENSSH_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----";

/// One authentication attempt, in the order [`plan`] gives them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    /// The agent's key (or certificate) at `index` of the agent's list.
    Agent {
        /// Position in the agent's identities.
        index: usize,
    },
    /// A private key file, with its certificate when there is one.
    File {
        /// The private key.
        path: PathBuf,
        /// The certificate for the key (`CertificateFile` or
        /// `<path>-cert.pub`).
        cert: Option<PathBuf>,
    },
    /// Keyboard-interactive.
    KeyboardInteractive,
    /// Password.
    Password,
}

/// One identity the agent holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentKey {
    /// The public key (for a certificate, the key it certifies).
    pub public: PublicKey,
    /// Whether the identity is a certificate.
    pub cert: bool,
    /// The agent's comment for it.
    pub comment: String,
}

/// One private key file that exists, as [`plan`] sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFile {
    /// The private key.
    pub path: PathBuf,
    /// Its public key, when it can be read without the passphrase (from
    /// an OpenSSH key or the `.pub` next to it).
    pub public: Option<PublicKey>,
    /// The certificate that goes with it.
    pub cert: Option<PathBuf>,
}

/// The attempts to make, in order (design §6.8). The methods follow
/// `PreferredAuthentications`, limited to those the server offers
/// (`server_methods`) and the config allows. Within `publickey`, the
/// agent's identities come first (with `IdentitiesOnly`, only those whose
/// key is one of `files`), then the files whose key the agent does not
/// hold (those sign through the agent instead).
pub fn plan(
    r: &ResolvedHost,
    agent: &[AgentKey],
    files: &[KeyFile],
    server_methods: &[String],
) -> Vec<Attempt> {
    let offered = |name: &str| server_methods.iter().any(|m| m == name);
    let same = |a: &PublicKey, b: &PublicKey| a.key_data() == b.key_data();
    let mut attempts = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for method in &r.methods.preferred {
        if seen.contains(&method.as_str()) || !offered(method) {
            continue;
        }
        seen.push(method);
        match method.as_str() {
            "publickey" if r.methods.pubkey => {
                let is_file_key = |k: &PublicKey| {
                    files
                        .iter()
                        .any(|f| f.public.as_ref().is_some_and(|p| same(p, k)))
                };
                for (index, a) in agent.iter().enumerate() {
                    if !r.identities_only || is_file_key(&a.public) {
                        attempts.push(Attempt::Agent { index });
                    }
                }
                for f in files {
                    // A certificate in the agent does not cover the plain
                    // key: the file is still tried.
                    let in_agent = f
                        .public
                        .as_ref()
                        .is_some_and(|p| agent.iter().any(|a| !a.cert && same(&a.public, p)));
                    if !in_agent {
                        attempts.push(Attempt::File {
                            path: f.path.clone(),
                            cert: f.cert.clone(),
                        });
                    }
                }
            }
            "keyboard-interactive" if r.methods.kbd_interactive => {
                attempts.push(Attempt::KeyboardInteractive);
            }
            "password" if r.methods.password => attempts.push(Attempt::Password),
            _ => {}
        }
    }
    attempts
}

/// A connection to the SSH agent, with the identities it holds.
pub(crate) struct Agent {
    client: AgentClient<Box<dyn AgentStream + Send + Unpin>>,
    identities: Vec<AgentIdentity>,
}

impl Agent {
    /// The identities as [`plan`] sees them.
    fn keys(&self) -> Vec<AgentKey> {
        self.identities
            .iter()
            .map(|id| match id {
                AgentIdentity::PublicKey { key, comment } => AgentKey {
                    public: key.clone(),
                    cert: false,
                    comment: comment.clone(),
                },
                AgentIdentity::Certificate {
                    certificate,
                    comment,
                } => AgentKey {
                    public: PublicKey::new(certificate.public_key().clone(), ""),
                    cert: true,
                    comment: comment.clone(),
                },
            })
            .collect()
    }
}

/// Connects to the agent `r` names (`IdentityAgent`, else
/// `SSH_AUTH_SOCK`) and lists its identities, within `limit`. `Ok(None)`
/// when there is no agent to use; an agent that cannot be reached is an
/// [`SshError::Agent`] (a warning: the login goes on without it).
pub(crate) async fn connect_agent(
    r: &ResolvedHost,
    env: &SshEnv,
    limit: Duration,
) -> Result<Option<Agent>, SshError> {
    let socket = match &r.identity_agent {
        AgentSource::Default => env.agent_socket.clone(),
        AgentSource::Path(path) => Some(path.clone()),
        AgentSource::Disabled => None,
    };
    let Some(socket) = socket else {
        return Ok(None);
    };
    let failed = |message: String| SshError::Agent {
        message: format!("{}: {message}", socket.display()),
    };
    let connected = Deadline::new(limit)
        .run(async {
            let mut client = agent_client(&socket).await?;
            let identities = client.request_identities().await?;
            Ok::<_, russh::keys::Error>(Agent { client, identities })
        })
        .await;
    match connected {
        Ok(Ok(agent)) => Ok(Some(agent)),
        Ok(Err(e)) => Err(failed(e.to_string())),
        Err(Elapsed) => Err(failed(trf(
            Msg::SshTimedOut,
            &[("secs", &limit.as_secs_f32())],
        ))),
    }
}

#[cfg(unix)]
async fn agent_client(
    socket: &Path,
) -> Result<AgentClient<Box<dyn AgentStream + Send + Unpin>>, russh::keys::Error> {
    Ok(AgentClient::connect_uds(socket).await?.dynamic())
}

#[cfg(not(unix))]
async fn agent_client(
    _socket: &Path,
) -> Result<AgentClient<Box<dyn AgentStream + Send + Unpin>>, russh::keys::Error> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported).into())
}

/// What the authentication of one hop needs.
pub(crate) struct AuthCtx<'a> {
    /// Stored passwords and passphrases.
    pub(crate) secrets: &'a Secrets,
    /// The connection the secrets belong to.
    pub(crate) conn_id: &'a str,
    /// How the connection keeps SSH secrets; `none` never asks.
    pub(crate) mode: PasswordMode,
    /// Asks for passphrases.
    pub(crate) prompter: &'a dyn Prompter,
    /// The limit of the authentication step (paused while asking).
    pub(crate) deadline: &'a Deadline,
    /// The agent, when one could be reached.
    pub(crate) agent: Option<&'a mut Agent>,
}

/// A successful authentication.
pub(crate) struct AuthOutcome {
    /// The method that let the user in; `None` when the server asked for
    /// none.
    pub(crate) method: Option<Method>,
    /// The secrets that worked (`kind`, owner, secret). The caller decides
    /// where they go (the keyring holds only the last hop's).
    pub(crate) to_store: Vec<(SshSecretKind, String, Secret)>,
    /// Localized warnings (key files that could not be used, an agent that
    /// would not sign).
    pub(crate) warnings: Vec<String>,
}

/// The state of one authentication.
struct Run {
    tried: Vec<Method>,
    warnings: Vec<String>,
    /// The RSA signature hash the server takes, once asked.
    rsa_hash: Option<Option<HashAlg>>,
}

/// An attempt that let the user in, with the passphrase it used.
struct Success {
    method: Method,
    passphrase: Option<(String, Secret)>,
}

/// Logs in to the hop of `conn` as `r.user`, trying [`plan`]'s attempts
/// in order until one succeeds. Fails with [`SshError::AuthFailed`] (what
/// was tried), with [`SshError::ServerGaveUp`] when the server closed the
/// connection while a question waited, or with [`SshError::Connect`] when
/// a step ran out of time.
pub(crate) async fn authenticate(
    conn: &mut HopConn,
    hop: &HopLabel,
    r: &ResolvedHost,
    ctx: &mut AuthCtx<'_>,
) -> Result<AuthOutcome, SshError> {
    let mut run = Run {
        tried: Vec::new(),
        warnings: Vec::new(),
        rsa_hash: None,
    };
    // Like OpenSSH, ask with `none` first: the answer lists the methods.
    let first = net(
        ctx.deadline,
        hop,
        conn.handle.authenticate_none(r.user.clone()),
    )
    .await?;
    let server_methods = match first {
        AuthResult::Success => {
            return Ok(AuthOutcome {
                method: None,
                to_store: Vec::new(),
                warnings: Vec::new(),
            })
        }
        AuthResult::Failure {
            remaining_methods, ..
        } => method_names(&remaining_methods),
    };
    if conn.handle.is_closed() {
        return Err(closed(conn, hop, run.tried));
    }
    let (files, warnings) = {
        let (r, hop) = (r.clone(), hop.clone());
        blocking(move || key_files(&r, &hop))
            .await
            .unwrap_or_default()
    };
    run.warnings.extend(warnings);
    let agent_keys = ctx.agent.as_ref().map(|a| a.keys()).unwrap_or_default();

    for attempt in plan(r, &agent_keys, &files, &server_methods) {
        let success = match attempt {
            Attempt::Agent { index } => agent_attempt(conn, hop, r, ctx, index, &mut run).await?,
            Attempt::File { path, cert } => {
                file_attempt(conn, hop, r, ctx, &path, cert.as_deref(), &mut run).await?
            }
            // Not supported yet: the plan still lists them in their place.
            Attempt::KeyboardInteractive | Attempt::Password => None,
        };
        if let Some(success) = success {
            let to_store = success
                .passphrase
                .map(|(owner, secret)| (SshSecretKind::Passphrase, owner, secret))
                .into_iter()
                .collect();
            return Ok(AuthOutcome {
                method: Some(success.method),
                to_store,
                warnings: run.warnings,
            });
        }
        if conn.handle.is_closed() {
            return Err(closed(conn, hop, run.tried));
        }
    }
    Err(SshError::AuthFailed {
        hop: hop.clone(),
        tried: run.tried,
        too_many: false,
    })
}

/// The server closed the connection during authentication. OpenSSH (and
/// `russh`) say "too many authentication failures/attempts" when the
/// keys tried exceeded `MaxAuthTries`.
fn closed(conn: &HopConn, hop: &HopLabel, tried: Vec<Method>) -> SshError {
    let too_many = conn
        .state
        .disconnect_reason()
        .is_some_and(|m| m.to_ascii_lowercase().contains("too many"));
    SshError::AuthFailed {
        hop: hop.clone(),
        tried,
        too_many,
    }
}

fn method_names(set: &MethodSet) -> Vec<String> {
    set.iter().map(String::from).collect()
}

/// One network request of the authentication, within the step's limit.
async fn net<T>(
    deadline: &Deadline,
    hop: &HopLabel,
    request: impl Future<Output = Result<T, russh::Error>>,
) -> Result<T, SshError> {
    match deadline.run(request).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => Err(SshError::Connect {
            hop: hop.clone(),
            message: e.to_string(),
        }),
        Err(Elapsed) => Err(timed_out(hop, deadline.limit())),
    }
}

/// The hash for RSA signatures: the best the server lists in
/// `server-sig-algs`, else `rsa-sha2-256`.
async fn rsa_hash(
    conn: &HopConn,
    deadline: &Deadline,
    hop: &HopLabel,
    run: &mut Run,
) -> Result<Option<HashAlg>, SshError> {
    if let Some(hash) = run.rsa_hash {
        return Ok(hash);
    }
    let best = net(deadline, hop, conn.handle.best_supported_rsa_hash()).await?;
    let hash = best.unwrap_or(Some(HashAlg::Sha256));
    run.rsa_hash = Some(hash);
    Ok(hash)
}

fn is_rsa(a: &Algorithm) -> bool {
    matches!(a, Algorithm::Rsa { .. })
}

/// Signs with the agent's identity at `index`.
async fn agent_attempt(
    conn: &mut HopConn,
    hop: &HopLabel,
    r: &ResolvedHost,
    ctx: &mut AuthCtx<'_>,
    index: usize,
    run: &mut Run,
) -> Result<Option<Success>, SshError> {
    let Some(identity) = ctx
        .agent
        .as_ref()
        .and_then(|a| a.identities.get(index).cloned())
    else {
        return Ok(None);
    };
    let algorithm = match &identity {
        AgentIdentity::PublicKey { key, .. } => key.algorithm(),
        AgentIdentity::Certificate { certificate, .. } => certificate.public_key().algorithm(),
    };
    let hash = if is_rsa(&algorithm) {
        rsa_hash(conn, ctx.deadline, hop, run).await?
    } else {
        None
    };
    let Some(agent) = ctx.agent.as_deref_mut() else {
        return Ok(None);
    };
    run.tried.push(Method::Agent);
    let user = r.user.clone();
    let signer = &mut agent.client;
    let result = match identity {
        AgentIdentity::PublicKey { key, .. } => {
            ctx.deadline
                .run(
                    conn.handle
                        .authenticate_publickey_with(user, key, hash, signer),
                )
                .await
        }
        AgentIdentity::Certificate { certificate, .. } => {
            ctx.deadline
                .run(
                    conn.handle
                        .authenticate_certificate_with(user, certificate, hash, signer),
                )
                .await
        }
    };
    match result {
        Ok(Ok(res)) if res.success() => Ok(Some(Success {
            method: Method::Agent,
            passphrase: None,
        })),
        Ok(Ok(_)) => Ok(None),
        // The agent would not sign (or the session is gone, which the
        // caller notices): the next attempt goes on.
        Ok(Err(e)) => {
            let refused = SshError::Agent {
                message: e.to_string(),
            };
            run.warnings.push(refused.localized());
            Ok(None)
        }
        Err(Elapsed) => Err(timed_out(hop, ctx.deadline.limit())),
    }
}

/// Signs with the key in `path`: with its certificate first, when there
/// is one, then with the plain key.
async fn file_attempt(
    conn: &mut HopConn,
    hop: &HopLabel,
    r: &ResolvedHost,
    ctx: &mut AuthCtx<'_>,
    path: &Path,
    cert: Option<&Path>,
    run: &mut Run,
) -> Result<Option<Success>, SshError> {
    let (unlocked, prompted) = unlock(hop, path, r, ctx, &mut run.warnings).await;
    if prompted && conn.handle.is_closed() {
        return Err(SshError::ServerGaveUp { hop: hop.clone() });
    }
    let Some((key, passphrase)) = unlocked else {
        return Ok(None);
    };
    let key = Arc::new(key);
    if let Some(cert_path) = cert {
        match load_certificate(cert_path).await {
            Ok(certificate) => {
                run.tried.push(Method::Certificate(path.to_path_buf()));
                let res = net(
                    ctx.deadline,
                    hop,
                    conn.handle
                        .authenticate_openssh_cert(r.user.clone(), key.clone(), certificate),
                )
                .await?;
                if res.success() {
                    return Ok(Some(Success {
                        method: Method::Certificate(path.to_path_buf()),
                        passphrase,
                    }));
                }
                if conn.handle.is_closed() {
                    return Ok(None);
                }
            }
            Err(message) => run.warnings.push(unusable(hop, cert_path, &message)),
        }
    }
    let hash = if is_rsa(&key.algorithm()) {
        rsa_hash(conn, ctx.deadline, hop, run).await?
    } else {
        None
    };
    run.tried.push(Method::Key(path.to_path_buf()));
    let res = net(
        ctx.deadline,
        hop,
        conn.handle
            .authenticate_publickey(r.user.clone(), PrivateKeyWithHashAlg::new(key, hash)),
    )
    .await?;
    Ok(res.success().then(|| Success {
        method: Method::Key(path.to_path_buf()),
        passphrase,
    }))
}

async fn load_certificate(path: &Path) -> Result<Certificate, String> {
    let path = path.to_path_buf();
    blocking(move || russh::keys::load_openssh_certificate(&path).map_err(|e| e.to_string()))
        .await
        .and_then(|loaded| loaded)
}

/// Reads and, when encrypted, decrypts the key in `path`. Returns the key
/// with the passphrase that decrypted it (and its owner), or `None` when
/// the key cannot be used: unreadable (a warning), or no passphrase that
/// works (none stored, the user declined, `secrets = none`, `BatchMode`,
/// or [`PASSPHRASE_TRIES`] wrong ones). The `bool` tells whether the user
/// was asked.
async fn unlock(
    hop: &HopLabel,
    path: &Path,
    r: &ResolvedHost,
    ctx: &AuthCtx<'_>,
    warnings: &mut Vec<String>,
) -> (Option<(PrivateKey, Option<(String, Secret)>)>, bool) {
    let p = path.to_path_buf();
    let text = match blocking(move || std::fs::read_to_string(p).map(Zeroizing::new)).await {
        Ok(Ok(text)) => text,
        Ok(Err(e)) => {
            warnings.push(unusable(hop, path, &e.to_string()));
            return (None, false);
        }
        Err(message) => {
            warnings.push(unusable(hop, path, &message));
            return (None, false);
        }
    };
    match decode_in_background(&text, None).await {
        Ok(key) => return (Some((key, None)), false),
        Err(Decode::Encrypted | Decode::Wrong) => {}
        Err(Decode::Bad(message)) => {
            warnings.push(unusable(hop, path, &message));
            return (None, false);
        }
    }

    let owner = {
        let p = path.to_path_buf();
        blocking(move || std::fs::canonicalize(&p).unwrap_or(p))
            .await
            .unwrap_or_else(|_| path.to_path_buf())
            .display()
            .to_string()
    };
    let kind = SshSecretKind::Passphrase;
    let mut stored = match ctx.mode {
        PasswordMode::Keyring => ctx
            .secrets
            .ssh_lookup(ctx.conn_id, kind, &owner)
            .await
            .ok()
            .flatten(),
        PasswordMode::Ask => ctx.secrets.ssh_recall(ctx.conn_id, kind, &owner),
        PasswordMode::None => None,
    };
    let may_ask = ctx.mode != PasswordMode::None && !r.batch_mode;
    let mut typed = 0;
    let mut retry = false;
    loop {
        let passphrase = match stored.take() {
            Some(s) => s,
            None if may_ask && typed < PASSPHRASE_TRIES => {
                typed += 1;
                let req = PromptRequest::Passphrase {
                    hop: hop.clone(),
                    key_path: path.to_path_buf(),
                    retry,
                };
                let answer = {
                    let _asking = ctx.deadline.pause();
                    ctx.prompter.ask(req).await
                };
                match answer {
                    PromptAnswer::Secret(s) => s,
                    _ => return (None, true),
                }
            }
            None => return (None, typed > 0),
        };
        match decode_in_background(&text, Some(&passphrase)).await {
            Ok(key) => {
                // Proven right: kept in memory now, so a retry after the
                // server gives up does not ask again.
                let copy = Secret::new(passphrase.expose().to_owned());
                ctx.secrets.ssh_remember(ctx.conn_id, kind, &owner, copy);
                return (Some((key, Some((owner, passphrase)))), typed > 0);
            }
            Err(Decode::Encrypted | Decode::Wrong) => retry = true,
            Err(Decode::Bad(message)) => {
                warnings.push(unusable(hop, path, &message));
                return (None, typed > 0);
            }
        }
    }
}

/// Why a key could not be decoded.
enum Decode {
    /// It is encrypted and no passphrase was given.
    Encrypted,
    /// The passphrase does not decrypt it.
    Wrong,
    /// It is not a key we can read.
    Bad(String),
}

/// Decodes (and decrypts, which is slow by design) off the async threads.
async fn decode_in_background(
    text: &Zeroizing<String>,
    passphrase: Option<&Secret>,
) -> Result<PrivateKey, Decode> {
    let text = text.clone();
    let passphrase = passphrase.map(|s| Secret::new(s.expose().to_owned()));
    blocking(move || decode(&text, passphrase.as_ref().map(Secret::expose)))
        .await
        .unwrap_or_else(|message| Err(Decode::Bad(message)))
}

/// Decodes a private key file's text, decrypting it with `passphrase`.
fn decode(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, Decode> {
    if text.contains(OPENSSH_KEY) {
        let key = PrivateKey::from_openssh(text).map_err(|e| Decode::Bad(e.to_string()))?;
        if !key.is_encrypted() {
            return Ok(key);
        }
        let Some(passphrase) = passphrase else {
            return Err(Decode::Encrypted);
        };
        return key.decrypt(passphrase).map_err(|_| Decode::Wrong);
    }
    // PEM and PKCS#8 keys (`ssh-keygen -m PEM`, older OpenSSH).
    let encrypted =
        text.contains("Proc-Type: 4,ENCRYPTED") || text.contains("BEGIN ENCRYPTED PRIVATE KEY");
    match (encrypted, passphrase) {
        (true, None) => Err(Decode::Encrypted),
        (true, Some(p)) => russh::keys::decode_secret_key(text, Some(p)).map_err(|_| Decode::Wrong),
        (false, _) => {
            russh::keys::decode_secret_key(text, None).map_err(|e| Decode::Bad(e.to_string()))
        }
    }
}

/// The identity files of `r` that exist, each with its public key and
/// certificate, plus localized warnings: a named file that does not exist
/// (the default `~/.ssh/id_*` are skipped quietly) and files that cannot
/// be read. Reads the files.
pub(crate) fn key_files(r: &ResolvedHost, hop: &HopLabel) -> (Vec<KeyFile>, Vec<String>) {
    let mut warnings = Vec::new();
    let certs: Vec<(PathBuf, Certificate)> = r
        .certificate_files
        .iter()
        .filter_map(|path| match russh::keys::load_openssh_certificate(path) {
            Ok(cert) => Some((path.clone(), cert)),
            Err(e) => {
                warnings.push(unusable(hop, path, &e.to_string()));
                None
            }
        })
        .collect();
    let mut files: Vec<KeyFile> = Vec::new();
    for id in &r.identity_files {
        if files.iter().any(|f| f.path == id.path) {
            continue;
        }
        let text = match std::fs::read_to_string(&id.path) {
            Ok(text) => Zeroizing::new(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if id.explicit {
                    let text = trf(Msg::SshIdentityMissing, &[("path", &id.path.display())]);
                    warnings.push(warning(hop, &text));
                }
                continue;
            }
            Err(e) => {
                warnings.push(unusable(hop, &id.path, &e.to_string()));
                continue;
            }
        };
        let public = public_of(&text, &id.path);
        let cert = certificate_for(&id.path, public.as_ref(), &certs);
        files.push(KeyFile {
            path: id.path.clone(),
            public,
            cert,
        });
    }
    (files, warnings)
}

/// The public key of a private key file: inside it (OpenSSH format, even
/// encrypted), else in `<path>.pub`.
fn public_of(text: &str, path: &Path) -> Option<PublicKey> {
    if text.contains(OPENSSH_KEY) {
        if let Ok(key) = PrivateKey::from_openssh(text) {
            return Some(key.public_key().clone());
        }
    }
    russh::keys::load_public_key(with_suffix(path, ".pub")).ok()
}

/// The certificate for the key in `path`: a `CertificateFile` of the same
/// key, else `<path>-cert.pub` (when it certifies that key, or when the
/// key's public part is unknown).
fn certificate_for(
    path: &Path,
    public: Option<&PublicKey>,
    certs: &[(PathBuf, Certificate)],
) -> Option<PathBuf> {
    if let Some(public) = public {
        if let Some((cert_path, _)) = certs
            .iter()
            .find(|(_, c)| c.public_key() == public.key_data())
        {
            return Some(cert_path.clone());
        }
    }
    let own = with_suffix(path, "-cert.pub");
    match russh::keys::load_openssh_certificate(&own) {
        Ok(c) if public.is_none_or(|p| c.public_key() == p.key_data()) => Some(own),
        _ => None,
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// A warning about a key or certificate file that cannot be used.
fn unusable(hop: &HopLabel, path: &Path, message: &str) -> String {
    let text = trf(
        Msg::SshKeyUnusable,
        &[("path", &path.display()), ("msg", &message)],
    );
    warning(hop, &text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecretStore;
    use crate::ssh::config::{resolve, Overrides};
    use crate::ssh::prompt::ScriptedPrompter;
    use crate::ssh::SshEnv;
    use russh::keys::ssh_key::private::Ed25519Keypair;
    use russh::keys::ssh_key::{Cipher, Kdf, LineEnding};

    fn key(seed: u8) -> PublicKey {
        PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
            .public_key()
            .clone()
    }

    fn host(config: &str) -> ResolvedHost {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".ssh")).unwrap();
        std::fs::write(d.path().join(".ssh/config"), config).unwrap();
        resolve("h", &Overrides::default(), &SshEnv::isolated(d.path())).unwrap()
    }

    fn methods(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn agent_k1_k2() -> Vec<AgentKey> {
        [1, 2]
            .map(|s| AgentKey {
                public: key(s),
                cert: false,
                comment: format!("k{s}"),
            })
            .to_vec()
    }

    fn files_k2_k3() -> Vec<KeyFile> {
        [2, 3]
            .map(|s| KeyFile {
                path: PathBuf::from(format!("/k/k{s}")),
                public: Some(key(s)),
                cert: None,
            })
            .to_vec()
    }

    const ALL: [&str; 3] = ["publickey", "keyboard-interactive", "password"];

    #[test]
    fn plan_order() {
        let file_k3 = Attempt::File {
            path: PathBuf::from("/k/k3"),
            cert: None,
        };
        let r = host("Host h\n");
        assert_eq!(
            plan(&r, &agent_k1_k2(), &files_k2_k3(), &methods(&["publickey"])),
            vec![
                Attempt::Agent { index: 0 },
                Attempt::Agent { index: 1 },
                file_k3.clone(),
            ]
        );

        let r = host("Host h\n  IdentitiesOnly yes\n");
        assert_eq!(
            plan(&r, &agent_k1_k2(), &files_k2_k3(), &methods(&["publickey"])),
            vec![Attempt::Agent { index: 1 }, file_k3.clone()]
        );

        let r = host("Host h\n  PubkeyAuthentication no\n");
        assert_eq!(
            plan(&r, &agent_k1_k2(), &files_k2_k3(), &methods(&ALL)),
            vec![Attempt::KeyboardInteractive, Attempt::Password]
        );
        // Only what the server offers.
        assert_eq!(
            plan(&r, &agent_k1_k2(), &files_k2_k3(), &methods(&["password"])),
            vec![Attempt::Password]
        );
    }

    #[test]
    fn plan_follows_preferred_and_disabled_methods() {
        let r = host("Host h\n  PreferredAuthentications password,publickey\n");
        assert_eq!(
            plan(&r, &agent_k1_k2()[..1], &[], &methods(&ALL)),
            vec![Attempt::Password, Attempt::Agent { index: 0 }]
        );
        let r = host("Host h\n  PasswordAuthentication no\n  KbdInteractiveAuthentication no\n");
        assert_eq!(plan(&r, &[], &[], &methods(&ALL)), vec![]);
    }

    #[test]
    fn plan_keeps_files_whose_key_only_the_agent_certifies() {
        let r = host("Host h\n");
        let agent = vec![AgentKey {
            public: key(2),
            cert: true,
            comment: String::new(),
        }];
        assert_eq!(
            plan(&r, &agent, &files_k2_k3(), &methods(&["publickey"])),
            vec![
                Attempt::Agent { index: 0 },
                Attempt::File {
                    path: PathBuf::from("/k/k2"),
                    cert: None
                },
                Attempt::File {
                    path: PathBuf::from("/k/k3"),
                    cert: None
                },
            ]
        );
    }

    fn hop() -> HopLabel {
        HopLabel {
            user: "u".into(),
            host: "h".into(),
            port: 22,
            via: None,
        }
    }

    /// An ed25519 key encrypted with `passphrase` in `dir/id`, and its
    /// canonical path (the owner of its passphrase).
    fn encrypted_key(dir: &Path, passphrase: &str) -> (PathBuf, String) {
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[4; 32]))
            .encrypt_with(
                Cipher::Aes256Ctr,
                Kdf::Bcrypt {
                    salt: vec![1; 16],
                    rounds: 1,
                },
                7,
                passphrase,
            )
            .unwrap();
        let path = dir.join("id");
        std::fs::write(&path, key.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
        let owner = std::fs::canonicalize(&path).unwrap().display().to_string();
        (path, owner)
    }

    fn secrets() -> Secrets {
        Secrets::new(Arc::new(MemorySecretStore::new()))
    }

    async fn try_unlock(
        path: &Path,
        secrets: &Secrets,
        mode: PasswordMode,
        prompter: &ScriptedPrompter,
    ) -> Option<Option<(String, String)>> {
        let deadline = Deadline::new(Duration::from_secs(5));
        let ctx = AuthCtx {
            secrets,
            conn_id: "c",
            mode,
            prompter,
            deadline: &deadline,
            agent: None,
        };
        let mut warnings = Vec::new();
        let (unlocked, _) = unlock(&hop(), path, &host("Host h\n"), &ctx, &mut warnings).await;
        assert!(warnings.is_empty(), "{warnings:?}");
        unlocked.map(|(_, pass)| pass.map(|(owner, s)| (owner, s.expose().to_owned())))
    }

    fn asked(path: &Path, retry: bool) -> PromptRequest {
        PromptRequest::Passphrase {
            hop: hop(),
            key_path: path.to_path_buf(),
            retry,
        }
    }

    #[tokio::test]
    async fn wrong_stored_passphrase_reprompts_once() {
        let d = tempfile::tempdir().unwrap();
        let (path, owner) = encrypted_key(d.path(), "certa");
        let s = secrets();
        let old = || Secret::new("velha".into());
        s.ssh_remember("c", SshSecretKind::Passphrase, &owner, old());

        let p = ScriptedPrompter::new(vec![PromptAnswer::Secret(Secret::new("certa".into()))]);
        let got = try_unlock(&path, &s, PasswordMode::Keyring, &p).await;
        assert_eq!(got, Some(Some((owner.clone(), "certa".to_owned()))));
        assert_eq!(p.requests(), vec![asked(&path, true)]);
        let kept = s
            .ssh_recall("c", SshSecretKind::Passphrase, &owner)
            .unwrap();
        assert_eq!(kept.expose(), "certa", "kept in memory once it decrypted");

        // Declining gives up on the key: one question, no loop.
        s.ssh_remember("c", SshSecretKind::Passphrase, &owner, old());
        let p = ScriptedPrompter::new(vec![PromptAnswer::Declined]);
        assert_eq!(try_unlock(&path, &s, PasswordMode::Keyring, &p).await, None);
        assert_eq!(p.requests(), vec![asked(&path, true)]);
    }

    #[tokio::test]
    async fn stored_secret_wrong_owner_not_sent() {
        let d = tempfile::tempdir().unwrap();
        let (path, owner) = encrypted_key(d.path(), "certa");
        let s = secrets();
        // The right passphrase, but stored for another key: never used.
        s.ssh_remember(
            "c",
            SshSecretKind::Passphrase,
            "/elsewhere/id",
            Secret::new("certa".into()),
        );
        let p = ScriptedPrompter::new(vec![PromptAnswer::Secret(Secret::new("certa".into()))]);
        let got = try_unlock(&path, &s, PasswordMode::Ask, &p).await;
        assert_eq!(got, Some(Some((owner, "certa".to_owned()))));
        assert_eq!(p.requests(), vec![asked(&path, false)]);
    }

    #[tokio::test]
    async fn three_wrong_passphrases_then_give_up() {
        let d = tempfile::tempdir().unwrap();
        let (path, _) = encrypted_key(d.path(), "certa");
        let wrong = || PromptAnswer::Secret(Secret::new("errada".into()));
        let p = ScriptedPrompter::new(vec![wrong(), wrong(), wrong(), wrong()]);
        assert_eq!(
            try_unlock(&path, &secrets(), PasswordMode::Keyring, &p).await,
            None
        );
        assert_eq!(
            p.requests(),
            vec![asked(&path, false), asked(&path, true), asked(&path, true)]
        );
    }

    #[tokio::test]
    async fn secrets_none_never_asks_nor_uses_stored() {
        let d = tempfile::tempdir().unwrap();
        let (path, owner) = encrypted_key(d.path(), "certa");
        let s = secrets();
        s.ssh_remember(
            "c",
            SshSecretKind::Passphrase,
            &owner,
            Secret::new("certa".into()),
        );
        let p = ScriptedPrompter::new(vec![PromptAnswer::Secret(Secret::new("certa".into()))]);
        assert_eq!(try_unlock(&path, &s, PasswordMode::None, &p).await, None);
        assert!(p.requests().is_empty());
    }

    #[test]
    fn decode_tells_encrypted_wrong_and_bad_apart() {
        let d = tempfile::tempdir().unwrap();
        let (path, _) = encrypted_key(d.path(), "certa");
        let text = std::fs::read_to_string(path).unwrap();
        assert!(matches!(decode(&text, None), Err(Decode::Encrypted)));
        assert!(matches!(decode(&text, Some("x")), Err(Decode::Wrong)));
        assert!(decode(&text, Some("certa")).is_ok());
        assert!(matches!(decode("not a key", None), Err(Decode::Bad(_))));
    }
}
