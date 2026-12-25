//! Events consumed by the UI thread and the threads that produce them.

use std::sync::mpsc::{Receiver, Sender};

use crossterm::event::Event;

use crate::db::types::ServerVersion;
use crate::db::worker::{SessionEvent, SessionId};
use crate::db::DbError;
use crate::export::job::ExportEvent;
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
    /// An entry recorded before its execution ended received its final
    /// outcome (same id as the entry it replaces).
    HistoryUpdated(HistoryEntry),
    /// The history was opened; its most recent entries, newest first.
    HistoryLoaded(Vec<HistoryEntry>),
    /// The history could not be opened, read or written.
    HistoryError(String),
    /// The input thread stopped (read error, or it panicked); the app quits.
    /// Carries the error text when there is one.
    InputClosed(Option<String>),
    /// The clipboard thread answered a paste request for the tab with this
    /// id; `None` means the system clipboard could not be read (the app then
    /// pastes its internal clipboard).
    ClipboardText {
        /// Tab that asked for the text.
        tab_id: u64,
        /// Where in that tab the text goes.
        target: crate::clipboard::PasteTarget,
        /// Text read from the system clipboard.
        text: Option<String>,
    },
    /// The session (or a draft) could not be written; carries the error.
    PersistError(String),
    /// Progress or outcome of a file export.
    Export(ExportEvent),
    /// Outcome of the connection form's "Test connection".
    ConnectTest {
        /// The test run this answers (one per `Ctrl+T`); an answer for a
        /// test that was cancelled, or whose form closed, is dropped.
        form_id: u64,
        /// The server reached, or why connecting failed.
        result: Result<ServerVersion, DbError>,
        /// What the SSH tunnel went through, when the connection has one
        /// and it came up.
        tunnel: Option<crate::ssh::tunnel::TunnelSummary>,
        /// The SSH passwords and passphrases the test typed (or first
        /// used), for the form to keep until it is saved.
        ssh_secrets: Vec<crate::secrets::SshKept>,
    },
    /// What `ssh_config` resolves for the connection form's SSH fields
    /// (asked 300 ms after the last change to them).
    SshPreview {
        /// The resolution this answers; an answer for an older one, or
        /// for a form that closed, is dropped.
        form_id: u64,
        /// The SSH fields it was asked for
        /// ([`ConnectionFormState::ssh_preview_text`](crate::ui::modal::ConnectionFormState::ssh_preview_text));
        /// dropped when they changed since.
        text_for: String,
        /// The resolution, or the localized config error.
        result: Result<crate::ui::modal::SshPreview, String>,
    },
    /// What the connection form's Docker scan found, or why it could not
    /// look (see [`App::sync_docker_scan`](super::App)).
    DockerScan(Result<Vec<crate::docker::Candidate>, String>),
    /// An SSH tunnel asks the user something (sent by the
    /// [`UiPrompter`](super::ssh::UiPrompter)); the answer goes to `reply`.
    SshPrompt {
        /// Tells this question from the others.
        id: u64,
        /// The question.
        request: crate::ssh::PromptRequest,
        /// Where the answer goes (closed once the asker gave up).
        reply: super::ssh::PromptReply,
    },
    /// An event of the AI agent task answering one question of a conversation.
    Agent(
        crate::ai::agent::ConversationId,
        crate::ai::agent::AgentEvent,
    ),
    /// Saving a password in the keyring failed (why); it is kept in memory.
    KeyringStoreFailed(crate::secrets::SecretError),
    /// The keyring lookup of a provider's AI key ended: whether a key was
    /// found (it is then in the app's memory layer of secrets), or why it
    /// failed.
    AiKeyLoaded(
        crate::config::settings::ProviderKind,
        Result<bool, crate::secrets::SecretError>,
    ),
    /// The AI key could not be saved in the keyring (why); it is kept in
    /// memory.
    AiKeyNotSaved(crate::secrets::SecretError),
    /// OpenRouter's model list arrived, or why it did not.
    AiModelsLoaded(Result<Vec<crate::ai::openrouter::ModelInfo>, crate::ai::types::ProviderError>),
    /// The models of the `[ai.providers]` entry (an Ollama server) arrived,
    /// or why they did not.
    AiLocalModelsLoaded(
        String,
        Result<Vec<crate::ai::ollama::LocalModel>, crate::ai::types::ProviderError>,
    ),
    /// A background update check installed a new release, or found one it
    /// did not install.
    Update(crate::update::Outcome),
    /// Periodic wake-up when nothing else happened.
    Tick,
}

/// Sends [`AppEvent::InputClosed`] when dropped, so the app also learns
/// about an input thread that ends by panicking.
struct InputGuard {
    tx: Sender<AppEvent>,
    error: Option<String>,
}

impl Drop for InputGuard {
    fn drop(&mut self) {
        let error = self
            .error
            .take()
            .or_else(|| std::thread::panicking().then(|| "input thread panicked".to_string()));
        let _ = self.tx.send(AppEvent::InputClosed(error));
    }
}

/// Spawns a thread that blocks on terminal input and forwards every event.
/// The thread ends when reading fails or the receiver is gone; it then sends
/// [`AppEvent::InputClosed`] (also when it panics) so the app can quit.
pub fn spawn_input_thread(tx: Sender<AppEvent>) {
    std::thread::spawn(move || {
        let mut guard = InputGuard { tx, error: None };
        loop {
            match crossterm::event::read() {
                Ok(ev) => {
                    if guard.tx.send(AppEvent::Input(ev)).is_err() {
                        return;
                    }
                }
                Err(e) => {
                    guard.error = Some(e.to_string());
                    return;
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_reports_a_panicking_input_thread() {
        let (tx, rx) = std::sync::mpsc::channel();
        let h = std::thread::spawn(move || {
            let _guard = InputGuard { tx, error: None };
            panic!("boom");
        });
        assert!(h.join().is_err());
        match rx.recv().unwrap() {
            AppEvent::InputClosed(Some(e)) => assert!(e.contains("panicked")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn guard_reports_read_errors() {
        let (tx, rx) = std::sync::mpsc::channel();
        drop(InputGuard {
            tx,
            error: Some("eof".into()),
        });
        assert!(matches!(rx.recv().unwrap(), AppEvent::InputClosed(Some(e)) if e == "eof"));
    }
}
