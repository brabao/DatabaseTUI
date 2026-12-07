//! Clickable buttons: what a press does and the buttons of the status bar.

use ratatui::Frame;

use super::keys::Action;
use super::layout::{show_panel, BottomTab, Focus, PanelKey, Rects};
use super::tx::AfterTx;
use super::{App, Control};
use crate::db::types::TxState;
use crate::editor::{FindOption, FindOutcome};
use crate::i18n::{tr, Msg};
use crate::ui::button_bar::{Button, ButtonBar, ButtonId, FindButton, Tone};
use crate::ui::hit::{HitMap, Target};

/// The first character of `s` as a `'static` slice (the icon of a panel
/// button); `s` itself is `'static` because it comes from the message table.
fn initial(s: &'static str) -> &'static str {
    s.chars().next().map_or("", |c| &s[..c.len_utf8()])
}

impl App {
    /// Carries out a click on a button: focuses the panel it belongs to
    /// (when it has one), drops the vim keys in progress, then does what
    /// the button stands for.
    pub(super) fn press_button(&mut self, id: ButtonId, panel: Option<Focus>) -> Control {
        if let Some(p) = panel {
            if self.vis.is_visible(p) {
                self.focus = p;
            }
        }
        self.tabs.active_mut().vim.clear_pending();
        match id {
            // The click moved the focus to the editor, where `Cancel` would
            // leave a running AI answer alone.
            ButtonId::Action(Action::Cancel)
                if panel == Some(Focus::Editor)
                    && !self.tabs.active().is_busy()
                    && self.ai_cancel_active() => {}
            ButtonId::Action(a) => return self.dispatch(a),
            ButtonId::ShowPanel(p) => self.focus = show_panel(&mut self.vis, self.focus, p),
            ButtonId::CloseTabAt(i) => {
                let id = self.tabs.iter().nth(i).map(|t| t.id);
                if let Some(id) = id {
                    return self.after_tx(id, AfterTx::CloseTab);
                }
            }
            ButtonId::Find(b) => self.find_button(b),
        }
        Control::Continue
    }

    /// Does what a find bar button stands for, as its key would.
    pub fn find_button(&mut self, b: FindButton) {
        let tab = self.tabs.active_mut();
        let Some(find) = tab.find.as_mut() else {
            return;
        };
        let buf = &mut tab.buffer;
        match b {
            FindButton::Prev => find.prev(buf),
            FindButton::Next => find.next(buf),
            FindButton::Case => find.toggle_option(FindOption::Case, buf),
            FindButton::Word => find.toggle_option(FindOption::Word, buf),
            FindButton::Regex => find.toggle_option(FindOption::Regex, buf),
            FindButton::Replace => find.replace_current(buf),
            FindButton::ReplaceAll => {
                let n = find.replace_all(buf);
                self.apply_find_outcome(FindOutcome::ReplacedAll(n));
            }
            FindButton::Close => self.apply_find_outcome(FindOutcome::Close),
        }
    }

    /// Registers and draws the buttons that lie on the panels. The status
    /// bar draws its own (see `status_buttons`); the panels' come with
    /// their panels.
    pub(super) fn draw_buttons(&self, f: &mut Frame, r: &Rects, hits: &mut HitMap) {
        if !self.buttons_on() {
            return;
        }
        let editor = r.editor;
        for (rect, id) in self.editor_header_hits(editor) {
            hits.push(
                rect,
                Target::Button {
                    id,
                    panel: Some(Focus::Editor),
                },
            );
        }
        if editor.height > 0 {
            // One `─` stays before the corner.
            ButtonBar {
                buttons: &self.editor_buttons(),
                theme: &self.theme,
                panel: Some(Focus::Editor),
            }
            .draw(
                f.buffer_mut(),
                editor.x + 1,
                editor.bottom() - 1,
                editor.width.saturating_sub(3),
                Some(hits),
            );
        }
    }

    /// The buttons on the editor's bottom border (design §6.1).
    pub(super) fn editor_buttons(&self) -> Vec<Button> {
        let tab = self.tabs.active();
        let connected = tab.connection_id.is_some();
        let in_tx = matches!(
            tab.shown_tx(),
            TxState::Open | TxState::Failed | TxState::Unknown
        );
        let running = tab.is_busy() || self.ai_busy();
        let button = |action: Action, msg: Msg, icon, enabled, priority| Button {
            id: ButtonId::Action(action),
            label: tr(msg).to_string(),
            icon,
            key: self.bindings.key_of(action),
            enabled,
            active: false,
            tone: Tone::Normal,
            priority,
        };
        vec![
            button(Action::Run, Msg::BtnRun, Some("▶"), true, 1),
            button(Action::Cancel, Msg::BtnStop, Some("■"), running, 1),
            button(Action::Explain, Msg::BtnExplain, None, connected, 2),
            button(
                Action::ExplainAnalyze,
                Msg::BtnExplainAnalyze,
                None,
                connected,
                3,
            ),
            button(Action::Format, Msg::BtnFormat, None, true, 2),
            button(Action::Commit, Msg::BtnCommit, None, in_tx, 2),
            button(Action::Rollback, Msg::BtnRollback, None, in_tx, 2),
            button(Action::Save, Msg::BtnSave, None, tab.buffer.is_dirty(), 3),
            button(Action::Find, Msg::BtnFind, Some("⌕"), true, 4),
            button(Action::Replace, Msg::BtnReplace, None, true, 4),
        ]
    }

    /// The buttons of the status bar: the panel toggles and fullscreen on
    /// the left, the palette and help on the right.
    pub(super) fn status_buttons(&self) -> (Vec<Button>, Vec<Button>) {
        let panel = |msg: Msg, p: PanelKey, shown: bool, action: Action| {
            let title = tr(msg);
            Button {
                id: ButtonId::ShowPanel(p),
                label: title.to_string(),
                icon: Some(initial(title)),
                key: self.bindings.key_of(action),
                enabled: true,
                active: shown,
                tone: Tone::Normal,
                priority: 2,
            }
        };
        let v = &self.vis;
        let dock = |tab| !v.fullscreen && v.bottom == Some(tab);
        let plain = |id, msg: Msg, icon, action: Action, active, priority| Button {
            id,
            label: tr(msg).to_string(),
            icon: Some(icon),
            key: self.bindings.key_of(action),
            enabled: true,
            active,
            tone: Tone::Normal,
            priority,
        };
        let left = vec![
            panel(
                Msg::FilesTitle,
                PanelKey::Files,
                v.is_visible(Focus::Files),
                Action::ToggleFiles,
            ),
            panel(
                Msg::DbTreeTitle,
                PanelKey::Databases,
                v.is_visible(Focus::Databases),
                Action::ToggleDatabases,
            ),
            panel(
                Msg::ResultTitleEmpty,
                PanelKey::Bottom(BottomTab::Result),
                dock(BottomTab::Result),
                Action::ToggleResult,
            ),
            panel(
                Msg::OutputTitle,
                PanelKey::Bottom(BottomTab::Output),
                dock(BottomTab::Output),
                Action::ToggleOutput,
            ),
            panel(
                Msg::AiTitle,
                PanelKey::Bottom(BottomTab::Ai),
                dock(BottomTab::Ai),
                Action::ToggleAi,
            ),
            plain(
                ButtonId::Action(Action::Fullscreen),
                Msg::BtnMax,
                "M",
                Action::Fullscreen,
                v.fullscreen,
                3,
            ),
        ];
        let right = vec![
            plain(
                ButtonId::Action(Action::CommandPalette),
                Msg::BtnPalette,
                "≡",
                Action::CommandPalette,
                false,
                2,
            ),
            plain(
                ButtonId::Action(Action::Help),
                Msg::BtnHelp,
                "?",
                Action::Help,
                false,
                1,
            ),
        ];
        (left, right)
    }
}
