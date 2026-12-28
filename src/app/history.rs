//! The history writer: a tokio task that owns the [`HistoryStore`].
//!
//! It opens the store, sends the recent entries back, then applies every
//! [`HistoryCommand`] it receives, in order. Each appended entry is reported
//! as [`AppEvent::History`]; an entry appended under a key can later receive
//! its final outcome through [`HistoryCommand::Update`], reported as
//! [`AppEvent::HistoryUpdated`] (a paged query is recorded at its first page
//! and updated when it ends). When the store cannot be opened or written,
//! entries are still reported (unsaved, with a negative id) so the Output
//! panel keeps working for the session, and the error goes to the status bar.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::task::JoinHandle;

use super::event::AppEvent;
use crate::output::{EntryUpdate, HistoryEntry, HistoryStore, NewEntry, HISTORY_CAP};

/// Entries the writer keeps waiting for an update; the oldest is forgotten
/// beyond this (its update, if it ever comes, is then ignored).
const MAX_TRACKED: usize = 256;

/// A request for the history writer.
#[derive(Debug, Clone, PartialEq)]
pub enum HistoryCommand {
    /// Records an entry. With a key, the entry may later be updated by
    /// [`HistoryCommand::Update`] with the same key.
    Append {
        /// Caller-chosen key for a later update.
        key: Option<u64>,
        /// The entry.
        entry: NewEntry,
    },
    /// Records the final outcome of the entry appended under `key` (once;
    /// the key is then forgotten). Unknown keys are ignored.
    Update {
        /// Key given to the earlier `Append`.
        key: u64,
        /// The final outcome.
        update: EntryUpdate,
    },
}

/// Starts the writer for the history file at `path`.
pub(super) fn spawn(
    rt: &tokio::runtime::Handle,
    path: PathBuf,
    events: Sender<AppEvent>,
) -> (UnboundedSender<HistoryCommand>, JoinHandle<()>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<HistoryCommand>();
    let task = rt.spawn(async move {
        let mut store = match HistoryStore::open(&path, HISTORY_CAP).await {
            Ok(s) => Some(s),
            Err(e) => {
                let _ = events.send(AppEvent::HistoryError(format!("{e:#}")));
                None
            }
        };
        if let Some(s) = store.as_mut() {
            match s.recent(HISTORY_CAP).await {
                Ok(entries) => {
                    let _ = events.send(AppEvent::HistoryLoaded(entries));
                }
                Err(e) => {
                    let _ = events.send(AppEvent::HistoryError(format!("{e:#}")));
                }
            }
        }
        let mut w = Writer {
            store,
            events,
            unsaved_id: 0,
            write_failed: false,
            tracked: VecDeque::new(),
        };
        while let Some(cmd) = rx.recv().await {
            let ok = match cmd {
                HistoryCommand::Append { key, entry } => w.append(key, entry).await,
                HistoryCommand::Update { key, update } => w.update(key, &update).await,
            };
            if !ok {
                break;
            }
        }
        if let Some(s) = w.store {
            let _ = s.close().await;
        }
    });
    (tx, task)
}

/// State of the writer task.
struct Writer {
    store: Option<HistoryStore>,
    events: Sender<AppEvent>,
    /// Last id given to an unsaved entry (counting down from -1).
    unsaved_id: i64,
    /// Whether a write error was already reported.
    write_failed: bool,
    /// Entries appended under a key, oldest first, awaiting their update.
    tracked: VecDeque<(u64, HistoryEntry)>,
}

impl Writer {
    /// Reports the first write failure only, to avoid flooding.
    fn write_error(&mut self, e: &anyhow::Error) {
        if !self.write_failed {
            let _ = self.events.send(AppEvent::HistoryError(format!("{e:#}")));
            self.write_failed = true;
        }
    }

    /// Stores (or keeps unsaved) and reports `entry`; `false` once the UI
    /// is gone.
    async fn append(&mut self, key: Option<u64>, entry: NewEntry) -> bool {
        let stored = match self.store.as_mut() {
            Some(s) => match s.append(entry.clone()).await {
                Ok(h) => Some(h),
                Err(e) => {
                    self.write_error(&e);
                    None
                }
            },
            None => None,
        };
        let h = stored.unwrap_or_else(|| {
            self.unsaved_id -= 1;
            HistoryEntry::from_new(self.unsaved_id, entry)
        });
        if let Some(k) = key {
            self.tracked.push_back((k, h.clone()));
            if self.tracked.len() > MAX_TRACKED {
                self.tracked.pop_front();
            }
        }
        self.events.send(AppEvent::History(h)).is_ok()
    }

    /// Applies `u` to the entry appended under `key` (in the store when it
    /// was saved) and reports it; `false` once the UI is gone.
    async fn update(&mut self, key: u64, u: &EntryUpdate) -> bool {
        let Some(i) = self.tracked.iter().position(|(k, _)| *k == key) else {
            return true;
        };
        let Some((_, mut h)) = self.tracked.remove(i) else {
            return true;
        };
        let stored = match self.store.as_mut() {
            Some(s) if h.id > 0 => match s.update(h.id, u).await {
                Ok(updated) => Some(updated),
                Err(e) => {
                    self.write_error(&e);
                    None
                }
            },
            _ => None,
        };
        let updated = stored.unwrap_or_else(|| {
            h.apply(u);
            h
        });
        self.events.send(AppEvent::HistoryUpdated(updated)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::StatementKind;
    use crate::output::{EntryUpdate, RunSource, RunStatus};

    fn entry(sql: &str) -> NewEntry {
        NewEntry {
            at: jiff::Timestamp::now(),
            connection_id: "c".into(),
            connection_name: "c".into(),
            sql: sql.into(),
            kind: StatementKind::Select,
            status: RunStatus::Ok,
            rows: Some(1),
            partial: false,
            duration_ms: 1,
            error: None,
            tab_key: Some("t1".into()),
            stmt_offset: None,
            error_pos: None,
            database: None,
            source: RunSource::User,
        }
    }

    fn append(sql: &str) -> HistoryCommand {
        HistoryCommand::Append {
            key: None,
            entry: entry(sql),
        }
    }

    /// Runs a writer over `path` to completion: sends `cmds`, closes the
    /// channel and waits for the task, then returns every event it reported.
    /// No timeouts: the task ends once its input is closed and drained.
    fn run_writer(
        rt: &tokio::runtime::Runtime,
        path: PathBuf,
        cmds: Vec<HistoryCommand>,
    ) -> Vec<AppEvent> {
        let (etx, erx) = std::sync::mpsc::channel();
        let (tx, task) = spawn(rt.handle(), path, etx);
        for c in cmds {
            tx.send(c).unwrap();
        }
        drop(tx);
        rt.block_on(task).unwrap();
        erx.try_iter().collect()
    }

    #[test]
    fn unopenable_store_degrades_to_unsaved_entries() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        // A directory where the file should be: opening fails.
        let path = dir.path().join("history.sqlite");
        std::fs::create_dir(&path).unwrap();
        let events = run_writer(&rt, path, vec![append("select 1")]);
        assert_eq!(events.len(), 2, "{events:?}");
        assert!(matches!(events[0], AppEvent::HistoryError(_)), "{events:?}");
        match &events[1] {
            AppEvent::History(h) => {
                assert!(h.id < 0);
                assert_eq!(h.sql, "select 1");
                assert_eq!(h.tab_key.as_deref(), Some("t1"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn entries_are_stored_in_order_and_reloaded() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        let sqls: Vec<String> = (0..5).map(|i| format!("select {i}")).collect();
        let cmds = sqls.iter().map(|s| append(s)).collect();
        let events = run_writer(&rt, path.clone(), cmds);
        assert_eq!(events.len(), 6, "{events:?}");
        assert!(
            matches!(&events[0], AppEvent::HistoryLoaded(v) if v.is_empty()),
            "{events:?}"
        );
        for (ev, want) in events[1..].iter().zip(&sqls) {
            match ev {
                AppEvent::History(h) => {
                    assert_eq!(&h.sql, want);
                    assert!(h.id > 0);
                }
                other => panic!("{other:?}"),
            }
        }

        let events = run_writer(&rt, path, Vec::new());
        match events.as_slice() {
            [AppEvent::HistoryLoaded(v)] => {
                assert_eq!(v.len(), 5);
                assert_eq!(v[0].sql, "select 4");
            }
            other => panic!("{other:?}"),
        }
    }

    /// `Append { key: Some(7) }` then `Update { key: 7 }`, plus an update
    /// for a key that was never appended (ignored).
    fn append_then_update() -> Vec<HistoryCommand> {
        let mut first = entry("select x from n");
        first.rows = Some(500);
        first.partial = true;
        first.duration_ms = 12;
        let update = EntryUpdate {
            kind: None,
            status: RunStatus::Ok,
            rows: Some(1200),
            partial: false,
            error: None,
        };
        vec![
            HistoryCommand::Append {
                key: Some(7),
                entry: first,
            },
            HistoryCommand::Update {
                key: 7,
                update: update.clone(),
            },
            // Already applied: the key is gone.
            HistoryCommand::Update { key: 7, update },
        ]
    }

    /// The `History` and `HistoryUpdated` events of a writer run.
    fn appended_and_updated(events: &[AppEvent]) -> (HistoryEntry, HistoryEntry) {
        let appended: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AppEvent::History(h) => Some(h.clone()),
                _ => None,
            })
            .collect();
        let updated: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AppEvent::HistoryUpdated(h) => Some(h.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(appended.len(), 1, "{events:?}");
        assert_eq!(updated.len(), 1, "{events:?}");
        (appended[0].clone(), updated[0].clone())
    }

    #[test]
    fn update_after_append_emits_updated_entry() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        let events = run_writer(&rt, path.clone(), append_then_update());
        let (e, e2) = appended_and_updated(&events);
        assert!(e.id > 0);
        assert_eq!(e2.id, e.id);
        assert_eq!((e.rows, e.partial), (Some(500), true));
        assert_eq!((e2.rows, e2.partial), (Some(1200), false));
        assert_eq!(e2.duration_ms, 12);
        // The update reached the file.
        let events = run_writer(&rt, path, Vec::new());
        match events.as_slice() {
            [AppEvent::HistoryLoaded(v)] => assert_eq!(v.as_slice(), [e2]),
            other => panic!("{other:?}"),
        }

        // Unopenable store: the unsaved copy is updated, same negative id.
        let path = dir.path().join("dir.sqlite");
        std::fs::create_dir(&path).unwrap();
        let events = run_writer(&rt, path, append_then_update());
        let (e, e2) = appended_and_updated(&events);
        assert!(e.id < 0);
        assert_eq!(e2.id, e.id);
        assert_eq!((e2.rows, e2.partial), (Some(1200), false));
        assert_eq!(e2.duration_ms, 12);
    }

    #[test]
    fn tracked_keys_are_bounded() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        let n = MAX_TRACKED as u64 + 1;
        let update = EntryUpdate {
            kind: None,
            status: RunStatus::Ok,
            rows: Some(9),
            partial: false,
            error: None,
        };
        let mut cmds: Vec<HistoryCommand> = (0..n)
            .map(|k| HistoryCommand::Append {
                key: Some(k),
                entry: entry(&format!("select {k}")),
            })
            .collect();
        // Key 0 was dropped as the oldest; key 1 is still tracked.
        for key in [0, 1] {
            cmds.push(HistoryCommand::Update {
                key,
                update: update.clone(),
            });
        }
        let events = run_writer(&rt, path, cmds);
        let updated: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                AppEvent::HistoryUpdated(h) => Some(h.sql.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(updated, ["select 1"]);
    }
}
