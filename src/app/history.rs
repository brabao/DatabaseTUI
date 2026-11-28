//! The history writer: a tokio task that owns the [`HistoryStore`].
//!
//! It opens the store, sends the recent entries back, then appends every
//! [`NewEntry`] it receives (in order) and reports each stored entry as
//! [`AppEvent::History`]. When the store cannot be opened or written, entries
//! are still reported (unsaved, with a negative id) so the Output panel keeps
//! working for the session, and the error goes to the status bar.

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::task::JoinHandle;

use super::event::AppEvent;
use crate::output::{HistoryEntry, HistoryStore, NewEntry, HISTORY_CAP};

/// Starts the writer for the history file at `path`.
pub(super) fn spawn(
    rt: &tokio::runtime::Handle,
    path: PathBuf,
    events: Sender<AppEvent>,
) -> (UnboundedSender<NewEntry>, JoinHandle<()>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<NewEntry>();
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
        let mut unsaved_id = 0i64;
        let mut write_failed = false;
        while let Some(entry) = rx.recv().await {
            let stored = match store.as_mut() {
                Some(s) => match s.append(entry.clone()).await {
                    Ok(h) => Some(h),
                    Err(e) => {
                        // Report the first failure only, to avoid flooding.
                        if !write_failed {
                            let _ = events.send(AppEvent::HistoryError(format!("{e:#}")));
                            write_failed = true;
                        }
                        None
                    }
                },
                None => None,
            };
            let h = stored.unwrap_or_else(|| {
                unsaved_id -= 1;
                unsaved(entry, unsaved_id)
            });
            if events.send(AppEvent::History(h)).is_err() {
                break;
            }
        }
        if let Some(s) = store {
            let _ = s.close().await;
        }
    });
    (tx, task)
}

/// An entry that could not be stored, shown for this session only.
fn unsaved(e: NewEntry, id: i64) -> HistoryEntry {
    HistoryEntry {
        id,
        at: e.at,
        connection_id: e.connection_id,
        connection_name: e.connection_name,
        sql: e.sql,
        kind: e.kind,
        status: e.status,
        rows: e.rows,
        partial: e.partial,
        duration_ms: e.duration_ms,
        error: e.error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::StatementKind;
    use crate::output::RunStatus;
    use std::time::Duration;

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
        }
    }

    #[test]
    fn unopenable_store_degrades_to_unsaved_entries() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        // A directory where the file should be: opening fails.
        let path = dir.path().join("history.sqlite");
        std::fs::create_dir(&path).unwrap();
        let (etx, erx) = std::sync::mpsc::channel();
        let (tx, task) = spawn(rt.handle(), path, etx);
        let first = erx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(first, AppEvent::HistoryError(_)), "{first:?}");
        tx.send(entry("select 1")).unwrap();
        match erx.recv_timeout(Duration::from_secs(3)).unwrap() {
            AppEvent::History(h) => {
                assert!(h.id < 0);
                assert_eq!(h.sql, "select 1");
            }
            other => panic!("{other:?}"),
        }
        drop(tx);
        rt.block_on(task).unwrap();
    }

    #[test]
    fn entries_are_stored_in_order_and_reloaded() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        let (etx, erx) = std::sync::mpsc::channel();
        let (tx, task) = spawn(rt.handle(), path.clone(), etx);
        assert!(matches!(
            erx.recv_timeout(Duration::from_secs(3)).unwrap(),
            AppEvent::HistoryLoaded(v) if v.is_empty()
        ));
        for i in 0..5 {
            tx.send(entry(&format!("select {i}"))).unwrap();
        }
        for i in 0..5 {
            match erx.recv_timeout(Duration::from_secs(3)).unwrap() {
                AppEvent::History(h) => assert_eq!(h.sql, format!("select {i}")),
                other => panic!("{other:?}"),
            }
        }
        drop(tx);
        rt.block_on(task).unwrap();
        let (etx, erx) = std::sync::mpsc::channel();
        let (_tx, _task) = spawn(rt.handle(), path, etx);
        match erx.recv_timeout(Duration::from_secs(3)).unwrap() {
            AppEvent::HistoryLoaded(v) => {
                assert_eq!(v.len(), 5);
                assert_eq!(v[0].sql, "select 4");
            }
            other => panic!("{other:?}"),
        }
    }
}
