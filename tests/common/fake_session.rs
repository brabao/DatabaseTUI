//! A scripted [`Session`] for worker tests. Each statement behaves according
//! to its text, and every call the worker makes is logged:
//!
//! - `long`: runs until a cancel reaches it, then fails with `Cancelled`.
//! - `hang`: never returns, whatever happens.
//! - `sleep {ms}`: runs `ms` milliseconds ignoring cancels, then succeeds.
//! - `rows {n}` / `rows {n} drain {ms}`: a query streaming `n` rows in
//!   batches of 100. Once the consumer is gone it stops sending and
//!   "drains" for `ms` milliseconds (default 0); a cancel ends it with
//!   `Cancelled` at any point.
//! - `lost`: fails with `ConnectionLost`.
//! - `panic`: panics with `fake session exploded`.
//! - anything else: succeeds without a result set, unless the [`Tracker`]
//!   (when the fake has one) refuses it.
//!
//! An EXPLAIN behaves the same way by its text: `long`, `hang`,
//! `sleep {ms}` and `lost` as above, `bad` fails with a query error at
//! position 0, and `gated` ignores cancels until [`Probe::open_gate`], then
//! answers its plan; anything else answers [`fake_plan`].
//!
//! The log holds `execute:{sql}`, `refused:{sql}`, `cancel` (when a
//! cancellation starts), `commit`, `rollback`, `set_mode:{mode:?}`,
//! `use:{db}`, `sync`, `explain:{sql}` or `explain analyze:{sql}` (when an
//! EXPLAIN starts), `explained:{sql}` (when it returns, whatever its
//! outcome) and `drop` (when the worker lets the session go).

use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use databasetui::db::tx::{Before, Tracker};
use databasetui::db::types::*;
use databasetui::db::{CancelHandle, DbError, Release, Session};
use databasetui::i18n::Msg;
use databasetui::plan::{PlanFormat, PlanNote, RawPlan};
use tokio::sync::Notify;

/// How the fake's cancellation future behaves once started.
#[derive(Debug, Clone, Copy)]
pub enum CancelMode {
    /// Completes at once.
    Immediate,
    /// Completes after this long.
    Delay(Duration),
    /// Never completes.
    Hang,
    /// Panics with `cancel exploded`.
    Panic,
}

/// What the test keeps to observe the fake after the worker took it.
#[derive(Clone, Default)]
pub struct Probe {
    log: Arc<Mutex<Vec<String>>>,
    cancel_done: Arc<Mutex<Option<Instant>>>,
    gate: Arc<Notify>,
}

impl Probe {
    /// Everything logged so far.
    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    /// How many log lines equal `line`.
    pub fn count(&self, line: &str) -> usize {
        self.log().iter().filter(|l| *l == line).count()
    }

    /// When the last cancellation future completed.
    pub fn cancel_done(&self) -> Option<Instant> {
        *self.cancel_done.lock().unwrap()
    }

    /// Lets a `gated` EXPLAIN (running or not started yet) return.
    pub fn open_gate(&self) {
        self.gate.notify_one();
    }

    fn push(&self, line: String) {
        self.log.lock().unwrap().push(line);
    }
}

/// The scripted session.
pub struct FakeSession {
    probe: Probe,
    tracker: Option<Tracker>,
    tx: TxState,
    release: Release,
    cancel: CancelMode,
    database: Option<String>,
    synced: SyncedState,
    last_sql: String,
    version: ServerVersion,
    /// Set by the synchronous part of a cancellation.
    cancel_requested: Arc<AtomicBool>,
    /// Woken by the synchronous part of a cancellation.
    cancelled: Arc<Notify>,
}

impl FakeSession {
    /// A PostgreSQL-like fake in database `app`, idle, that cancels at once.
    pub fn new() -> (FakeSession, Probe) {
        let probe = Probe::default();
        let fake = FakeSession {
            probe: probe.clone(),
            tracker: None,
            tx: TxState::Idle,
            release: Release::CancelThenDrain,
            cancel: CancelMode::Immediate,
            database: Some("app".into()),
            synced: SyncedState::default(),
            last_sql: String::new(),
            version: ServerVersion::new(Product::Postgres, "16.4".into()),
            cancel_requested: Arc::default(),
            cancelled: Arc::default(),
        };
        (fake, probe)
    }

    /// Follows (and reports) the transaction state with `t`.
    pub fn tracker(mut self, t: Tracker) -> Self {
        self.tracker = Some(t);
        self
    }

    /// Reports `tx` as the transaction state (without a tracker).
    pub fn tx(mut self, tx: TxState) -> Self {
        self.tx = tx;
        self
    }

    /// Answers `r` to `release_policy`.
    pub fn release(mut self, r: Release) -> Self {
        self.release = r;
        self
    }

    /// Cancels this way.
    pub fn cancel(mut self, c: CancelMode) -> Self {
        self.cancel = c;
        self
    }

    /// What `sync_state` reports (and adopts).
    pub fn synced(mut self, s: SyncedState) -> Self {
        self.synced = s;
        self
    }

    fn summary(kind: StatementKind) -> ExecSummary {
        ExecSummary {
            kind,
            rows_affected: None,
            extra_results: 0,
        }
    }

    /// Streams `n` rows, then drains for `drain` once the consumer left.
    async fn rows(
        &mut self,
        n: usize,
        drain: Duration,
        sink: RowSink,
    ) -> Result<ExecSummary, DbError> {
        let col = Column {
            name: "x".into(),
            type_name: "int".into(),
        };
        let mut open = sink.send(SinkMsg::Columns(vec![col])).await.is_ok();
        let mut i = 0;
        while open && i < n {
            let batch: Vec<Vec<Value>> = (i..(i + 100).min(n))
                .map(|x| vec![Value::Int(x as i64)])
                .collect();
            i += batch.len();
            tokio::select! {
                r = sink.send(SinkMsg::Rows(batch)) => open = r.is_ok(),
                _ = self.cancelled.notified() => return Err(DbError::Cancelled),
            }
            if self.cancel_requested.load(Ordering::SeqCst) {
                return Err(DbError::Cancelled);
            }
        }
        if !open {
            tokio::select! {
                _ = tokio::time::sleep(drain) => {}
                _ = self.cancelled.notified() => return Err(DbError::Cancelled),
            }
            if self.cancel_requested.load(Ordering::SeqCst) {
                return Err(DbError::Cancelled);
            }
        }
        Ok(Self::summary(StatementKind::Select))
    }
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        self.probe.push("drop".into());
    }
}

/// The plan the fake answers for `sql`: one SQLite node, `SCAN {sql}` (an
/// ANALYZE gets the estimate and [`PlanNote::NoAnalyze`]).
pub fn fake_plan(sql: &str, analyze: bool) -> RawPlan {
    RawPlan {
        format: PlanFormat::SqliteRows,
        text: format!("2|0|SCAN {sql}"),
        analyzed: false,
        notes: if analyze {
            vec![PlanNote::NoAnalyze]
        } else {
            Vec::new()
        },
    }
}

/// `n` in `"{prefix} {n}"`.
fn arg<T: FromStr>(sql: &str, prefix: &str) -> Option<T> {
    sql.strip_prefix(prefix)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

#[async_trait]
impl Session for FakeSession {
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
        self.cancel_requested.store(false, Ordering::SeqCst);
        if let Some(t) = &self.tracker {
            if t.before(sql) == Before::Refuse {
                self.probe.push(format!("refused:{sql}"));
                return Err(DbError::Refused(Msg::TxBlocksStatement));
            }
        }
        self.probe.push(format!("execute:{sql}"));
        self.last_sql = sql.to_string();
        let res = if sql == "long" {
            self.cancelled.notified().await;
            Err(DbError::Cancelled)
        } else if sql == "hang" {
            std::future::pending().await
        } else if sql == "lost" {
            Err(DbError::ConnectionLost("eof".into()))
        } else if sql == "panic" {
            panic!("fake session exploded");
        } else if let Some(ms) = arg::<u64>(sql, "sleep ") {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Ok(Self::summary(StatementKind::Other))
        } else if let Some(n) = arg::<usize>(sql, "rows ") {
            let drain = sql
                .split_once(" drain ")
                .and_then(|(_, ms)| ms.parse().ok())
                .map_or(Duration::ZERO, Duration::from_millis);
            self.rows(n, drain, sink).await
        } else {
            Ok(Self::summary(StatementKind::Other))
        };
        if let Some(t) = &mut self.tracker {
            let lost = matches!(res, Err(DbError::ConnectionLost(_)));
            t.after(sql, res.is_ok(), lost);
        }
        res
    }

    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError> {
        self.cancel_requested.store(false, Ordering::SeqCst);
        let what = if analyze {
            "explain analyze"
        } else {
            "explain"
        };
        self.probe.push(format!("{what}:{sql}"));
        let res = if sql == "long" {
            // Woken by the cancel, unless it already came: the flag does
            // not depend on this call waiting before the cancel's wakeup.
            if !self.cancel_requested.load(Ordering::SeqCst) {
                self.cancelled.notified().await;
            }
            Err(DbError::Cancelled)
        } else if sql == "hang" {
            std::future::pending().await
        } else if sql == "lost" {
            Err(DbError::ConnectionLost("eof".into()))
        } else if sql == "gated" {
            self.probe.gate.notified().await;
            Ok(fake_plan(sql, analyze))
        } else if sql == "bad" {
            Err(DbError::Query {
                message: "syntax error".into(),
                position: Some(0),
            })
        } else {
            if let Some(ms) = arg::<u64>(sql, "sleep ") {
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
            Ok(fake_plan(sql, analyze))
        };
        self.probe.push(format!("explained:{sql}"));
        res
    }

    fn cancel_handle(&self) -> CancelHandle {
        let probe = self.probe.clone();
        let requested = self.cancel_requested.clone();
        let cancelled = self.cancelled.clone();
        let mode = self.cancel;
        CancelHandle::new(move || {
            probe.push("cancel".into());
            requested.store(true, Ordering::SeqCst);
            cancelled.notify_one();
            let probe = probe.clone();
            Box::pin(async move {
                match mode {
                    CancelMode::Immediate => {}
                    CancelMode::Delay(d) => tokio::time::sleep(d).await,
                    CancelMode::Hang => std::future::pending::<()>().await,
                    CancelMode::Panic => panic!("cancel exploded"),
                }
                *probe.cancel_done.lock().unwrap() = Some(Instant::now());
                Ok(())
            })
        })
    }

    fn server_version(&self) -> &ServerVersion {
        &self.version
    }

    fn has_database_level(&self) -> bool {
        true
    }

    fn tx_state(&self) -> TxState {
        self.tracker.as_ref().map_or(self.tx, Tracker::state)
    }

    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError> {
        self.probe.push(format!("set_mode:{mode:?}"));
        if let Some(t) = &mut self.tracker {
            t.set_mode(mode);
        }
        Ok(())
    }

    async fn commit(&mut self) -> Result<(), DbError> {
        self.probe.push("commit".into());
        if let Some(t) = &mut self.tracker {
            t.after("COMMIT", true, false);
        }
        Ok(())
    }

    async fn rollback(&mut self) -> Result<(), DbError> {
        self.probe.push("rollback".into());
        if let Some(t) = &mut self.tracker {
            t.after("ROLLBACK", true, false);
        }
        Ok(())
    }

    async fn use_database(&mut self, db: &str) -> Result<(), DbError> {
        self.probe.push(format!("use:{db}"));
        self.database = Some(db.to_string());
        Ok(())
    }

    fn current_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    fn sync_after(&self) -> bool {
        self.tracker
            .as_ref()
            .is_some_and(|t| t.needs_sync(&self.last_sql))
    }

    async fn sync_state(&mut self) -> Result<SyncedState, DbError> {
        self.probe.push("sync".into());
        if let Some(t) = &mut self.tracker {
            t.apply_sync(&self.synced);
        }
        if let Some(db) = &self.synced.database {
            self.database = Some(db.clone());
        }
        Ok(self.synced.clone())
    }

    fn release_policy(&self, _sql: &str) -> Release {
        self.release
    }

    async fn list_databases(&mut self) -> Result<Vec<String>, DbError> {
        Err(DbError::Unsupported("fake"))
    }

    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        Err(DbError::Unsupported("fake"))
    }

    async fn list_tables(&mut self, _: &str) -> Result<Vec<TableInfo>, DbError> {
        Err(DbError::Unsupported("fake"))
    }

    async fn describe_table(&mut self, _: &str, _: &str) -> Result<TableDetail, DbError> {
        Err(DbError::Unsupported("fake"))
    }

    async fn foreign_keys(&mut self, _: &str) -> Result<Vec<ForeignKey>, DbError> {
        Err(DbError::Unsupported("fake"))
    }

    async fn search_path(&mut self) -> Result<Vec<String>, DbError> {
        Err(DbError::Unsupported("fake"))
    }

    async fn schema_columns(&mut self, _: &str) -> Result<Vec<TableColumns>, DbError> {
        Err(DbError::Unsupported("fake"))
    }
}
