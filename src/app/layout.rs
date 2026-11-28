//! Layout, panel visibility and focus.

use ratatui::layout::Rect;
use ratatui::widgets::{Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::i18n::{tr, Msg};

/// Minimum supported terminal width.
pub const MIN_WIDTH: u16 = 80;
/// Minimum supported terminal height.
pub const MIN_HEIGHT: u16 = 24;
/// Smallest height of the bottom dock.
const MIN_BOTTOM: u16 = 5;
/// Smallest height always kept for the editor (excluding the tabs bar).
const MIN_EDITOR: u16 = 3;

/// Tab of the bottom dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BottomTab {
    /// Query result grid.
    Result,
    /// Execution history.
    Output,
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
    /// Bottom dock (Result/Output).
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

/// A panel addressed by `F1`–`F4` / `Alt+1`–`Alt+4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKey {
    /// `F1` / `Alt+1`.
    Files,
    /// `F2` / `Alt+2`.
    Databases,
    /// `F3` / `Alt+3` (Result) and `F4` / `Alt+4` (Output), which share the
    /// bottom dock.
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
}

/// `value * percent / 100` without overflow.
fn pct(value: u16, percent: u32) -> u16 {
    // Result is <= value for percent <= 100, so it always fits in u16.
    u16::try_from(u32::from(value) * percent / 100).unwrap_or(u16::MAX)
}

/// Computes panel rectangles. Never panics; degenerate areas yield empty rects.
pub fn compute(area: Rect, v: &Visibility) -> Rects {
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
        };
    }
    let body_h = area.height - 1;
    let status = Rect::new(area.x, area.y.saturating_add(body_h), area.width, 1);

    let left_visible = !v.fullscreen && (v.files || v.databases);
    let left_w = if left_visible {
        pct(area.width, 22).clamp(24, 40)
    } else {
        0
    };
    let (files, databases) = if left_visible {
        let (fh, dh) = match (v.files, v.databases) {
            (true, true) => {
                let fh = pct(body_h, 40);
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
        let want = pct(body_h, 40).max(MIN_BOTTOM);
        want.min(body_h.saturating_sub(1 + MIN_EDITOR))
    } else {
        0
    };
    let top_h = body_h - bottom_h;
    let tabs_bar = Rect::new(rx, area.y, rw, 1);
    let editor = Rect::new(rx, area.y.saturating_add(1), rw, top_h.saturating_sub(1));
    let bottom = show_bottom.then(|| Rect::new(rx, area.y.saturating_add(top_h), rw, bottom_h));
    Rects {
        files,
        databases,
        tabs_bar,
        editor,
        bottom,
        status,
        too_small,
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
        let r = compute(rect(100, 30), &Visibility::default());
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
        let r = compute(rect(300, 40), &Visibility::default());
        assert_eq!(r.files.expect("files").width, 40);
    }

    #[test]
    fn single_left_panel_takes_full_column_height() {
        let mut v = Visibility::default();
        v.toggle_databases();
        let r = compute(rect(100, 30), &v);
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
    fn hiding_both_left_panels_removes_column() {
        let mut v = Visibility::default();
        v.toggle_files();
        v.toggle_databases();
        let r = compute(rect(100, 30), &v);
        assert!(r.files.is_none() && r.databases.is_none());
        assert_eq!(r.editor.x, 0);
        assert_eq!(r.editor.width, 100);
    }

    #[test]
    fn fullscreen_only_editor() {
        let mut v = Visibility::default();
        v.toggle_fullscreen();
        let r = compute(rect(100, 30), &v);
        assert!(r.files.is_none() && r.databases.is_none() && r.bottom.is_none());
        assert_eq!(r.editor.height, 28);
        assert_eq!(r.editor.width, 100);
        assert!(!v.is_visible(Focus::Files));
        assert!(!v.is_visible(Focus::Bottom));
        assert!(v.is_visible(Focus::Editor));
    }

    #[test]
    fn bottom_is_40_percent_with_minimum_5() {
        let r = compute(rect(100, 30), &Visibility::default());
        assert_eq!(r.bottom.expect("bottom").height, 11);
        let r = compute(rect(100, 24), &Visibility::default());
        assert_eq!(r.bottom.expect("bottom").height, 9);
    }

    #[test]
    fn too_small_flag() {
        let v = Visibility::default();
        assert!(compute(rect(79, 24), &v).too_small);
        assert!(compute(rect(80, 23), &v).too_small);
        assert!(!compute(rect(80, 24), &v).too_small);
    }

    #[test]
    fn compute_never_panics_on_odd_areas() {
        let mut v = Visibility::default();
        for (w, h) in [(0, 0), (1, 1), (0, 50), (500, 0), (80, 24), (65535, 65535)] {
            let _ = compute(rect(w, h), &v);
        }
        v.toggle_fullscreen();
        let _ = compute(rect(0, 0), &v);
        let _ = compute(Rect::new(10, 10, 100, 30), &Visibility::default());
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
            let r = compute(f.area(), v);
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
