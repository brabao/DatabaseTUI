//! System clipboard access: OSC 52 through the terminal plus, when a local
//! desktop clipboard is reachable, `arboard` on a dedicated thread.
//!
//! The UI thread never touches `arboard`: requests travel over an mpsc
//! channel to a thread named `clipboard`, created on first use, and answers
//! come back as [`AppEvent::ClipboardText`].

use crate::editor::vim::PasteRequest;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};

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

/// Where an asynchronous paste goes once the clipboard text arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteTarget {
    /// The tab's text.
    Editor,
    /// The active field of the tab's find bar (dropped if the bar closed).
    FindBar,
    /// A vim `p`/`P`, with what it asked for.
    Vim(PasteRequest),
}

/// Request to the clipboard thread.
enum ClipRequest {
    Set(String),
    Get { tab_id: u64, target: PasteTarget },
}

/// What the clipboard thread needs from a system clipboard.
trait Backend {
    fn set(&mut self, text: &str) -> bool;
    fn get(&mut self) -> Option<String>;
}

impl Backend for arboard::Clipboard {
    fn set(&mut self, text: &str) -> bool {
        self.set_text(text).is_ok()
    }
    fn get(&mut self) -> Option<String> {
        self.get_text().ok()
    }
}

/// Creates the backend on the clipboard thread; `None` when unavailable.
type Factory = Arc<dyn Fn() -> Option<Box<dyn Backend>> + Send + Sync>;

fn arboard_factory() -> Factory {
    Arc::new(|| {
        arboard::Clipboard::new()
            .ok()
            .map(|c| Box::new(c) as Box<dyn Backend>)
    })
}

/// State the clipboard thread reports back to the UI side.
#[derive(Default)]
struct Shared {
    /// The system clipboard failed (init or set): stop using it.
    failed: AtomicBool,
    /// OSC 52 sequences for copies the system clipboard could not take
    /// (only filled in `System` mode, where OSC 52 was not queued up front).
    fallback: Mutex<Vec<String>>,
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
    factory: Factory,
    shared: Arc<Shared>,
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
        Self::with_backend(mode, events, available, arboard_factory())
    }

    fn with_backend(
        mode: ClipboardMode,
        events: Sender<AppEvent>,
        available: bool,
        factory: Factory,
    ) -> Clipboard {
        Clipboard {
            mode,
            events,
            available,
            internal: String::new(),
            pending: Vec::new(),
            thread: None,
            factory,
            shared: Arc::new(Shared::default()),
        }
    }

    /// Changes the mode; the internal clipboard is kept.
    pub fn set_mode(&mut self, mode: ClipboardMode) {
        self.mode = mode;
    }

    /// Whether copies currently also go to the system clipboard (so the
    /// OSC 52 size limit does not make a copy fail).
    pub fn uses_system(&self) -> bool {
        self.use_system()
    }

    fn use_system(&self) -> bool {
        self.available
            && self.mode != ClipboardMode::Osc52
            && !self.shared.failed.load(Ordering::SeqCst)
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

    /// Asks for the clipboard text for `target` in `tab_id`. Returns the
    /// internal clipboard right away when there is no system clipboard;
    /// otherwise the answer arrives as [`AppEvent::ClipboardText`] and this
    /// returns `None`.
    pub fn request_paste(&mut self, tab_id: u64, target: PasteTarget) -> Option<String> {
        if self.use_system() && self.send(ClipRequest::Get { tab_id, target }) {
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
        let mut out = std::mem::take(&mut self.pending);
        if let Ok(mut f) = self.shared.fallback.lock() {
            out.append(&mut f);
        }
        out
    }

    /// Sends to the thread, starting it first when needed. A failure turns
    /// the system clipboard off and returns `false`.
    fn send(&mut self, req: ClipRequest) -> bool {
        if self.thread.is_none() {
            let (tx, rx) = mpsc::channel();
            let events = self.events.clone();
            let factory = self.factory.clone();
            let shared = self.shared.clone();
            let osc_fallback = self.mode == ClipboardMode::System;
            let spawned = std::thread::Builder::new()
                .name("clipboard".into())
                .spawn(move || clipboard_thread(rx, events, factory, shared, osc_fallback));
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

/// Body of the `clipboard` thread. Creates the backend on the first request;
/// when that fails (or a set fails) it flags [`Shared::failed`], so the UI
/// side stops using the system clipboard. Failed sets are re-queued as OSC 52
/// when `osc_fallback` (the copy skipped OSC 52 up front); reads answer `None`.
fn clipboard_thread(
    rx: mpsc::Receiver<ClipRequest>,
    events: Sender<AppEvent>,
    factory: Factory,
    shared: Arc<Shared>,
    osc_fallback: bool,
) {
    let mut backend: Option<Option<Box<dyn Backend>>> = None;
    for req in rx {
        let clip = backend.get_or_insert_with(|| factory()).as_mut();
        match req {
            ClipRequest::Set(text) => {
                let ok = clip.is_some_and(|c| c.set(&text));
                if !ok {
                    shared.failed.store(true, Ordering::SeqCst);
                    if osc_fallback {
                        if let (Some(seq), Ok(mut f)) =
                            (osc52_sequence(&text), shared.fallback.lock())
                        {
                            f.push(seq);
                        }
                    }
                }
            }
            ClipRequest::Get { tab_id, target } => {
                let text = clip.and_then(|c| c.get());
                if events
                    .send(AppEvent::ClipboardText {
                        tab_id,
                        target,
                        text,
                    })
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
        assert_eq!(
            c.request_paste(1, PasteTarget::Editor),
            Some("x".to_string())
        );
    }

    #[test]
    fn vim_paste_target_is_answered_synchronously_without_system_clipboard() {
        let mut c = clip(ClipboardMode::Osc52, true);
        c.copy("x".into());
        let req = PasteRequest {
            before: true,
            count: 2,
            version: 7,
            visual: None,
        };
        assert_eq!(
            c.request_paste(1, PasteTarget::Vim(req)),
            Some("x".to_string())
        );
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

    #[test]
    fn system_mode_falls_back_to_osc52_when_backend_fails() {
        let (tx, rx) = mpsc::channel();
        let mut c = Clipboard::with_backend(ClipboardMode::System, tx, true, Arc::new(|| None));
        assert_eq!(c.copy("x".into()), CopyResult::Copied);
        // The thread reports the failure; the fallback sequence shows up.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut got = Vec::new();
        while got.is_empty() {
            assert!(std::time::Instant::now() < deadline, "no fallback sequence");
            got = c.take_terminal_output();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(got, vec![osc52_sequence("x").unwrap()]);
        // Later copies and pastes no longer use the system clipboard.
        assert_eq!(c.copy("y".into()), CopyResult::Copied);
        assert_eq!(c.take_terminal_output(), vec![osc52_sequence("y").unwrap()]);
        assert_eq!(
            c.request_paste(1, PasteTarget::Editor),
            Some("y".to_string())
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn failed_backend_answers_paste_with_none() {
        let (tx, rx) = mpsc::channel();
        let mut c = Clipboard::with_backend(ClipboardMode::Auto, tx, true, Arc::new(|| None));
        assert_eq!(c.request_paste(7, PasteTarget::FindBar), None);
        match rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap() {
            AppEvent::ClipboardText {
                tab_id: 7,
                target: PasteTarget::FindBar,
                text: None,
            } => {}
            other => panic!("{other:?}"),
        }
    }
}
