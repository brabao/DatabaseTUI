//! Public key authentication: the agent's identities (certificates
//! included), then the identity files ([`crate::ssh::keys`]), each with its
//! certificate.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use russh::keys::agent::client::AgentClient;
use russh::keys::agent::AgentIdentity;
use russh::keys::{Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKey};

use super::{gave_up, net, AgentKey, Asked, AuthCtx, Run, Step, ToStore};
use crate::i18n::{trf, Msg};
use crate::secrets::{Secret, SshSecretKind};
use crate::ssh::config::{AgentSource, ResolvedHost};
use crate::ssh::deadline::{Deadline, Elapsed};
use crate::ssh::hop::{timed_out, HopConn};
use crate::ssh::keys::{load_certificate, unlock, unusable};
use crate::ssh::{HopLabel, Method, SshEnv, SshError};

/// The agent's socket. A concrete type (not russh's boxed `dyn
/// AgentStream`, which is not `Sync`), so a login can run in a task of its
/// own.
#[cfg(unix)]
type AgentSocket = tokio::net::UnixStream;

#[cfg(not(unix))]
type AgentSocket = tokio::io::DuplexStream;

/// A connection to the SSH agent, with the identities it holds.
pub(crate) struct Agent {
    client: AgentClient<AgentSocket>,
    identities: Vec<AgentIdentity>,
}

impl Agent {
    /// The identities as [`super::plan`] sees them.
    pub(super) fn keys(&self) -> Vec<AgentKey> {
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
async fn agent_client(socket: &Path) -> Result<AgentClient<AgentSocket>, russh::keys::Error> {
    AgentClient::connect_uds(socket).await
}

#[cfg(not(unix))]
async fn agent_client(_socket: &Path) -> Result<AgentClient<AgentSocket>, russh::keys::Error> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported).into())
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
pub(super) async fn agent_attempt(
    conn: &mut HopConn,
    hop: &HopLabel,
    r: &ResolvedHost,
    ctx: &mut AuthCtx<'_>,
    index: usize,
    run: &mut Run,
) -> Result<Step, SshError> {
    let Some(identity) = ctx
        .agent
        .as_ref()
        .and_then(|a| a.identities.get(index).cloned())
    else {
        return Ok(Step::Failed);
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
        return Ok(Step::Failed);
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
        Ok(Ok(res)) => Ok(run.record(Step::of(res), Method::Agent, None)),
        // The agent would not sign (or the session is gone, which the
        // caller notices): the next attempt goes on.
        Ok(Err(e)) => {
            let refused = SshError::Agent {
                message: e.to_string(),
            };
            run.warnings.push(refused.localized());
            Ok(Step::Failed)
        }
        Err(Elapsed) => Err(timed_out(hop, ctx.deadline.limit())),
    }
}

/// Signs with the key in `path`: with its certificate first, when there
/// is one, then with the plain key. A passphrase the user typed for it
/// goes to [`Run::to_store`] when the key gets through.
pub(super) async fn file_attempt(
    conn: &mut HopConn,
    hop: &HopLabel,
    r: &ResolvedHost,
    ctx: &mut AuthCtx<'_>,
    path: &Path,
    cert: Option<&Path>,
    run: &mut Run,
) -> Result<Step, SshError> {
    let (unlocked, asked) = unlock(hop, path, r, ctx, &mut run.warnings).await;
    match asked {
        Asked::Yes | Asked::Declined if conn.handle.is_closed() => {
            return Err(gave_up(conn, hop, run))
        }
        Asked::Barred => run.barred = true,
        Asked::Declined => run.declined = true,
        _ => {}
    }
    let Some((key, passphrase)) = unlocked else {
        return Ok(Step::Failed);
    };
    let to_store = |p: &Option<(String, Secret)>| -> Option<ToStore> {
        p.as_ref().map(|(owner, s)| {
            let copy = Secret::new(s.expose().to_owned());
            (SshSecretKind::Passphrase, owner.clone(), copy)
        })
    };
    let key = Arc::new(key);
    if let Some(cert_path) = cert {
        match load_certificate(cert_path).await {
            Ok(certificate) => {
                let method = Method::Certificate(path.to_path_buf());
                run.tried.push(method.clone());
                let res = net(
                    ctx.deadline,
                    hop,
                    conn.handle
                        .authenticate_openssh_cert(r.user.clone(), key.clone(), certificate),
                )
                .await?;
                let step = run.record(Step::of(res), method, to_store(&passphrase));
                if !matches!(step, Step::Failed) || conn.handle.is_closed() {
                    return Ok(step);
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
    let method = Method::Key(path.to_path_buf());
    run.tried.push(method.clone());
    let res = net(
        ctx.deadline,
        hop,
        conn.handle
            .authenticate_publickey(r.user.clone(), PrivateKeyWithHashAlg::new(key, hash)),
    )
    .await?;
    Ok(run.record(Step::of(res), method, to_store(&passphrase)))
}
