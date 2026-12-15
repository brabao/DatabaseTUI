//! Glue between the vim engine (`editor::vim`) and the app: keys reach the
//! active tab's [`Vim`](crate::editor::vim::Vim), and its
//! [`VimOutcome`]s turn into clipboard copies, runs, EXPLAINs, formatting,
//! status messages and the `:` commands that save, close and open files.
//! Also the keymap switch and the cursor shape the main loop applies.

use crossterm::event::{KeyCode, KeyEvent};

use super::layout::{BottomTab, Focus};
use super::{App, Control};
use crate::clipboard::{CopyResult, PasteTarget};
use crate::config::settings::Keymap;
use crate::editor::vim::{CursorShape, ExCommand, Mode, PasteRequest, VimContext, VimOutcome};
use crate::i18n::{tr, trf, Msg};
use crate::result::GridVisual;
use crate::ui::statusbar::MessageLevel;

impl App {
    /// The editor's current key scheme.
    pub fn keymap(&self) -> Keymap {
        self.keymap
    }

    /// Switches the key scheme for this run (`config.toml` is never
    /// written). Every tab goes back to normal mode: a snippet being filled
    /// in ends, an insert in progress ends as one undo step and selections
    /// (visual ones too, the result grids' included) are dropped.
    pub fn set_keymap(&mut self, k: Keymap) {
        // A snippet being filled in ends first (with vim, recorded in its
        // insert), and lists close.
        let ids: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        for id in ids {
            self.end_snippet(id);
            if let Some(tab) = self.tabs.get_mut(id) {
                tab.completion = None;
                tab.completion_due = None;
            }
        }
        for tab in self.tabs.iter_mut() {
            tab.vim.reset(&mut self.vim, &mut tab.buffer);
            tab.results.leave_visual();
        }
        self.keymap = k;
    }

    /// The palette's "Toggle standard/vim keymap": switches and says which
    /// keymap is now active.
    pub(super) fn toggle_keymap(&mut self) {
        let (next, name) = match self.keymap {
            Keymap::Standard => (Keymap::Vim, Msg::KeymapVimName),
            Keymap::Vim => (Keymap::Standard, Msg::KeymapStandardName),
        };
        self.set_keymap(next);
        self.set_status(
            trf(Msg::KeymapNow, &[("name", &tr(name))]),
            MessageLevel::Info,
        );
    }

    /// The terminal cursor shape for the current state: the terminal's own
    /// with the standard keymap; with vim, a bar while typing in a modal, the
    /// find bar or a panel's input line, the tab's vim shape with the editor
    /// focused (a bar on the command line too), and the terminal's own
    /// elsewhere.
    pub fn cursor_shape(&self) -> CursorShape {
        if self.keymap == Keymap::Standard {
            return CursorShape::Default;
        }
        let panel_input = self.panel_input_editing();
        let tab = self.tabs.active();
        let find_bar = self.focus == Focus::Editor && tab.find.is_some();
        if self.modal.is_some() || find_bar || panel_input {
            return CursorShape::Bar;
        }
        match self.focus {
            Focus::Editor => tab.vim.cursor_shape(),
            Focus::Files | Focus::Databases | Focus::Bottom => CursorShape::Default,
        }
    }

    /// The vim mode label and pending keys of the focused panel, for the
    /// status bar (`None` with the standard keymap): the active tab's mode
    /// in the editor, the grid's visual mode on a result, normal mode in
    /// the other panels.
    pub(super) fn vim_status(&self) -> Option<(&'static str, String)> {
        (self.keymap == Keymap::Vim).then(|| {
            let vim = &self.tabs.active().vim;
            if self.focus == Focus::Editor {
                return (tr(vim.mode().label()), vim.pending_keys());
            }
            // A panel shows its own pending count or `g`.
            let grid = (self.focus == Focus::Bottom && self.vis.bottom == Some(BottomTab::Result))
                .then(|| self.tabs.active().results.active())
                .flatten();
            let mode = match grid.and_then(|t| t.grid.visual) {
                Some(GridVisual::Cells) => Mode::Visual,
                Some(GridVisual::Rows) => Mode::VisualLine,
                Some(GridVisual::Columns) => Mode::VisualBlock,
                None => Mode::Normal,
            };
            (tr(mode.label()), self.nav_keys.pending())
        })
    }

    /// The active tab's vim mode label, for the editor's border (`None`
    /// with the standard keymap).
    pub(super) fn editor_vim_label(&self) -> Option<&'static str> {
        (self.keymap == Keymap::Vim).then(|| tr(self.tabs.active().vim.mode().label()))
    }

    /// Gives `k` to the active tab's vim engine and carries out what it
    /// asks (a `:q` may end the app). `None` when the engine left the key
    /// to the app (the command line does so with F keys and the chords it
    /// does not use).
    pub(super) fn vim_key(&mut self, k: KeyEvent) -> Option<Control> {
        let cx = VimContext {
            page: self.editor_page(),
        };
        let snippet = self.snippet_before_vim_key();
        let tab = self.tabs.active_mut();
        let tab_id = tab.id;
        let outcome = tab.vim.handle_key(&mut self.vim, &mut tab.buffer, k, &cx);
        if outcome == VimOutcome::NotHandled {
            return None;
        }
        if let Some(edit) = snippet {
            self.snippet_after_vim_key(tab_id, k, edit);
        }
        Some(self.vim_outcome(tab_id, outcome))
    }

    /// Takes the tab that was active (with the focus it had) before an
    /// event out of insert mode when the event changed the active tab or
    /// took the focus off the editor, so coming back never types into a
    /// stale insert or `d/…`. A snippet being filled in ends, and the
    /// insert ends as `Esc` ends it: a count or a block insert is applied,
    /// the whole command is one undo step that `.` repeats, and the cursor
    /// steps back a char. A visual mode stays, selection included, for when
    /// the editor is back (and for what reads the selection meanwhile: the
    /// AI's editor context, a run from a panel). The command line and
    /// pending keys are dropped. A modal changes neither, so it keeps the
    /// mode. With the standard keymap only the command line is closed.
    pub(super) fn normal_mode_if_left(&mut self, (tab_id, focus): (u64, Focus)) {
        let stays = self.tabs.active().id == tab_id && self.focus == focus;
        if stays || focus != Focus::Editor {
            return;
        }
        if self.keymap != Keymap::Vim {
            if let Some(tab) = self.tabs.get_mut(tab_id) {
                tab.vim.close_cmdline();
            }
            return;
        }
        // As the keymap switch does: the snippet first, recorded in its
        // insert.
        self.end_snippet(tab_id);
        let cx = VimContext {
            page: self.editor_page(),
        };
        let esc = KeyEvent::from(KeyCode::Esc);
        // A second `Esc` in case the first only cancelled a key pending
        // inside the insert (`Ctrl+r`, `Ctrl+o`…).
        for _ in 0..2 {
            let Some(tab) = self.tabs.get_mut(tab_id) else {
                return;
            };
            if tab.vim.mode() != Mode::Insert {
                break;
            }
            let outcome = tab.vim.handle_key(&mut self.vim, &mut tab.buffer, esc, &cx);
            // `Esc` asks nothing that could end the app.
            let _ = self.vim_outcome(tab_id, outcome);
        }
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.vim.clear_pending();
        }
    }

    /// Whether the active tab's vim command line (`:`, `/`, `?`) is open,
    /// with the vim keymap on.
    pub(super) fn vim_cmdline_open(&self) -> bool {
        self.keymap == Keymap::Vim && self.tabs.active().vim.cmdline().is_some()
    }

    /// Carries out what the engine asked of the app for tab `tab_id`.
    pub(super) fn vim_outcome(&mut self, tab_id: u64, outcome: VimOutcome) -> Control {
        match outcome {
            VimOutcome::Handled | VimOutcome::NotHandled => {}
            VimOutcome::Copied(text) => {
                if self.clipboard.copy(text) == CopyResult::TooLargeForTerminal {
                    self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning);
                }
            }
            VimOutcome::Paste(req) => {
                if let Some(text) = self.clipboard.request_paste(tab_id, PasteTarget::Vim(req)) {
                    self.vim_paste(tab_id, &text, &req);
                }
            }
            VimOutcome::Run => self.execute(),
            VimOutcome::Explain { analyze } => self.explain(analyze),
            VimOutcome::Format { lines } => self.format_active(lines),
            VimOutcome::Info(msg) => self.set_status(msg, MessageLevel::Info),
            VimOutcome::Error(msg) => self.set_status(msg, MessageLevel::Error),
            VimOutcome::Ex(cmd) => return self.ex_command(cmd),
        }
        Control::Continue
    }

    /// Carries out a `:` command on the active tab (Decision 16). Nothing
    /// is lost without asking (spec §4): `:q` asks for a dirty tab, `:wq`
    /// closes only a tab the save left clean, `:w {file}` never overwrites
    /// a file and stays in the workspace, `:e` opens a tab of its own; only
    /// `:q!` discards, and only the active tab's changes (and transaction).
    /// `:q`, `:wq` and `:x` ask about an open transaction as `Ctrl+W` does.
    fn ex_command(&mut self, cmd: ExCommand) -> Control {
        match cmd {
            ExCommand::Write { path: None } => self.save_active(),
            ExCommand::Write { path: Some(p) } => self.save_active_as(&p),
            ExCommand::Quit { force: false } => return self.ex_quit(),
            ExCommand::Quit { force: true } => {
                let id = self.tabs.active().id;
                // Vim's "discard": an open transaction is rolled back
                // without asking (design §6.7).
                self.rollback_quietly(id);
                if self.tabs.len() > 1 {
                    self.close_tab(id);
                } else {
                    // The last tab: its changes go (a dirty one is closed,
                    // so the session keeps no console text and no draft
                    // is left), then the app quits.
                    if self.tabs.active().buffer.is_dirty() {
                        self.close_tab(id);
                    }
                    self.clean_quit = true;
                    return Control::Quit;
                }
            }
            ExCommand::WriteQuit => {
                if self.tabs.active().buffer.is_dirty() {
                    self.save_active();
                }
                // Unnamed (the "Save as" prompt is open) or not saved:
                // the tab stays.
                if self.modal.is_none() && !self.tabs.active().buffer.is_dirty() {
                    return self.ex_quit();
                }
            }
            ExCommand::Edit(p) => self.edit_path(&p),
            // The engine runs these itself.
            ExCommand::Goto(_) | ExCommand::Substitute { .. } | ExCommand::NoHighlight => {}
        }
        Control::Continue
    }

    /// `:q`: closes the active tab as `Ctrl+W` does (asking when dirty);
    /// on the last tab, quits as `Ctrl+Q` does.
    fn ex_quit(&mut self) -> Control {
        if self.tabs.len() > 1 {
            self.request_close_tab();
            Control::Continue
        } else {
            self.request_quit()
        }
    }

    /// Puts clipboard `text` into tab `tab_id` for the vim paste `req`. A
    /// tab closed meanwhile, or a keymap switched back to standard, drops it
    /// silently; a buffer that changed drops it with a message.
    pub(super) fn vim_paste(&mut self, tab_id: u64, text: &str, req: &PasteRequest) {
        if self.keymap != Keymap::Vim {
            return;
        }
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return;
        };
        let outcome = tab
            .vim
            .apply_paste(&mut self.vim, &mut tab.buffer, text, req);
        // A paste asks nothing that could end the app.
        let _ = self.vim_outcome(tab_id, outcome);
    }
}
