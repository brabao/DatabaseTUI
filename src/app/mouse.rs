//! The mouse: what a click, a double click, a drag and the wheel do in each
//! place of the screen (design §6.5). The targets come from the
//! [`HitMap`](crate::ui::hit::HitMap) of the last frame, and every action
//! calls what the keys call (focus, `files_action`, `tree_action`, the grid
//! selection, `ViewCell`, `OutputGoToError`, `PlanToggle`, switching tabs,
//! `CloseTab` with its usual confirmations).
//!
//! The editor's text area is a target of its own ([`Target::EditorText`]):
//! the pointer becomes a position of the buffer through the geometry of
//! the last frame ([`EditorGeometry`]), and clicks, drags, double and
//! triple clicks and the wheel go to `editor::mouse` (standard keymap) or
//! to the tab's vim engine (`Vim::mouse_*`, as Neovim with `mouse=a`).
//! A click there closes the completion list, and ends a snippet being
//! filled in unless it falls inside the active placeholder; so does a turn
//! of the wheel that takes the cursor out of it. The completion list is a
//! target of its own, over the text: a click selects an item, a double
//! click accepts it, the wheel moves the selection, and nothing there
//! reaches the text under it.

use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use super::event::AppEvent;
use super::keys::Action;
use super::layout::{compute, BottomTab, Divider, Focus};
use super::nav::{Nav, NavInput};
use super::tx::AfterTx;
use super::{App, Control};
use crate::config::settings::Keymap;
use crate::editor::vim::{Mode, Vim};
use crate::editor::{self, EditorGeometry, Pos};
use crate::ui::button_bar::ButtonId;
use crate::ui::db_tree::DbTreeAction;
use crate::ui::hit::{Side, Target};

/// Longest time between two presses of a double (or triple) click.
pub const MULTI_CLICK: Duration = Duration::from_millis(400);
/// Lines (or rows) the wheel moves per notch.
const WHEEL_LINES: usize = 3;
/// How long the pointer rests on a button before its tooltip shows.
pub const TOOLTIP_DELAY: Duration = Duration::from_millis(300);

/// The button under the pointer: the cells of its icon, what clicking it
/// does (`None` for a disabled one, which still has a tooltip), since when
/// it is there and whether its tooltip shows yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Hover {
    /// The icon's cells, as the last frame registered its tip.
    pub rect: ratatui::layout::Rect,
    /// The button, when it is enabled (drawn inverted).
    pub id: Option<ButtonId>,
    /// The panel its bar is on (`None` for the status bar).
    pub panel: Option<Focus>,
    /// When the pointer arrived.
    pub since: Instant,
    /// Whether the tooltip shows.
    pub shown: bool,
}

/// Whether `ev` ends the hover: a key, a paste, a resize or any mouse
/// event other than a plain movement (a click, the wheel, a drag).
pub(super) fn ends_hover(ev: &AppEvent) -> bool {
    match ev {
        AppEvent::Input(Event::Mouse(m)) => m.kind != MouseEventKind::Moved,
        AppEvent::Input(Event::Key(_) | Event::Paste(_) | Event::Resize(..)) => true,
        _ => false,
    }
}

/// What a held button is dragging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drag {
    /// A divider; `grab` is how far from the divider's own strip the
    /// pointer was when it was pressed.
    Divider { divider: Divider, grab: i32 },
    /// A range of grid cells, from the cell pressed.
    GridSelect { row: usize, col: usize },
    /// A selection in the editor, from the position pressed.
    EditorSelect { anchor: Pos },
}

/// A press waiting for its release: buttons act when the button is let go
/// over the same target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Press {
    target: Target,
    /// How many presses in a row this one is (1 for a single click).
    count: u8,
}

/// The mouse's state between events.
#[derive(Debug, Clone, Default)]
pub(super) struct MouseState {
    /// The last press: when, where, and how many in a row.
    last_down: Option<(Instant, u16, u16, u8)>,
    /// What is being dragged while the left button is held.
    drag: Option<Drag>,
    /// The press whose release has not come yet.
    press: Option<Press>,
    /// Whether the run of presses in progress began in a dialog: its later
    /// presses (the second of a double click on a button that closed the
    /// dialog) do not reach what was under the dialog.
    from_modal: bool,
}

impl App {
    /// The pointer moved to `(x, y)` without a button held (mode 1003).
    /// Over an icon button it starts that button's hover (its tooltip
    /// shows `TOOLTIP_DELAY`, 300 ms, later); elsewhere, or under a dialog, the
    /// hover ends. Returns whether the screen must be drawn again: only
    /// when the button under the pointer changed, "none" included.
    pub fn pointer_moved(&mut self, x: u16, y: u16) -> bool {
        let rect = if self.buttons_on() && self.modal.is_none() {
            self.hits.tip_at(x, y).map(|(r, _)| r)
        } else {
            None
        };
        if rect == self.hover.map(|h| h.rect) {
            return false;
        }
        let now = self.mouse_clock.unwrap_or_else(Instant::now);
        self.hover = rect.map(|rect| {
            let button = self.hits.find(x, y, |t| matches!(t, Target::Button { .. }));
            let (id, panel) = match button {
                Some(Target::Button { id, panel }) => (Some(id), panel),
                _ => (None, None),
            };
            Hover {
                rect,
                id,
                panel,
                since: now,
                shown: false,
            }
        });
        true
    }

    /// When the hovered button's tooltip is due, while it does not show.
    pub(super) fn hover_wakeup(&self) -> Option<Instant> {
        self.hover
            .filter(|h| !h.shown)
            .map(|h| h.since + TOOLTIP_DELAY)
    }

    /// Shows the hovered button's tooltip once its delay is over at `now`.
    pub(super) fn poll_hover(&mut self, now: Instant) {
        if let Some(h) = self.hover.as_mut() {
            if !h.shown && h.since + TOOLTIP_DELAY <= now {
                h.shown = true;
            }
        }
    }

    /// The button drawn inverted on the bar of `panel`.
    pub(super) fn hovered(&self, panel: Option<Focus>) -> Option<ButtonId> {
        self.hover.filter(|h| h.panel == panel).and_then(|h| h.id)
    }

    /// The hover whose tooltip shows.
    pub(super) fn shown_hover(&self) -> Option<Hover> {
        self.hover.filter(|h| h.shown)
    }

    /// A mouse event (only with `mouse = true`). `Moved` does nothing.
    pub(super) fn on_mouse(&mut self, ev: MouseEvent) -> Control {
        if !self.mouse_enabled {
            return Control::Continue;
        }
        let (tab, count) = (self.tabs.active().id, self.status_count);
        let control = self.mouse_event(ev);
        // What the bar said may be about the tab that was active (the keys
        // that end its transaction), so it goes as it does with a key.
        if self.tabs.active().id != tab && self.status_count == count {
            self.status = None;
        }
        control
    }

    /// Does what [`App::on_mouse`] says.
    fn mouse_event(&mut self, ev: MouseEvent) -> Control {
        let now = self.mouse_clock.unwrap_or_else(Instant::now);
        if self.modal.is_some() {
            return self.mouse_in_modal(ev, now);
        }
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => self.mouse_down(ev, now),
            MouseEventKind::Down(MouseButton::Middle) => self.mouse_middle(ev),
            MouseEventKind::Drag(MouseButton::Left) => self.mouse_drag(ev),
            MouseEventKind::Up(MouseButton::Left) => return self.mouse_up(ev),
            MouseEventKind::ScrollUp => self.mouse_wheel(ev, false, false),
            MouseEventKind::ScrollDown => self.mouse_wheel(ev, true, false),
            MouseEventKind::ScrollLeft => self.mouse_wheel(ev, false, true),
            MouseEventKind::ScrollRight => self.mouse_wheel(ev, true, true),
            _ => {}
        }
        Control::Continue
    }

    /// How many presses in a row this one makes (1, 2 or 3, then 1 again):
    /// those within [`MULTI_CLICK`] on the same cell.
    fn click_count(&mut self, x: u16, y: u16, now: Instant) -> u8 {
        let count = match self.mouse.last_down {
            Some((at, lx, ly, n))
                if (lx, ly) == (x, y) && now.saturating_duration_since(at) <= MULTI_CLICK =>
            {
                if n >= 3 {
                    1
                } else {
                    n + 1
                }
            }
            _ => 1,
        };
        self.mouse.last_down = Some((now, x, y, count));
        count
    }

    /// Focuses `f` when it is on screen.
    fn focus_panel(&mut self, f: Focus) {
        if self.vis.is_visible(f) {
            self.focus = f;
        }
    }

    fn mouse_down(&mut self, ev: MouseEvent, now: Instant) {
        let (x, y) = (ev.column, ev.row);
        let count = self.click_count(x, y, now);
        self.mouse.drag = None;
        self.mouse.press = None;
        if count == 1 {
            self.mouse.from_modal = false;
        } else if self.mouse.from_modal {
            // The rest of a double click whose first press was on a dialog
            // that is gone now: it counts as that one click.
            return;
        }
        let Some(target) = self.hits.at(x, y) else {
            return;
        };
        let extend = ev.modifiers.contains(KeyModifiers::SHIFT);
        match target {
            Target::Panel(f) => self.focus_panel(f),
            Target::CompletionItem(i) => {
                let top = self.completion_top();
                self.completion_click(i, top, count);
            }
            // Its border and footer: nothing, and never the text below.
            Target::CompletionList => {}
            Target::EditorText => {
                self.focus_panel(Focus::Editor);
                if let Some(pos) = self.editor_pos_at(x, y) {
                    self.mouse.drag = Some(Drag::EditorSelect { anchor: pos });
                    self.editor_press(pos, count, extend);
                }
            }
            Target::EditorTab(_)
            | Target::TabsOverflow(_)
            | Target::BottomTab(_)
            | Target::ResultTab(_)
            | Target::Button { .. } => self.mouse.press = Some(Press { target, count }),
            Target::TreeRow(f, i) => {
                self.focus_panel(f);
                self.select_tree_row(f, i);
                if count == 2 {
                    self.dispatch(match f {
                        Focus::Files => Action::FilesOpen,
                        _ => Action::DbToggle,
                    });
                }
            }
            Target::TreeMarker(f, i) => {
                self.focus_panel(f);
                self.select_tree_row(f, i);
                self.mouse.press = Some(Press { target, count });
            }
            Target::GridCell(row, col) => {
                self.focus_panel(Focus::Bottom);
                if let Some(t) = self.tabs.active_mut().results.active_mut() {
                    t.grid.select(row, col, extend);
                }
                self.mouse.drag = Some(Drag::GridSelect { row, col });
                if count == 2 && !extend {
                    self.view_cell();
                }
            }
            Target::GridHeader(col) => {
                // The whole column; with Shift, every column from the
                // selection's first one to this one.
                self.focus_panel(Focus::Bottom);
                if let Some(t) = self.tabs.active_mut().results.active_mut() {
                    let from = if extend {
                        t.grid.selected_columns().0
                    } else {
                        col
                    };
                    t.grid.select_columns(&t.rs, from, col);
                }
            }
            Target::OutputRow(i) => {
                self.focus_panel(Focus::Bottom);
                self.output.selected = i;
                if count == 2 {
                    self.output_go_to_error();
                }
            }
            Target::PlanRow(i) => {
                self.focus_panel(Focus::Bottom);
                self.plan_edit_with(|p| p.go_to(i));
                if count == 2 {
                    self.dispatch(Action::PlanToggle);
                }
            }
            Target::PlanMarker(i) => {
                self.focus_panel(Focus::Bottom);
                self.plan_edit_with(|p| p.go_to(i));
                self.mouse.press = Some(Press { target, count });
            }
            Target::Divider(divider) => {
                if count == 2 {
                    self.sizes.reset(divider);
                    return;
                }
                let r = compute(self.area, &self.vis, &self.sizes);
                let strip = match divider {
                    Divider::Left => r.dividers.left.map(|s| s.x),
                    Divider::Files => r.dividers.files.map(|s| s.y),
                    Divider::Bottom => r.dividers.bottom.map(|s| s.y),
                };
                let pointer = if divider == Divider::Left { x } else { y };
                if let Some(strip) = strip {
                    let grab = i32::from(pointer) - i32::from(strip);
                    self.mouse.drag = Some(Drag::Divider { divider, grab });
                }
            }
            // Only reachable with a dialog open.
            Target::ModalItem(_) | Target::Modal => {}
            // Dialog buttons are handled elsewhere.
            Target::ModalButton(_) | Target::ModalClose | Target::ModalField(_) => {}
        }
    }

    fn mouse_up(&mut self, ev: MouseEvent) -> Control {
        self.mouse.drag = None;
        let Some(press) = self.mouse.press.take() else {
            return Control::Continue;
        };
        // A click is a press and a release on the same target.
        if self.hits.at(ev.column, ev.row) != Some(press.target) {
            return Control::Continue;
        }
        match press.target {
            Target::EditorTab(i) => self.tabs.set_active(i),
            Target::TabsOverflow(side) => {
                if let Some((lo, hi)) = self.tabs_shown {
                    match side {
                        Side::Prev => self.tabs.set_active(lo.saturating_sub(1)),
                        Side::Next => self.tabs.set_active(hi + 1),
                    }
                }
            }
            Target::BottomTab(tab) => {
                self.vis.bottom = Some(tab);
                self.focus = Focus::Bottom;
            }
            Target::ResultTab(i) => {
                self.tabs.active_mut().results.set_active(i);
                self.focus_panel(Focus::Bottom);
            }
            // The marker acts once, even when it is pressed twice.
            Target::TreeMarker(f, _) if press.count == 1 => self.toggle_tree_row(f),
            Target::PlanMarker(_) if press.count == 1 => self.dispatch_plan_toggle(),
            // A double click on a button is one click (design §5.3).
            Target::Button { id, panel } if press.count == 1 => {
                return self.press_button(id, panel);
            }
            _ => {}
        }
        Control::Continue
    }

    /// The middle button closes the tab under it (asking, and ending its
    /// transaction, as `Ctrl+W` does).
    fn mouse_middle(&mut self, ev: MouseEvent) {
        if let Some(Target::EditorTab(i)) = self.hits.at(ev.column, ev.row) {
            let id = self.tabs.iter().nth(i).map(|t| t.id);
            if let Some(id) = id {
                let _ = self.after_tx(id, AfterTx::CloseTab);
            }
        }
    }

    fn mouse_drag(&mut self, ev: MouseEvent) {
        match self.mouse.drag {
            Some(Drag::Divider { divider, grab }) => {
                let pointer = if divider == Divider::Left {
                    ev.column
                } else {
                    ev.row
                };
                let at = i32::from(pointer).saturating_sub(grab).max(0);
                let at = u16::try_from(at).unwrap_or(u16::MAX);
                self.sizes
                    .set_from_pointer(divider, at, self.area, &self.vis);
            }
            Some(Drag::GridSelect { row, col }) => self.drag_grid(ev, (row, col)),
            Some(Drag::EditorSelect { anchor }) => self.drag_editor(ev, anchor),
            None => {}
        }
    }

    /// Extends the grid selection from the cell pressed to the pointer; a
    /// pointer above or below the grid moves one row per event.
    fn drag_grid(&mut self, ev: MouseEvent, from: (usize, usize)) {
        let cell = match self.hits.at(ev.column, ev.row) {
            Some(Target::GridCell(r, c)) => Some((r, c)),
            Some(Target::GridHeader(c)) => self.active_grid_row().map(|r| (r, c)),
            _ => None,
        };
        if let Some((row, col)) = cell {
            if let Some(t) = self.tabs.active_mut().results.active_mut() {
                t.grid.anchor.get_or_insert(from);
                t.grid.row = row;
                t.grid.col = col;
            }
            return;
        }
        // Outside the cells: which side of the dock's grid is the pointer on?
        let Some(dock) = compute(self.area, &self.vis, &self.sizes).bottom else {
            return;
        };
        let nav = if ev.row <= dock.y.saturating_add(2) {
            Nav::Up
        } else if ev.row.saturating_add(1) >= dock.bottom() {
            Nav::Down
        } else {
            return;
        };
        if let Some(t) = self.tabs.active_mut().results.active_mut() {
            t.grid.anchor.get_or_insert(from);
        }
        self.grid_nav(NavInput {
            nav,
            count: 1,
            extend: true,
        });
    }

    fn active_grid_row(&self) -> Option<usize> {
        self.tabs.active().results.active().map(|t| t.grid.row)
    }

    /// The wheel over the panel under the pointer, without changing the
    /// focus. `horizontal` is a sideways wheel (or `Shift`+wheel in the
    /// grid).
    fn mouse_wheel(&mut self, ev: MouseEvent, down: bool, horizontal: bool) {
        let (x, y) = (ev.column, ev.row);
        let r = compute(self.area, &self.vis, &self.sizes);
        if let Some(Target::CompletionItem(_) | Target::CompletionList) = self.hits.at(x, y) {
            if !horizontal && !ev.modifiers.contains(KeyModifiers::SHIFT) {
                self.completion_wheel(down, WHEEL_LINES);
            }
            return;
        }
        if r.tabs_bar.contains((x, y).into()) {
            self.dispatch(if down {
                Action::NextTab
            } else {
                Action::PrevTab
            });
            return;
        }
        let Some(Target::Panel(panel)) = self.hits.find(x, y, |t| matches!(t, Target::Panel(_)))
        else {
            return;
        };
        let sideways = horizontal || ev.modifiers.contains(KeyModifiers::SHIFT);
        let (up_nav, down_nav) = if sideways {
            (Nav::Left, Nav::Right)
        } else {
            (Nav::Up, Nav::Down)
        };
        match panel {
            Focus::Editor => {
                if !sideways {
                    self.wheel_editor(down);
                }
            }
            _ => {
                // The panel's own moves, as if it were focused for the
                // length of the move.
                let sideways_in_grid = sideways
                    && panel == Focus::Bottom
                    && self.vis.bottom == Some(BottomTab::Result)
                    && !self.shows_plan();
                if sideways && !sideways_in_grid {
                    return;
                }
                let keep = self.focus;
                self.focus = panel;
                self.panel_nav(NavInput {
                    nav: if down { down_nav } else { up_nav },
                    count: if sideways { 1 } else { WHEEL_LINES },
                    extend: false,
                });
                self.focus = keep;
            }
        }
    }

    /// Scrolls the editor's view; the cursor only moves when it would
    /// leave the screen (to the nearest line on it, within the limits of
    /// vim's mode), and the completion list closes if it does; a snippet
    /// ends first when the cursor leaves its active placeholder, as with a
    /// click.
    fn wheel_editor(&mut self, down: bool) {
        let Some(geom) = self.editor_geometry() else {
            return;
        };
        let rows = usize::from(geom.area.height);
        let vim = self.keymap == Keymap::Vim;
        let tab = self.tabs.active_mut();
        let tab_id = tab.id;
        let last = tab.buffer.line_count().saturating_sub(1);
        let top = tab.view.top_line.min(last);
        let top = if down {
            top.saturating_add(WHEEL_LINES).min(last)
        } else {
            top.saturating_sub(WHEEL_LINES)
        };
        tab.view.top_line = top;
        if rows == 0 {
            return;
        }
        let bottom = (top + rows - 1).min(last);
        let target = if vim {
            tab.vim.mouse_scroll_target(&tab.buffer, top, bottom)
        } else {
            editor::mouse::scroll_target(&tab.buffer, top, bottom)
        };
        let Some(target) = target else {
            return;
        };
        if !self.in_active_placeholder(target) {
            self.end_snippet(tab_id);
        }
        let tab = self.tabs.active_mut();
        let before = tab.buffer.cursor();
        if vim {
            tab.vim
                .mouse_scroll_clamp(&mut self.vim, &mut tab.buffer, top, bottom);
        } else {
            editor::mouse::scroll_clamp(&mut tab.buffer, top, bottom);
        }
        if tab.buffer.cursor() != before {
            self.close_list(tab_id);
        }
    }

    /// The geometry of the editor's text in the area the last frame drew
    /// it in, with the buffer and the scroll as they are now (the wheel or
    /// a drag may have scrolled it since, and an edit may have widened the
    /// gutter); `None` before the active tab was drawn.
    fn editor_geometry(&self) -> Option<EditorGeometry> {
        let (id, area) = self.editor_area?;
        let tab = self.tabs.active();
        if tab.id != id {
            return None;
        }
        Some(EditorGeometry::new(&tab.buffer, area, &tab.view))
    }

    /// The position of the active buffer under the pointer at `(x, y)`.
    fn editor_pos_at(&self, x: u16, y: u16) -> Option<Pos> {
        let geom = self.editor_geometry()?;
        Some(geom.pos_at(x, y, &self.tabs.active().buffer))
    }

    /// A press in the editor's text at `pos`, the `count`-th in a row:
    /// a click (with `extend`, a `Shift`+click, which extends the
    /// selection), a double click (the word) or a triple click (the line).
    /// The list closes first; a snippet ends when the press falls outside
    /// its active placeholder, or (with vim) leaves insert mode.
    fn editor_press(&mut self, pos: Pos, count: u8, extend: bool) {
        let vim = self.keymap == Keymap::Vim;
        let tab_id = self.tabs.active().id;
        self.close_list(tab_id);
        let leaves_insert = vim && (count >= 2 || extend);
        if leaves_insert || !self.in_active_placeholder(pos) {
            self.end_snippet(tab_id);
        }
        let tab = self.tabs.active_mut();
        let buf = &mut tab.buffer;
        if !vim {
            match count {
                2 => editor::mouse::word(buf, pos),
                3 => editor::mouse::line(buf, pos),
                _ => editor::mouse::click(buf, pos, extend),
            }
            return;
        }
        let sh = &mut self.vim;
        let out = match count {
            2 => tab.vim.mouse_word(sh, buf, pos),
            3 => tab.vim.mouse_line(sh, buf, pos),
            _ if extend => tab.vim.mouse_extend(sh, buf, pos),
            _ => {
                tab.vim.mouse_click(sh, buf, pos);
                return;
            }
        };
        // Ending an insert asks nothing that could end the app.
        let _ = self.vim_outcome(tab_id, out);
    }

    /// The first item the completion list showed in the last frame (its
    /// top row), if it was drawn.
    fn completion_top(&self) -> Option<usize> {
        let r = self.hits.rect_of(Target::CompletionList)?;
        match self.hits.at(r.x.saturating_add(1), r.y.saturating_add(1)) {
            Some(Target::CompletionItem(i)) => Some(i),
            _ => None,
        }
    }

    /// Whether `pos` is inside (or at an edge of) the active placeholder of
    /// the snippet being filled in on the active tab; `true` without one.
    fn in_active_placeholder(&self, pos: Pos) -> bool {
        let tab = self.tabs.active();
        let Some(s) = tab.snippet.as_ref() else {
            return true;
        };
        let at = tab.buffer.char_index(pos);
        s.session
            .ranges(&tab.buffer)
            .into_iter()
            .find(|(_, active)| *active)
            .is_some_and(|(r, _)| r.start <= at && at <= r.end)
    }

    /// The pointer dragged in the editor, the button pressed at `anchor`:
    /// the selection follows it (with vim, in visual mode); above or below
    /// the text the view scrolls a line per event.
    fn drag_editor(&mut self, ev: MouseEvent, anchor: Pos) {
        let Some(mut geom) = self.editor_geometry() else {
            return;
        };
        let vim = self.keymap == Keymap::Vim;
        let tab_id = self.tabs.active().id;
        self.close_list(tab_id);
        let tab = self.tabs.active();
        let pos = editor::mouse::drag_point(&mut geom, &tab.buffer, ev.column, ev.row);
        // Leaving insert mode for visual mode ends the snippet first, so
        // that `.` records it before the insert ends (as `Esc` does).
        if vim && tab.vim.mode() == Mode::Insert && Vim::drag_selects(&tab.buffer, anchor, pos) {
            self.end_snippet(tab_id);
        }
        let tab = self.tabs.active_mut();
        tab.view.top_line = geom.top_line;
        if !vim {
            editor::mouse::drag(&mut tab.buffer, pos);
            return;
        }
        let out = tab
            .vim
            .mouse_drag(&mut self.vim, &mut tab.buffer, anchor, pos);
        let _ = self.vim_outcome(tab_id, out);
    }

    /// Selects row `i` of the Files or Databases tree.
    fn select_tree_row(&mut self, f: Focus, i: usize) {
        let go = NavInput::once(Nav::Row(i + 1));
        if f == Focus::Files {
            let action = self.files.nav(go, 0);
            self.files_action(action);
        } else {
            let action = self.tree.nav(go, &self.cache, 0);
            self.tree_action(action);
        }
    }

    /// Opens or closes the selected folder or node (the marker's click).
    fn toggle_tree_row(&mut self, f: Focus) {
        if f == Focus::Files {
            let action = self.files.toggle_selected();
            self.files_action(action);
        } else {
            let action: DbTreeAction = self.tree.toggle_selected(&self.cache);
            self.tree_action(action);
        }
    }

    fn dispatch_plan_toggle(&mut self) {
        self.dispatch(Action::PlanToggle);
    }

    /// Applies `edit` to the plan shown, if there is one.
    fn plan_edit_with(&mut self, edit: impl FnOnce(&mut crate::result::PlanTab)) {
        if let Some(t) = self.tabs.active_mut().results.active_mut() {
            if let Some(plan) = t.plan.as_deref_mut() {
                edit(plan);
            }
        }
    }

    /// With a dialog open only the dialog's own rows and area count.
    /// Returns what a button (or `Enter` on a double-clicked item) did to
    /// the main loop, as its key would.
    fn mouse_in_modal(&mut self, ev: MouseEvent, now: Instant) -> Control {
        let (x, y) = (ev.column, ev.row);
        let target = self.hits.at(x, y).filter(|t| {
            matches!(
                t,
                Target::ModalItem(_)
                    | Target::Modal
                    | Target::ModalButton(_)
                    | Target::ModalClose
                    | Target::ModalField(_)
            )
        });
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.mouse.press = None;
                self.mouse.drag = None;
                let count = self.click_count(x, y, now);
                // Every press here counts, so that the next one of a double
                // click is swallowed if this one closes the dialog.
                self.mouse.from_modal = true;
                let op_now = self.op_now();
                let silent = self.modal.as_ref().is_some_and(|m| m.is_silent(op_now));
                let asks = self.modal.as_ref().is_some_and(|m| m.asks_about_op());
                if asks && target.is_none() {
                    // Clicking away from the question is a no. While it is
                    // silent the click was meant for what it covers.
                    if !silent {
                        self.answer_op_question(false);
                    }
                } else if let Some(
                    t @ (Target::ModalButton(_) | Target::ModalClose | Target::ModalField(_)),
                ) = target
                {
                    // Nor does a press on its buttons count while it is
                    // silent, even if released later.
                    if !(silent && matches!(t, Target::ModalButton(_))) {
                        self.mouse.press = Some(Press { target: t, count });
                    }
                } else if let Some(Target::ModalItem(i)) = target {
                    let conns = self.store.connections.len();
                    let chosen = self.modal.as_mut().is_some_and(|m| m.select_item(i, conns));
                    if chosen && count == 2 {
                        // As `Enter`.
                        return self.route_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                // A click is a press and a release on the same button.
                let press = self.mouse.press.take();
                if let Some(p) = press.filter(|p| Some(p.target) == target) {
                    match p.target {
                        // A field acts on every click (an arrow steps once
                        // per click, as its key).
                        Target::ModalField(h) => self.modal_field_click(h),
                        // A double click on a button is one click.
                        _ if p.count == 1 => return self.press_modal_button(p.target),
                        _ => {}
                    }
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if target.is_some() => {
                let scrolls = self.modal.as_ref().is_some_and(|m| {
                    m.asks_about_op()
                        || matches!(
                            m,
                            crate::ui::modal::Modal::Palette(_)
                                | crate::ui::modal::Modal::ConnectionPicker { .. }
                                | crate::ui::modal::Modal::DatabasePicker { .. }
                                | crate::ui::modal::Modal::RunPart(_)
                                | crate::ui::modal::Modal::AiModels(_)
                                | crate::ui::modal::Modal::Help { .. }
                                | crate::ui::modal::Modal::TextView(_)
                        )
                });
                if !scrolls {
                    return Control::Continue;
                }
                let code = if ev.kind == MouseEventKind::ScrollUp {
                    KeyCode::Up
                } else {
                    KeyCode::Down
                };
                for _ in 0..WHEEL_LINES {
                    if self.modal.is_none() {
                        break;
                    }
                    let _ = self.route_key(KeyEvent::new(code, KeyModifiers::NONE));
                }
            }
            _ => {}
        }
        Control::Continue
    }

    /// A click on a field of the open dialog: focuses it or picks the
    /// option, as the dialog's keys would.
    pub fn modal_field_click(&mut self, h: crate::ui::modal::FieldHit) {
        if let Some(m) = self.modal.as_mut() {
            m.click_field(h);
        }
    }

    /// The buttons of the open dialog, in order (empty without one).
    pub fn modal_buttons(&self) -> Vec<crate::ui::modal::DialogButton> {
        let Some(m) = self.modal.as_ref() else {
            return Vec::new();
        };
        crate::ui::modal::ModalView {
            modal: m,
            connections: &self.store.connections,
            theme: &self.theme,
            bindings: &self.bindings,
            buttons: true,
            icons: self.icons,
        }
        .buttons()
    }

    /// Does what the key of the dialog button `target` does (`Esc` for the
    /// close mark), returning what that key returns.
    fn press_modal_button(&mut self, target: Target) -> Control {
        let key = match target {
            Target::ModalClose => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Target::ModalButton(i) => match self.modal_buttons().get(i) {
                Some(b) => b.key,
                None => return Control::Continue,
            },
            _ => return Control::Continue,
        };
        self.route_key(key)
    }
}
