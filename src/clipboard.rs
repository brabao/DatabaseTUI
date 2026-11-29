//! System clipboard access: OSC 52 through the terminal plus, when a local
//! desktop clipboard is reachable, `arboard` on a dedicated thread.
//!
//! The UI thread never touches `arboard`: requests travel over an mpsc
//! channel to a thread named `clipboard`, created on first use, and answers
//! come back as [`AppEvent::ClipboardText`].

use std::sync::mpsc::{self, Sender};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::app::event::AppEvent;

/// Largest base64 payload (bytes) sent in one OSC 52 sequence; terminals
/// commonly drop bigger ones.
pub const OSC52_MAX: usize = 1_000_000;

/// How copies reach the system clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipboardMode {
    /// OSC 52, plus the system clipboard when one is available.
    #[default]
    Auto,
    /// Only OSC 52 (works over SSH).
    Osc52,
    /// Only the system clipboard (falls back to OSC 52 when unavailable).
    System,
}

/// The OSC 52 "set clipboard" sequence for `text`, or `None` when its base64
/// form exceeds [`OSC52_MAX`].
pub fn osc52_sequence(text: &str) -> Option<String> {
    let encoded = STANDARD.encode(text);
    (encoded.len() <= OSC52_MAX).then(|| format!("\x1b]52;c;{encoded}\x07"))
}

/// Whether a local system clipboard is probably usable, given an environment
/// lookup: never over SSH; always on macOS; otherwise needs a display server.
pub fn system_available(get_env: impl Fn(&str) -> Option<String>) -> bool {
    let set = |k: &str| get_env(k).is_some_and(|v| !v.is_empty());
    if set("SSH_CONNECTION") || set("SSH_TTY") {
        return false;
    }
    if cfg!(target_os = "macos") {
        return true;
    }
    set("DISPLAY") || set("WAYLAND_DISPLAY")
}

/// Outcome of [`Clipboard::copy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyResult {
    /// The text was handed to a clipboard channel.
    Copied,
    /// Too big for OSC 52 and no system clipboard in use: only the internal
    /// clipboard has it.
    TooLargeForTerminal,
}

/// Request to the clipboard thread.
enum ClipRequest {
    Set(String),
    Get { tab_id: u64 },
}

/// The clipboard: an internal buffer, queued OSC 52 output and (lazily) a
/// thread talking to the system clipboard.
pub struct Clipboard {
    mode: ClipboardMode,
    events: Sender<AppEvent>,
    available: bool,
    internal: String,
    pending: Vec<String>,
    thread: Option<Sender<ClipRequest>>,
}

impl Clipboard {
    /// Creates a clipboard; availability comes from the process environment.
    pub fn new(mode: ClipboardMode, events: Sender<AppEvent>) -> Clipboard {
        Self::with_availability(mode, events, system_available(|k| std::env::var(k).ok()))
    }

    fn with_availability(
        mode: ClipboardMode,
        events: Sender<AppEvent>,
        available: bool,
    ) -> Clipboard {
        Clipboard {
            mode,
            events,
            available,
            internal: String::new(),
            pending: Vec::new(),
            thread: None,
        }
    }

    fn use_system(&self) -> bool {
        self.available && self.mode != ClipboardMode::Osc52
    }

    /// Copies `text`: always into the internal clipboard, then through OSC 52
    /// (queued for [`Clipboard::take_terminal_output`]) and/or the system
    /// clipboard according to the mode.
    pub fn copy(&mut self, text: String) -> CopyResult {
        let system = self.use_system();
        let osc = self.mode != ClipboardMode::System || !system;
        let mut skipped = false;
        if osc {
            match osc52_sequence(&text) {
                Some(seq) => self.pending.push(seq),
                None => skipped = true,
            }
        }
        if system {
            self.send(ClipRequest::Set(text.clone()));
        }
        self.internal = text;
        if skipped && !self.use_system() {
            CopyResult::TooLargeForTerminal
        } else {
            CopyResult::Copied
        }
    }

    /// Asks for the clipboard text for `tab_id`. Returns the internal
    /// clipboard right away when there is no system clipboard; otherwise the
    /// answer arrives as [`AppEvent::ClipboardText`] and this returns `None`.
    pub fn request_paste(&mut self, tab_id: u64) -> Option<String> {
        if self.use_system() && self.send(ClipRequest::Get { tab_id }) {
            None
        } else {
            Some(self.internal.clone())
        }
    }

    /// The internal clipboard.
    pub fn internal(&self) -> &str {
        &self.internal
    }

    /// OSC 52 sequences queued since the last call; the caller writes them to
    /// the terminal.
    pub fn take_terminal_output(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending)
    }

    /// Sends to the thread, starting it first when needed. A failure turns
    /// the system clipboard off and returns `false`.
    fn send(&mut self, req: ClipRequest) -> bool {
        if self.thread.is_none() {
            let (tx, rx) = mpsc::channel();
            let events = self.events.clone();
            let spawned = std::thread::Builder::new()
                .name("clipboard".into())
                .spawn(move || clipboard_thread(rx, events));
            if spawned.is_err() {
                self.available = false;
                return false;
            }
            self.thread = Some(tx);
        }
        let ok = self.thread.as_ref().is_some_and(|t| t.send(req).is_ok());
        if !ok {
            self.thread = None;
            self.available = false;
        }
        ok
    }
}

/// Body of the `clipboard` thread. Creates the `arboard` handle on the first
/// request; when that fails the system clipboard stays off (sets are dropped,
/// reads answer `None`).
fn clipboard_thread(rx: mpsc::Receiver<ClipRequest>, events: Sender<AppEvent>) {
    let mut handle: Option<Option<arboard::Clipboard>> = None;
    for req in rx {
        let clip = handle
            .get_or_insert_with(|| arboard::Clipboard::new().ok())
            .as_mut();
        match req {
            ClipRequest::Set(text) => {
                if let Some(c) = clip {
                    let _ = c.set_text(text);
                }
            }
            ClipRequest::Get { tab_id } => {
                let text = clip.and_then(|c| c.get_text().ok());
                if events
                    .send(AppEvent::ClipboardText { tab_id, text })
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(mode: ClipboardMode, available: bool) -> Clipboard {
        let (tx, _rx) = mpsc::channel();
        Clipboard::with_availability(mode, tx, available)
    }

    #[test]
    fn osc52_encodes() {
        assert_eq!(osc52_sequence("hi"), Some("\x1b]52;c;aGk=\x07".to_string()));
        assert_eq!(osc52_sequence(&"a".repeat(800_000)), None);
    }

    #[test]
    fn system_available_cases() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert!(!system_available(env(&[
            ("SSH_CONNECTION", "1.2.3.4 1 5.6.7.8 22"),
            ("DISPLAY", ":0")
        ])));
        assert!(!system_available(env(&[("SSH_TTY", "/dev/pts/1")])));
        #[cfg(target_os = "linux")]
        {
            assert!(system_available(env(&[("DISPLAY", ":0")])));
            assert!(system_available(env(&[("WAYLAND_DISPLAY", "wayland-0")])));
            assert!(!system_available(env(&[("DISPLAY", "")])));
            assert!(!system_available(env(&[])));
        }
    }

    #[test]
    fn osc52_mode_queues_and_pastes_internal() {
        let mut c = clip(ClipboardMode::Osc52, true);
        assert_eq!(c.copy("x".into()), CopyResult::Copied);
        assert_eq!(c.take_terminal_output().len(), 1);
        assert!(c.take_terminal_output().is_empty());
        assert_eq!(c.request_paste(1), Some("x".to_string()));
    }

    #[test]
    fn too_large_without_system_clipboard() {
        let mut c = clip(ClipboardMode::Osc52, false);
        let big = "a".repeat(800_000);
        assert_eq!(c.copy(big.clone()), CopyResult::TooLargeForTerminal);
        assert!(c.take_terminal_output().is_empty());
        assert_eq!(c.internal(), big);
    }

    #[test]
    fn system_mode_without_system_falls_back_to_osc52() {
        let mut c = clip(ClipboardMode::System, false);
        assert_eq!(c.copy("x".into()), CopyResult::Copied);
        assert_eq!(c.take_terminal_output().len(), 1);
    }
}
