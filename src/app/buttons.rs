//! Clickable buttons: what a press does and the buttons of the status bar.

use ratatui::Frame;

use super::keys::Action;
use super::layout::{show_panel, BottomTab, Focus, PanelKey, Rects};
use super::{App, Control};
use crate::i18n::{tr, Msg};
use crate::ui::button_bar::{Button, ButtonId, Tone};
use crate::ui::hit::HitMap;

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
            ButtonId::Action(a) => return self.dispatch(a),
            ButtonId::ShowPanel(p) => self.focus = show_panel(&mut self.vis, self.focus, p),
            ButtonId::CloseTabAt(_) | ButtonId::Find(_) => {}
        }
        Control::Continue
    }

    /// Registers and draws the buttons that lie on the panels. The status
    /// bar draws its own (see `status_buttons`); the panels' come with
    /// their panels.
    pub(super) fn draw_buttons(&self, _f: &mut Frame, _r: &Rects, _hits: &mut HitMap) {}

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
