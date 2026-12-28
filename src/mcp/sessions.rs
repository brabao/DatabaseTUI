//! The read-only sessions the MCP server keeps open between calls, one per
//! connection and database (design §7). Read-only sessions wrap each
//! statement in its own read-only transaction (or open SQLite read-only),
//! so an idle one holds no transaction and no lock.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;

use crate::config::connections::ConnectionConfig;
use crate::db::{ConnectContext, Session};
use crate::headless::run::connect;
use crate::headless::target::Target;
use crate::headless::{CliError, ErrorCode};

/// The work a call does on a session.
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = Result<T, CliError>> + Send + 'a>>;

/// A connection and database.
type Key = (String, Option<String>);

/// One cached session and the configuration it was opened with.
struct Slot {
    cfg: ConnectionConfig,
    session: tokio::sync::Mutex<Option<Box<dyn Session>>>,
    last_used: Mutex<std::time::Instant>,
}

/// The read-only sessions, shared by every call of the server.
pub struct Sessions {
    ctx: ConnectContext,
    idle: Duration,
    map: Mutex<HashMap<Key, Arc<Slot>>>,
    opened: AtomicUsize,
}

impl Sessions {
    /// No session yet; sessions unused for `idle` are closed.
    pub fn new(ctx: ConnectContext, idle: Duration) -> Sessions {
        Sessions {
            ctx,
            idle,
            map: Mutex::new(HashMap::new()),
            opened: AtomicUsize::new(0),
        }
    }

    /// The connection context of every session (and of the writes).
    pub fn ctx(&self) -> &ConnectContext {
        &self.ctx
    }

    /// How many sessions were opened so far.
    pub fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }

    /// Closes the sessions unused for longer than `idle` (not those in use).
    pub fn sweep(&self) {
        let idle = self.idle;
        let mut map = self.map.lock().unwrap_or_else(|p| p.into_inner());
        map.retain(|_, slot| {
            let last = *slot.last_used.lock().unwrap_or_else(|p| p.into_inner());
            last.elapsed() <= idle || slot.session.try_lock().is_err()
        });
    }

    /// The slot of `target` and `database`, new when there is none or the
    /// connection's configuration changed.
    fn slot(&self, target: &Target, database: Option<&str>) -> Arc<Slot> {
        let key = (target.cfg.id.clone(), database.map(str::to_owned));
        let mut map = self.map.lock().unwrap_or_else(|p| p.into_inner());
        match map.get(&key) {
            Some(slot) if slot.cfg == target.cfg => Arc::clone(slot),
            _ => {
                let slot = Arc::new(Slot {
                    cfg: target.cfg.clone(),
                    session: tokio::sync::Mutex::new(None),
                    last_used: Mutex::new(std::time::Instant::now()),
                });
                map.insert(key, Arc::clone(&slot));
                slot
            }
        }
    }

    /// Runs `f` on the read-only session of `target` and `database`, one
    /// call at a time per session, opening it when needed. `stop` ends the
    /// wait for the session and the connecting, and so does the deadline
    /// (`f` watches the deadline and the cancel itself). After a timeout, an interruption or a lost
    /// connection the session is closed; a lost connection on a session
    /// that was already open runs `f` once more on a new one.
    pub async fn with_read<T, F>(
        &self,
        target: &Target,
        database: Option<&str>,
        deadline: Instant,
        stop: impl Future<Output = ()>,
        f: F,
    ) -> Result<T, CliError>
    where
        F: for<'a> FnMut(&'a mut dyn Session) -> BoxFut<'a, T>,
    {
        self.with_read_unless(target, database, deadline, stop, f, |_| false)
            .await
    }

    /// [`Sessions::with_read`] that also closes the session after an answer `spent` says it
    /// cannot be used again after.
    pub async fn with_read_unless<T, F>(
        &self,
        target: &Target,
        database: Option<&str>,
        deadline: Instant,
        stop: impl Future<Output = ()>,
        mut f: F,
        spent: impl Fn(&T) -> bool,
    ) -> Result<T, CliError>
    where
        F: for<'a> FnMut(&'a mut dyn Session) -> BoxFut<'a, T>,
    {
        tokio::pin!(stop);
        self.sweep();
        let slot = self.slot(target, database);
        let interrupted = || CliError::new(ErrorCode::Interrupted, "Interrupted.");
        let mut guard = tokio::select! {
            biased;
            _ = &mut stop => return Err(interrupted()),
            g = slot.session.lock() => g,
            _ = tokio::time::sleep_until(deadline) => {
                return Err(CliError::new(ErrorCode::Timeout, "Timed out.")
                    .with_hint("The server's --timeout limits each call."))
            }
        };
        let mut retried = false;
        loop {
            let reused = guard.is_some();
            if !reused {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let session = tokio::select! {
                    biased;
                    _ = &mut stop => return Err(interrupted()),
                    s = connect(target, database, &self.ctx, remaining, true) => s?,
                };
                self.opened.fetch_add(1, Ordering::SeqCst);
                *guard = Some(session);
            }
            let session = guard.as_mut().expect("opened above");
            let result = f(session.as_mut()).await;
            *slot.last_used.lock().unwrap_or_else(|p| p.into_inner()) = std::time::Instant::now();
            match result {
                Err(e)
                    if e.cancel_pending
                        || matches!(
                            e.code,
                            ErrorCode::Connection | ErrorCode::Timeout | ErrorCode::Interrupted
                        ) =>
                {
                    *guard = None;
                    if e.code == ErrorCode::Connection && reused && !retried {
                        retried = true;
                        continue;
                    }
                    return Err(e);
                }
                Ok(answer) => {
                    if spent(&answer) {
                        *guard = None;
                    }
                    return Ok(answer);
                }
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{ConnectionConfig, ConnectionParams, TxDefault};
    use crate::db::types::DriverKind;
    use crate::headless::ErrorCode;
    use crate::secrets::{MemorySecretStore, Secrets};
    use crate::ssh::{SshEnv, Tunnels};
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn ctx() -> ConnectContext {
        let env = SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
        ConnectContext::headless(
            Secrets::new(Arc::new(MemorySecretStore::new())),
            Tunnels::new(env),
        )
    }

    fn target(dir: &Path) -> Target {
        let path = dir.join("t.db");
        std::fs::write(&path, b"").unwrap();
        Target {
            cfg: ConnectionConfig {
                id: "t".into(),
                name: "t".into(),
                group: None,
                kind: DriverKind::Sqlite,
                production: false,
                transactions: TxDefault::Default,
                ai_notice_accepted: false,
                ai_notice_accepted_for: Vec::new(),
                params: ConnectionParams::Sqlite { path },
            },
            ad_hoc: false,
        }
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    fn never() -> std::future::Pending<()> {
        std::future::pending()
    }

    /// Runs `select 1` and returns its value.
    async fn one(s: &Sessions, t: &Target) -> Result<i64, CliError> {
        s.with_read(t, None, later(), never(), |session| {
            Box::pin(async move {
                let o = crate::headless::run::execute_on(
                    session,
                    DriverKind::Sqlite,
                    "select 1",
                    crate::headless::access::Plan::ReadOnly,
                    None,
                    later(),
                    never(),
                )
                .await?;
                match o.rows[0][0] {
                    crate::db::types::Value::Int(n) => Ok(n),
                    ref v => panic!("{v:?}"),
                }
            })
        })
        .await
    }

    #[tokio::test]
    async fn reuses_the_session() {
        let d = tempfile::tempdir().unwrap();
        let t = target(d.path());
        let s = Sessions::new(ctx(), Duration::from_secs(600));
        assert_eq!(one(&s, &t).await.unwrap(), 1);
        assert_eq!(one(&s, &t).await.unwrap(), 1);
        assert_eq!(s.opened(), 1);
    }

    #[tokio::test]
    async fn config_change_reopens() {
        let d = tempfile::tempdir().unwrap();
        let mut t = target(d.path());
        let s = Sessions::new(ctx(), Duration::from_secs(600));
        one(&s, &t).await.unwrap();
        t.cfg.name = "renamed".into();
        one(&s, &t).await.unwrap();
        assert_eq!(s.opened(), 2);
    }

    #[tokio::test]
    async fn idle_slot_is_closed() {
        let d = tempfile::tempdir().unwrap();
        let t = target(d.path());
        let s = Sessions::new(ctx(), Duration::ZERO);
        one(&s, &t).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        one(&s, &t).await.unwrap();
        assert_eq!(s.opened(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parallel_calls_serialize() {
        let d = tempfile::tempdir().unwrap();
        let t = Arc::new(target(d.path()));
        let s = Arc::new(Sessions::new(ctx(), Duration::from_secs(600)));
        let spans = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let (s, t, spans) = (Arc::clone(&s), Arc::clone(&t), Arc::clone(&spans));
            tasks.push(tokio::spawn(async move {
                s.with_read(&t, None, later(), never(), |_session| {
                    let spans = Arc::clone(&spans);
                    Box::pin(async move {
                        let start = Instant::now();
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        spans.lock().unwrap().push((start, Instant::now()));
                        Ok(())
                    })
                })
                .await
                .unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        let mut v = spans.lock().unwrap().clone();
        v.sort();
        assert_eq!(v.len(), 2);
        assert!(v[0].1 <= v[1].0, "overlap: {v:?}");
        assert_eq!(s.opened(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waiting_for_a_busy_session_ends_at_the_deadline() {
        let d = tempfile::tempdir().unwrap();
        let t = Arc::new(target(d.path()));
        let s = Arc::new(Sessions::new(ctx(), Duration::from_secs(600)));
        let (busy, ready) = tokio::sync::oneshot::channel();
        let first = {
            let (s, t) = (Arc::clone(&s), Arc::clone(&t));
            tokio::spawn(async move {
                let mut busy = Some(busy);
                s.with_read(&t, None, later(), never(), move |_session| {
                    let busy = busy.take();
                    Box::pin(async move {
                        if let Some(b) = busy {
                            let _ = b.send(());
                        }
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        Ok(())
                    })
                })
                .await
            })
        };
        ready.await.unwrap();
        let started = Instant::now();
        let r: Result<(), CliError> = s
            .with_read(
                &t,
                None,
                Instant::now() + Duration::from_millis(100),
                never(),
                |_| Box::pin(async { Ok(()) }),
            )
            .await;
        assert_eq!(r.unwrap_err().code, ErrorCode::Timeout);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        first.await.unwrap().unwrap();
        assert_eq!(s.opened(), 1);
    }

    #[tokio::test]
    async fn timeout_drops_the_session() {
        let d = tempfile::tempdir().unwrap();
        let t = target(d.path());
        let s = Sessions::new(ctx(), Duration::from_secs(600));
        let r: Result<(), CliError> = s
            .with_read(&t, None, later(), never(), |_| {
                Box::pin(async { Err(CliError::new(ErrorCode::Timeout, "Timed out.")) })
            })
            .await;
        assert_eq!(r.unwrap_err().code, ErrorCode::Timeout);
        one(&s, &t).await.unwrap();
        assert_eq!(s.opened(), 2);
    }

    #[tokio::test]
    async fn database_error_keeps_the_session() {
        let d = tempfile::tempdir().unwrap();
        let t = target(d.path());
        let s = Sessions::new(ctx(), Duration::from_secs(600));
        let r: Result<(), CliError> = s
            .with_read(&t, None, later(), never(), |_| {
                Box::pin(async { Err(CliError::new(ErrorCode::Database, "no such table")) })
            })
            .await;
        assert!(r.is_err());
        one(&s, &t).await.unwrap();
        assert_eq!(s.opened(), 1);
    }

    #[tokio::test]
    async fn connection_error_retries_once_on_reused() {
        let d = tempfile::tempdir().unwrap();
        let t = target(d.path());
        let s = Sessions::new(ctx(), Duration::from_secs(600));
        one(&s, &t).await.unwrap();
        let calls = AtomicUsize::new(0);
        let r = s
            .with_read(&t, None, later(), never(), |_| {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if n == 0 {
                        Err(CliError::new(ErrorCode::Connection, "connection lost"))
                    } else {
                        Ok(n)
                    }
                })
            })
            .await;
        assert_eq!(r.unwrap(), 1);
        assert_eq!(s.opened(), 2);
        // A fresh session that fails is not retried.
        let r: Result<(), CliError> = s
            .with_read(&t, None, later(), never(), |_| {
                Box::pin(async { Err(CliError::new(ErrorCode::Connection, "down")) })
            })
            .await;
        assert_eq!(r.unwrap_err().code, ErrorCode::Connection);
        assert_eq!(s.opened(), 3);
    }

    #[tokio::test]
    async fn stop_while_waiting_for_the_session() {
        let d = tempfile::tempdir().unwrap();
        let t = target(d.path());
        let s = Sessions::new(ctx(), Duration::from_secs(600));
        let r = s
            .with_read(&t, None, later(), std::future::ready(()), |_| {
                Box::pin(async { Ok(()) })
            })
            .await;
        assert_eq!(r.unwrap_err().code, ErrorCode::Interrupted);
    }
}
