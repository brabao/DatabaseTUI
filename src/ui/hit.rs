//! The map of what is where on screen, rebuilt by every frame: widgets
//! register the rectangles the mouse can act on, back to front, and the app
//! asks which target lies under a pointer (see `app::mouse`).

use ratatui::layout::Rect;

use crate::app::layout::{BottomTab, Divider, Focus};
use crate::ui::button_bar::ButtonId;
use crate::ui::modal::FieldHit;

/// Which side of the tabs bar a hidden-tabs marker is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The `‹` marker: tabs hidden to the left.
    Prev,
    /// The `›` marker: tabs hidden to the right.
    Next,
}

/// What a registered rectangle stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A whole panel (the editor included).
    Panel(Focus),
    /// The editor's text area (below the tabs bar, find bar and command
    /// line excluded): where clicks and drags put the cursor.
    EditorText,
    /// The completion list over the editor's text (its border and
    /// footer included): it takes the clicks, which never reach the text
    /// under it.
    CompletionList,
    /// A row of the completion list: the item at this index.
    CompletionItem(usize),
    /// The editor tab at this index.
    EditorTab(usize),
    /// The `‹` / `›` marker of the tabs bar.
    TabsOverflow(Side),
    /// The title that shows this tab of the bottom dock.
    BottomTab(BottomTab),
    /// The result tab at this index (the strip over the grid).
    ResultTab(usize),
    /// A row of the Files or Databases tree (the panel says which), by its
    /// index among the rows of the whole tree.
    TreeRow(Focus, usize),
    /// The `▸` / `▾` marker of that row.
    TreeMarker(Focus, usize),
    /// A grid cell: `(row, column)` of the loaded result.
    GridCell(usize, usize),
    /// A column header of the grid.
    GridHeader(usize),
    /// An Output entry, by its index among the visible ones.
    OutputRow(usize),
    /// A node row of the plan tree, by its index among the visible rows.
    PlanRow(usize),
    /// The `▸` / `▾` marker of a plan row.
    PlanMarker(usize),
    /// A movable divider between panels.
    Divider(Divider),
    /// A row of the list of the open dialog, by its index in that list.
    ModalItem(usize),
    /// The area of the open dialog.
    Modal,
    /// A clickable button, with the panel whose border or footer carries it
    /// (`None` for the status bar and the dialogs).
    Button {
        /// What the button does.
        id: ButtonId,
        /// The panel it belongs to.
        panel: Option<Focus>,
    },
    /// A button of the open dialog, by its index among the dialog's buttons.
    ModalButton(usize),
    /// The close button of the open dialog.
    ModalClose,
    /// A field of the open dialog's form (focus it, pick an option).
    ModalField(FieldHit),
}

/// What the tooltip of an icon button says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tip {
    /// The button's glyph, as drawn.
    pub icon: String,
    /// The button's name.
    pub name: String,
    /// The key bound to its action, if any.
    pub key: Option<String>,
    /// One sentence on what it does.
    pub description: String,
    /// Whether the button can be clicked now.
    pub enabled: bool,
}

impl Tip {
    /// The tooltip's first line: the icon and the name, or the name alone
    /// when the button has no icon.
    pub fn head(&self) -> String {
        if self.icon.is_empty() {
            self.name.clone()
        } else {
            format!("{} {}", self.icon, self.name)
        }
    }
}

impl Target {
    /// Whether the target is drawn over the panels: what lies under it is
    /// hidden, its buttons' tooltips too.
    fn is_overlay(&self) -> bool {
        matches!(
            self,
            Target::CompletionList
                | Target::CompletionItem(_)
                | Target::Modal
                | Target::ModalItem(_)
                | Target::ModalButton(_)
                | Target::ModalClose
                | Target::ModalField(_)
        )
    }
}

/// The rectangles of the last frame with their targets.
#[derive(Debug, Clone, Default)]
pub struct HitMap {
    regions: Vec<(Rect, Target)>,
    /// Each tip with the number of regions registered before it: the
    /// regions after that lie in front of it.
    tips: Vec<(Rect, Tip, usize)>,
}

impl HitMap {
    /// Forgets every region (the start of a frame).
    pub fn clear(&mut self) {
        self.regions.clear();
        self.tips.clear();
    }

    /// Registers the tooltip of the button drawn in `rect` (disabled
    /// buttons too: their tip says why they do nothing). Later tips lie in
    /// front; empty rectangles are dropped.
    pub fn push_tip(&mut self, rect: Rect, tip: Tip) {
        if rect.width > 0 && rect.height > 0 {
            self.tips.push((rect, tip, self.regions.len()));
        }
    }

    /// The tip in front at `(x, y)`, with the rectangle it was drawn in;
    /// none when an overlay drawn after it (the completion list, a dialog)
    /// covers the point.
    pub fn tip_at(&self, x: u16, y: u16) -> Option<(Rect, &Tip)> {
        let (r, t, before) = self.tips.iter().rev().find(|(r, ..)| contains(*r, x, y))?;
        let covered = self.regions[*before..]
            .iter()
            .any(|(r, t)| t.is_overlay() && contains(*r, x, y));
        (!covered).then_some((*r, t))
    }

    /// Registers `rect` as `target`. What is registered later lies in front
    /// of what came before; empty rectangles are dropped.
    pub fn push(&mut self, rect: Rect, target: Target) {
        if rect.width > 0 && rect.height > 0 {
            self.regions.push((rect, target));
        }
    }

    /// The target in front at `(x, y)`: the last one registered whose
    /// rectangle contains the point.
    pub fn at(&self, x: u16, y: u16) -> Option<Target> {
        self.find(x, y, |_| true)
    }

    /// Like [`HitMap::at`], looking only at the targets `pred` accepts (the
    /// panel under the pointer, whatever lies in front of it).
    pub fn find(&self, x: u16, y: u16, pred: impl Fn(&Target) -> bool) -> Option<Target> {
        self.regions
            .iter()
            .rev()
            .find(|(r, t)| contains(*r, x, y) && pred(t))
            .map(|(_, t)| *t)
    }

    /// The rectangle registered for the last region of `target`.
    pub fn rect_of(&self, target: Target) -> Option<Rect> {
        self.regions
            .iter()
            .rev()
            .find(|(_, t)| *t == target)
            .map(|(r, _)| *r)
    }

    /// Whether any region is registered.
    pub fn is_empty(&self) -> bool {
        self.regions.is_empty() && self.tips.is_empty()
    }
}

/// Whether `r` contains the cell `(x, y)`.
fn contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && y >= r.y && x < r.right() && y < r.bottom()
}

/// The first row a list of `height` rows shows when it showed `top` and
/// the row `selected` must stay in view: `top` moves just enough, and
/// never past the point where the `len` rows leave blank lines at the
/// bottom (a list that shrank). Lists keep their own `top` so that clicking
/// a row does not make them jump.
pub fn follow(top: usize, selected: usize, height: usize, len: usize) -> usize {
    let top = top.min(len.saturating_sub(height));
    if height == 0 || selected < top {
        selected
    } else if selected >= top + height {
        selected + 1 - height
    } else {
        top
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn innermost_wins() {
        let mut map = HitMap::default();
        map.push(Rect::new(0, 0, 20, 10), Target::Panel(Focus::Files));
        map.push(Rect::new(2, 2, 5, 1), Target::TreeRow(Focus::Files, 3));
        assert_eq!(map.at(3, 2), Some(Target::TreeRow(Focus::Files, 3)));
        assert_eq!(map.at(8, 2), Some(Target::Panel(Focus::Files)));
        assert_eq!(map.at(3, 3), Some(Target::Panel(Focus::Files)));
        // Outside every rectangle, and on the far edges (exclusive).
        assert_eq!(map.at(20, 0), None);
        assert_eq!(map.at(0, 10), None);
        assert_eq!(map.at(40, 40), None);
        // `find` looks through what lies in front.
        assert_eq!(
            map.find(3, 2, |t| matches!(t, Target::Panel(_))),
            Some(Target::Panel(Focus::Files))
        );
        map.clear();
        assert_eq!(map.at(3, 2), None);
        assert!(map.is_empty());
    }

    fn a_tip(name: &str) -> Tip {
        Tip {
            icon: "⌕".into(),
            name: name.into(),
            key: None,
            description: String::new(),
            enabled: true,
        }
    }

    #[test]
    fn an_overlay_hides_the_tips_under_it() {
        let mut map = HitMap::default();
        let button = Rect::new(4, 1, 1, 1);
        map.push(button, Target::Panel(Focus::Editor));
        map.push_tip(button, a_tip("Find"));
        assert!(map.tip_at(4, 1).is_some());
        // The completion list drawn later, over the button.
        map.push(Rect::new(2, 0, 10, 5), Target::CompletionList);
        assert!(map.tip_at(4, 1).is_none());
        // A panel registered later is not an overlay.
        let mut map = HitMap::default();
        map.push_tip(button, a_tip("Find"));
        map.push(Rect::new(0, 0, 20, 10), Target::Panel(Focus::Bottom));
        assert!(map.tip_at(4, 1).is_some());
        // A tip drawn on the overlay itself shows.
        let mut map = HitMap::default();
        map.push(Rect::new(2, 0, 10, 5), Target::Modal);
        map.push_tip(button, a_tip("Close"));
        assert_eq!(
            map.tip_at(4, 1).map(|(_, t)| t.name.as_str()),
            Some("Close")
        );
    }

    #[test]
    fn follow_keeps_the_row_in_view_without_jumping() {
        assert_eq!(follow(0, 3, 10, 30), 0);
        assert_eq!(follow(0, 12, 10, 30), 3);
        assert_eq!(follow(5, 2, 10, 30), 2);
        // A row already in view does not move the list.
        assert_eq!(follow(5, 9, 10, 30), 5);
        assert_eq!(follow(0, 0, 0, 30), 0);
    }

    #[test]
    fn follow_clamps_after_the_list_shrinks() {
        // 25 rows, 10 visible, scrolled to 20: only 5 rows would show.
        assert_eq!(follow(20, 24, 10, 25), 15);
        assert_eq!(follow(20, 3, 10, 25), 3);
        // Fewer rows than the height: no scroll at all.
        assert_eq!(follow(7, 2, 10, 4), 0);
        assert_eq!(follow(3, 0, 10, 0), 0);
    }
}
