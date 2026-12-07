//! Clickable buttons: what a press does and the buttons of the status bar.

use ratatui::layout::Rect;
use ratatui::Frame;

use super::keys::Action;
use super::layout::{show_panel, BottomTab, Focus, PanelKey, Rects};
use super::tx::AfterTx;
use super::{App, Control};
use crate::db::types::TxState;
use crate::editor::{FindOption, FindOutcome};
use crate::i18n::{tr, Msg};
use crate::ui::button_bar::{Button, ButtonBar, ButtonId, FindButton, Tone};
use crate::ui::db_tree::NodeKey;
use crate::ui::hit::{HitMap, Target};

/// The first character of `s` as a `'static` slice (the icon of a panel
/// button); `s` itself is `'static` because it comes from the message table.
fn initial(s: &'static str) -> &'static str {
    s.chars().next().map_or("", |c| &s[..c.len_utf8()])
}

/// The shared empty-state rule: with nothing in the panel to select, the
/// disabled buttons go, so the others have room for their full labels.
fn without_disabled_when_empty(mut buttons: Vec<Button>, has_items: bool) -> Vec<Button> {
    if !has_items {
        buttons.retain(|b| b.enabled);
    }
    buttons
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
            self.draw_bar(f, editor, &self.editor_buttons(), Focus::Editor, hits);
        }
        if let Some(rect) = r.files.filter(|r| r.height >= 3) {
            self.draw_bar(f, rect, &self.files_buttons(), Focus::Files, hits);
        }
        if let Some(rect) = r.databases.filter(|r| r.height >= 3) {
            self.draw_bar(f, rect, &self.databases_buttons(), Focus::Databases, hits);
        }
    }

    /// Draws `buttons` on the bottom border of `rect` (one `─` stays before
    /// the corner and one after the last button) and registers them.
    fn draw_bar(
        &self,
        f: &mut Frame,
        rect: Rect,
        buttons: &[Button],
        panel: Focus,
        hits: &mut HitMap,
    ) {
        ButtonBar {
            buttons,
            theme: &self.theme,
            panel: Some(panel),
        }
        .draw(
            f.buffer_mut(),
            rect.x + 1,
            rect.bottom() - 1,
            rect.width.saturating_sub(3),
            Some(hits),
        );
    }

    /// A button of a side panel: `action` with its effective key.
    fn panel_button(
        &self,
        action: Action,
        msg: Msg,
        icon: &'static str,
        enabled: bool,
        priority: u8,
    ) -> Button {
        Button {
            id: ButtonId::Action(action),
            label: tr(msg).to_string(),
            icon: Some(icon),
            key: self.bindings.key_of(action),
            enabled,
            active: false,
            tone: if action == Action::FilesDelete || action == Action::DbDeleteConnection {
                Tone::Danger
            } else {
                Tone::Normal
            },
            priority,
        }
    }

    /// The buttons on the Files panel's bottom border (design §6.3). With
    /// nothing selectable the disabled ones are left out.
    pub(super) fn files_buttons(&self) -> Vec<Button> {
        let selected = self.files.rename_target().is_some();
        let b = |a, m, i, e, p| self.panel_button(a, m, i, e, p);
        let all = vec![
            b(Action::FilesNewFile, Msg::BtnNewFile, "+", true, 1),
            b(Action::FilesNewFolder, Msg::BtnNewFolder, "+/", true, 2),
            b(Action::FilesRename, Msg::BtnRename, "✎", selected, 3),
            b(Action::FilesDelete, Msg::BtnDelete, "✗", selected, 3),
            b(Action::TreeFilter, Msg::BtnFilter, "⌕", true, 4),
        ];
        without_disabled_when_empty(all, !self.files.entries.is_empty())
    }

    /// The buttons on the Databases panel's bottom border (design §6.3).
    /// With an empty tree the disabled ones are left out.
    pub(super) fn databases_buttons(&self) -> Vec<Button> {
        let rows = self.tree.rows(&self.cache);
        let key = rows
            .get(self.tree.selected_index(&self.cache))
            .and_then(|r| r.key.as_ref());
        let conn = matches!(key, Some(NodeKey::Conn(_)));
        // Like `tree_command`: reload acts on any selected row.
        let reload = self.tree.selected_meta_key(&self.cache).is_some();
        let b = |a, m, i, e, p| self.panel_button(a, m, i, e, p);
        let all = vec![
            b(Action::DbNewConnection, Msg::BtnNewConnection, "+", true, 1),
            b(Action::DbEditConnection, Msg::BtnEdit, "✎", conn, 3),
            b(Action::DbDeleteConnection, Msg::BtnDelete, "✗", conn, 3),
            b(Action::DbReload, Msg::BtnReload, "↻", reload, 3),
            // Nothing to filter in an empty tree: it goes with the other
            // disabled buttons, leaving room for "New connection".
            b(Action::TreeFilter, Msg::BtnFilter, "⌕", !rows.is_empty(), 4),
        ];
        without_disabled_when_empty(all, !rows.is_empty())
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
