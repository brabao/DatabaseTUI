//! Glue between the vim engine (`editor::vim`) and the app: keys reach the
//! active tab's [`Vim`](crate::editor::vim::Vim), and its
//! [`VimOutcome`]s turn into clipboard copies, runs and status messages.
//! Also the keymap switch and the cursor shape the main loop applies.

use crossterm::event::KeyEvent;

use super::layout::{BottomTab, Focus};
use super::App;
use crate::clipboard::{CopyResult, PasteTarget};
use crate::config::settings::Keymap;
use crate::editor::vim::{CursorShape, PasteRequest, VimContext, VimOutcome};
use crate::i18n::{tr, trf, Msg};
use crate::ui::statusbar::MessageLevel;

impl App {
    /// The editor's current key scheme.
    pub fn keymap(&self) -> Keymap {
        self.keymap
    }

    /// Switches the key scheme for this run (`config.toml` is never
    /// written). Every tab goes back to normal mode: an insert in progress
    /// ends as one undo step and selections (visual ones too) are dropped.
    pub fn set_keymap(&mut self, k: Keymap) {
        for tab in self.tabs.iter_mut() {
            tab.vim.reset(&mut self.vim, &mut tab.buffer);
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
        let output_search = self.focus == Focus::Bottom
            && self.vis.bottom == Some(BottomTab::Output)
            && self.output.searching();
        let tab = self.tabs.active();
        let find_bar = self.focus == Focus::Editor && tab.find.is_some();
        if self.modal.is_some() || find_bar || output_search {
            return CursorShape::Bar;
        }
        match self.focus {
            Focus::Editor => tab.vim.cursor_shape(),
            Focus::Files | Focus::Databases | Focus::Bottom => CursorShape::Default,
        }
    }

    /// The vim mode label and pending keys of the active tab, for the
    /// status bar and the editor border (`None` with the standard keymap).
    pub(super) fn vim_status(&self) -> Option<(&'static str, String)> {
        (self.keymap == Keymap::Vim).then(|| {
            let vim = &self.tabs.active().vim;
            (tr(vim.mode().label()), vim.pending_keys())
        })
    }

    /// Gives `k` to the active tab's vim engine and carries out what it
    /// asks. `false` when the engine left the key to the app (the command
    /// line does so with F keys and the chords it does not use).
    pub(super) fn vim_key(&mut self, k: KeyEvent) -> bool {
        let cx = VimContext {
            page: self.editor_page(),
        };
        let tab = self.tabs.active_mut();
        let tab_id = tab.id;
        let outcome = tab.vim.handle_key(&mut self.vim, &mut tab.buffer, k, &cx);
        let used = outcome != VimOutcome::NotHandled;
        self.vim_outcome(tab_id, outcome);
        used
    }

    /// Closes the vim command line of the tab that was active (with the
    /// focus it had) before an event, when the event changed the active
    /// tab or took the focus off the editor, so coming back never types
    /// into a stale `d/…`: the line and whatever was pending with it are
    /// dropped.
    pub(super) fn close_vim_cmdline_if_left(&mut self, (tab_id, focus): (u64, Focus)) {
        let stays = self.tabs.active().id == tab_id && self.focus == focus;
        if stays || focus != Focus::Editor {
            return;
        }
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.vim.close_cmdline();
        }
    }

    /// Whether the active tab's vim command line (`:`, `/`, `?`) is open,
    /// with the vim keymap on.
    pub(super) fn vim_cmdline_open(&self) -> bool {
        self.keymap == Keymap::Vim && self.tabs.active().vim.cmdline().is_some()
    }

    /// Carries out what the engine asked of the app for tab `tab_id`.
    fn vim_outcome(&mut self, tab_id: u64, outcome: VimOutcome) {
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
            VimOutcome::Info(msg) => self.set_status(msg, MessageLevel::Info),
            VimOutcome::Error(msg) => self.set_status(msg, MessageLevel::Error),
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
        self.vim_outcome(tab_id, outcome);
    }
}
