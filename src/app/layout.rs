//! Layout, panel visibility and focus.

use ratatui::layout::Rect;
use ratatui::widgets::{Clear, Paragraph, Wrap};
use ratatui::Frame;
use serde::{Deserialize, Serialize};

use crate::i18n::{tr, Msg};

/// Minimum supported terminal width.
pub const MIN_WIDTH: u16 = 80;
/// Minimum supported terminal height.
pub const MIN_HEIGHT: u16 = 24;
/// Smallest height of the bottom dock.
const MIN_BOTTOM: u16 = 5;
/// Smallest height always kept for the editor (excluding the tabs bar).
const MIN_EDITOR: u16 = 3;

/// Smallest width of the left column (Files and Databases) when the user
/// resizes it.
const MIN_LEFT: u16 = 16;
/// Width always left to the editor column when the user widens the left one.
const MIN_RIGHT: u16 = 40;
/// Smallest height of Files and of Databases.
const MIN_TREE: u16 = 3;
/// Default percentages (left column, Files, bottom dock).
const DEFAULT_LEFT_PCT: u16 = 22;
const DEFAULT_FILES_PCT: u16 = 40;
const DEFAULT_BOTTOM_PCT: u16 = 40;
/// Bounds of the left column at the default percentage.
const DEFAULT_LEFT_MIN: u16 = 24;
const DEFAULT_LEFT_MAX: u16 = 40;

/// Tab of the bottom dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BottomTab {
    /// Query result grid.
    Result,
    /// Execution history.
    Output,
    /// The AI agent's conversation of the active editor tab.
    Ai,
}

/// A focusable panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// Files panel.
    Files,
    /// Databases tree.
    Databases,
    /// SQL editor.
    Editor,
    /// Bottom dock (Result/Output/AI).
    Bottom,
}

/// Direction of a focus change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDir {
    /// Next panel in cycle order.
    Next,
    /// Previous panel in cycle order.
    Prev,
    /// Panel to the left.
    Left,
    /// Panel to the right.
    Right,
    /// Panel above.
    Up,
    /// Panel below.
    Down,
}

/// Which panels are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Visibility {
    /// Files panel shown.
    pub files: bool,
    /// Databases panel shown.
    pub databases: bool,
    /// Bottom dock tab shown, or `None` when hidden.
    pub bottom: Option<BottomTab>,
    /// Editor-only mode.
    pub fullscreen: bool,
}

impl Default for Visibility {
    fn default() -> Self {
        Visibility {
            files: true,
            databases: true,
            bottom: Some(BottomTab::Result),
            fullscreen: false,
        }
    }
}

impl Visibility {
    /// Shows or hides the Files panel.
    pub fn toggle_files(&mut self) {
        self.files = !self.files;
    }

    /// Shows or hides the Databases panel.
    pub fn toggle_databases(&mut self) {
        self.databases = !self.databases;
    }

    /// Shows the bottom dock on `tab`; hides it if it is already on that tab.
    pub fn toggle_bottom(&mut self, tab: BottomTab) {
        self.bottom = if self.bottom == Some(tab) {
            None
        } else {
            Some(tab)
        };
    }

    /// Enters or leaves editor fullscreen.
    pub fn toggle_fullscreen(&mut self) {
        self.fullscreen = !self.fullscreen;
    }

    /// Whether `focus` is currently on screen.
    pub fn is_visible(&self, focus: Focus) -> bool {
        match focus {
            Focus::Editor => true,
            _ if self.fullscreen => false,
            Focus::Files => self.files,
            Focus::Databases => self.databases,
            Focus::Bottom => self.bottom.is_some(),
        }
    }
}

/// A panel addressed by `F1`–`F4` / `Alt+1`–`Alt+5`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKey {
    /// `F1` / `Alt+1`.
    Files,
    /// `F2` / `Alt+2`.
    Databases,
    /// `F3` / `Alt+3` (Result), `F4` / `Alt+4` (Output) and `Alt+5` (AI),
    /// which share the bottom dock.
    Bottom(BottomTab),
}

/// Applies a panel key: a hidden panel is shown and focused (leaving
/// fullscreen if needed), a visible but unfocused one is focused, and a
/// visible, focused one is hidden. Returns the new focus.
pub fn panel_key(v: &mut Visibility, focus: Focus, panel: PanelKey) -> Focus {
    let target = match panel {
        PanelKey::Files => Focus::Files,
        PanelKey::Databases => Focus::Databases,
        PanelKey::Bottom(_) => Focus::Bottom,
    };
    let shown = match panel {
        PanelKey::Bottom(tab) => v.is_visible(target) && v.bottom == Some(tab),
        _ => v.is_visible(target),
    };
    if shown && focus == target {
        match panel {
            PanelKey::Files => v.files = false,
            PanelKey::Databases => v.databases = false,
            PanelKey::Bottom(_) => v.bottom = None,
        }
        return clamp_focus(focus, v);
    }
    v.fullscreen = false;
    match panel {
        PanelKey::Files => v.files = true,
        PanelKey::Databases => v.databases = true,
        PanelKey::Bottom(tab) => v.bottom = Some(tab),
    }
    target
}

/// Applies a panel button: a visible panel is hidden (focused or not), a
/// hidden one is shown and focused (leaving fullscreen if needed), and the
/// dock's other tab is switched to and focused. Returns the new focus.
pub fn show_panel(v: &mut Visibility, focus: Focus, panel: PanelKey) -> Focus {
    let target = match panel {
        PanelKey::Files => Focus::Files,
        PanelKey::Databases => Focus::Databases,
        PanelKey::Bottom(_) => Focus::Bottom,
    };
    let shown = match panel {
        PanelKey::Bottom(tab) => v.is_visible(target) && v.bottom == Some(tab),
        _ => v.is_visible(target),
    };
    if shown {
        match panel {
            PanelKey::Files => v.files = false,
            PanelKey::Databases => v.databases = false,
            PanelKey::Bottom(_) => v.bottom = None,
        }
        return clamp_focus(focus, v);
    }
    v.fullscreen = false;
    match panel {
        PanelKey::Files => v.files = true,
        PanelKey::Databases => v.databases = true,
        PanelKey::Bottom(tab) => v.bottom = Some(tab),
    }
    target
}

/// A divider between panels that can be moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Divider {
    /// The right border of the left column.
    Left,
    /// The border between Files and Databases.
    Files,
    /// The border above the bottom dock (its title row).
    Bottom,
}

/// The sizes of the resizable panels, as percentages of the available
/// space so they follow the terminal size. The stored value is never
/// changed by the limits; only the drawn size is limited.
///
/// The left column keeps today's rule while `left_pct` is `None` (22% of
/// the width, clamped to 24 to 40 columns). `Some(p)` is a user choice and
/// may go from 16 columns up to leaving 40 columns for the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelSizes {
    /// Width of the left column, in percent of the terminal width; `None`
    /// is the default rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_pct: Option<u16>,
    /// Height of Files (when Databases is shown too), in percent of the body.
    pub files_pct: u16,
    /// Height of the bottom dock, in percent of the body.
    pub bottom_pct: u16,
}

impl Default for PanelSizes {
    fn default() -> Self {
        PanelSizes {
            left_pct: None,
            files_pct: DEFAULT_FILES_PCT,
            bottom_pct: DEFAULT_BOTTOM_PCT,
        }
    }
}

/// The percentage (0 to 100) whose `pct(total, p)` is closest to `cells`,
/// the smallest on a tie.
fn pct_for(total: u16, cells: u16) -> u16 {
    (0..=100u16)
        .min_by_key(|p| (i32::from(pct(total, u32::from(*p))) - i32::from(cells)).abs())
        .unwrap_or(0)
}

/// Where the dividers lie, as one-cell-thick strips for hit-testing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Dividers {
    /// The column of the left column's right border.
    pub left: Option<Rect>,
    /// The last row of Files (its bottom border).
    pub files: Option<Rect>,
    /// The first row of the bottom dock (its title row).
    pub bottom: Option<Rect>,
}

/// Screen regions computed from the terminal area and [`Visibility`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rects {
    /// Files panel.
    pub files: Option<Rect>,
    /// Databases panel.
    pub databases: Option<Rect>,
    /// One-line tabs bar above the editor.
    pub tabs_bar: Rect,
    /// Editor body.
    pub editor: Rect,
    /// Bottom dock.
    pub bottom: Option<Rect>,
    /// Status line (last row).
    pub status: Rect,
    /// Terminal below the minimum size; only a warning should be drawn.
    pub too_small: bool,
    /// The movable dividers that are on screen.
    pub dividers: Dividers,
}

/// `value * percent / 100` without overflow.
fn pct(value: u16, percent: u32) -> u16 {
    // Result is <= value for percent <= 100, so it always fits in u16.
    u16::try_from(u32::from(value) * percent / 100).unwrap_or(u16::MAX)
}

impl PanelSizes {
    /// The default size of one divider.
    pub fn reset(&mut self, d: Divider) {
        let def = PanelSizes::default();
        match d {
            Divider::Left => self.left_pct = None,
            Divider::Files => self.files_pct = def.files_pct,
            Divider::Bottom => self.bottom_pct = def.bottom_pct,
        }
    }

    /// Moves `d` by `delta_cells` (positive: the left column wider, Files
    /// taller, the bottom dock taller), from the size drawn now in `area`.
    /// Does nothing when the divider is not on screen; stops at the limits.
    pub fn nudge(&mut self, d: Divider, delta_cells: i32, area: Rect, v: &Visibility) {
        let r = compute(area, v, self);
        let current = match d {
            Divider::Left => r.files.or(r.databases).map(|a| a.width),
            Divider::Files => r.files.map(|a| a.height),
            Divider::Bottom => r.bottom.map(|a| a.height),
        };
        let Some(current) = current else { return };
        if self.divider_rect(d, &r).is_none() {
            return;
        }
        let target = (i32::from(current) + delta_cells).clamp(0, i32::from(u16::MAX));
        self.set_cells(d, u16::try_from(target).unwrap_or(0), area);
    }

    /// Moves `d` to the pointer at `x` (for [`Divider::Left`]) or `y`
    /// (for the others), the coordinate of the divider's strip.
    pub fn set_from_pointer(&mut self, d: Divider, x_or_y: u16, area: Rect, v: &Visibility) {
        let r = compute(area, v, self);
        if self.divider_rect(d, &r).is_none() {
            return;
        }
        // First row below the body (the status line).
        let body_end = area.y.saturating_add(area.height.saturating_sub(1));
        let cells = match d {
            Divider::Left => x_or_y.saturating_sub(area.x).saturating_add(1),
            Divider::Files => x_or_y.saturating_sub(area.y).saturating_add(1),
            Divider::Bottom => body_end.saturating_sub(x_or_y),
        };
        self.set_cells(d, cells, area);
    }

    fn divider_rect(&self, d: Divider, r: &Rects) -> Option<Rect> {
        match d {
            Divider::Left => r.dividers.left,
            Divider::Files => r.dividers.files,
            Divider::Bottom => r.dividers.bottom,
        }
    }

    /// Stores the percentage that draws `cells` (limited) for `d`.
    fn set_cells(&mut self, d: Divider, cells: u16, area: Rect) {
        let body_h = area.height.saturating_sub(1);
        match d {
            Divider::Left => {
                let cells =
                    cells.clamp(MIN_LEFT, area.width.saturating_sub(MIN_RIGHT).max(MIN_LEFT));
                self.left_pct = Some(pct_for(area.width, cells));
            }
            Divider::Files => {
                let cells = cells.clamp(MIN_TREE, body_h.saturating_sub(MIN_TREE).max(MIN_TREE));
                self.files_pct = pct_for(body_h, cells);
            }
            Divider::Bottom => {
                let max = body_h.saturating_sub(1 + MIN_EDITOR).max(MIN_BOTTOM);
                self.bottom_pct = pct_for(body_h, cells.clamp(MIN_BOTTOM, max));
            }
        }
    }
}

/// The width of the left column at the default percentage.
fn left_default_width(width: u16) -> u16 {
    pct(width, u32::from(DEFAULT_LEFT_PCT)).clamp(DEFAULT_LEFT_MIN, DEFAULT_LEFT_MAX)
}

/// Computes panel rectangles. Never panics; degenerate areas yield empty
/// rects. `sizes` are limited as the design says; the stored value stays.
pub fn compute(area: Rect, v: &Visibility, sizes: &PanelSizes) -> Rects {
    let too_small = area.width < MIN_WIDTH || area.height < MIN_HEIGHT;
    if too_small {
        let empty = Rect::new(area.x, area.y, 0, 0);
        return Rects {
            files: None,
            databases: None,
            tabs_bar: empty,
            editor: empty,
            bottom: None,
            status: empty,
            too_small,
            dividers: Dividers::default(),
        };
    }
    let body_h = area.height - 1;
    let status = Rect::new(area.x, area.y.saturating_add(body_h), area.width, 1);

    let left_visible = !v.fullscreen && (v.files || v.databases);
    let left_w = if left_visible {
        match sizes.left_pct {
            None => left_default_width(area.width),
            Some(p) => pct(area.width, u32::from(p.min(100)))
                .clamp(MIN_LEFT, area.width.saturating_sub(MIN_RIGHT).max(MIN_LEFT)),
        }
    } else {
        0
    };
    let (files, databases) = if left_visible {
        let (fh, dh) = match (v.files, v.databases) {
            (true, true) => {
                let fh = pct(body_h, u32::from(sizes.files_pct.min(100)))
                    .clamp(MIN_TREE, body_h.saturating_sub(MIN_TREE).max(MIN_TREE));
                (fh, body_h - fh)
            }
            (true, false) => (body_h, 0),
            _ => (0, body_h),
        };
        (
            v.files.then(|| Rect::new(area.x, area.y, left_w, fh)),
            v.databases
                .then(|| Rect::new(area.x, area.y.saturating_add(fh), left_w, dh)),
        )
    } else {
        (None, None)
    };

    let rx = area.x.saturating_add(left_w);
    let rw = area.width - left_w;
    let show_bottom = !v.fullscreen && v.bottom.is_some();
    let bottom_h = if show_bottom {
        let want = pct(body_h, u32::from(sizes.bottom_pct.min(100))).max(MIN_BOTTOM);
        want.min(body_h.saturating_sub(1 + MIN_EDITOR))
    } else {
        0
    };
    let top_h = body_h - bottom_h;
    let tabs_bar = Rect::new(rx, area.y, rw, 1);
    let editor = Rect::new(rx, area.y.saturating_add(1), rw, top_h.saturating_sub(1));
    let bottom = show_bottom.then(|| Rect::new(rx, area.y.saturating_add(top_h), rw, bottom_h));
    let dividers = Dividers {
        left: left_visible.then(|| Rect::new(area.x + left_w - 1, area.y, 1, body_h)),
        files: match (files, databases) {
            (Some(f), Some(_)) => Some(Rect::new(f.x, f.y + f.height - 1, f.width, 1)),
            _ => None,
        },
        bottom: bottom.map(|b| Rect::new(b.x, b.y, b.width, 1)),
    };
    Rects {
        files,
        databases,
        tabs_bar,
        editor,
        bottom,
        status,
        too_small,
        dividers,
    }
}

/// Returns the panel that should receive focus after `dir`, skipping hidden
/// panels. Stays on `current` when nothing lies in that direction.
pub fn next_focus(current: Focus, v: &Visibility, dir: FocusDir) -> Focus {
    const ORDER: [Focus; 4] = [Focus::Files, Focus::Databases, Focus::Editor, Focus::Bottom];
    let pick = |candidates: &[Focus]| {
        candidates
            .iter()
            .copied()
            .find(|f| v.is_visible(*f))
            .unwrap_or(current)
    };
    match dir {
        FocusDir::Next | FocusDir::Prev => {
            let visible: Vec<Focus> = ORDER.into_iter().filter(|f| v.is_visible(*f)).collect();
            let len = visible.len();
            match visible.iter().position(|f| *f == current) {
                Some(i) if dir == FocusDir::Next => visible[(i + 1) % len],
                Some(i) => visible[(i + len - 1) % len],
                None => Focus::Editor,
            }
        }
        FocusDir::Left => match current {
            Focus::Editor => pick(&[Focus::Files, Focus::Databases]),
            Focus::Bottom => pick(&[Focus::Databases, Focus::Files]),
            _ => current,
        },
        FocusDir::Right => match current {
            Focus::Files | Focus::Databases => Focus::Editor,
            _ => current,
        },
        FocusDir::Up => match current {
            Focus::Databases => pick(&[Focus::Files]),
            Focus::Bottom => Focus::Editor,
            _ => current,
        },
        FocusDir::Down => match current {
            Focus::Files => pick(&[Focus::Databases]),
            Focus::Editor => pick(&[Focus::Bottom]),
            _ => current,
        },
    }
}

/// Returns `f`, or the editor when `f` is no longer visible under `v`.
/// Call after every visibility change so focus never sits on a hidden panel.
pub fn clamp_focus(f: Focus, v: &Visibility) -> Focus {
    if v.is_visible(f) {
        f
    } else {
        Focus::Editor
    }
}

/// Clears the frame and draws only the "terminal too small" warning.
pub fn render_too_small(f: &mut Frame) {
    let area = f.area();
    f.render_widget(Clear, area);
    f.render_widget(
        Paragraph::new(tr(Msg::TerminalTooSmall)).wrap(Wrap { trim: true }),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{self, tr, Locale, Msg};
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::widgets::{Block, BorderType, Borders};
    use ratatui::Terminal;

    fn rect(w: u16, h: u16) -> Rect {
        Rect::new(0, 0, w, h)
    }

    #[test]
    fn default_layout_100x30() {
        let r = compute(
            rect(100, 30),
            &Visibility::default(),
            &PanelSizes::default(),
        );
        assert!(!r.too_small);
        let f = r.files.expect("files");
        let d = r.databases.expect("databases");
        assert!(r.bottom.is_some());
        assert_eq!(f.width, 24);
        assert_eq!(d.width, 24);
        assert_eq!(f.height + d.height, 29);
        assert_eq!(r.status.y, 29);
        assert_eq!(r.editor.x, 24);
        assert_eq!(r.tabs_bar.y, 0);
        assert_eq!(r.editor.y, 1);
    }

    #[test]
    fn wide_terminal_clamps_left_column_to_40() {
        let r = compute(
            rect(300, 40),
            &Visibility::default(),
            &PanelSizes::default(),
        );
        assert_eq!(r.files.expect("files").width, 40);
    }

    #[test]
    fn single_left_panel_takes_full_column_height() {
        let mut v = Visibility::default();
        v.toggle_databases();
        let r = compute(rect(100, 30), &v, &PanelSizes::default());
        assert!(r.databases.is_none());
        assert_eq!(r.files.expect("files").height, 29);
    }

    #[test]
    fn toggle_bottom_semantics() {
        let mut v = Visibility::default();
        assert_eq!(v.bottom, Some(BottomTab::Result));
        v.toggle_bottom(BottomTab::Output);
        assert_eq!(v.bottom, Some(BottomTab::Output));
        v.toggle_bottom(BottomTab::Output);
        assert_eq!(v.bottom, None);
        v.toggle_bottom(BottomTab::Result);
        assert_eq!(v.bottom, Some(BottomTab::Result));
    }

    #[test]
    fn panel_keys_show_focus_then_hide() {
        let mut v = Visibility::default();
        // Visible but unfocused: focus it.
        let f = panel_key(&mut v, Focus::Editor, PanelKey::Files);
        assert_eq!((f, v.files), (Focus::Files, true));
        // Visible and focused: hide it, focus falls back to the editor.
        let f = panel_key(&mut v, f, PanelKey::Files);
        assert_eq!((f, v.files), (Focus::Editor, false));
        // Hidden: show and focus.
        let f = panel_key(&mut v, f, PanelKey::Files);
        assert_eq!((f, v.files), (Focus::Files, true));
        let f = panel_key(&mut v, f, PanelKey::Databases);
        assert_eq!((f, v.databases), (Focus::Databases, true));
        let f = panel_key(&mut v, f, PanelKey::Databases);
        assert_eq!((f, v.databases), (Focus::Editor, false));
    }

    #[test]
    fn panel_keys_share_the_bottom_dock() {
        let mut v = Visibility::default();
        assert_eq!(v.bottom, Some(BottomTab::Result));
        // Output is not shown: switch the dock to it and focus it.
        let f = panel_key(&mut v, Focus::Editor, PanelKey::Bottom(BottomTab::Output));
        assert_eq!((f, v.bottom), (Focus::Bottom, Some(BottomTab::Output)));
        // Result is not shown either (the dock holds Output): same rule.
        let f = panel_key(&mut v, f, PanelKey::Bottom(BottomTab::Result));
        assert_eq!((f, v.bottom), (Focus::Bottom, Some(BottomTab::Result)));
        // Shown and focused: hide the dock.
        let f = panel_key(&mut v, f, PanelKey::Bottom(BottomTab::Result));
        assert_eq!((f, v.bottom), (Focus::Editor, None));
        let f = panel_key(&mut v, f, PanelKey::Bottom(BottomTab::Result));
        assert_eq!((f, v.bottom), (Focus::Bottom, Some(BottomTab::Result)));
        // Shown but unfocused: focus only.
        let f = panel_key(&mut v, Focus::Files, PanelKey::Bottom(BottomTab::Result));
        assert_eq!((f, v.bottom), (Focus::Bottom, Some(BottomTab::Result)));
    }

    #[test]
    fn panel_key_leaves_fullscreen_to_show_the_panel() {
        let mut v = Visibility::default();
        v.toggle_fullscreen();
        let f = panel_key(&mut v, Focus::Editor, PanelKey::Files);
        assert_eq!(f, Focus::Files);
        assert!(!v.fullscreen && v.is_visible(Focus::Files));
    }

    #[test]
    fn show_panel_hides_a_visible_panel_even_unfocused() {
        let mut v = Visibility::default();
        let f = show_panel(&mut v, Focus::Editor, PanelKey::Files);
        assert_eq!(f, Focus::Editor);
        assert!(!v.files);
    }

    #[test]
    fn show_panel_shows_and_focuses_a_hidden_one() {
        let mut v = Visibility::default();
        v.toggle_files();
        let f = show_panel(&mut v, Focus::Editor, PanelKey::Files);
        assert_eq!(f, Focus::Files);
        assert!(v.files);
    }

    #[test]
    fn show_panel_switches_the_dock_tab() {
        let mut v = Visibility {
            bottom: Some(BottomTab::Output),
            ..Visibility::default()
        };
        let f = show_panel(&mut v, Focus::Editor, PanelKey::Bottom(BottomTab::Result));
        assert_eq!((f, v.bottom), (Focus::Bottom, Some(BottomTab::Result)));
        // The shown tab hides the dock.
        let f = show_panel(&mut v, f, PanelKey::Bottom(BottomTab::Result));
        assert_eq!((f, v.bottom), (Focus::Editor, None));
    }

    #[test]
    fn show_panel_leaves_fullscreen() {
        let mut v = Visibility::default();
        v.toggle_fullscreen();
        let f = show_panel(&mut v, Focus::Editor, PanelKey::Databases);
        assert_eq!(f, Focus::Databases);
        assert!(!v.fullscreen && v.is_visible(Focus::Databases));
    }

    #[test]
    fn hiding_both_left_panels_removes_column() {
        let mut v = Visibility::default();
        v.toggle_files();
        v.toggle_databases();
        let r = compute(rect(100, 30), &v, &PanelSizes::default());
        assert!(r.files.is_none() && r.databases.is_none());
        assert_eq!(r.editor.x, 0);
        assert_eq!(r.editor.width, 100);
    }

    #[test]
    fn fullscreen_only_editor() {
        let mut v = Visibility::default();
        v.toggle_fullscreen();
        let r = compute(rect(100, 30), &v, &PanelSizes::default());
        assert!(r.files.is_none() && r.databases.is_none() && r.bottom.is_none());
        assert_eq!(r.editor.height, 28);
        assert_eq!(r.editor.width, 100);
        assert!(!v.is_visible(Focus::Files));
        assert!(!v.is_visible(Focus::Bottom));
        assert!(v.is_visible(Focus::Editor));
    }

    #[test]
    fn bottom_is_40_percent_with_minimum_5() {
        let r = compute(
            rect(100, 30),
            &Visibility::default(),
            &PanelSizes::default(),
        );
        assert_eq!(r.bottom.expect("bottom").height, 11);
        let r = compute(
            rect(100, 24),
            &Visibility::default(),
            &PanelSizes::default(),
        );
        assert_eq!(r.bottom.expect("bottom").height, 9);
    }

    fn cells(r: &Rects) -> Vec<(u16, u16, u16, u16)> {
        let f = |a: Option<Rect>| a.map(|a| (a.x, a.y, a.width, a.height));
        [
            f(r.files),
            f(r.databases),
            Some((
                r.tabs_bar.x,
                r.tabs_bar.y,
                r.tabs_bar.width,
                r.tabs_bar.height,
            )),
            Some((r.editor.x, r.editor.y, r.editor.width, r.editor.height)),
            f(r.bottom),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    #[test]
    fn default_sizes_match_today() {
        // Captured from `compute` before the sizes existed.
        type Cells = [(u16, u16, u16, u16); 5];
        let want: [((u16, u16), Cells); 3] = [
            (
                (80, 24),
                [
                    (0, 0, 24, 9),
                    (0, 9, 24, 14),
                    (24, 0, 56, 1),
                    (24, 1, 56, 13),
                    (24, 14, 56, 9),
                ],
            ),
            (
                (120, 40),
                [
                    (0, 0, 26, 15),
                    (0, 15, 26, 24),
                    (26, 0, 94, 1),
                    (26, 1, 94, 23),
                    (26, 24, 94, 15),
                ],
            ),
            (
                (200, 60),
                [
                    (0, 0, 40, 23),
                    (0, 23, 40, 36),
                    (40, 0, 160, 1),
                    (40, 1, 160, 35),
                    (40, 36, 160, 23),
                ],
            ),
        ];
        for ((w, h), rects) in want {
            let r = compute(rect(w, h), &Visibility::default(), &PanelSizes::default());
            assert_eq!(cells(&r), rects.to_vec(), "{w}x{h}");
            assert_eq!(r.status, Rect::new(0, h - 1, w, 1));
        }
    }

    #[test]
    fn sizes_are_clamped() {
        let v = Visibility::default();
        for pct in [0, 100] {
            let sizes = PanelSizes {
                left_pct: Some(pct),
                files_pct: pct,
                bottom_pct: pct,
            };
            let r = compute(rect(80, 24), &v, &sizes);
            let f = r.files.expect("files");
            let d = r.databases.expect("databases");
            assert!(
                f.width >= MIN_LEFT && 80 - f.width >= MIN_RIGHT,
                "{pct}: {f:?}"
            );
            assert!(
                f.height >= MIN_TREE && d.height >= MIN_TREE,
                "{pct}: {f:?} {d:?}"
            );
            let b = r.bottom.expect("bottom");
            assert!(b.height >= MIN_BOTTOM, "{pct}: {b:?}");
            assert!(r.editor.height >= MIN_EDITOR, "{pct}: {:?}", r.editor);
            // The stored value is untouched.
            assert_eq!(sizes.left_pct, Some(pct));
        }
        // The extremes are reachable.
        let lo = PanelSizes {
            left_pct: Some(0),
            ..PanelSizes::default()
        };
        assert_eq!(
            compute(rect(80, 24), &v, &lo).files.expect("files").width,
            16
        );
        let hi = PanelSizes {
            left_pct: Some(100),
            ..PanelSizes::default()
        };
        assert_eq!(
            compute(rect(80, 24), &v, &hi).files.expect("files").width,
            40
        );
        let wide = PanelSizes {
            left_pct: Some(40),
            ..PanelSizes::default()
        };
        assert_eq!(
            compute(rect(200, 40), &v, &wide)
                .files
                .expect("files")
                .width,
            80
        );
    }

    #[test]
    fn dividers_rects() {
        let v = Visibility::default();
        let r = compute(rect(120, 40), &v, &PanelSizes::default());
        assert_eq!(r.dividers.left, Some(Rect::new(25, 0, 1, 39)));
        assert_eq!(r.dividers.files, Some(Rect::new(0, 14, 26, 1)));
        assert_eq!(r.dividers.bottom, Some(Rect::new(26, 24, 94, 1)));
        // Hidden panels have no divider.
        let mut hidden = v;
        hidden.toggle_databases();
        let r = compute(rect(120, 40), &hidden, &PanelSizes::default());
        assert!(r.dividers.files.is_none() && r.dividers.left.is_some());
        let mut hidden = v;
        hidden.toggle_files();
        hidden.toggle_databases();
        hidden.toggle_bottom(BottomTab::Result);
        let r = compute(rect(120, 40), &hidden, &PanelSizes::default());
        assert_eq!(r.dividers, Dividers::default());
        let mut full = v;
        full.toggle_fullscreen();
        let r = compute(rect(120, 40), &full, &PanelSizes::default());
        assert_eq!(r.dividers, Dividers::default());
        let r = compute(rect(40, 10), &v, &PanelSizes::default());
        assert_eq!(r.dividers, Dividers::default());
    }

    #[test]
    fn nudge_steps() {
        let v = Visibility::default();
        let area = rect(120, 40);
        let mut s = PanelSizes::default();
        let width = |s: &PanelSizes| compute(area, &v, s).files.expect("files").width;
        let height = |s: &PanelSizes| compute(area, &v, s).files.expect("files").height;
        let bottom = |s: &PanelSizes| compute(area, &v, s).bottom.expect("bottom").height;
        assert_eq!(width(&s), 26);
        assert_eq!(s.left_pct, None);
        s.nudge(Divider::Left, 2, area, &v);
        assert_eq!(width(&s), 28);
        assert!(s.left_pct.is_some());
        s.nudge(Divider::Left, -2, area, &v);
        assert_eq!(width(&s), 26);
        // A nudge is a user choice even when it draws the default width.
        assert_eq!(s.left_pct, Some(22));
        for _ in 0..30 {
            s.nudge(Divider::Left, -2, area, &v);
        }
        assert_eq!(width(&s), MIN_LEFT);
        for _ in 0..60 {
            s.nudge(Divider::Left, 2, area, &v);
        }
        assert_eq!(width(&s), 120 - MIN_RIGHT);
        // Wider than the default clamp on a wide terminal is reachable.
        let wide = rect(300, 40);
        let mut w = PanelSizes::default();
        w.nudge(Divider::Left, 2, wide, &v);
        assert_eq!(compute(wide, &v, &w).files.expect("files").width, 42);
        // Rows.
        let mut s = PanelSizes::default();
        s.nudge(Divider::Files, 1, area, &v);
        assert_eq!(height(&s), 16);
        s.nudge(Divider::Files, -1, area, &v);
        assert_eq!(height(&s), 15);
        s.nudge(Divider::Bottom, 1, area, &v);
        assert_eq!(bottom(&s), 16);
        for _ in 0..80 {
            s.nudge(Divider::Bottom, -1, area, &v);
        }
        assert_eq!(bottom(&s), MIN_BOTTOM);
        for _ in 0..80 {
            s.nudge(Divider::Files, 1, area, &v);
        }
        assert_eq!(height(&s), 39 - MIN_TREE);
        // The pointer sets the border where it is.
        let mut s = PanelSizes::default();
        s.set_from_pointer(Divider::Left, 39, area, &v);
        assert_eq!(width(&s), 40);
        s.set_from_pointer(Divider::Bottom, 30, area, &v);
        assert_eq!(bottom(&s), 9);
        s.set_from_pointer(Divider::Files, 9, area, &v);
        assert_eq!(height(&s), 10);
        // A hidden divider does nothing.
        let mut hid = v;
        hid.toggle_files();
        let mut s = PanelSizes::default();
        s.nudge(Divider::Files, 1, area, &hid);
        assert_eq!(s, PanelSizes::default());
        s.nudge(Divider::Left, 2, area, &v);
        assert!(s.left_pct.is_some());
        s.reset(Divider::Left);
        assert_eq!(s.left_pct, None);
        assert_eq!(s, PanelSizes::default());
    }

    #[test]
    fn too_small_flag() {
        let v = Visibility::default();
        assert!(compute(rect(79, 24), &v, &PanelSizes::default()).too_small);
        assert!(compute(rect(80, 23), &v, &PanelSizes::default()).too_small);
        assert!(!compute(rect(80, 24), &v, &PanelSizes::default()).too_small);
    }

    #[test]
    fn compute_never_panics_on_odd_areas() {
        let mut v = Visibility::default();
        for (w, h) in [(0, 0), (1, 1), (0, 50), (500, 0), (80, 24), (65535, 65535)] {
            let _ = compute(rect(w, h), &v, &PanelSizes::default());
        }
        v.toggle_fullscreen();
        let _ = compute(rect(0, 0), &v, &PanelSizes::default());
        let _ = compute(
            Rect::new(10, 10, 100, 30),
            &Visibility::default(),
            &PanelSizes::default(),
        );
    }

    #[test]
    fn focus_skips_hidden() {
        let mut v = Visibility::default();
        v.toggle_databases();
        assert_eq!(next_focus(Focus::Files, &v, FocusDir::Next), Focus::Editor);
        assert_eq!(next_focus(Focus::Editor, &v, FocusDir::Prev), Focus::Files);
        v.toggle_bottom(BottomTab::Result);
        assert_eq!(next_focus(Focus::Editor, &v, FocusDir::Down), Focus::Editor);
        assert_eq!(next_focus(Focus::Editor, &v, FocusDir::Next), Focus::Files);
    }

    #[test]
    fn focus_follows_geometry() {
        let v = Visibility::default();
        assert_eq!(
            next_focus(Focus::Files, &v, FocusDir::Down),
            Focus::Databases
        );
        assert_eq!(next_focus(Focus::Databases, &v, FocusDir::Up), Focus::Files);
        assert_eq!(next_focus(Focus::Files, &v, FocusDir::Right), Focus::Editor);
        assert_eq!(next_focus(Focus::Editor, &v, FocusDir::Left), Focus::Files);
        assert_eq!(
            next_focus(Focus::Bottom, &v, FocusDir::Left),
            Focus::Databases
        );
        assert_eq!(next_focus(Focus::Editor, &v, FocusDir::Down), Focus::Bottom);
        assert_eq!(next_focus(Focus::Bottom, &v, FocusDir::Up), Focus::Editor);
        assert_eq!(next_focus(Focus::Files, &v, FocusDir::Left), Focus::Files);
        assert_eq!(
            next_focus(Focus::Editor, &v, FocusDir::Right),
            Focus::Editor
        );
    }

    #[test]
    fn clamp_focus_moves_hidden_panels_to_editor() {
        let mut v = Visibility::default();
        for f in [Focus::Files, Focus::Databases, Focus::Editor, Focus::Bottom] {
            assert_eq!(clamp_focus(f, &v), f);
        }
        v.toggle_files();
        assert_eq!(clamp_focus(Focus::Files, &v), Focus::Editor);
        assert_eq!(clamp_focus(Focus::Databases, &v), Focus::Databases);
        v.toggle_bottom(BottomTab::Result);
        assert_eq!(clamp_focus(Focus::Bottom, &v), Focus::Editor);
        let mut v = Visibility::default();
        v.toggle_fullscreen();
        assert_eq!(clamp_focus(Focus::Databases, &v), Focus::Editor);
        assert_eq!(clamp_focus(Focus::Editor, &v), Focus::Editor);
    }

    /// Draws empty bordered panels for each visible rect (or the warning).
    fn render_frame(v: &Visibility, w: u16, h: u16) -> Terminal<TestBackend> {
        // The locale is a process-wide OnceLock; pin pt-BR for stable text.
        i18n::init(Locale::PtBr);
        let mut term = Terminal::new(TestBackend::new(w, h)).expect("terminal");
        term.draw(|f| {
            let r = compute(f.area(), v, &PanelSizes::default());
            if r.too_small {
                render_too_small(f);
                return;
            }
            let panel = |title: &str| {
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .title(title.to_string())
            };
            if let Some(a) = r.files {
                f.render_widget(panel(tr(Msg::FilesTitle)), a);
            }
            if let Some(a) = r.databases {
                f.render_widget(panel(tr(Msg::DbTreeTitle)), a);
            }
            f.render_widget(panel(""), r.editor);
            if let (Some(a), Some(tab)) = (r.bottom, v.bottom) {
                let t = match tab {
                    BottomTab::Result => tr(Msg::ResultTitleEmpty),
                    BottomTab::Output => tr(Msg::OutputTitle),
                    BottomTab::Ai => tr(Msg::AiTitle),
                };
                f.render_widget(panel(t), a);
            }
        })
        .expect("draw");
        term
    }

    #[test]
    fn layout_snapshots() {
        let v = Visibility::default();
        let term = render_frame(&v, 100, 30);
        insta::assert_snapshot!("default", term.backend());

        let mut v = Visibility::default();
        v.toggle_files();
        let term = render_frame(&v, 100, 30);
        insta::assert_snapshot!("no_files", term.backend());

        let mut v = Visibility::default();
        v.toggle_fullscreen();
        let term = render_frame(&v, 100, 30);
        insta::assert_snapshot!("fullscreen", term.backend());
    }

    #[test]
    fn tiny_terminal_renders_warning() {
        let term = render_frame(&Visibility::default(), 40, 10);
        let text: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains(tr(Msg::TerminalTooSmall)));
    }
}
