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
use super::layout::{clamp_focus, BottomTab, PanelSizes, Visibility};
use super::tabs::file_title;
use super::App;
use crate::config::connections::write_private;
use crate::config::file_connections::workspace_key;
use crate::editor::Pos;
use crate::i18n::{trf, Msg};
use crate::session::{self, PanelState, SessionError, SessionState, TabState, SESSION_VERSION};
use crate::snippets::SnippetStore;

/// How often the session is saved (when it changed).
pub const AUTOSAVE_EVERY: Duration = Duration::from_secs(5);

/// File name of the session inside the data directory.
pub(super) const SESSION_FILE: &str = "session.toml";

/// A request for the persistence task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersistCommand {
    /// Writes this text as `session.toml`.
    Session(String),
    /// Writes `text` as `drafts/<key>.sql` (ignored for an unsafe `key`).
    Draft {
        /// Stable key of the tab.
        key: String,
        /// Its unsaved text.
        text: String,
    },
    /// Deletes the draft of the tab with this key.
    RemoveDraft(String),
    /// Deletes every `*.sql` draft.
    ClearDrafts,
}

/// Name of the drafts folder inside the data directory.
pub(super) const DRAFTS_DIR: &str = "drafts";

/// File the running instance locks inside the data directory.
pub(super) const LOCK_FILE: &str = "instance.lock";

/// Outcome of taking the single-instance lock.
pub(super) enum InstanceLock {
    /// This instance owns the data directory while the file stays open.
    Held(std::fs::File),
    /// Another instance holds the lock: session and drafts are its own.
    Busy,
    /// No lock could be taken (the file cannot be opened, or locks are not
    /// supported there): run as usual, unprotected.
    Unavailable,
}

/// Takes the advisory lock on `<data_dir>/instance.lock` without waiting.
pub(super) fn lock_instance(data_dir: &Path) -> InstanceLock {
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let Ok(file) = opts.open(data_dir.join(LOCK_FILE)) else {
        return InstanceLock::Unavailable;
    };
    match file.try_lock() {
        Ok(()) => InstanceLock::Held(file),
        Err(std::fs::TryLockError::WouldBlock) => InstanceLock::Busy,
        Err(std::fs::TryLockError::Error(_)) => InstanceLock::Unavailable,
    }
}

/// Whether `key` is safe as a draft file name (it never leaves the folder).
pub(super) fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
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
    let (mut session_failed, mut draft_failed) = (false, false);
    while let Some(first) = rx.recv().await {
        // Everything already queued is handled as one batch: only the newest
        // session snapshot is written, drafts keep their order.
        let mut batch = vec![first];
        while let Ok(c) = rx.try_recv() {
            batch.push(c);
        }
        let mut session = None;
        let mut rest = Vec::new();
        for c in batch {
            match c {
                PersistCommand::Session(text) => session = Some(text),
                other => rest.push(other),
            }
        }
        if let Some(text) = session {
            let path = data_dir.join(SESSION_FILE);
            let res = blocking(move || write_atomic(&path, &text, ".tmp")).await;
            report(res, &mut session_failed, &events);
        }
        if !rest.is_empty() {
            let dir = data_dir.join(DRAFTS_DIR);
            let res = blocking(move || apply_drafts(&dir, rest)).await;
            report(res, &mut draft_failed, &events);
        }
    }
}

/// Runs `f` on a blocking thread.
async fn blocking<F>(f: F) -> anyhow::Result<()>
where
    F: FnOnce() -> anyhow::Result<()> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(anyhow::anyhow!("writer stopped: {e}")))
}

/// Reports the first failure of each kind (`failed` remembers it).
fn report(res: anyhow::Result<()>, failed: &mut bool, events: &Sender<AppEvent>) {
    if let Err(e) = res {
        if !std::mem::replace(failed, true) {
            let _ = events.send(AppEvent::PersistError(format!("{e:#}")));
        }
    }
}

/// Applies draft commands in order inside `dir`; keeps going after an
/// error and returns the first one.
fn apply_drafts(dir: &Path, cmds: Vec<PersistCommand>) -> anyhow::Result<()> {
    let mut first_err = None;
    for c in cmds {
        let res = match c {
            PersistCommand::Draft { key, text } if valid_key(&key) => write_draft(dir, &key, &text),
            PersistCommand::RemoveDraft(key) if valid_key(&key) => {
                ignore_missing(std::fs::remove_file(dir.join(format!("{key}.sql"))))
            }
            PersistCommand::ClearDrafts => clear_drafts(dir),
            _ => Ok(()),
        };
        if let Err(e) = res {
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

fn ignore_missing(r: std::io::Result<()>) -> anyhow::Result<()> {
    match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

fn write_draft(dir: &Path, key: &str, text: &str) -> anyhow::Result<()> {
    create_private_dir(dir)?;
    write_atomic(&dir.join(format!("{key}.sql")), text, ".tmp")
}

/// Creates `dir` (and parents) with mode 0700 on unix.
fn create_private_dir(dir: &Path) -> anyhow::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
        .with_context(|| format!("cannot create {}", dir.display()))
}

fn clear_drafts(dir: &Path) -> anyhow::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let mut first_err = None;
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "sql") {
            if let Err(e) = ignore_missing(std::fs::remove_file(&p)) {
                first_err.get_or_insert(e);
            }
        }
    }
    first_err.map_or(Ok(()), Err)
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
        BottomTab::Ai => "ai",
    }
}

impl App {
    /// The session as it would be saved now: the tabs (files by their
    /// workspace path, consoles with their text), each tab's connection,
    /// database and cursor, the active tab and the visible panels.
    pub fn session_state(&self) -> SessionState {
        let root = self.workspace.root();
        let tabs = self
            .tabs
            .iter()
            .map(|t| {
                // A path outside the workspace cannot be reopened: keep the text.
                let file = t.path.as_deref().and_then(|p| workspace_key(root, p));
                let c = self
                    .deferred_cursor(t.id)
                    .unwrap_or_else(|| t.buffer.cursor());
                TabState {
                    key: t.key.clone(),
                    text: file.is_none().then(|| t.buffer.text()),
                    file,
                    title: t.title.clone(),
                    connection: t.connection_id.clone(),
                    database: t.use_pending().or(t.database.as_ref()).cloned(),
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
                sizes: (self.sizes != PanelSizes::default()).then_some(self.sizes),
            },
            ai: self.ai_choice(),
            tabs,
        }
    }

    /// Sends the session to the persistence task if it changed since the
    /// last time, and restarts the 5-second autosave countdown.
    pub fn autosave_now(&mut self) {
        self.next_autosave = Instant::now() + AUTOSAVE_EVERY;
        let Some(tx) = self.persist.as_ref() else {
            return;
        };
        for t in self.tabs.iter_mut() {
            let version = t.buffer.version();
            if t.buffer.is_dirty() {
                if t.draft_version != Some(version) {
                    let cmd = PersistCommand::Draft {
                        key: t.key.clone(),
                        text: t.buffer.text(),
                    };
                    if tx.send(cmd).is_ok() {
                        t.draft_version = Some(version);
                        t.draft_on_disk = true;
                    }
                }
            } else if t.draft_on_disk && tx.send(PersistCommand::RemoveDraft(t.key.clone())).is_ok()
            {
                t.draft_version = None;
                t.draft_on_disk = false;
            }
        }
        if !self.session_writable {
            return;
        }
        let text = session::to_toml(&self.session_state());
        if text != self.last_session && tx.send(PersistCommand::Session(text.clone())).is_ok() {
            self.last_session = text;
        }
    }

    /// Deletes the draft of tab `id` (when one may exist), e.g. after
    /// saving or closing it.
    pub(super) fn remove_draft(&mut self, id: u64) {
        let Some(t) = self.tabs.get_mut(id) else {
            return;
        };
        t.draft_version = None;
        if std::mem::take(&mut t.draft_on_disk) {
            if let Some(tx) = self.persist.as_ref() {
                let _ = tx.send(PersistCommand::RemoveDraft(t.key.clone()));
            }
        }
    }

    /// Does what startup left for after the first frame: takes the
    /// snippets read on their own thread, and reads the files of the tabs
    /// `App::apply_session` opened empty, in tab order, so their tabs are
    /// as if restored with the rest. Called by `main` right after the first
    /// frame, and by [`App::handle`] before any event (a no-op once done).
    /// A file that can no longer be read closes its tab with the same
    /// warning as a file missing from the start.
    pub fn finish_startup(&mut self) {
        if let Some(loading) = self.snippets_loading.take() {
            // A thread that panicked: read them here instead.
            let loaded = loading
                .join()
                .unwrap_or_else(|_| SnippetStore::load(&self.snippets_path));
            self.take_snippets(loaded);
        }
        while let Some(&(id, _)) = self.deferred_files.first() {
            self.load_deferred(id);
        }
        let missing = std::mem::take(&mut self.deferred_missing);
        if missing > 0 {
            if self.tabs.is_empty() {
                self.tabs.open_console();
            }
            self.warn(trf(Msg::SessionMissingFiles, &[("n", &missing)]));
        }
        // The restored tab's connection is in view in the tree.
        let restored = if self.tabs.is_empty() {
            None
        } else {
            self.tabs.active().connection_id.clone()
        };
        if let Some(id) = restored {
            self.tree.expand_group_of(&id);
        }
    }

    /// The session cursor of tab `id` while its file is not read yet.
    fn deferred_cursor(&self, id: u64) -> Option<Pos> {
        self.deferred_files
            .iter()
            .find(|(d, _)| *d == id)
            .map(|(_, c)| *c)
    }

    /// Reads the file of tab `id` if it was deferred, and puts the tab's
    /// session cursor back; a file that cannot be read closes the tab
    /// (counted in `deferred_missing`).
    fn load_deferred(&mut self, id: u64) {
        let Some(i) = self.deferred_files.iter().position(|(d, _)| *d == id) else {
            return;
        };
        let (_, cursor) = self.deferred_files.remove(i);
        let file = self
            .tabs
            .get(id)
            .and_then(|t| t.path.as_deref())
            .and_then(|p| self.workspace.read(p).ok());
        match file {
            Some(file) => {
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.load_text(&file.text, file.crlf);
                    tab.buffer.set_cursor(cursor);
                }
            }
            None => {
                self.tabs.close(id);
                self.deferred_missing += 1;
            }
        }
    }

    /// Reads `dir`'s drafts: those of an open tab (same key) replace its
    /// text (one undo step; the tab turns dirty), the others open as
    /// consoles. Used drafts are deleted, or kept and tracked when they
    /// belong to a tab. Says how many tabs were recovered.
    pub(super) fn recover_drafts(&mut self, dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut found: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let key = p.file_stem()?.to_str()?.to_string();
                (p.extension()? == "sql" && valid_key(&key)).then_some((key, p))
            })
            .collect();
        found.sort();
        // Loading a deferred file can close an earlier tab (index shifts):
        // remember the active tab by id.
        let active = self.tabs.active().id;
        let mut recovered = 0usize;
        for (key, path) in found {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue; // unreadable: left alone
            };
            // The draft is compared with the file: read it now.
            let tab = self.tabs.iter().find(|t| t.key == key).map(|t| t.id);
            if let Some(id) = tab {
                self.load_deferred(id);
            }
            if let Some(t) = self.tabs.iter_mut().find(|t| t.key == key) {
                if t.buffer.text() == text {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                t.buffer.replace_all(&text);
                // The file stays until the tab is saved or closed.
                t.draft_version = Some(t.buffer.version());
                t.draft_on_disk = true;
                recovered += 1;
                continue;
            }
            if text.is_empty() {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            // The console adopts the draft's key and the file stays, so a
            // second crash before the next autosave loses nothing.
            let id = self.open_recovered_console(&text);
            if let Some(t) = self.tabs.get_mut(id) {
                t.key = key;
                t.draft_version = Some(t.buffer.version());
                t.draft_on_disk = true;
            }
            recovered += 1;
        }
        let at = self.tabs.iter().position(|t| t.id == active);
        if let Some(i) = at {
            self.tabs.set_active(i);
        }
        if recovered > 0 {
            self.warn(trf(Msg::DraftsRecovered, &[("n", &recovered)]));
        }
    }

    /// Shows `text` in a console (the lone untouched one when that is all
    /// there is, a new one otherwise) and returns its id.
    fn open_recovered_console(&mut self, text: &str) -> u64 {
        let blank = self.tabs.len() == 1
            && self
                .tabs
                .iter()
                .all(|t| t.path.is_none() && !t.buffer.is_dirty() && t.buffer.text().is_empty());
        if blank {
            if let Some(t) = self.tabs.iter_mut().next() {
                t.buffer.replace_all(text);
                return t.id;
            }
        }
        self.tabs.open_console_with(text)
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
    /// the active tab and the panels. Only the active tab's file is read
    /// here: the others are opened empty and read after the first frame
    /// ([`App::finish_startup`]).
    fn apply_session(&mut self, s: SessionState) {
        self.ai_restore_choice(s.ai);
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
                database,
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
                    let restored = if i == s.active {
                        self.restore_file(key, &path)
                    } else {
                        self.restore_deferred(key, &path, cursor)
                    };
                    let Some(id) = restored else {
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
                tab.database = database.filter(|_| known.is_some());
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
        // The active tab is read now, whichever it turned out to be.
        while !self.tabs.is_empty() {
            let id = self.tabs.active().id;
            if self.deferred_cursor(id).is_none() {
                break;
            }
            self.load_deferred(id);
        }
        missing += std::mem::take(&mut self.deferred_missing);
        let p = s.panels;
        self.vis = Visibility {
            files: p.files,
            databases: p.databases,
            bottom: match p.bottom.as_deref() {
                Some("result") => Some(BottomTab::Result),
                Some("output") => Some(BottomTab::Output),
                Some("ai") => Some(BottomTab::Ai),
                _ => None,
            },
            fullscreen: p.fullscreen,
        };
        self.sizes = p.sizes.map_or_else(PanelSizes::default, |z| PanelSizes {
            left_pct: z.left_pct.map(|p| p.min(100)),
            files_pct: z.files_pct.min(100),
            bottom_pct: z.bottom_pct.min(100),
        });
        self.focus = clamp_focus(self.focus, &self.vis);
        if missing > 0 {
            self.warn(trf(Msg::SessionMissingFiles, &[("n", &missing)]));
        }
        // The restored tab's connection is in view in the tree.
        let restored = if self.tabs.is_empty() {
            None
        } else {
            self.tabs.active().connection_id.clone()
        };
        if let Some(id) = restored {
            self.tree.expand_group_of(&id);
        }
    }

    /// Opens a tab for the workspace file `path` under `key` with its
    /// `.editorconfig` settings, but empty: [`App::load_deferred`] reads
    /// the file and moves the cursor to `cursor` later. `None` when it is
    /// gone or outside the workspace.
    fn restore_deferred(
        &mut self,
        key: String,
        path: &Path,
        cursor: (usize, usize),
    ) -> Option<u64> {
        if !self.workspace.is_file(path) {
            return None;
        }
        let title = file_title(path);
        let id = self
            .tabs
            .restore(key, title, Some(path.to_path_buf()), "", false);
        self.apply_editorconfig(id, path);
        self.deferred_files.push((
            id,
            Pos {
                line: cursor.0,
                col: cursor.1,
            },
        ));
        Some(id)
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
    fn draft_write_remove_clear() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let drafts = data.join(DRAFTS_DIR);
        let draft = |key: &str, text: &str| PersistCommand::Draft {
            key: key.into(),
            text: text.into(),
        };
        let events = run_task(
            data.clone(),
            vec![
                draft("a1", "select 1"),
                draft("a1", "select 2"),
                draft("b_2-x", "select 3"),
                draft("../x", "evil"),
                draft("", "empty"),
                draft("c.d", "dot"),
            ],
        );
        assert!(events.is_empty(), "{events:?}");
        let a = drafts.join("a1.sql");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "select 2");
        assert_eq!(
            std::fs::read_to_string(drafts.join("b_2-x.sql")).unwrap(),
            "select 3"
        );
        // Invalid keys never write anything, inside or outside the folder.
        assert!(!data.join("x.sql").exists());
        let mut names: Vec<_> = std::fs::read_dir(&drafts)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["a1.sql", "b_2-x.sql"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&a), 0o600);
            assert_eq!(mode(&drafts), 0o700);
        }

        run_task(data.clone(), vec![PersistCommand::RemoveDraft("a1".into())]);
        assert!(!a.exists());
        assert!(drafts.join("b_2-x.sql").exists());

        std::fs::write(drafts.join("keep.txt"), "x").unwrap();
        run_task(data, vec![PersistCommand::ClearDrafts]);
        assert!(!drafts.join("b_2-x.sql").exists());
        assert!(drafts.join("keep.txt").exists());
    }

    #[test]
    fn draft_then_clear_in_one_burst_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        run_task(
            data.clone(),
            vec![
                PersistCommand::Draft {
                    key: "k".into(),
                    text: "t".into(),
                },
                PersistCommand::Session("version = 1\n".into()),
                PersistCommand::ClearDrafts,
            ],
        );
        assert!(!data.join(DRAFTS_DIR).join("k.sql").exists());
        assert!(data.join(SESSION_FILE).exists());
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
