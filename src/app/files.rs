//! Workspace files: the Files panel actions, prompts and saving tabs.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use crossterm::event::KeyEvent;

use super::layout::Focus;
use super::tabs::file_title;
use super::{ws_error_text, App};
use crate::editor::editorconfig;
use crate::i18n::{tr, trf, Msg};
use crate::ui::files_panel::FilesAction;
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
    pub(super) fn files_key(&mut self, k: KeyEvent) {
        let action = self.files.handle_key(k);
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
                self.focus = Focus::Editor;
            }
            Err(e) => self.set_status(ws_error_text(&e), MessageLevel::Error),
        }
    }

    /// Resolves `.editorconfig` for `path` and applies it to tab `id`.
    fn apply_editorconfig(&mut self, id: u64, path: &Path) {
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
        self.refresh_files();
        self.set_status(trf(Msg::Saved, &[("name", &name)]), MessageLevel::Info);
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
            PromptAction::SaveAs(id) => {
                let Some(tab) = self.tabs.get(*id) else {
                    return Ok(()); // the tab was closed meanwhile
                };
                let crlf = tab.crlf;
                let path = self.workspace.create_file(&root, text)?;
                // The new name decides which `.editorconfig` rules apply.
                self.apply_editorconfig(*id, &path);
                let body = self.clean_for_save(*id);
                if let Err(e) = self.workspace.write(&path, &body, crlf) {
                    // Do not leave an empty file behind.
                    let _ = self.workspace.delete(&path);
                    return Err(e);
                }
                self.saved(*id, path);
            }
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
                self.tabs.rename_path(from, &to);
                self.refresh_files();
            }
        }
        Ok(())
    }
}
