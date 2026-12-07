//! Clickable buttons: what a press does and the buttons of the status bar.

use ratatui::layout::Rect;
use ratatui::Frame;

use super::keys::Action;
use super::layout::{show_panel, BottomTab, Focus, PanelKey, Rects};
use super::tx::AfterTx;
use super::{App, Control};
use crate::ai::conversation::{Conversation, Item};
use crate::ai::guard::AgentMode;
use crate::db::types::TxState;
use crate::editor::{FindOption, FindOutcome};
use crate::i18n::{tr, Msg};
use crate::output::{OutputFilter, RunStatus};
use crate::result::clamp_range;
use crate::ui::ai_panel::AiBlocker;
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
            ButtonId::Action(Action::Cancel) if panel == Some(Focus::Editor) => {
                // The editor's [■] stops what runs on the tab, the AI's
                // answer included (design §6.1). The click moved the focus
                // to the editor, where the key's `Cancel` would leave a
                // running answer alone, so with no statement running it
                // stops the answer, if there is one.
                let stopped_ai = !self.tabs.active().is_busy() && self.ai_cancel_active();
                if !stopped_ai {
                    return self.dispatch(Action::Cancel);
                }
            }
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
        if let (Some(rect), Some(which)) = (r.bottom.filter(|r| r.height >= 3), self.vis.bottom) {
            self.draw_bar(f, rect, &self.dock_buttons(which), Focus::Bottom, hits);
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
            b(Action::FilesRename, Msg::BtnRename, "✎", selected, 2),
            b(Action::FilesDelete, Msg::BtnDelete, "✗", selected, 2),
            b(Action::TreeFilter, Msg::BtnFilter, "⌕", true, 4),
        ];
        without_disabled_when_empty(all, !self.files.entries.is_empty())
    }

    /// The buttons on the Databases panel's bottom border (design §6.3).
    /// With an empty tree the disabled ones are left out.
    pub(super) fn databases_buttons(&self) -> Vec<Button> {
        let sel = self.tree.selection(&self.cache);
        let conn = matches!(sel.key, Some(NodeKey::Conn(_)));
        // Like `tree_command`: reload acts on any selected row.
        let reload = sel.meta.is_some();
        let has_rows = sel.rows > 0;
        let b = |a, m, i, e, p| self.panel_button(a, m, i, e, p);
        let all = vec![
            b(Action::DbNewConnection, Msg::BtnNewConnection, "+", true, 1),
            b(Action::DbEditConnection, Msg::BtnEdit, "✎", conn, 2),
            b(Action::DbDeleteConnection, Msg::BtnDelete, "✗", conn, 2),
            b(Action::DbReload, Msg::BtnReload, "↻", reload, 2),
            // Nothing to filter in an empty tree: it goes with the other
            // disabled buttons, leaving room for "New connection".
            b(Action::TreeFilter, Msg::BtnFilter, "⌕", has_rows, 4),
        ];
        without_disabled_when_empty(all, has_rows)
    }

    /// The buttons on the bottom dock's bottom border for tab `which`
    /// (design §6.4).
    pub fn dock_buttons(&self, which: BottomTab) -> Vec<Button> {
        match which {
            BottomTab::Result => self.result_buttons(),
            BottomTab::Output => self.output_buttons(),
            BottomTab::Ai => self.ai_buttons(),
        }
    }

    /// A dock button: `action` with its effective key.
    fn dock_button(
        &self,
        action: Action,
        label: &str,
        icon: Option<&'static str>,
        enabled: bool,
        priority: u8,
    ) -> Button {
        Button {
            id: ButtonId::Action(action),
            label: label.to_string(),
            icon,
            key: self.bindings.key_of(action),
            enabled,
            active: false,
            tone: Tone::Normal,
            priority,
        }
    }

    /// The Result tab's buttons: the empty state's Run, or those of the
    /// grid or the plan shown.
    fn result_buttons(&self) -> Vec<Button> {
        let results = &self.tabs.active().results;
        let Some(tab) = results.active() else {
            return vec![self.dock_button(Action::Run, tr(Msg::BtnRun), Some("▶"), true, 1)];
        };
        let b = |a, m, i, e, p| self.dock_button(a, tr(m), i, e, p);
        // The arrows between results are there only when there are several.
        let mut buttons = Vec::new();
        if results.len() > 1 {
            buttons.push(b(Action::PrevResultTab, Msg::BtnPrev, Some("◂"), true, 1));
            buttons.push(b(Action::NextResultTab, Msg::BtnNext, Some("▸"), true, 1));
        }
        if let Some(plan) = tab.plan.as_deref() {
            let mut raw = b(Action::PlanRaw, Msg::BtnTreeText, None, true, 1);
            raw.active = plan.raw;
            buttons.push(raw);
            // Details still opens the node under the cursor in the raw
            // text; folding is a tree thing (`PlanTab::toggle`).
            let node = plan.selected().is_some();
            buttons.push(b(Action::PlanDetails, Msg::BtnDetails, None, node, 2));
            buttons.push(b(Action::PlanToggle, Msg::BtnExpand, None, !plan.raw, 3));
            buttons.push(b(Action::PlanCopyRaw, Msg::BtnCopyPlan, None, true, 2));
            return buttons;
        }
        let rs = &tab.rs;
        let ok = rs.error.is_none();
        let selected = ok && clamp_range(rs, &tab.grid.selection()).is_some();
        let cell = ok
            && rs
                .rows()
                .get(tab.grid.row)
                .is_some_and(|row| tab.grid.col < row.len());
        let mut grid = vec![
            b(Action::CopySelection, Msg::BtnCopy, None, selected, 1),
            b(
                Action::ExportResult,
                Msg::BtnExport,
                None,
                ok && !rs.columns().is_empty(),
                2,
            ),
            b(Action::ResultSearch, Msg::BtnFind, Some("⌕"), true, 2),
        ];
        // Match arrows only while there is a search to step through.
        if tab.search.as_ref().is_some_and(|s| !s.text.is_empty()) {
            grid.push(b(Action::ResultPrevMatch, Msg::BtnPrev, Some("↑"), true, 2));
            grid.push(b(Action::ResultNextMatch, Msg::BtnNext, Some("↓"), true, 2));
        }
        grid.push(b(
            Action::CopyAs,
            Msg::BtnCopyAs,
            None,
            ok && rs.row_count() > 0,
            3,
        ));
        grid.push(b(Action::ViewCell, Msg::BtnViewValue, None, cell, 3));
        grid.push(b(Action::ResultSelectAll, Msg::BtnSelectAll, None, true, 4));
        buttons.extend(without_disabled_when_empty(grid, rs.row_count() > 0));
        buttons
    }

    /// The Output tab's buttons: the filter (labelled with its current
    /// value) and what acts on the selected entry.
    fn output_buttons(&self) -> Vec<Button> {
        let (label, active) = match self.output.filter {
            OutputFilter::All => (tr(Msg::BtnFilterAll), false),
            OutputFilter::Tab(_) => (tr(Msg::OutputFilterTab), true),
            OutputFilter::Connection(_) => (tr(Msg::OutputFilterConnection), true),
        };
        let mut filter = self.dock_button(Action::OutputFilter, label, Some("⌕"), true, 2);
        filter.active = active;
        let visible = self.output.visible();
        let entry = visible.get(self.output.selected);
        // Like the actions: a warning's text is not SQL, so nothing to
        // reopen or jump to.
        let sql = entry.is_some_and(|e| e.status != RunStatus::Warning);
        let entry = entry.is_some();
        let b = |a, m, e, p| self.dock_button(a, tr(m), None, e, p);
        let all = vec![
            filter,
            b(Action::OutputSearch, Msg::BtnFind, true, 2),
            b(Action::OutputGoToError, Msg::BtnGoToError, sql, 2),
            b(Action::OutputReopen, Msg::BtnOpenInConsole, sql, 3),
            b(Action::OutputViewSql, Msg::BtnViewSql, entry, 3),
            b(Action::OutputCopySql, Msg::BtnCopySql, entry, 4),
        ];
        without_disabled_when_empty(all, !visible.is_empty())
    }

    /// The AI tab's buttons: only the way past a blocker while there is
    /// one, else the conversation's controls.
    fn ai_buttons(&self) -> Vec<Button> {
        match self.ai_blocker() {
            Some(AiBlocker::NoConnection { .. }) => {
                return vec![self.dock_button(
                    Action::ChooseConnection,
                    tr(Msg::BtnChooseConnection),
                    None,
                    true,
                    1,
                )];
            }
            Some(AiBlocker::NoKey) => {
                return vec![self.dock_button(Action::AiSetKey, tr(Msg::BtnSetKey), None, true, 1)];
            }
            _ => {}
        }
        let conv = self.ai_conversation();
        let free = conv.is_some_and(|c| c.mode == AgentMode::Free);
        let mode_label = tr(if free {
            Msg::AiModeFree
        } else {
            Msg::AiModeReadOnly
        });
        let call = conv.and_then(Conversation::selected_call);
        let has_calls = conv.is_some_and(|c| c.items.iter().any(|i| matches!(i, Item::Call(_))));
        let sql_call = call.is_some_and(|c| c.is_sql);
        let b = |a, m, i, e, p| self.dock_button(a, tr(m), i, e, p);
        let mut mode = self.dock_button(Action::AiToggleMode, mode_label, None, true, 2);
        mode.active = free;
        let mut buttons = vec![
            b(
                Action::AiSend,
                Msg::BtnSend,
                None,
                self.ai_has_question(),
                1,
            ),
            b(Action::Cancel, Msg::BtnStop, Some("■"), self.ai_busy(), 1),
            b(
                Action::AiNewConversation,
                Msg::BtnNewConversation,
                None,
                true,
                3,
            ),
            mode,
        ];
        // The agent's transaction (Free mode): Commit and Rollback act on it,
        // as F7 and F8 do with the AI tab focused.
        if self.ai_tx_open(self.tabs.active().id) {
            buttons.push(b(Action::Commit, Msg::BtnCommit, None, true, 1));
            buttons.push(b(Action::Rollback, Msg::BtnRollback, None, true, 1));
        }
        buttons.push(b(Action::AiSetKey, Msg::BtnApiKey, None, true, 4));
        if has_calls {
            buttons.push(b(
                Action::AiExpandCall,
                Msg::BtnExpand,
                None,
                call.is_some(),
                3,
            ));
            buttons.push(b(Action::AiCopySql, Msg::BtnCopySql, None, sql_call, 4));
            buttons.push(b(
                Action::AiOpenInConsole,
                Msg::BtnOpenInConsole,
                None,
                sql_call,
                4,
            ));
        }
        buttons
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
                2,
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
