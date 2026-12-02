//! The establishment of a fake tunnel, for app tests (plan decision 5):
//! when a test registered a fake for the connection's SSH host
//! (`db::testing::register_fake_ssh`), the tunnel's task runs this instead
//! of logging in, inside the same single flight (the tunnel key and the
//! sharing hold for fakes too). It reports one hop, waits for the fake's
//! `hold`, asks the fake's questions in order through the real prompter,
//! and ends as the fake says, keeping the passphrases and passwords typed
//! when it comes up (as a real login keeps its last hop's). A tunnel that comes up has no socket (the
//! fake driver ignores it) and lives like a real one until it is idle,
//! shut down, or forgotten.

use std::path::PathBuf;
use std::sync::Weak;
use std::time::Duration;

use tokio::sync::watch;

use super::serve::sleep_until;
use super::{lock, Job, Manager, Ready, Shared, TunnelSummary, View};
use crate::db::testing::{FakeSsh, FakeSshServer};
use crate::secrets::{Secret, SshSecretKind};
use crate::ssh::{HopLabel, PromptAnswer, PromptRequest, SshError};

/// The fake tunnel's task: establishes it as `fake` says, then keeps it
/// until it closes.
pub(super) async fn run(
    manager: Weak<Manager>,
    id: u64,
    tx: watch::Sender<View>,
    job: Job,
    fake: FakeSsh,
    server: FakeSshServer,
) {
    server.attempted();
    let hop = HopLabel {
        user: job
            .overrides
            .user
            .clone()
            .unwrap_or_else(|| job.ctx.env.local_user().to_string()),
        host: job.host.clone(),
        port: job.overrides.port.unwrap_or(22),
        via: None,
    };
    tx.send_modify(|v| v.stages.push(hop.clone()));
    if let Some(hold) = &fake.hold {
        hold.notified().await;
    }
    let result = match ask(&fake.prompts, &job).await {
        Ok(typed) => fake.outcome.clone().map(|()| {
            // Kept as a real login keeps what worked on its last hop.
            super::keep_secrets(&job.ctx, true, typed);
        }),
        Err(e) => Err(e),
    };
    let Some(m) = manager.upgrade() else {
        return;
    };
    let idle = m.idle;
    match result {
        Ok(()) => {
            // Never ends: a fake tunnel is not lost.
            let (_ended, last_ended) = watch::channel(false);
            let ready = Ready {
                endpoint: PathBuf::new(),
                dir: PathBuf::new(),
                summary: TunnelSummary {
                    hops: vec![hop],
                    host_key_algorithm: "ssh-ed25519".to_owned(),
                    warnings: fake.warnings.clone(),
                },
                last_ended,
            };
            let tunnel = m.complete(id, &tx, Ok(ready));
            drop(m);
            if let Some(tunnel) = tunnel {
                live(&tunnel, idle).await;
                if let Some(m) = manager.upgrade() {
                    m.remove(id);
                }
            }
        }
        Err(e) => {
            m.complete(id, &tx, Err(e));
        }
    }
}

/// Asks `prompts` in order and returns the passphrases and passwords typed
/// (kind, owner, secret); a declined question fails the login as a real
/// one would: an unknown host key not trusted, any other question as a
/// declined login.
async fn ask(
    prompts: &[PromptRequest],
    job: &Job,
) -> Result<Vec<(SshSecretKind, String, Secret)>, SshError> {
    let mut typed = Vec::new();
    for req in prompts {
        let answer = job.ctx.prompter.ask(req.clone()).await;
        if let PromptAnswer::Secret(secret) = answer {
            match req {
                PromptRequest::Passphrase { key_path, .. } => typed.push((
                    SshSecretKind::Passphrase,
                    key_path.display().to_string(),
                    secret,
                )),
                PromptRequest::Password { hop, .. } => typed.push((
                    SshSecretKind::Password,
                    format!("{}@{}:{}", hop.user, hop.host, hop.port),
                    secret,
                )),
                _ => {}
            }
            continue;
        }
        if matches!(answer, PromptAnswer::Declined) {
            return Err(match req {
                PromptRequest::HostKey { hop, .. } => {
                    SshError::HostKeyRejected { hop: hop.clone() }
                }
                PromptRequest::Passphrase { hop, .. }
                | PromptRequest::Password { hop, .. }
                | PromptRequest::KeyboardInteractive { hop, .. } => {
                    SshError::Declined { hop: hop.clone() }
                }
            });
        }
    }
    Ok(typed)
}

/// Keeps the tunnel open until it has had no lease for `idle`, or
/// shutdown asks it to close; then no new lease may come.
async fn live(tunnel: &Shared, idle: Duration) {
    loop {
        let woken = tunnel.changed.notified();
        let idle_at = {
            let life = lock(&tunnel.life);
            if life.close_now {
                break;
            }
            (life.leases == 0).then_some(life.idle_since + idle)
        };
        tokio::select! {
            () = woken => {}
            () = sleep_until(idle_at), if idle_at.is_some() => {
                let mut life = lock(&tunnel.life);
                if life.leases == 0 && life.idle_since + idle <= tokio::time::Instant::now() {
                    life.closed = true;
                    break;
                }
            }
        }
    }
    lock(&tunnel.life).closed = true;
}
