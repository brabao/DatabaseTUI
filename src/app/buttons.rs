//! Clickable buttons: what a press does and the buttons of the status bar.

use ratatui::buffer::Buffer;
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
use crate::i18n::{tr, trf, Msg};
use crate::output::{OutputFilter, RunStatus};
use crate::result::clamp_range;
use crate::ui::ai_panel::AiBlocker;
use crate::ui::button_bar::{ButtonId, FindButton, Tone};
use crate::ui::db_tree::NodeKey;
use crate::ui::hit::{HitMap, Target};
use crate::ui::icon_bar::{IconBar, IconButton};
use crate::ui::icons::Icon;

/// Where a bar sits on a panel's top border.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarAt {
    /// After a title (or header) this many columns wide, one `─` between.
    AfterTitle(u16),
    /// At the start of the border, right after `╭ ` (the dock).
    Start,
    /// At the end, right before ` ╮` (the side panels).
    End,
}

/// The shared empty-state rule: with nothing in the panel to select, the
/// disabled buttons go.
fn without_disabled_when_empty(mut buttons: Vec<IconButton>, has_items: bool) -> Vec<IconButton> {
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

    /// Registers and draws the buttons that lie on the panels' top borders.
    /// The status bar draws its own (see `status_buttons`).
    pub(super) fn draw_buttons(&self, f: &mut Frame, r: &Rects, hits: &mut HitMap) {
        if !self.buttons_on() {
            return;
        }
        let editor = r.editor;
        for (rect, id, tip) in self.editor_header_hits(editor) {
            hits.push(
                rect,
                Target::Button {
                    id,
                    panel: Some(Focus::Editor),
                },
            );
            hits.push_tip(rect, tip);
        }
        if editor.height > 0 {
            let at = BarAt::AfterTitle(self.editor_header_width());
            self.draw_bar(f, editor, &self.editor_buttons(), Focus::Editor, hits, at);
        }
        if let Some(rect) = r.files.filter(|r| r.height >= 3) {
            self.draw_bar(
                f,
                rect,
                &self.files_buttons(),
                Focus::Files,
                hits,
                BarAt::End,
            );
        }
        if let Some(rect) = r.databases.filter(|r| r.height >= 3) {
            let b = self.databases_buttons();
            self.draw_bar(f, rect, &b, Focus::Databases, hits, BarAt::End);
        }
        if let (Some(rect), Some(which)) = (r.bottom.filter(|r| r.height >= 3), self.vis.bottom) {
            let b = self.dock_buttons(which);
            self.draw_bar(f, rect, &b, Focus::Bottom, hits, BarAt::Start);
        }
    }

    /// Draws `buttons` on the top border of `rect`, where `at` says, with a
    /// space on each side, in the run of `─` the border has free there (it
    /// stops at a title or the dock's tab names), and registers them.
    fn draw_bar(
        &self,
        f: &mut Frame,
        rect: Rect,
        buttons: &[IconButton],
        panel: Focus,
        hits: &mut HitMap,
        at: BarAt,
    ) {
        if buttons.is_empty() || rect.width < 4 {
            return;
        }
        let y = rect.y;
        let corner = rect.right() - 1;
        let buf = f.buffer_mut();
        let dash = |buf: &Buffer, x: u16| buf[(x, y)].symbol() == "─";
        // The free run [lo, hi) of the border and the dashes kept at its
        // ends: one after a title, one before the dock's tab names.
        let (lo, hi, lead, trail) = match at {
            BarAt::Start => {
                let lo = rect.x + 1;
                let hi = (lo..corner).find(|&x| !dash(buf, x)).unwrap_or(corner);
                (lo, hi, 0, u16::from(hi < corner))
            }
            BarAt::AfterTitle(w) => {
                let lo = (rect.x + 1).saturating_add(w).min(corner);
                let hi = (lo..corner).find(|&x| !dash(buf, x)).unwrap_or(corner);
                (lo, hi, 1, 1)
            }
            BarAt::End => {
                let lo = (rect.x + 1..corner)
                    .rev()
                    .find(|&x| !dash(buf, x))
                    .map_or(rect.x + 1, |x| x + 1);
                (lo, corner, u16::from(lo > rect.x + 1), 0)
            }
        };
        let room = hi.saturating_sub(lo).saturating_sub(lead + trail + 2);
        let bar = IconBar {
            buttons,
            theme: &self.theme,
            panel: Some(panel),
            set: self.icons,
            hovered: self.hovered(Some(panel)),
        };
        let width = bar.rects(0, y, room).last().map_or(0, |(_, r)| r.right());
        if width == 0 {
            return;
        }
        let x = match at {
            BarAt::End => hi - 1 - width,
            BarAt::Start | BarAt::AfterTitle(_) => lo + lead + 1,
        };
        let border = buf[(x - 1, y)].style();
        buf.set_string(x - 1, y, " ", border);
        buf.set_string(x + width, y, " ", border);
        bar.draw(buf, x, y, room, Some(hits));
    }

    /// An icon button for `action`, with its effective key, its name
    /// (`name`) and its tooltip (`tip`).
    #[allow(clippy::too_many_arguments)]
    fn icon_button(
        &self,
        action: Action,
        icon: Icon,
        name: Msg,
        tip: Msg,
        group: u8,
        enabled: bool,
        priority: u8,
    ) -> IconButton {
        IconButton {
            id: ButtonId::Action(action),
            icon,
            label: tr(name).to_string(),
            key: self.bindings.key_of(action),
            description: tr(tip).to_string(),
            group,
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

    /// The buttons on the Files panel's top border (design §7.3). With
    /// nothing selectable the disabled ones are left out.
    pub(super) fn files_buttons(&self) -> Vec<IconButton> {
        let selected = self.files.rename_target().is_some();
        let b = |a, i, n, t, e, p| self.icon_button(a, i, n, t, 1, e, p);
        let all = vec![
            b(
                Action::FilesNewFile,
                Icon::NewFile,
                Msg::BtnNewFile,
                Msg::TipNewFile,
                true,
                1,
            ),
            b(
                Action::FilesNewFolder,
                Icon::NewFolder,
                Msg::BtnNewFolder,
                Msg::TipNewFolder,
                true,
                2,
            ),
            b(
                Action::FilesRename,
                Icon::Rename,
                Msg::BtnRename,
                Msg::TipRename,
                selected,
                2,
            ),
            b(
                Action::FilesDelete,
                Icon::Delete,
                Msg::BtnDelete,
                Msg::TipDelete,
                selected,
                2,
            ),
            b(
                Action::TreeFilter,
                Icon::Filter,
                Msg::BtnFilter,
                Msg::TipFilterTree,
                true,
                4,
            ),
        ];
        without_disabled_when_empty(all, !self.files.entries.is_empty())
    }

    /// The buttons on the Databases panel's top border (design §7.3).
    /// With an empty tree the disabled ones are left out.
    pub(super) fn databases_buttons(&self) -> Vec<IconButton> {
        let sel = self.tree.selection(&self.cache);
        let conn = matches!(sel.key, Some(NodeKey::Conn(_)));
        // Like `tree_command`: reload acts on any selected row.
        let reload = sel.meta.is_some();
        let has_rows = sel.rows > 0;
        let b = |a, i, n, t, e, p| self.icon_button(a, i, n, t, 1, e, p);
        let all = vec![
            b(
                Action::DbNewConnection,
                Icon::NewConnection,
                Msg::BtnNewConnection,
                Msg::TipNewConnection,
                true,
                1,
            ),
            // Any row of a connection, like reload.
            b(
                Action::DbNewConsole,
                Icon::ConsoleHere,
                Msg::BtnNewConsoleHere,
                Msg::TipNewConsoleHere,
                reload,
                // Gives way before the older buttons, after filter.
                3,
            ),
            b(
                Action::DbEditConnection,
                Icon::EditConnection,
                Msg::BtnEdit,
                Msg::TipEditConnection,
                conn,
                2,
            ),
            b(
                Action::DbDeleteConnection,
                Icon::DeleteConnection,
                Msg::BtnDelete,
                Msg::TipDeleteConnection,
                conn,
                2,
            ),
            b(
                Action::DbReload,
                Icon::Reload,
                Msg::BtnReload,
                Msg::TipReload,
                reload,
                2,
            ),
            // Nothing to filter in an empty tree.
            b(
                Action::TreeFilter,
                Icon::Filter,
                Msg::BtnFilter,
                Msg::TipFilterTree,
                has_rows,
                4,
            ),
        ];
        without_disabled_when_empty(all, has_rows)
    }

    /// The buttons on the bottom dock's top border for tab `which`
    /// (design §7.4 to §7.6).
    pub fn dock_buttons(&self, which: BottomTab) -> Vec<IconButton> {
        match which {
            BottomTab::Result => self.result_buttons(),
            BottomTab::Output => self.output_buttons(),
            BottomTab::Ai => self.ai_buttons(),
        }
    }

    /// The Result tab's buttons: the empty state's Run, or those of the
    /// grid or the plan shown.
    fn result_buttons(&self) -> Vec<IconButton> {
        let b = |a, i, n, t, g, e, p| self.icon_button(a, i, n, t, g, e, p);
        let results = &self.tabs.active().results;
        let Some(tab) = results.active() else {
            return vec![b(
                Action::Run,
                Icon::Run,
                Msg::BtnRun,
                Msg::TipRun,
                1,
                true,
                1,
            )];
        };
        // The arrows between results are there only when there are several.
        let mut buttons = Vec::new();
        if results.len() > 1 {
            buttons.push(b(
                Action::PrevResultTab,
                Icon::PrevResult,
                Msg::BtnPrev,
                Msg::TipPrevResult,
                0,
                true,
                1,
            ));
            buttons.push(b(
                Action::NextResultTab,
                Icon::NextResult,
                Msg::BtnNext,
                Msg::TipNextResult,
                0,
                true,
                1,
            ));
        }
        if let Some(plan) = tab.plan.as_deref() {
            let mut raw = b(
                Action::PlanRaw,
                Icon::PlanRaw,
                Msg::BtnTreeText,
                Msg::TipPlanRaw,
                1,
                true,
                1,
            );
            raw.active = plan.raw;
            buttons.push(raw);
            // Details still opens the node under the cursor in the raw
            // text; folding is a tree thing (`PlanTab::toggle`).
            let node = plan.selected().is_some();
            buttons.push(b(
                Action::PlanDetails,
                Icon::Details,
                Msg::BtnDetails,
                Msg::TipPlanDetails,
                2,
                node,
                2,
            ));
            buttons.push(b(
                Action::PlanToggle,
                Icon::Expand,
                Msg::BtnExpand,
                Msg::TipPlanExpand,
                2,
                !plan.raw,
                3,
            ));
            buttons.push(b(
                Action::PlanCopyRaw,
                Icon::Copy,
                Msg::BtnCopyPlan,
                Msg::TipCopyPlan,
                3,
                true,
                2,
            ));
            return buttons;
        }
        let rs = &tab.rs;
        let ok = rs.error.is_none();
        // In the text view the grid's own buttons rest; copy takes the
        // text (an error's included).
        let grid_on = tab.text.is_none();
        let selected = match &tab.text {
            Some(_) => rs.row_count() > 0 || !rs.log.is_empty() || !ok,
            None => ok && clamp_range(rs, &tab.grid.selection()).is_some(),
        };
        let cell = ok
            && grid_on
            && rs
                .rows()
                .get(tab.grid.row)
                .is_some_and(|row| tab.grid.col < row.len());
        let rows = ok && grid_on && rs.row_count() > 0;
        let mut text = b(
            Action::ResultText,
            Icon::PlanRaw,
            Msg::BtnText,
            Msg::TipResultText,
            1,
            true,
            2,
        );
        text.active = !grid_on;
        let mut grid = vec![
            text,
            b(
                Action::CopySelection,
                Icon::Copy,
                Msg::BtnCopy,
                Msg::TipCopy,
                1,
                selected,
                1,
            ),
            b(
                Action::CopyAs,
                Icon::CopyAs,
                Msg::BtnCopyAs,
                Msg::TipCopyAs,
                1,
                rows,
                3,
            ),
            b(
                Action::ResultSearch,
                Icon::Search,
                Msg::BtnFind,
                Msg::TipSearchResult,
                2,
                grid_on,
                2,
            ),
        ];
        // Match arrows only while there is a search to step through.
        if grid_on && tab.search.as_ref().is_some_and(|s| !s.text.is_empty()) {
            grid.push(b(
                Action::ResultPrevMatch,
                Icon::PrevMatch,
                Msg::BtnPrev,
                Msg::TipPrevMatch,
                2,
                true,
                2,
            ));
            grid.push(b(
                Action::ResultNextMatch,
                Icon::NextMatch,
                Msg::BtnNext,
                Msg::TipNextMatch,
                2,
                true,
                2,
            ));
        }
        grid.push(b(
            Action::ViewCell,
            Icon::ViewValue,
            Msg::BtnViewValue,
            Msg::TipViewValue,
            3,
            cell,
            3,
        ));
        grid.push(b(
            Action::ResultSelectAll,
            Icon::SelectAll,
            Msg::BtnSelectAll,
            Msg::TipSelectAll,
            3,
            grid_on,
            4,
        ));
        let export = ok && !rs.columns().is_empty();
        grid.push(b(
            Action::ExportResult,
            Icon::Export,
            Msg::BtnExport,
            Msg::TipExport,
            4,
            export,
            2,
        ));
        buttons.extend(without_disabled_when_empty(grid, rs.row_count() > 0));
        buttons
    }

    /// The Output tab's buttons: the filter (its value in the tooltip) and
    /// what acts on the selected entry.
    fn output_buttons(&self) -> Vec<IconButton> {
        let (value, active) = match self.output.filter {
            OutputFilter::All => (tr(Msg::BtnFilterAll), false),
            OutputFilter::Tab(_) => (tr(Msg::OutputFilterTab), true),
            OutputFilter::Connection(_) => (tr(Msg::OutputFilterConnection), true),
        };
        let b = |a, i, n, t, g, e, p| self.icon_button(a, i, n, t, g, e, p);
        let mut filter = b(
            Action::OutputFilter,
            Icon::OutputFilter,
            Msg::BtnFilter,
            Msg::TipOutputFilter,
            1,
            true,
            2,
        );
        filter.description = trf(Msg::TipOutputFilter, &[("filter", &value)]);
        filter.active = active;
        let visible = self.output.visible();
        let entry = visible.get(self.output.selected);
        // Like the actions: a warning's text is not SQL, so nothing to
        // reopen or jump to.
        let sql = entry.is_some_and(|e| e.status != RunStatus::Warning);
        let entry = entry.is_some();
        let all = vec![
            filter,
            b(
                Action::OutputSearch,
                Icon::Search,
                Msg::BtnFind,
                Msg::TipOutputSearch,
                1,
                true,
                2,
            ),
            b(
                Action::OutputGoToError,
                Icon::GoToError,
                Msg::BtnGoToError,
                Msg::TipGoToError,
                2,
                sql,
                2,
            ),
            b(
                Action::OutputReopen,
                Icon::OpenInConsole,
                Msg::BtnOpenInConsole,
                Msg::TipOpenInConsole,
                3,
                sql,
                3,
            ),
            b(
                Action::OutputViewSql,
                Icon::ViewValue,
                Msg::BtnViewSql,
                Msg::TipViewSql,
                3,
                entry,
                3,
            ),
            b(
                Action::OutputCopySql,
                Icon::Copy,
                Msg::BtnCopySql,
                Msg::TipCopySql,
                3,
                entry,
                4,
            ),
        ];
        without_disabled_when_empty(all, !visible.is_empty())
    }

    /// The AI tab's buttons: only the way past a blocker while there is
    /// one, else the conversation's controls.
    fn ai_buttons(&self) -> Vec<IconButton> {
        let b = |a, i, n, t, g, e, p| self.icon_button(a, i, n, t, g, e, p);
        match self.ai_blocker() {
            Some(AiBlocker::NoConnection { .. }) => {
                return vec![b(
                    Action::ChooseConnection,
                    Icon::ChooseConnection,
                    Msg::BtnChooseConnection,
                    Msg::TipChooseConnection,
                    1,
                    true,
                    1,
                )];
            }
            Some(AiBlocker::NoKey { .. }) => {
                return vec![
                    b(
                        Action::AiSetKey,
                        Icon::ApiKey,
                        Msg::BtnSetKey,
                        Msg::TipApiKey,
                        1,
                        true,
                        1,
                    ),
                    // Another provider's key may be there.
                    b(
                        Action::AiChooseModel,
                        Icon::Model,
                        Msg::BtnModel,
                        Msg::TipModel,
                        1,
                        true,
                        2,
                    ),
                ];
            }
            _ => {}
        }
        let conv = self.ai_conversation();
        let free = conv.is_some_and(|c| c.mode == AgentMode::Free);
        let call = conv.and_then(Conversation::selected_call);
        let has_calls = conv.is_some_and(|c| c.items.iter().any(|i| matches!(i, Item::Call(_))));
        let sql_call = call.is_some_and(|c| c.is_sql);
        let mut mode = if free {
            b(
                Action::AiToggleMode,
                Icon::ModeFree,
                Msg::AiModeFree,
                Msg::TipModeFree,
                2,
                true,
                2,
            )
        } else {
            b(
                Action::AiToggleMode,
                Icon::ModeReadOnly,
                Msg::AiModeReadOnly,
                Msg::TipModeReadOnly,
                2,
                true,
                2,
            )
        };
        mode.active = free;
        let mut buttons = vec![
            b(
                Action::AiSend,
                Icon::Send,
                Msg::BtnSend,
                Msg::TipAiSend,
                1,
                self.ai_has_question(),
                1,
            ),
            b(
                Action::Cancel,
                Icon::Stop,
                Msg::BtnStop,
                Msg::TipAiStop,
                1,
                self.ai_busy(),
                1,
            ),
            b(
                Action::AiNewConversation,
                Icon::NewConversation,
                Msg::BtnNewConversation,
                Msg::TipNewConversation,
                2,
                true,
                3,
            ),
            mode,
        ];
        // The agent's transaction (Free mode): Commit and Rollback act on it,
        // as F7 and F8 do with the AI tab focused.
        if self.ai_tx_open(self.tabs.active().id) {
            let mut commit = b(
                Action::Commit,
                Icon::Commit,
                Msg::BtnCommit,
                Msg::TipCommit,
                3,
                true,
                1,
            );
            commit.tone = Tone::Ok;
            let mut rollback = b(
                Action::Rollback,
                Icon::Rollback,
                Msg::BtnRollback,
                Msg::TipRollback,
                3,
                true,
                1,
            );
            rollback.tone = Tone::Warning;
            buttons.push(commit);
            buttons.push(rollback);
        }
        if has_calls {
            buttons.push(b(
                Action::AiExpandCall,
                Icon::Expand,
                Msg::BtnExpand,
                Msg::TipExpandCall,
                4,
                call.is_some(),
                3,
            ));
            buttons.push(b(
                Action::AiCopySql,
                Icon::Copy,
                Msg::BtnCopySql,
                Msg::TipCopySql,
                4,
                sql_call,
                4,
            ));
            buttons.push(b(
                Action::AiOpenInConsole,
                Icon::OpenInConsole,
                Msg::BtnOpenInConsole,
                Msg::TipOpenInConsole,
                4,
                sql_call,
                4,
            ));
        }
        buttons.push(b(
            Action::AiChooseModel,
            Icon::Model,
            Msg::BtnModel,
            Msg::TipModel,
            5,
            true,
            3,
        ));
        buttons.push(b(
            Action::AiSetKey,
            Icon::ApiKey,
            Msg::BtnApiKey,
            Msg::TipApiKey,
            5,
            true,
            4,
        ));
        buttons
    }

    /// The buttons on the editor's top border, after its header (design
    /// §7.1). Save is the tab's `●` and Replace lives in the find bar.
    pub(super) fn editor_buttons(&self) -> Vec<IconButton> {
        let tab = self.tabs.active();
        let connected = tab.connection_id.is_some();
        let in_tx = matches!(
            tab.shown_tx(),
            TxState::Open | TxState::Failed | TxState::Unknown
        );
        let running = tab.is_busy() || self.ai_busy();
        let b = |a, i, n, t, g, e, p| self.icon_button(a, i, n, t, g, e, p);
        vec![
            b(Action::Run, Icon::Run, Msg::BtnRun, Msg::TipRun, 1, true, 1),
            b(
                Action::Cancel,
                Icon::Stop,
                Msg::BtnStop,
                Msg::TipStop,
                1,
                running,
                1,
            ),
            b(
                Action::Explain,
                Icon::Explain,
                Msg::BtnExplain,
                Msg::TipExplain,
                2,
                connected,
                2,
            ),
            b(
                Action::ExplainAnalyze,
                Icon::ExplainAnalyze,
                Msg::BtnExplainAnalyze,
                Msg::TipExplainAnalyze,
                2,
                connected,
                3,
            ),
            b(
                Action::Format,
                Icon::Format,
                Msg::BtnFormat,
                Msg::TipFormat,
                2,
                true,
                2,
            ),
            b(
                Action::Commit,
                Icon::Commit,
                Msg::BtnCommit,
                Msg::TipCommit,
                3,
                in_tx,
                2,
            ),
            b(
                Action::Rollback,
                Icon::Rollback,
                Msg::BtnRollback,
                Msg::TipRollback,
                3,
                in_tx,
                2,
            ),
            b(
                Action::Find,
                Icon::Find,
                Msg::BtnFind,
                Msg::TipFind,
                4,
                true,
                4,
            ),
        ]
    }

    /// The status bar's icons (§7.8): the panels, lit while shown; full
    /// screen; the command palette and help.
    pub(super) fn status_icons(&self) -> Vec<IconButton> {
        let v = &self.vis;
        let dock = |tab| !v.fullscreen && v.bottom == Some(tab);
        let panel =
            |p: PanelKey, icon, name: Msg, tip: Msg, action: Action, shown: bool| IconButton {
                id: ButtonId::ShowPanel(p),
                icon,
                label: tr(name).to_string(),
                key: self.bindings.key_of(action),
                description: tr(tip).to_string(),
                group: 1,
                enabled: true,
                active: shown,
                tone: Tone::Toggle,
                priority: 2,
            };
        let mut fullscreen = self.icon_button(
            Action::Fullscreen,
            Icon::Fullscreen,
            Msg::BtnMax,
            Msg::TipFullscreen,
            2,
            true,
            2,
        );
        fullscreen.active = v.fullscreen;
        vec![
            panel(
                PanelKey::Files,
                Icon::PanelFiles,
                Msg::FilesTitle,
                Msg::TipShowFiles,
                Action::ToggleFiles,
                v.is_visible(Focus::Files),
            ),
            panel(
                PanelKey::Databases,
                Icon::PanelDatabases,
                Msg::DbTreeTitle,
                Msg::TipShowDatabases,
                Action::ToggleDatabases,
                v.is_visible(Focus::Databases),
            ),
            panel(
                PanelKey::Bottom(BottomTab::Result),
                Icon::PanelResult,
                Msg::ResultTitleEmpty,
                Msg::TipShowResult,
                Action::ToggleResult,
                dock(BottomTab::Result),
            ),
            panel(
                PanelKey::Bottom(BottomTab::Output),
                Icon::PanelOutput,
                Msg::OutputTitle,
                Msg::TipShowOutput,
                Action::ToggleOutput,
                dock(BottomTab::Output),
            ),
            panel(
                PanelKey::Bottom(BottomTab::Ai),
                Icon::PanelAi,
                Msg::AiTitle,
                Msg::TipShowAi,
                Action::ToggleAi,
                dock(BottomTab::Ai),
            ),
            fullscreen,
            self.icon_button(
                Action::CommandPalette,
                Icon::Palette,
                Msg::BtnPalette,
                Msg::TipPalette,
                3,
                true,
                2,
            ),
            self.icon_button(
                Action::Help,
                Icon::Help,
                Msg::BtnHelp,
                Msg::TipHelp,
                3,
                true,
                1,
            ),
        ]
    }
}
