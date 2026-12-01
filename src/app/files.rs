//! Workspace files: the Files panel actions, prompts and saving tabs.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use super::keys::Action;
use super::layout::Focus;
use super::tabs::file_title;
use super::{ws_error_text, App};
use crate::config::file_connections::{workspace_key, FileBinding};
use crate::editor::editorconfig;
use crate::i18n::{tr, trf, Msg};
use crate::ui::files_panel::{FilesAction, FILTER_LIMIT};
use crate::ui::modal::{Modal, ModalAction, PromptAction};
use crate::ui::statusbar::MessageLevel;
use crate::workspace::WorkspaceError;

/// Title of the prompt for `action`.
fn prompt_title(action: &PromptAction) -> String {
    tr(match action {
        PromptAction::SaveAs(_) => Msg::SaveAsTitle,
        PromptAction::NewFile(_) => Msg::NewFileTitle,
        PromptAction::NewDir(_) => Msg::NewDirTitle,
        PromptAction::Rename(_) => Msg::RenameTitle,
    })
    .to_string()
}

fn prompt(action: PromptAction, input: String) -> Modal {
    Modal::Prompt {
        title: prompt_title(&action),
        input,
        on_submit: action,
    }
}

impl App {
    /// A Files action from the table (or the palette, which first shows and
    /// focuses the panel): acts on the selected entry.
    pub(super) fn files_command(&mut self, a: Action) {
        self.focus_side_panel(Focus::Files);
        let f = &mut self.files;
        let action = match a {
            Action::FilesOpen => f.open_selected(),
            Action::FilesNewFile => FilesAction::NewFile {
                dir: f.new_file_target(),
            },
            Action::FilesNewFolder => FilesAction::NewDir {
                dir: f.new_file_target(),
            },
            Action::FilesRename => f
                .rename_target()
                .map_or(FilesAction::None, FilesAction::Rename),
            Action::FilesDelete => f
                .delete_target()
                .map_or(FilesAction::None, FilesAction::Delete),
            _ => FilesAction::None,
        };
        self.files_action(action);
    }

    /// `/` in the tree panels (or the palette, which shows and focuses the
    /// panel it acts on: Databases when that has the focus, else Files):
    /// starts the filter.
    pub(super) fn tree_filter(&mut self) {
        if self.focus == Focus::Databases {
            self.focus_side_panel(Focus::Databases);
            self.tree.begin_filter();
            return;
        }
        self.focus_side_panel(Focus::Files);
        let truncated = self.files.begin_filter();
        if let Some(e) = self.files.take_error() {
            self.set_status(ws_error_text(&e), MessageLevel::Error);
        } else if truncated {
            let msg = trf(Msg::FilterTruncated, &[("limit", &FILTER_LIMIT)]);
            self.set_status(msg, MessageLevel::Warning);
        }
    }

    /// Carries out what the Files panel asked for (and reports an error a
    /// toggle left behind).
    pub(super) fn files_action(&mut self, action: FilesAction) {
        if let Some(e) = self.files.take_error() {
            self.set_status(ws_error_text(&e), MessageLevel::Error);
        }
        match action {
            FilesAction::None => {}
            FilesAction::Open(path) => self.open_path(path),
            FilesAction::NewFile { dir } => {
                self.modal = Some(prompt(PromptAction::NewFile(dir), String::new()));
            }
            FilesAction::NewDir { dir } => {
                self.modal = Some(prompt(PromptAction::NewDir(dir), String::new()));
            }
            FilesAction::Rename(path) => {
                let name = file_title(&path);
                self.modal = Some(prompt(PromptAction::Rename(path), name));
            }
            FilesAction::Delete(path) => {
                self.modal = Some(Modal::Confirm {
                    title: tr(Msg::DeleteTitle).to_string(),
                    message: trf(Msg::DeleteFile, &[("name", &file_title(&path))]),
                    on_yes: ModalAction::DeleteFile(path),
                });
            }
        }
    }

    fn open_path(&mut self, path: PathBuf) {
        match self.workspace.read(&path) {
            Ok(file) => {
                let id = self.tabs.open_file(path.clone(), file);
                self.apply_editorconfig(id, &path);
                self.apply_file_connection(id, &path);
                self.focus = Focus::Editor;
            }
            Err(e) => self.set_status(ws_error_text(&e), MessageLevel::Error),
        }
    }

    /// Gives tab `id` the connection remembered for `path`, when that
    /// connection still exists (otherwise the binding is kept untouched).
    /// A tab already on that connection without a database (restored from
    /// a session written before tabs kept their database) takes the
    /// binding's database.
    pub(super) fn apply_file_connection(&mut self, id: u64, path: &Path) {
        let Some(key) = workspace_key(self.workspace.root(), path) else {
            return;
        };
        let Some(b) = self.file_conns.get(&key).cloned() else {
            return;
        };
        if self.store.get(&b.connection).is_none() {
            return;
        }
        if let Some(t) = self.tabs.get_mut(id) {
            if t.connection_id.is_none() {
                t.connection_id = Some(b.connection);
                t.database = b.database;
            } else if t.connection_id.as_deref() == Some(b.connection.as_str())
                && t.database.is_none()
            {
                t.database = b.database;
            }
        }
    }

    /// Remembers `conn` and `database` as the connection of the workspace
    /// file `path` (written only when that changes it).
    pub(super) fn remember_file_connection(
        &mut self,
        path: &Path,
        conn: &str,
        database: Option<String>,
    ) {
        let Some(key) = workspace_key(self.workspace.root(), path) else {
            return;
        };
        let binding = FileBinding {
            connection: conn.to_string(),
            database,
        };
        if self.file_conns.get(&key) == Some(&binding) {
            return;
        }
        self.file_conns.set(key, binding);
        self.persist_file_conns();
    }

    /// Writes the index; a failure is a status warning (memory keeps the
    /// bindings). Never overwrites a file that could not be read.
    fn persist_file_conns(&mut self) {
        if self.file_conns_readonly {
            return;
        }
        if let Err(e) = self.file_conns.save() {
            let msg = trf(
                Msg::FileConnectionsSaveFailed,
                &[("msg", &format!("{e:#}"))],
            );
            self.set_status(msg, MessageLevel::Warning);
        }
    }

    /// Resolves `.editorconfig` for `path` and applies it to tab `id`.
    pub(super) fn apply_editorconfig(&mut self, id: u64, path: &Path) {
        let s = editorconfig::resolve(path, self.workspace.root(), self.tabs.defaults());
        if let Some(t) = self.tabs.get_mut(id) {
            t.set_settings(s);
        }
    }

    fn refresh_files(&mut self) {
        if let Err(e) = self.files.refresh() {
            self.set_status(ws_error_text(&e), MessageLevel::Error);
        }
    }

    /// Deletes a workspace path; tabs showing it become unsaved consoles.
    pub(super) fn delete_path(&mut self, path: &Path) {
        match self.workspace.delete(path) {
            Ok(()) => {
                if let Some(key) = workspace_key(self.workspace.root(), path) {
                    self.file_conns.remove_prefix(&key);
                    self.persist_file_conns();
                }
                self.tabs.detach_path(path);
                self.refresh_files();
            }
            Err(e) => self.set_status(ws_error_text(&e), MessageLevel::Error),
        }
    }

    /// Saves the active tab, prompting for a name when it has no file.
    pub(super) fn save_active(&mut self) {
        let tab = self.tabs.active();
        let Some(path) = tab.path.clone() else {
            let id = tab.id;
            self.modal = Some(prompt(PromptAction::SaveAs(id), String::new()));
            return;
        };
        let (crlf, id) = (tab.crlf, tab.id);
        let text = self.clean_for_save(id);
        match self.workspace.write(&path, &text, crlf) {
            Ok(()) => self.saved(id, path),
            Err(e) => self.set_status(ws_error_text(&e), MessageLevel::Error),
        }
    }

    /// The text of tab `id` after the save-time rules. When they change it,
    /// the buffer takes the cleaned text too (one undo step).
    fn clean_for_save(&mut self, id: u64) -> String {
        let Some(tab) = self.tabs.get_mut(id) else {
            return String::new();
        };
        let text = tab.buffer.text();
        match editorconfig::apply_on_save(&text, &tab.settings) {
            Cow::Borrowed(_) => text,
            Cow::Owned(clean) => {
                tab.buffer.replace_all(&clean);
                clean
            }
        }
    }

    fn saved(&mut self, id: u64, path: PathBuf) {
        let name = file_title(&path);
        if let Some(t) = self.tabs.get_mut(id) {
            t.buffer.mark_saved();
            t.title = name.clone();
            t.path = Some(path);
        }
        self.remove_draft(id);
        self.refresh_files();
        self.set_status(trf(Msg::Saved, &[("name", &name)]), MessageLevel::Info);
    }

    /// Saves tab `id` as the new file `name` in `dir` (the "Save as"
    /// prompt, `:w {file}`): never over an existing file, never outside
    /// the workspace.
    fn save_as(&mut self, id: u64, dir: &Path, name: &str) -> Result<(), WorkspaceError> {
        let Some(tab) = self.tabs.get(id) else {
            return Ok(()); // the tab was closed meanwhile
        };
        let crlf = tab.crlf;
        let path = self.workspace.create_file(dir, name)?;
        // The new name decides which `.editorconfig` rules apply.
        self.apply_editorconfig(id, &path);
        let body = self.clean_for_save(id);
        if let Err(e) = self.workspace.write(&path, &body, crlf) {
            // Do not leave an empty file behind.
            let _ = self.workspace.delete(&path);
            return Err(e);
        }
        let conn = self
            .tabs
            .get(id)
            .and_then(|t| Some((t.connection_id.clone()?, t.database.clone())));
        if let Some((conn, database)) = conn {
            self.remember_file_connection(&path, &conn, database);
        }
        self.saved(id, path);
        Ok(())
    }

    /// `:w {file}`: saves the active tab as `rel`, a path relative to the
    /// workspace root, as the "Save as" prompt does (a new file inside the
    /// workspace; an existing one or a path outside is an error). Naming
    /// the tab's own file saves it.
    pub(super) fn save_active_as(&mut self, rel: &str) {
        let root = self.workspace.root().to_path_buf();
        let rel = Path::new(rel);
        let (Some(parent), Some(name)) = (rel.parent(), rel.file_name().and_then(|n| n.to_str()))
        else {
            self.set_status(
                ws_error_text(&WorkspaceError::InvalidName),
                MessageLevel::Error,
            );
            return;
        };
        let dir = root.join(parent);
        // The name the file would get (`create_file` adds `.sql`).
        let file = match Path::new(name).extension() {
            Some(_) => name.to_string(),
            None => format!("{name}.sql"),
        };
        let tab = self.tabs.active();
        let own = tab
            .path
            .as_ref()
            .is_some_and(|p| dir.canonicalize().is_ok_and(|d| *p == d.join(&file)));
        if own {
            self.save_active();
            return;
        }
        let id = tab.id;
        if let Err(e) = self.save_as(id, &dir, name) {
            self.set_status(ws_error_text(&e), MessageLevel::Error);
        }
    }

    /// `:e {file}`: opens (or switches to) the existing file `rel`, a path
    /// relative to the workspace root. Nothing is created: a missing file
    /// is an error, and so is one outside the workspace.
    pub(super) fn edit_path(&mut self, rel: &str) {
        let path = self.workspace.root().join(rel);
        match path.canonicalize() {
            Ok(p) => self.open_path(p),
            Err(_) => self.set_status(
                trf(Msg::VimNoSuchFile, &[("path", &rel)]),
                MessageLevel::Error,
            ),
        }
    }

    /// Runs a prompt's action; on failure reopens the prompt with the text.
    pub(super) fn submit_prompt(&mut self, action: PromptAction, text: String) {
        if let Err(e) = self.try_submit(&action, &text) {
            self.set_status(ws_error_text(&e), MessageLevel::Error);
            self.modal = Some(prompt(action, text));
        }
    }

    fn try_submit(&mut self, action: &PromptAction, text: &str) -> Result<(), WorkspaceError> {
        let root = self.workspace.root().to_path_buf();
        match action {
            PromptAction::SaveAs(id) => self.save_as(*id, &root, text)?,
            PromptAction::NewFile(dir) => {
                let path = self.workspace.create_file(dir, text)?;
                self.refresh_files();
                self.open_path(path);
            }
            PromptAction::NewDir(dir) => {
                self.workspace.create_dir(dir, text)?;
                self.refresh_files();
            }
            PromptAction::Rename(from) => {
                let to = self.workspace.rename(from, text)?;
                let keys = (workspace_key(&root, from), workspace_key(&root, &to));
                if let (Some(a), Some(b)) = keys {
                    self.file_conns.rename_prefix(&a, &b);
                    self.persist_file_conns();
                }
                self.tabs.rename_path(from, &to);
                self.refresh_files();
            }
        }
        Ok(())
    }
}
