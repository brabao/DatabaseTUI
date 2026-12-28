//! The state of the open completion list: items, selection, scroll and
//! the status of the metadata behind them.

use std::time::Instant;

use crate::sql::complete::{Item, MetaStatus};

/// Rows the list shows at once.
pub const VISIBLE_ROWS: usize = 10;

/// Items a page move skips.
const PAGE: isize = 10;

/// The open completion list.
#[derive(Debug, Clone)]
pub struct CompletionState {
    /// The items, best first.
    pub items: Vec<Item>,
    /// Index of the selected item.
    pub selected: usize,
    /// Whether the user moved the selection ([`CompletionState::move_by`],
    /// [`CompletionState::page`]) since the items were last computed for
    /// a key typed: only then does [`CompletionState::replace_items`] keep
    /// the selected item.
    pub moved: bool,
    /// Index of the first visible item.
    pub scroll: usize,
    /// Char offset in the buffer where the typed prefix starts.
    pub replace_start: usize,
    /// How far the metadata behind the items has loaded.
    pub status: MetaStatus,
    /// Whether the user asked for the list (`Ctrl+Space`).
    pub manual: bool,
    /// While set and in the future, an empty list shows the "no
    /// suggestions" line instead of closing.
    pub empty_until: Option<Instant>,
}

impl Default for CompletionState {
    fn default() -> Self {
        CompletionState {
            items: Vec::new(),
            selected: 0,
            moved: false,
            scroll: 0,
            replace_start: 0,
            status: MetaStatus::Ready,
            manual: false,
            empty_until: None,
        }
    }
}

impl CompletionState {
    /// Moves the selection by `delta` items, wrapping around the ends.
    pub fn move_by(&mut self, delta: isize) {
        let n = self.items.len();
        if n == 0 {
            return;
        }
        // `n` is at most a few hundred, so the casts cannot overflow.
        self.selected = (self.selected as isize + delta).rem_euclid(n as isize) as usize;
        self.moved = true;
        self.keep_visible();
    }

    /// Moves the selection by `delta` pages of 10 items (`1` is page down),
    /// stopping at the ends.
    pub fn page(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let last = self.items.len() - 1;
        let target = self.selected as isize + delta.saturating_mul(PAGE);
        self.selected = target.clamp(0, last as isize) as usize;
        self.moved = true;
        self.keep_visible();
    }

    /// Selects item `idx` (a click on its row), as moving to it with the
    /// keys would; nothing past the end.
    pub fn select(&mut self, idx: usize) {
        if idx < self.items.len() {
            self.selected = idx;
            self.moved = true;
            self.keep_visible();
        }
    }

    /// Moves the selection by `delta` items, stopping at the ends (the
    /// wheel).
    pub fn step(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let last = self.items.len() - 1;
        // At most a few hundred items, so the casts cannot overflow.
        let target = (self.selected as isize).saturating_add(delta);
        self.select(target.clamp(0, last as isize) as usize);
    }

    /// The first item a list `rows` rows tall shows: the window of
    /// [`CompletionState::scroll`] (meant for [`VISIBLE_ROWS`]), slid just
    /// enough to keep the selected item in a shorter one. The popup draws
    /// these rows and the mouse finds its items on them.
    pub fn window_top(&self, rows: usize) -> usize {
        if self.selected < self.scroll {
            self.selected
        } else if rows > 0 && self.selected >= self.scroll + rows {
            self.selected + 1 - rows
        } else {
            self.scroll
        }
    }

    /// The selected item, if there are any.
    pub fn selected_item(&self) -> Option<&Item> {
        self.items.get(self.selected)
    }

    /// Makes the next [`CompletionState::replace_items`] keep the selected
    /// item, as if the user had moved to it: for items that join a list
    /// already on the screen, whose first item `Enter` was about to accept.
    pub fn hold_selection(&mut self) {
        self.moved = self.selected_item().is_some();
    }

    /// Replaces the items. When the user moved the selection
    /// ([`CompletionState::moved`]), the item with the same label, kind and
    /// detail stays selected if it is still there, else the one with the
    /// same label, else the first; otherwise the first (the best) is
    /// selected. The scroll is kept, moved only as needed.
    pub fn replace_items(&mut self, items: Vec<Item>, status: MetaStatus) {
        let selected = self
            .selected_item()
            .filter(|_| self.moved)
            .and_then(|old| {
                items
                    .iter()
                    .position(|i| {
                        i.label == old.label && i.kind == old.kind && i.detail == old.detail
                    })
                    .or_else(|| items.iter().position(|i| i.label == old.label))
            })
            .unwrap_or(0);
        self.items = items;
        self.status = status;
        self.selected = selected;
        // The window may now be past the end of a shorter list.
        self.scroll = self
            .scroll
            .min(self.items.len().saturating_sub(VISIBLE_ROWS));
        self.keep_visible();
    }

    fn keep_visible(&mut self) {
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + VISIBLE_ROWS {
            self.scroll = self.selected + 1 - VISIBLE_ROWS;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::complete::{Insertion, Item, ItemKind, MetaStatus};

    fn item(label: &str) -> Item {
        Item {
            label: label.into(),
            kind: ItemKind::Column,
            detail: String::new(),
            insertion: Insertion::Text {
                text: label.into(),
                cursor: label.chars().count(),
            },
            positions: Vec::new(),
            qualifier: None,
            qualifier_written: false,
            written: None,
        }
    }

    fn state(n: usize) -> CompletionState {
        let mut s = CompletionState::default();
        s.replace_items(
            (0..n).map(|i| item(&format!("c{i}"))).collect(),
            MetaStatus::Ready,
        );
        s
    }

    #[test]
    fn move_wraps_and_page_clamps() {
        let mut s = state(25);
        s.move_by(-1);
        assert_eq!(s.selected, 24);
        assert_eq!(s.scroll, 15);
        s.move_by(1);
        assert_eq!((s.selected, s.scroll), (0, 0));
        s.move_by(9);
        assert_eq!((s.selected, s.scroll), (9, 0));
        s.move_by(1);
        assert_eq!((s.selected, s.scroll), (10, 1));
        s.page(1);
        assert_eq!(s.selected, 20);
        s.page(1);
        assert_eq!(s.selected, 24, "page down stops at the last item");
        s.page(-1);
        s.page(-1);
        s.page(-1);
        assert_eq!((s.selected, s.scroll), (0, 0), "page up stops at the first");
        assert_eq!(s.selected_item().map(|i| i.label.as_str()), Some("c0"));
        let mut empty = state(0);
        empty.move_by(1);
        empty.page(-1);
        assert_eq!((empty.selected, empty.scroll), (0, 0));
        assert!(empty.selected_item().is_none());
    }

    #[test]
    fn a_held_selection_stays_in_sight() {
        let mut s = state(3);
        s.hold_selection();
        // Twenty better items join it.
        let items = (0..20).map(|i| item(&format!("f{i}")));
        let items = items.chain((0..3).map(|i| item(&format!("c{i}"))));
        s.replace_items(items.collect(), MetaStatus::Ready);
        assert_eq!(s.selected_item().map(|i| i.label.as_str()), Some("c0"));
        assert_eq!((s.selected, s.scroll), (20, 11));
        // Nothing to hold in an empty list: the best one is selected.
        let mut empty = state(0);
        empty.hold_selection();
        empty.replace_items(vec![item("b"), item("c")], MetaStatus::Ready);
        assert_eq!((empty.selected, empty.moved), (0, false));
    }

    #[test]
    fn replace_items_keeps_a_moved_selection() {
        let mut s = state(25);
        s.move_by(15);
        assert_eq!(s.selected_item().unwrap().label, "c15");
        let items = vec![item("x"), item("c15"), item("y")];
        s.replace_items(items, MetaStatus::Loading);
        assert_eq!(s.selected, 1);
        assert_eq!(s.scroll, 0);
        assert_eq!(s.status, MetaStatus::Loading);
        s.replace_items(vec![item("p"), item("q")], MetaStatus::Ready);
        assert_eq!(s.selected, 0, "falls back to the first");
    }

    fn full(label: &str, kind: ItemKind, detail: &str) -> Item {
        Item {
            kind,
            detail: detail.into(),
            ..item(label)
        }
    }

    #[test]
    fn replace_items_selects_first_unless_moved() {
        let mut s = CompletionState::default();
        s.replace_items(vec![item("b"), item("c")], MetaStatus::Loading);
        assert!(!s.moved);
        // Better items arrive: the selection was never moved, so the new
        // first item is selected, not the old label.
        s.replace_items(vec![item("a"), item("b"), item("c")], MetaStatus::Ready);
        assert_eq!(s.selected_item().unwrap().label, "a");
        // Once the user moved it, the label is kept.
        s.move_by(1);
        assert!(s.moved);
        s.replace_items(vec![item("z"), item("a"), item("b")], MetaStatus::Ready);
        assert_eq!(s.selected_item().unwrap().label, "b");
        // A page move counts too.
        let mut s = state(25);
        s.page(1);
        s.replace_items(
            (0..25).rev().map(|i| item(&format!("c{i}"))).collect(),
            MetaStatus::Ready,
        );
        assert_eq!(s.selected_item().unwrap().label, "c10");
    }

    #[test]
    fn select_step_and_window_top() {
        let mut s = CompletionState::default();
        s.replace_items(
            (0..25).map(|i| item(&format!("c{i}"))).collect(),
            MetaStatus::Ready,
        );
        s.select(14);
        assert_eq!((s.selected, s.scroll, s.moved), (14, 5, true));
        s.select(99);
        assert_eq!(s.selected, 14, "past the end: nothing");
        // The wheel stops at the ends.
        s.step(30);
        assert_eq!(s.selected, 24);
        s.step(-3);
        assert_eq!(s.selected, 21);
        s.step(-100);
        assert_eq!((s.selected, s.scroll), (0, 0));
        // A shorter list slides its window to keep the selection in it.
        s.select(9);
        assert_eq!(s.window_top(10), 0);
        assert_eq!(s.window_top(4), 6);
        s.scroll = 12;
        assert_eq!(s.window_top(4), 9);
    }

    #[test]
    fn replace_items_keeps_scroll() {
        let mut s = state(25);
        s.move_by(12);
        // Still in view, though not the minimal window.
        s.scroll = 5;
        let items: Vec<Item> = (0..25).map(|i| item(&format!("c{i}"))).collect();
        s.replace_items(items, MetaStatus::Ready);
        assert_eq!((s.selected, s.scroll), (12, 5), "scroll is not reset");
    }

    #[test]
    fn replace_items_matches_label_kind_detail_first() {
        let mut s = CompletionState::default();
        s.replace_items(
            vec![
                full("id", ItemKind::Column, "a"),
                full("id", ItemKind::Column, "b"),
                full("id", ItemKind::Column, "c"),
            ],
            MetaStatus::Ready,
        );
        s.move_by(2);
        s.replace_items(
            vec![
                full("id", ItemKind::Column, "a"),
                full("id", ItemKind::Column, "b"),
                full("id", ItemKind::Column, "c"),
            ],
            MetaStatus::Ready,
        );
        assert_eq!(s.selected, 2);
        // Falls back to the label when the detail is gone.
        s.replace_items(
            vec![
                full("x", ItemKind::Column, ""),
                full("id", ItemKind::Table, "z"),
            ],
            MetaStatus::Ready,
        );
        assert_eq!(s.selected, 1);
    }
}
