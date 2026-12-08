//! Files panel: state, navigation and the widget.
//!
//! Prompts and confirmations are the app's job; this module only reports
//! what the user asked for through [`FilesAction`].

use std::cell::Cell;
use std::collections::HashSet;
use std::path::PathBuf;

use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Widget};

use crate::app::layout::Focus;
use crate::app::nav::{half, Nav, NavInput};
use crate::fuzzy::{fold, with_ancestors};
use crate::i18n::{tr, Msg};
use crate::ui::hit::{follow, HitMap, Target};
use crate::ui::icons::{glyph, Icon, IconSet};
use crate::ui::input_line::{InputOutcome, LineInput};
use crate::ui::theme::{folder_color, Theme};
use crate::workspace::{Entry, Workspace, WorkspaceError};

/// Most entries the Files filter walks; past this the list is cut and the
/// panel warns.
pub const FILTER_LIMIT: usize = 10_000;

/// What the user asked the app to do from the Files panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilesAction {
    /// Nothing to do.
    None,
    /// Open this file in an editor tab.
    Open(PathBuf),
    /// Prompt for a new file name inside `dir`.
    NewFile {
        /// Target directory.
        dir: PathBuf,
    },
    /// Prompt for a new directory name inside `dir`.
    NewDir {
        /// Target directory.
        dir: PathBuf,
    },
    /// Prompt for a new name for this path.
    Rename(PathBuf),
    /// Confirm and delete this path.
    Delete(PathBuf),
}

/// Selection and expansion state of the Files panel.
///
/// Errors from re-listing the workspace never wipe the visible list: the
/// previous entries are kept, [`refresh`](Self::refresh) returns the error,
/// and failures during [`toggle_selected`](Self::toggle_selected) (which must
/// return a [`FilesAction`]) are stored in `last_error` for the app to read
/// with [`take_error`](Self::take_error).
#[derive(Debug)]
pub struct FilesPanelState {
    /// Expanded directories.
    pub expanded: HashSet<PathBuf>,
    /// Index of the selected entry.
    pub selected: usize,
    /// Visible entries.
    pub entries: Vec<Entry>,
    /// The filter input (`/`); while it is set, `entries` holds the matches
    /// of the whole workspace and their ancestor folders.
    pub filter: Option<LineInput>,
    /// Every workspace entry (up to [`FILTER_LIMIT`]) while filtering.
    all: Vec<Entry>,
    /// Whether `all` was cut at [`FILTER_LIMIT`].
    truncated: bool,
    ws: Workspace,
    last_error: Option<WorkspaceError>,
    /// First entry shown by the last frame (kept so a click does not make
    /// the list jump).
    top: Cell<usize>,
}

impl FilesPanelState {
    /// Creates an empty state over `ws`; call [`refresh`](Self::refresh) to load it.
    pub fn new(ws: Workspace) -> Self {
        FilesPanelState {
            expanded: HashSet::new(),
            selected: 0,
            entries: Vec::new(),
            filter: None,
            all: Vec::new(),
            truncated: false,
            ws,
            last_error: None,
            top: Cell::new(0),
        }
    }

    /// Takes the error stored by a failed toggle, if any.
    pub fn take_error(&mut self) -> Option<WorkspaceError> {
        self.last_error.take()
    }

    /// Re-reads the workspace, keeping the same path selected when possible.
    /// On error the previous entries are kept.
    pub fn refresh(&mut self) -> Result<(), WorkspaceError> {
        self.expanded.retain(|p| p.is_dir());
        self.reload()
    }

    fn reload(&mut self) -> Result<(), WorkspaceError> {
        let prev = self.entries.get(self.selected).map(|e| e.path.clone());
        if self.filter.is_some() {
            (self.all, self.truncated) = self.ws.list_all(FILTER_LIMIT)?;
            self.apply_filter(false);
            return Ok(());
        }
        let entries = self.ws.list(&self.expanded)?;
        self.entries = entries;
        self.selected = prev
            .and_then(|p| self.entries.iter().position(|e| e.path == p))
            .unwrap_or(self.selected);
        self.clamp();
        Ok(())
    }

    fn clamp(&mut self) {
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
    }

    /// Starts (or resumes) editing the filter. Loads the whole workspace
    /// the first time; returns whether that listing was cut at
    /// [`FILTER_LIMIT`]. A workspace that cannot be read leaves no filter and
    /// the error for [`take_error`](Self::take_error).
    pub fn begin_filter(&mut self) -> bool {
        if let Some(f) = self.filter.as_mut() {
            f.editing = true;
            return self.truncated;
        }
        match self.ws.list_all(FILTER_LIMIT) {
            Ok((all, truncated)) => {
                self.all = all;
                self.truncated = truncated;
                self.filter = Some(LineInput {
                    text: String::new(),
                    editing: true,
                });
                self.apply_filter(false);
                truncated
            }
            Err(e) => {
                self.last_error = Some(e);
                false
            }
        }
    }

    /// Feeds a key to the filter while it is being edited; `true` when it
    /// was used. `Esc` clears the filter.
    pub fn filter_key(&mut self, k: &KeyEvent) -> bool {
        let Some(f) = self.filter.as_mut() else {
            return false;
        };
        match f.key(k) {
            InputOutcome::NotHandled => false,
            InputOutcome::Edited => {
                self.apply_filter(true);
                true
            }
            InputOutcome::Submitted => true,
            InputOutcome::Cancelled => {
                self.clear_filter();
                true
            }
        }
    }

    /// Ends the editing of the filter keeping its text.
    pub fn stop_filter(&mut self) {
        if let Some(f) = self.filter.as_mut() {
            f.editing = false;
        }
    }

    /// Whether the filter is being edited.
    pub fn filtering(&self) -> bool {
        self.filter.as_ref().is_some_and(|f| f.editing)
    }

    /// Recomputes `entries` from the filter text; the selection follows its
    /// path, or goes to the first match when `to_first` (the text changed).
    fn apply_filter(&mut self, to_first: bool) {
        let Some(f) = &self.filter else {
            return;
        };
        let prev = self.entries.get(self.selected).map(|e| e.path.clone());
        let needle = fold(&f.text);
        let matched: Vec<bool> = self
            .all
            .iter()
            .map(|e| fold(&e.name).contains(&needle))
            .collect();
        let depths: Vec<usize> = self.all.iter().map(|e| e.depth).collect();
        let keep = with_ancestors(&depths, &matched);
        let mut first = None;
        let mut entries = Vec::new();
        for (i, e) in self.all.iter().enumerate() {
            if keep[i] {
                if first.is_none() && matched[i] {
                    first = Some(entries.len());
                }
                entries.push(e.clone());
            }
        }
        self.entries = entries;
        let keep_sel = prev.and_then(|p| self.entries.iter().position(|e| e.path == p));
        self.selected = match (to_first && !needle.is_empty(), first) {
            (true, Some(i)) => i,
            _ => keep_sel.unwrap_or(0),
        };
        self.clamp();
    }

    /// Drops the filter and goes back to the normal listing, opening the
    /// folders above the selected entry so it stays selected.
    pub fn clear_filter(&mut self) {
        if self.filter.take().is_none() {
            return;
        }
        if let Some(e) = self.entries.get(self.selected) {
            let root = self.ws.root();
            for a in e.path.ancestors().skip(1) {
                if a == root || !a.starts_with(root) {
                    break;
                }
                self.expanded.insert(a.to_path_buf());
            }
        }
        self.all = Vec::new();
        if let Err(e) = self.reload() {
            self.last_error = Some(e);
        }
    }

    /// Moves the selection by `delta`, clamped to the list.
    pub fn move_selection(&mut self, delta: isize) {
        let max = self.entries.len().saturating_sub(1) as isize;
        self.selected = (self.selected as isize + delta).clamp(0, max) as usize;
    }

    /// Expands/collapses a directory, or opens a file.
    pub fn toggle_selected(&mut self) -> FilesAction {
        let Some(e) = self.entries.get(self.selected) else {
            return FilesAction::None;
        };
        if !e.is_dir {
            return FilesAction::Open(e.path.clone());
        }
        if self.filter.is_some() {
            // The filtered list shows every folder open.
            return FilesAction::None;
        }
        let path = e.path.clone();
        let was_expanded = self.expanded.remove(&path);
        if !was_expanded {
            self.expanded.insert(path.clone());
        }
        if let Err(err) = self.reload() {
            // Roll back so the state matches the (kept) entries.
            if was_expanded {
                self.expanded.insert(path);
            } else {
                self.expanded.remove(&path);
            }
            self.last_error = Some(err);
        }
        FilesAction::None
    }

    fn select_parent(&mut self) {
        let Some(e) = self.entries.get(self.selected) else {
            return;
        };
        if e.depth == 0 {
            return;
        }
        let depth = e.depth;
        if let Some(i) = self.entries[..self.selected]
            .iter()
            .rposition(|p| p.depth < depth)
        {
            self.selected = i;
        }
    }

    fn target_dir(&self) -> PathBuf {
        match self.entries.get(self.selected) {
            Some(e) if e.is_dir => e.path.clone(),
            Some(e) => e
                .path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| self.ws.root().to_path_buf()),
            None => self.ws.root().to_path_buf(),
        }
    }

    /// Enter: opens the selected file, or expands/collapses the folder.
    pub fn open_selected(&mut self) -> FilesAction {
        self.toggle_selected()
    }

    /// The folder a new file or folder goes in: the selected folder, the
    /// selected file's folder, or the workspace root.
    pub fn new_file_target(&self) -> PathBuf {
        self.target_dir()
    }

    /// The entry a rename applies to (the selected one).
    pub fn rename_target(&self) -> Option<PathBuf> {
        self.entries.get(self.selected).map(|e| e.path.clone())
    }

    /// The entry a delete applies to (the selected one).
    pub fn delete_target(&self) -> Option<PathBuf> {
        self.rename_target()
    }

    /// Applies a navigation move; `page` is the number of visible rows.
    /// `Right` opens a file or expands a collapsed folder; `Left` collapses
    /// an expanded folder or goes to the parent.
    pub fn nav(&mut self, n: NavInput, page: usize) -> FilesAction {
        let count = n.count.max(1);
        let rows = |k: usize| isize::try_from(k.saturating_mul(count)).unwrap_or(isize::MAX);
        let last = self.entries.len().saturating_sub(1);
        match n.nav {
            Nav::Up => self.move_selection(-rows(1)),
            Nav::Down => self.move_selection(rows(1)),
            Nav::PageUp => self.move_selection(-rows(page.max(1))),
            Nav::PageDown => self.move_selection(rows(page.max(1))),
            Nav::HalfPageUp => self.move_selection(-rows(half(page))),
            Nav::HalfPageDown => self.move_selection(rows(half(page))),
            Nav::Home | Nav::Top | Nav::FirstRow => self.selected = 0,
            Nav::End | Nav::Bottom | Nav::LastRow => self.selected = last,
            Nav::Row(r) => self.selected = r.saturating_sub(1).min(last),
            Nav::Right => {
                if let Some(e) = self.entries.get(self.selected) {
                    if !e.is_dir || !self.expanded.contains(&e.path) {
                        return self.toggle_selected();
                    }
                }
            }
            Nav::Left => {
                if let Some(e) = self.entries.get(self.selected) {
                    if e.is_dir && self.filter.is_none() && self.expanded.contains(&e.path) {
                        self.toggle_selected();
                    } else {
                        self.select_parent();
                    }
                }
            }
        }
        FilesAction::None
    }
}

/// Widget drawing the Files panel.
pub struct FilesPanel<'a> {
    /// State to render.
    pub state: &'a FilesPanelState,
    /// Whether the panel has focus.
    pub focused: bool,
    /// Color theme.
    pub theme: &'a Theme,
    /// The icon set of the rows.
    pub set: IconSet,
    /// Where the rows register their mouse targets, when asked to.
    pub hits: Option<&'a mut HitMap>,
}

impl Widget for FilesPanel<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let s = self.state;
        let text = s.filter.as_ref().map_or("", |f| f.text.as_str());
        let title = if text.is_empty() {
            format!(" {} ", tr(Msg::FilesTitle))
        } else {
            format!(" {} /{} ", tr(Msg::FilesTitle), text)
        };
        let border = if self.focused {
            t.border_focused
        } else {
            t.border
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border))
            .title(Span::styled(title, Style::default().fg(t.accent)));
        let mut inner = block.inner(area);
        block.render(area, buf);
        if inner.height == 0 || inner.width == 0 {
            return;
        }
        // While editing, the last line is the filter input.
        if s.filtering() {
            let line = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
            Line::styled(format!("/{text}▏"), Style::default().fg(t.accent)).render(line, buf);
            inner.height -= 1;
            if inner.height == 0 {
                return;
            }
        }
        if s.entries.is_empty() {
            Line::styled(tr(Msg::FilesEmpty), Style::default().fg(t.dim)).render(inner, buf);
            return;
        }
        let h = inner.height as usize;
        let mut hits = self.hits;
        let offset = follow(s.top.get(), s.selected, h, s.entries.len());
        s.top.set(offset);
        for (row, (i, e)) in s
            .entries
            .iter()
            .enumerate()
            .skip(offset)
            .take(h)
            .enumerate()
        {
            let open = e.is_dir && (s.filter.is_some() || s.expanded.contains(&e.path));
            let marker = match (e.is_dir, open) {
                (false, _) => "  ",
                (true, true) => "▾ ",
                (true, false) => "▸ ",
            };
            let fg = if e.is_dir { t.accent } else { t.text };
            let mut style = Style::default().fg(fg);
            if e.is_dir {
                style = style.add_modifier(Modifier::BOLD);
            }
            let rect = Rect::new(inner.x, inner.y + row as u16, inner.width, 1);
            let selected = i == s.selected && self.focused;
            if selected {
                buf.set_style(rect, Style::default().bg(t.selection_bg));
                style = style.bg(t.selection_bg);
            }
            // The icon between the marker and the name (spec §9.2).
            let icon = match (e.is_dir, open) {
                (false, _) => Icon::File,
                (true, true) => Icon::FolderOpen,
                (true, false) => Icon::FolderClosed,
            };
            let mut spans = vec![Span::styled(
                format!("{}{}", "  ".repeat(e.depth), marker),
                style,
            )];
            if let Some(g) = glyph(self.set, icon) {
                let mut icon_style = Style::default().fg(t.text);
                if e.is_dir && self.set == IconSet::Nerd {
                    icon_style = icon_style.fg(folder_color());
                }
                if selected {
                    icon_style = icon_style.bg(t.selection_bg);
                }
                spans.push(Span::styled(format!("{g} "), icon_style));
            }
            spans.push(Span::styled(e.name.clone(), style));
            Line::from(spans).render(rect, buf);
            if let Some(hits) = hits.as_deref_mut() {
                hits.push(rect, Target::TreeRow(Focus::Files, i));
                if e.is_dir {
                    let x = inner
                        .x
                        .saturating_add(u16::try_from(e.depth * 2).unwrap_or(0));
                    let marker = Rect::new(x, rect.y, 2, 1).intersection(rect);
                    hits.push(marker, Target::TreeMarker(Focus::Files, i));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Workspace;
    use crossterm::event::{KeyCode, KeyModifiers};

    fn go(st: &mut FilesPanelState, nav: Nav) -> FilesAction {
        st.nav(NavInput::once(nav), 10)
    }

    fn setup() -> (tempfile::TempDir, Workspace, FilesPanelState) {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path().to_path_buf()).unwrap();
        std::fs::create_dir(ws.root().join("zdir")).unwrap();
        std::fs::write(ws.root().join("zdir/x.sql"), "").unwrap();
        std::fs::write(ws.root().join("a.sql"), "").unwrap();
        let mut st = FilesPanelState::new(ws.clone());
        st.refresh().unwrap();
        (d, ws, st)
    }

    fn name(st: &FilesPanelState) -> &str {
        &st.entries[st.selected].name
    }

    #[test]
    fn filter_keeps_ancestors_and_clears_to_selection() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path().to_path_buf()).unwrap();
        std::fs::create_dir_all(ws.root().join("d/e")).unwrap();
        std::fs::write(ws.root().join("a.sql"), "").unwrap();
        std::fs::write(ws.root().join("d/b.sql"), "").unwrap();
        std::fs::write(ws.root().join("d/e/report.sql"), "").unwrap();
        let mut st = FilesPanelState::new(ws);
        st.refresh().unwrap();
        assert!(!st.begin_filter());
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        for c in "rep".chars() {
            assert!(st.filter_key(&key(c)));
        }
        let names = |st: &FilesPanelState| {
            st.entries
                .iter()
                .map(|e| e.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&st), ["d", "e", "report.sql"]);
        assert_eq!(name(&st), "report.sql");
        for _ in 0..3 {
            st.filter_key(&KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        }
        for c in "RÉP".chars() {
            st.filter_key(&key(c));
        }
        assert_eq!(names(&st), ["d", "e", "report.sql"]);
        assert_eq!(name(&st), "report.sql");
        st.clear_filter();
        assert!(st.filter.is_none());
        assert_eq!(names(&st), ["d", "e", "report.sql", "b.sql", "a.sql"]);
        assert_eq!(name(&st), "report.sql");
        assert_eq!(st.expanded.len(), 2);
    }

    #[test]
    fn filter_keeps_parent_before_later_shallower_match() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path().to_path_buf()).unwrap();
        std::fs::create_dir_all(ws.root().join("src/sub")).unwrap();
        std::fs::write(ws.root().join("src/sub/report.sql"), "").unwrap();
        std::fs::write(ws.root().join("src/rep.sql"), "").unwrap();
        let mut st = FilesPanelState::new(ws);
        st.refresh().unwrap();
        st.begin_filter();
        for c in "rep".chars() {
            st.filter_key(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        let names: Vec<_> = st.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["src", "sub", "report.sql", "rep.sql"]);
    }

    #[test]
    fn panel_left_on_child_selects_parent() {
        let (_d, _ws, mut st) = setup();
        assert_eq!(st.open_selected(), FilesAction::None);
        st.refresh().unwrap();
        st.move_selection(1);
        assert_eq!(name(&st), "x.sql");
        go(&mut st, Nav::Left);
        assert_eq!(name(&st), "zdir");
    }

    #[test]
    fn enter_on_file_opens_and_actions() {
        let (_d, ws, mut st) = setup();
        st.move_selection(1);
        let a = ws.root().join("a.sql");
        assert_eq!(st.open_selected(), FilesAction::Open(a.clone()));
        assert_eq!(st.new_file_target(), ws.root().to_path_buf());
        assert_eq!(st.delete_target(), Some(a.clone()));
        assert_eq!(st.rename_target(), Some(a));
        st.move_selection(-1);
        assert_eq!(st.new_file_target(), ws.root().join("zdir"));
    }

    #[test]
    fn refresh_keeps_selection_on_same_path() {
        let (_d, ws, mut st) = setup();
        st.move_selection(1);
        std::fs::write(ws.root().join("0.sql"), "").unwrap();
        st.refresh().unwrap();
        assert_eq!(name(&st), "a.sql");
        st.move_selection(100);
        assert_eq!(st.selected, st.entries.len() - 1);
    }

    #[test]
    fn right_expands_and_left_collapses() {
        let (_d, _ws, mut st) = setup();
        go(&mut st, Nav::Right);
        assert_eq!(st.entries.len(), 3);
        go(&mut st, Nav::Left);
        assert_eq!(st.entries.len(), 2);
        assert_eq!(st.selected, 0);
    }

    #[test]
    fn nav_moves_expands_and_opens() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path().to_path_buf()).unwrap();
        std::fs::create_dir(ws.root().join("d")).unwrap();
        std::fs::write(ws.root().join("d/b.sql"), "").unwrap();
        std::fs::write(ws.root().join("a.sql"), "").unwrap();
        let mut st = FilesPanelState::new(ws.clone());
        st.refresh().unwrap();
        assert_eq!(name(&st), "d");
        // Right on the folder expands it.
        assert_eq!(go(&mut st, Nav::Right), FilesAction::None);
        assert_eq!(st.entries.len(), 3);
        // Right on the expanded folder does nothing more.
        assert_eq!(go(&mut st, Nav::Right), FilesAction::None);
        go(&mut st, Nav::Down);
        assert_eq!(name(&st), "b.sql");
        let b = st.entries[st.selected].path.clone();
        assert_eq!(go(&mut st, Nav::Right), FilesAction::Open(b));
        // Left on a file goes to its folder; on the expanded folder, collapses.
        go(&mut st, Nav::Left);
        assert_eq!(name(&st), "d");
        go(&mut st, Nav::Left);
        assert_eq!(st.entries.len(), 2);
        assert_eq!(name(&st), "d");
        go(&mut st, Nav::Bottom);
        assert_eq!(name(&st), "a.sql");
        go(&mut st, Nav::Top);
        assert_eq!(name(&st), "d");
        go(&mut st, Nav::End);
        assert_eq!(name(&st), "a.sql");
        go(&mut st, Nav::Home);
        assert_eq!(name(&st), "d");
        go(&mut st, Nav::Row(2));
        assert_eq!(name(&st), "a.sql");
        go(&mut st, Nav::Row(99));
        assert_eq!(name(&st), "a.sql");
        go(&mut st, Nav::PageUp);
        assert_eq!(name(&st), "d");
        st.nav(
            NavInput {
                nav: Nav::Down,
                count: 5,
                extend: true,
            },
            10,
        );
        assert_eq!(name(&st), "a.sql");
        // An empty list stays put.
        let empty = tempfile::tempdir().unwrap();
        let mut st = FilesPanelState::new(Workspace::new(empty.path().to_path_buf()).unwrap());
        st.refresh().unwrap();
        for n in [Nav::Down, Nav::Bottom, Nav::Right, Nav::Left, Nav::Row(3)] {
            assert_eq!(go(&mut st, n), FilesAction::None);
            assert_eq!(st.selected, 0);
        }
    }

    #[test]
    fn refresh_error_keeps_entries_and_prunes_expanded() {
        let (_d, ws, mut st) = setup();
        go(&mut st, Nav::Right);
        std::fs::remove_dir_all(ws.root().join("zdir")).unwrap();
        st.refresh().unwrap();
        assert!(st.expanded.is_empty());
        let n = st.entries.len();
        std::fs::remove_dir_all(ws.root()).unwrap();
        assert!(st.refresh().is_err());
        assert_eq!(st.entries.len(), n);
    }

    // ---- Icons (spec §9.2) ----

    /// The panel's rows (inside the border), drawn in `set`.
    fn rows_in(st: &FilesPanelState, set: IconSet) -> (Vec<String>, Buffer) {
        let theme = Theme::default();
        let area = Rect::new(0, 0, 30, 6);
        let mut buf = Buffer::empty(area);
        FilesPanel {
            state: st,
            focused: false,
            theme: &theme,
            set,
            hits: None,
        }
        .render(area, &mut buf);
        let rows = (1..5)
            .map(|y| (0..30).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect();
        (rows, buf)
    }

    fn row_with<'a>(rows: &'a [String], name: &str) -> &'a str {
        rows.iter()
            .find(|r| r.contains(name))
            .unwrap_or_else(|| panic!("no {name} in {rows:?}"))
    }

    #[test]
    fn files_icons() {
        let (_d, ws, mut st) = setup();
        let (rows, _) = rows_in(&st, IconSet::Emoji);
        assert!(
            row_with(&rows, "zdir").starts_with("│▸ 📁  zdir "),
            "{rows:?}"
        );
        assert!(
            row_with(&rows, "a.sql").starts_with("│  📄  a.sql "),
            "{rows:?}"
        );
        st.expanded.insert(ws.root().join("zdir"));
        st.refresh().unwrap();
        let (rows, _) = rows_in(&st, IconSet::Emoji);
        assert!(
            row_with(&rows, "zdir").starts_with("│▾ 📂  zdir "),
            "{rows:?}"
        );
        assert!(
            row_with(&rows, "x.sql").starts_with("│    📄  x.sql "),
            "{rows:?}"
        );
    }

    #[test]
    fn files_icons_nerd_and_none() {
        let (_d, _ws, st) = setup();
        let (rows, buf) = rows_in(&st, IconSet::Nerd);
        let folder = row_with(&rows, "zdir");
        assert!(folder.starts_with("│▸ \u{f07b} zdir "), "{rows:?}");
        let y = 1 + rows.iter().position(|r| r.contains("zdir")).unwrap() as u16;
        assert_eq!(buf[(3, y)].fg, crate::ui::theme::folder_color());
        assert!(row_with(&rows, "a.sql").starts_with("│  \u{f022e} a.sql "));
        let (rows, _) = rows_in(&st, IconSet::None);
        assert!(row_with(&rows, "zdir").starts_with("│▸ zdir "), "{rows:?}");
        assert!(
            row_with(&rows, "a.sql").starts_with("│  a.sql "),
            "{rows:?}"
        );
    }
}
