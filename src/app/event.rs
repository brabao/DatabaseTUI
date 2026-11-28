//! Events consumed by the UI thread and the threads that produce them.

use std::sync::mpsc::{Receiver, Sender};

use crossterm::event::Event;

use crate::db::worker::{SessionEvent, SessionId};
use crate::output::HistoryEntry;

/// Everything the UI loop reacts to.
#[derive(Debug, Clone)]
pub enum AppEvent {
    /// A terminal event (key, paste, resize, ...).
    Input(Event),
    /// An event from a session worker.
    Session(SessionId, SessionEvent),
    /// An execution was recorded in the history.
    History(HistoryEntry),
    /// The history was opened; its most recent entries, newest first.
    HistoryLoaded(Vec<HistoryEntry>),
    /// The history could not be opened, read or written.
    HistoryError(String),
    /// Periodic wake-up when nothing else happened.
    Tick,
}

/// Spawns a thread that blocks on terminal input and forwards every event.
/// The thread ends when reading fails or the receiver is gone.
pub fn spawn_input_thread(tx: Sender<AppEvent>) {
    std::thread::spawn(move || loop {
        match crossterm::event::read() {
            Ok(ev) => {
                if tx.send(AppEvent::Input(ev)).is_err() {
                    return;
                }
            }
            Err(_) => return,
        }
    });
}

/// Spawns a thread that wraps session-worker events into [`AppEvent::Session`].
/// It ends once every worker sender is gone or the UI receiver is dropped.
pub fn spawn_session_forwarder(rx: Receiver<(SessionId, SessionEvent)>, tx: Sender<AppEvent>) {
    std::thread::spawn(move || {
        for (id, ev) in rx {
            if tx.send(AppEvent::Session(id, ev)).is_err() {
                return;
            }
        }
    });
}
