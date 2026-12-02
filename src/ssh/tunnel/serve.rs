//! A live tunnel's task: accepts connections on the socket and forwards
//! each over its own `direct-tcpip` channel of the last hop; closes the
//! tunnel when it has been idle long enough, when asked, or when one of its
//! SSH connections ends (then saying why).

use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::task::JoinSet;

use super::socket::Stream;
use super::{lock, Established, Manager, Shared};
use crate::i18n::{tr, trf, Msg};
use crate::ssh::hop::{timed_out, Login};
use crate::ssh::{HopLabel, SshError};

/// How long closing waits for each server to take its goodbye.
const GOODBYE: Duration = Duration::from_secs(1);

/// Who the tunnel is and what it forwards to.
pub(super) struct Served {
    /// To forget the tunnel when it closes.
    pub(super) manager: Weak<Manager>,
    /// The tunnel's slot.
    pub(super) id: u64,
    pub(super) tunnel: Arc<Shared>,
    /// How long it stays open without leases.
    pub(super) idle: Duration,
    pub(super) db_host: String,
    pub(super) db_port: u16,
}

/// Why the tunnel closes.
enum End {
    /// No lease for the idle time.
    Idle,
    /// [`super::Tunnels::shutdown`].
    Asked,
    /// An SSH connection of it ended.
    Lost,
}

/// Serves the tunnel until it closes, then closes it: no new lease, every
/// forwarded connection dropped, goodbye to the servers (unless they are
/// gone), the socket directory removed, and only then its slot forgotten.
pub(super) async fn serve(s: Served, est: Established) {
    let Established {
        logins,
        listener,
        dir,
        summary,
        limit,
        ..
    } = est;
    let logins: Vec<Arc<Login>> = logins.into_iter().map(Arc::new).collect();
    let (Some(last), Some(last_hop)) = (logins.last().cloned(), summary.hops.last().cloned())
    else {
        // Invariant: a chain has at least one hop.
        return;
    };
    let target = Target {
        last,
        hop: last_hop,
        limit,
        db_host: s.db_host.clone(),
        db_port: s.db_port,
        tunnel: s.tunnel.clone(),
    };
    let target = Arc::new(target);
    let mut ended = JoinSet::new();
    for login in &logins {
        let mut rx = login.ended();
        ended.spawn(async move {
            let _ = rx.wait_for(|ended| *ended).await;
        });
    }
    let mut forwards = JoinSet::new();
    let end = loop {
        let woken = s.tunnel.changed.notified();
        let idle_at = {
            let life = lock(&s.tunnel.life);
            if life.close_now {
                break End::Asked;
            }
            (life.leases == 0).then_some(life.idle_since + s.idle)
        };
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    forwards.spawn(forward(target.clone(), stream));
                }
                // Out of descriptors and the like: try again shortly.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            },
            Some(_) = ended.join_next() => break End::Lost,
            Some(_) = forwards.join_next(), if !forwards.is_empty() => {}
            () = woken => {}
            () = sleep_until(idle_at), if idle_at.is_some() => {
                let mut life = lock(&s.tunnel.life);
                if life.leases == 0 && life.idle_since + s.idle <= tokio::time::Instant::now() {
                    life.closed = true;
                    break End::Idle;
                }
            }
        }
    };
    // No new lease from here on; a caller finding the slot closed starts
    // another tunnel (and keeps this task for shutdown to wait for).
    lock(&s.tunnel.life).closed = true;
    if let End::Lost = end {
        s.tunnel.set_dead(lost_reason(&logins, &summary.hops));
    }
    drop(listener);
    forwards.abort_all();
    while forwards.join_next().await.is_some() {}
    if !matches!(end, End::Lost) {
        for login in logins.iter().rev() {
            let _ = tokio::time::timeout(GOODBYE, login.disconnect()).await;
        }
    }
    drop(target);
    drop(logins);
    drop(dir);
    // Forgotten last, once clean: until then shutdown can wait for it.
    if let Some(m) = s.manager.upgrade() {
        m.remove(s.id);
    }
}

/// Sleeps until `at`; never wakes without one.
pub(super) async fn sleep_until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Why the tunnel went down: the first hop (closest to us) that ended
/// with a reason, `{hop}: {reason}`.
fn lost_reason(logins: &[Arc<Login>], hops: &[HopLabel]) -> String {
    let first = logins
        .iter()
        .zip(hops)
        .filter(|(login, _)| *login.ended().borrow())
        .find_map(|(login, hop)| login.end_reason().map(|reason| (hop, reason)));
    match first {
        Some((hop, reason)) => format!("{hop}: {reason}"),
        None => tr(Msg::SshTunnelClosed).to_string(),
    }
}

/// Where forwarded connections go, and through what.
struct Target {
    /// The last hop.
    last: Arc<Login>,
    hop: HopLabel,
    /// The limit for opening a channel (the hop's step limit).
    limit: Duration,
    db_host: String,
    db_port: u16,
    tunnel: Arc<Shared>,
}

/// Forwards one connection to the database over a new channel of the last
/// hop, opened within the hop's step limit. A channel that cannot be
/// opened closes the connection and is kept as the reason the driver will
/// show, until a later one opens.
async fn forward(t: Arc<Target>, mut stream: Stream) {
    let opened = tokio::time::timeout(t.limit, t.last.open_direct(&t.db_host, t.db_port)).await;
    match opened {
        Ok(Ok(channel)) => {
            t.tunnel.forward_opened();
            let mut channel = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut channel).await;
        }
        Ok(Err(russh::Error::ChannelOpenFailure(failure))) => {
            t.tunnel.set_forward_failed(SshError::ForwardRefused {
                db_host: t.db_host.clone(),
                db_port: t.db_port,
                reason: failure.description().to_owned(),
            });
        }
        // The channel could not be asked for: the database's address was
        // not opened either.
        Ok(Err(e)) => t.tunnel.set_forward_failed(SshError::ForwardRefused {
            db_host: t.db_host.clone(),
            db_port: t.db_port,
            reason: trf(Msg::SshConnectionClosed, &[("msg", &e)]),
        }),
        Err(_) => t.tunnel.set_forward_failed(timed_out(&t.hop, t.limit)),
    }
}
