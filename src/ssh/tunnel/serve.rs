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
use crate::ssh::hop::Login;
use crate::ssh::SshError;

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

/// Serves the tunnel until it closes, then closes it: no new lease, its
/// slot forgotten, every forwarded connection dropped, goodbye to the
/// servers (unless they are gone), the socket directory removed.
pub(super) async fn serve(s: Served, est: Established) {
    let Established {
        logins,
        listener,
        dir,
        summary,
        ..
    } = est;
    let logins: Vec<Arc<Login>> = logins.into_iter().map(Arc::new).collect();
    let Some(last) = logins.last().cloned() else {
        // Invariant: a chain has at least one hop.
        return;
    };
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
                    forwards.spawn(forward(
                        last.clone(),
                        stream,
                        s.db_host.clone(),
                        s.db_port,
                        s.tunnel.clone(),
                    ));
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
    lock(&s.tunnel.life).closed = true;
    if let Some(m) = s.manager.upgrade() {
        m.remove(s.id);
    }
    if let End::Lost = end {
        s.tunnel.set_lost(lost_reason(&logins, &summary.hops));
    }
    drop(listener);
    forwards.abort_all();
    while forwards.join_next().await.is_some() {}
    if !matches!(end, End::Lost) {
        for login in logins.iter().rev() {
            let _ = tokio::time::timeout(GOODBYE, login.disconnect()).await;
        }
    }
    drop(last);
    drop(logins);
    drop(dir);
}

/// Sleeps until `at`; never wakes without one.
async fn sleep_until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Why the tunnel went down: the first hop (closest to us) that ended
/// with a reason, `{hop}: {reason}`.
fn lost_reason(logins: &[Arc<Login>], hops: &[crate::ssh::HopLabel]) -> String {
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

/// Forwards one connection to the database over a new channel of the last
/// hop. A refused channel closes the connection and is kept as the reason
/// the driver will show.
async fn forward(
    last: Arc<Login>,
    mut stream: Stream,
    db_host: String,
    db_port: u16,
    tunnel: Arc<Shared>,
) {
    match last.open_direct(&db_host, db_port).await {
        Ok(channel) => {
            let mut channel = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut channel).await;
        }
        Err(russh::Error::ChannelOpenFailure(failure)) => tunnel.set_lost(
            SshError::ForwardRefused {
                db_host,
                db_port,
                reason: failure.description().to_owned(),
            }
            .localized(),
        ),
        Err(e) => tunnel.set_lost(trf(Msg::SshConnectionClosed, &[("msg", &e)])),
    }
}
