//! Session persistence: restoring the saved session when the app starts,
//! and the tokio task that writes it off the UI thread.
//!
//! The app sends [`PersistCommand`]s; the task applies them in order, but a
//! burst of session snapshots only writes the newest one. Writes are atomic
//! (a temporary file renamed over the target) and owner-only. The first
//! failure of each kind is reported as [`AppEvent::PersistError`]; later
//! ones stay quiet to avoid flooding the status bar.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use anyhow::Context;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;

use super::event::AppEvent;
use super::layout::{clamp_focus, BottomTab, Visibility};
use super::tabs::file_title;
use super::App;
use crate::config::connections::write_private;
use crate::config::file_connections::workspace_key;
use crate::editor::Pos;
use crate::i18n::{trf, Msg};
use crate::session::{self, PanelState, SessionError, SessionState, TabState, SESSION_VERSION};

/// How often the session is saved (when it changed).
pub const AUTOSAVE_EVERY: Duration = Duration::from_secs(5);

/// File name of the session inside the data directory.
pub(super) const SESSION_FILE: &str = "session.toml";

/// A request for the persistence task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersistCommand {
    /// Writes this text as `session.toml`.
    Session(String),
}

/// Starts the persistence task writing into `data_dir`. It ends once the
/// sender is dropped and everything queued is written.
pub(super) fn spawn(
    rt: &tokio::runtime::Handle,
    data_dir: PathBuf,
    events: Sender<AppEvent>,
) -> (UnboundedSender<PersistCommand>, JoinHandle<()>) {
    let (tx, rx) = mpsc::unbounded_channel::<PersistCommand>();
    let task = rt.spawn(run(rx, data_dir, events));
    (tx, task)
}

async fn run(
    mut rx: UnboundedReceiver<PersistCommand>,
    data_dir: PathBuf,
    events: Sender<AppEvent>,
) {
    let mut session_failed = false;
    while let Some(cmd) = rx.recv().await {
        let PersistCommand::Session(mut text) = cmd;
        // Only the newest of the snapshots already queued matters.
        while let Ok(PersistCommand::Session(newer)) = rx.try_recv() {
            text = newer;
        }
        let path = data_dir.join(SESSION_FILE);
        let res = tokio::task::spawn_blocking(move || write_atomic(&path, &text, ".tmp"))
            .await
            .unwrap_or_else(|e| Err(anyhow::anyhow!("session writer stopped: {e}")));
        if let Err(e) = res {
            if !std::mem::replace(&mut session_failed, true) {
                let _ = events.send(AppEvent::PersistError(format!("{e:#}")));
            }
        }
    }
}

/// Writes `text` to `path` through a temporary file in the same directory
/// (`path` plus `tmp_suffix`), owner-only on unix, then renames it over
/// `path`. Writers that may run at the same time use different suffixes.
fn write_atomic(path: &Path, text: &str, tmp_suffix: &str) -> anyhow::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let mut tmp = path.to_path_buf().into_os_string();
    tmp.push(tmp_suffix);
    let tmp = PathBuf::from(tmp);
    write_private(&tmp, text).with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("cannot replace {}", path.display()))
}

/// `rel` (a session's `/`-separated workspace path) under `root`; `None`
/// when it is empty or has `.`/`..` parts.
fn workspace_path(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for part in rel.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

/// Name of a bottom dock tab in the session file.
fn bottom_name(b: BottomTab) -> &'static str {
    match b {
        BottomTab::Result => "result",
        BottomTab::Output => "output",
    }
}

impl App {
    /// The session as it would be saved now: the tabs (files by their
    /// workspace path, consoles with their text), each tab's connection
    /// and cursor, the active tab and the visible panels.
    pub fn session_state(&self) -> SessionState {
        let root = self.workspace.root();
        let tabs = self
            .tabs
            .iter()
            .map(|t| {
                // A path outside the workspace cannot be reopened: keep the text.
                let file = t.path.as_deref().and_then(|p| workspace_key(root, p));
                let c = t.buffer.cursor();
                TabState {
                    key: t.key.clone(),
                    text: file.is_none().then(|| t.buffer.text()),
                    file,
                    title: t.title.clone(),
                    connection: t.connection_id.clone(),
                    cursor: (c.line, c.col),
                }
            })
            .collect();
        SessionState {
            version: SESSION_VERSION,
            active: self.tabs.active_index(),
            panels: PanelState {
                files: self.vis.files,
                databases: self.vis.databases,
                bottom: self.vis.bottom.map(|b| bottom_name(b).to_string()),
                fullscreen: self.vis.fullscreen,
            },
            tabs,
        }
    }

    /// Sends the session to the persistence task if it changed since the
    /// last time, and restarts the [`AUTOSAVE_EVERY`] countdown.
    pub fn autosave_now(&mut self) {
        self.next_autosave = Instant::now() + AUTOSAVE_EVERY;
        if !self.session_writable {
            return;
        }
        let Some(tx) = self.persist.as_ref() else {
            return;
        };
        let text = session::to_toml(&self.session_state());
        if text != self.last_session && tx.send(PersistCommand::Session(text.clone())).is_ok() {
            self.last_session = text;
        }
    }

    /// Writes the session right away on the UI thread (a small write the
    /// user triggers by quitting), so console text never depends on the
    /// background task finishing after the UI is gone. The error text when
    /// it cannot be written (or must not be, see `session_writable`).
    pub(super) fn save_session_now(&mut self) -> Result<(), String> {
        if !self.session_writable {
            return Err(format!(
                "{} could not be backed up; not overwriting it",
                self.session_path.display()
            ));
        }
        let text = session::to_toml(&self.session_state());
        // `last_session` is left alone: a snapshot still queued in the task
        // may land after this one, so shutdown must send this text again
        // whenever it differs from the last one sent.
        write_atomic(&self.session_path, &text, ".quit.tmp").map_err(|e| format!("{e:#}"))
    }

    /// Saves the session when the autosave countdown is over.
    pub(super) fn autosave_if_due(&mut self) {
        if Instant::now() >= self.next_autosave {
            self.autosave_now();
        }
    }

    /// Restores the session read from `path` (see [`session::load`]). An
    /// unusable file is renamed to `session.toml.bak` first; when even that
    /// fails the session is never written in this run, so the file is not
    /// lost. Opens an empty console when no tab was restored.
    pub(super) fn restore_session(
        &mut self,
        loaded: Result<Option<SessionState>, SessionError>,
        path: &Path,
    ) {
        match loaded {
            Ok(Some(s)) => self.apply_session(s),
            Ok(None) => {}
            Err(e) => {
                let msg = e.to_string();
                if std::fs::rename(path, path.with_extension("toml.bak")).is_ok() {
                    self.warn(trf(Msg::SessionInvalid, &[("msg", &msg)]));
                } else {
                    self.session_writable = false;
                    // Consoles are not saved: quitting asks about them again.
                    self.persist_failed = true;
                    self.warn(trf(Msg::SessionBackupFailed, &[("msg", &msg)]));
                }
            }
        }
        if self.tabs.is_empty() {
            self.tabs.open_console();
        }
    }

    /// Reopens the tabs of `s` (files that are gone are skipped, with a
    /// warning), their connections (unknown ones are dropped) and cursors,
    /// the active tab and the panels.
    fn apply_session(&mut self, s: SessionState) {
        let mut missing = 0usize;
        let mut active = None;
        for (i, t) in s.tabs.into_iter().enumerate() {
            if i == s.active {
                active = Some(self.tabs.len());
            }
            let TabState {
                key,
                file,
                title,
                connection,
                cursor,
                text,
            } = t;
            let (id, path) = match file {
                Some(rel) => {
                    let Some(path) = workspace_path(self.workspace.root(), &rel) else {
                        missing += 1;
                        continue;
                    };
                    if self.tabs.iter().any(|t| t.path.as_ref() == Some(&path)) {
                        continue; // listed twice
                    }
                    let Some(id) = self.restore_file(key, &path) else {
                        missing += 1;
                        continue;
                    };
                    (id, Some(path))
                }
                None => {
                    let text = text.unwrap_or_default();
                    let id = self.tabs.restore(key, title, None, &text, false);
                    if !text.is_empty() {
                        if let Some(tab) = self.tabs.get_mut(id) {
                            // Never saved anywhere but in the session.
                            tab.buffer.mark_unsaved();
                        }
                    }
                    (id, None)
                }
            };
            let known = connection.filter(|c| self.store.get(c).is_some());
            if let Some(tab) = self.tabs.get_mut(id) {
                tab.connection_id = known;
                tab.buffer.set_cursor(Pos {
                    line: cursor.0,
                    col: cursor.1,
                });
            }
            // The session's connection wins; otherwise the file's own binding.
            if let Some(p) = path {
                self.apply_file_connection(id, &p);
            }
        }
        self.tabs.set_active(active.unwrap_or(self.tabs.len()));
        let p = s.panels;
        self.vis = Visibility {
            files: p.files,
            databases: p.databases,
            bottom: match p.bottom.as_deref() {
                Some("result") => Some(BottomTab::Result),
                Some("output") => Some(BottomTab::Output),
                _ => None,
            },
            fullscreen: p.fullscreen,
        };
        self.focus = clamp_focus(self.focus, &self.vis);
        if missing > 0 {
            self.warn(trf(Msg::SessionMissingFiles, &[("n", &missing)]));
        }
    }

    /// Reopens the workspace file `path` under `key` with its
    /// `.editorconfig` settings; `None` when it is gone, unreadable or
    /// outside the workspace.
    fn restore_file(&mut self, key: String, path: &Path) -> Option<u64> {
        let file = self.workspace.read(path).ok()?;
        let title = file_title(path);
        let id = self
            .tabs
            .restore(key, title, Some(path.to_path_buf()), &file.text, file.crlf);
        self.apply_editorconfig(id, path);
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the task over `dir` to completion with `cmds` and returns the
    /// events it reported. No timeouts: it ends once its input is drained.
    fn run_task(dir: PathBuf, cmds: Vec<PersistCommand>) -> Vec<AppEvent> {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (etx, erx) = std::sync::mpsc::channel();
        let (tx, task) = spawn(rt.handle(), dir, etx);
        for c in cmds {
            tx.send(c).unwrap();
        }
        drop(tx);
        rt.block_on(task).unwrap();
        erx.try_iter().collect()
    }

    #[test]
    fn writes_session_atomically_with_0600() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let path = data.join(SESSION_FILE);
        let events = run_task(
            data.clone(),
            vec![
                PersistCommand::Session("version = 1\n".into()),
                PersistCommand::Session("version = 1\nactive = 0\n".into()),
            ],
        );
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "version = 1\nactive = 0\n"
        );
        // No temporary file left behind.
        let names: Vec<_> = std::fs::read_dir(&data)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [SESSION_FILE]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn write_failure_is_reported_once() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the data directory should be: every write fails.
        let data = dir.path().join("data");
        std::fs::write(&data, "").unwrap();
        let events = run_task(
            data,
            vec![
                PersistCommand::Session("a".into()),
                PersistCommand::Session("b".into()),
            ],
        );
        // Both may coalesce into one write; either way one report at most.
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(matches!(events[0], AppEvent::PersistError(_)));
    }
}
