//! A time limit that stops counting while the user is being asked
//! something.

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

/// A time budget shared by the steps of one SSH network stage. The budget
/// counts only the time that was not paused since [`Deadline::new`]:
/// [`Deadline::pause`] stops the clock while a question waits for the
/// user. Clones share the same clock.
#[derive(Clone)]
pub struct Deadline {
    inner: Arc<Inner>,
}

struct Inner {
    limit: Duration,
    clock: Mutex<Clock>,
    /// Woken whenever the clock is paused or resumed.
    changed: Notify,
}

struct Clock {
    /// Time counted before `running_since`.
    spent: Duration,
    /// When the clock last started running; `None` while paused.
    running_since: Option<Instant>,
    /// Pauses held ([`PauseGuard`]s alive).
    pauses: usize,
}

/// The budget of a [`Deadline`] ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elapsed;

impl std::fmt::Display for Elapsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("deadline elapsed")
    }
}

impl std::error::Error for Elapsed {}

/// Keeps a [`Deadline`]'s clock stopped until it is dropped.
#[must_use = "the clock runs again as soon as the guard is dropped"]
pub struct PauseGuard {
    inner: Arc<Inner>,
}

impl Deadline {
    /// A budget of `limit`, counting from now.
    pub fn new(limit: Duration) -> Deadline {
        Deadline {
            inner: Arc::new(Inner {
                limit,
                clock: Mutex::new(Clock {
                    spent: Duration::ZERO,
                    running_since: Some(Instant::now()),
                    pauses: 0,
                }),
                changed: Notify::new(),
            }),
        }
    }

    /// The budget this deadline was created with.
    pub fn limit(&self) -> Duration {
        self.inner.limit
    }

    /// Runs `f` until it finishes or the budget runs out. Paused time does
    /// not count, so `f` may wait on the user for as long as it takes.
    pub async fn run<F: Future>(&self, f: F) -> Result<F::Output, Elapsed> {
        tokio::pin!(f);
        loop {
            // Registered before the clock is read, so a pause or resume in
            // between still wakes this loop.
            let changed = self.inner.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            match self.remaining() {
                Some(left) if left.is_zero() => return Err(Elapsed),
                Some(left) => tokio::select! {
                    out = &mut f => return Ok(out),
                    () = tokio::time::sleep(left) => {}
                    () = &mut changed => {}
                },
                None => tokio::select! {
                    out = &mut f => return Ok(out),
                    () = &mut changed => {}
                },
            }
        }
    }

    /// Stops the clock until the guard is dropped. Nested pauses count
    /// once.
    pub fn pause(&self) -> PauseGuard {
        {
            let mut clock = self.clock();
            if let Some(since) = clock.running_since.take() {
                clock.spent += since.elapsed();
            }
            clock.pauses += 1;
        }
        self.inner.changed.notify_waiters();
        PauseGuard {
            inner: self.inner.clone(),
        }
    }

    /// The budget left; `None` while paused.
    fn remaining(&self) -> Option<Duration> {
        let clock = self.clock();
        let since = clock.running_since?;
        Some(
            self.inner
                .limit
                .saturating_sub(clock.spent + since.elapsed()),
        )
    }

    fn clock(&self) -> MutexGuard<'_, Clock> {
        self.inner.clock()
    }
}

impl Inner {
    fn clock(&self) -> MutexGuard<'_, Clock> {
        self.clock.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for PauseGuard {
    fn drop(&mut self) {
        {
            let mut clock = self.inner.clock();
            clock.pauses = clock.pauses.saturating_sub(1);
            if clock.pauses == 0 {
                clock.running_since = Some(Instant::now());
            }
        }
        self.inner.changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::sleep;

    #[tokio::test(start_paused = true)]
    async fn pause_excludes_prompt_time() {
        let d = Deadline::new(Duration::from_secs(1));
        let work = async {
            {
                let _asking = d.pause();
                sleep(Duration::from_secs(10)).await;
            }
            sleep(Duration::from_millis(500)).await;
            7
        };
        assert_eq!(d.run(work).await, Ok(7));

        let d = Deadline::new(Duration::from_secs(1));
        assert_eq!(
            d.run(sleep(Duration::from_millis(1500))).await,
            Err(Elapsed)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn budget_is_shared_across_runs_and_pauses_nest() {
        let d = Deadline::new(Duration::from_secs(1));
        assert!(d.run(sleep(Duration::from_millis(600))).await.is_ok());
        let outer = d.pause();
        let inner = d.pause();
        drop(inner);
        // Still paused: the outer guard holds the clock.
        sleep(Duration::from_secs(5)).await;
        drop(outer);
        assert_eq!(d.run(sleep(Duration::from_millis(600))).await, Err(Elapsed));
    }

    #[tokio::test(start_paused = true)]
    async fn a_pause_from_another_clone_stops_a_running_wait() {
        let d = Deadline::new(Duration::from_secs(1));
        let other = d.clone();
        let asker = tokio::spawn(async move {
            sleep(Duration::from_millis(200)).await;
            let _g = other.pause();
            sleep(Duration::from_secs(30)).await;
        });
        let out = d
            .run(async {
                sleep(Duration::from_millis(900)).await;
                // Only 200 ms of the budget were used before the pause.
                let _ = asker.await;
                sleep(Duration::from_millis(700)).await;
            })
            .await;
        assert_eq!(out, Ok(()));
    }
}
