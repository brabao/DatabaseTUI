//! A row of icon buttons on a panel's top border or the status bar:
//! `⧉ ⎘  ⌕  ⤓`. One space separates the icons of a group, two separate the
//! groups. Each button registers a click target (when enabled) and a tip
//! (always) in the [`HitMap`]; the name, key and description show in the
//! tooltip on hover.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::app::layout::Focus;
use crate::ui::button_bar::{ButtonId, Tone};
use crate::ui::hit::{HitMap, Target, Tip};
use crate::ui::icons::{glyph, Icon, IconSet};
use crate::ui::Theme;

/// One icon button of a bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconButton {
    /// What it does.
    pub id: ButtonId,
    /// Its icon.
    pub icon: Icon,
    /// Its name (the tooltip's title).
    pub label: String,
    /// The key bound to its action.
    pub key: Option<String>,
    /// One sentence on what it does (the tooltip's body).
    pub description: String,
    /// Buttons of one group sit one space apart; groups sit two apart.
    pub group: u8,
    /// Whether it can be clicked.
    pub enabled: bool,
    /// Whether it shows a state that is on.
    pub active: bool,
    /// Its color.
    pub tone: Tone,
    /// How long it survives a narrow bar: higher goes first.
    pub priority: u8,
}

impl IconButton {
    /// The icon drawn: an active Output filter shows the filled funnel.
    fn shown_icon(&self) -> Icon {
        if self.active && self.icon == Icon::OutputFilter {
            Icon::OutputFilterOn
        } else {
            self.icon
        }
    }

    /// The glyph drawn in `set` (`?` for an icon the set lacks, which the
    /// icons table's tests rule out for buttons).
    pub fn glyph(&self, set: IconSet) -> &'static str {
        glyph(set, self.shown_icon()).unwrap_or("?")
    }

    /// Columns taken in `set`: the glyph, and the space a Nerd glyph needs
    /// after it (they are drawn one column wide but often spill into the
    /// next).
    fn width(&self, set: IconSet) -> u16 {
        let w = UnicodeWidthStr::width(self.glyph(set)) + usize::from(set == IconSet::Nerd);
        u16::try_from(w).unwrap_or(u16::MAX)
    }

    /// What its tooltip says.
    pub fn tip(&self, set: IconSet) -> Tip {
        Tip {
            icon: self.glyph(set).to_string(),
            name: self.label.clone(),
            key: self.key.clone(),
            description: self.description.clone(),
            enabled: self.enabled,
        }
    }
}

/// The gap before `next` when it follows `prev`.
fn gap(prev: &IconButton, next: &IconButton) -> u16 {
    if prev.group == next.group {
        1
    } else {
        2
    }
}

/// Columns the buttons `shown` (indices, in order) take, gaps included.
fn total(buttons: &[IconButton], shown: &[usize], set: IconSet) -> u32 {
    shown
        .iter()
        .enumerate()
        .map(|(pos, &i)| {
            let g = if pos == 0 {
                0
            } else {
                gap(&buttons[shown[pos - 1]], &buttons[i])
            };
            u32::from(g) + u32::from(buttons[i].width(set))
        })
        .sum()
}

/// The buttons (indices, in order) that fit in `max` columns: while they do
/// not, the one with the highest `priority` goes, the rightmost on a tie.
pub fn fit(buttons: &[IconButton], max: u16, set: IconSet) -> Vec<usize> {
    let mut shown: Vec<usize> = (0..buttons.len()).collect();
    while !shown.is_empty() && total(buttons, &shown, set) > u32::from(max) {
        let worst = shown
            .iter()
            .enumerate()
            .max_by_key(|(pos, &i)| (buttons[i].priority, *pos))
            .map(|(pos, _)| pos);
        if let Some(pos) = worst {
            shown.remove(pos);
        }
    }
    shown
}

/// The columns every button takes: what a bar needs to show them all.
pub fn width(buttons: &[IconButton], set: IconSet) -> u16 {
    let all: Vec<usize> = (0..buttons.len()).collect();
    u16::try_from(total(buttons, &all, set)).unwrap_or(u16::MAX)
}

/// A bar of icon buttons.
pub struct IconBar<'a> {
    /// The buttons, in order.
    pub buttons: &'a [IconButton],
    /// The colors.
    pub theme: &'a Theme,
    /// The panel the bar belongs to, for the click targets.
    pub panel: Option<Focus>,
    /// The glyphs.
    pub set: IconSet,
    /// The button under the pointer, drawn inverted.
    pub hovered: Option<ButtonId>,
}

impl IconBar<'_> {
    /// Draws at `(x, y)` in at most `max` cells; returns the cells used.
    pub fn draw(
        &self,
        buf: &mut Buffer,
        x: u16,
        y: u16,
        max: u16,
        hits: Option<&mut HitMap>,
    ) -> u16 {
        let rects = self.rects(x, y, max);
        let used = rects.last().map_or(0, |(_, r)| r.right() - x);
        // The gaps and a Nerd glyph's space are blank, whatever lay there.
        buf.set_string(x, y, " ".repeat(usize::from(used)), Style::default());
        let mut hits = hits;
        for (i, rect) in &rects {
            let b = &self.buttons[*i];
            buf.set_stringn(
                rect.x,
                rect.y,
                b.glyph(self.set),
                usize::from(rect.width),
                self.style(b),
            );
            if let Some(h) = hits.as_deref_mut() {
                if b.enabled {
                    h.push(
                        *rect,
                        Target::Button {
                            id: b.id,
                            panel: self.panel,
                        },
                    );
                }
                h.push_tip(*rect, b.tip(self.set));
            }
        }
        used
    }

    /// The rectangles `draw` gives each shown button (index into
    /// `buttons`): the glyph's cells, and a Nerd glyph's space.
    pub fn rects(&self, x: u16, y: u16, max: u16) -> Vec<(usize, Rect)> {
        let shown = fit(self.buttons, max, self.set);
        let mut at = x;
        let mut prev: Option<usize> = None;
        shown
            .iter()
            .map(|&i| {
                if let Some(p) = prev {
                    at = at.saturating_add(gap(&self.buttons[p], &self.buttons[i]));
                }
                let w = self.buttons[i].width(self.set);
                let r = Rect::new(at, y, w, 1);
                at = at.saturating_add(w);
                prev = Some(i);
                (i, r)
            })
            .collect()
    }

    /// Enabled icons are in the accent color (spec §6.1); dangerous ones
    /// in red, the agent's Commit and Rollback in green and yellow. An
    /// active one is bold over a subtle background, unless its glyph says
    /// it (the filled filter).
    fn style(&self, b: &IconButton) -> Style {
        if self.hovered == Some(b.id) && b.enabled {
            return Style::default()
                .fg(self.theme.on_accent)
                .bg(self.theme.accent);
        }
        if !b.enabled || (b.tone == Tone::Toggle && !b.active) {
            return Style::default().fg(self.theme.dim);
        }
        if b.tone == Tone::Toggle {
            return Style::default()
                .fg(self.theme.accent)
                .add_modifier(Modifier::BOLD);
        }
        let style = Style::default().fg(match b.tone {
            Tone::Danger => self.theme.error,
            Tone::Ok => self.theme.ok,
            Tone::Warning => self.theme.warning,
            Tone::Toggle => self.theme.accent,
            Tone::Normal => self.theme.accent,
        });
        if !b.active {
            return style;
        }
        let style = style.add_modifier(Modifier::BOLD);
        if b.shown_icon() == b.icon {
            style.bg(self.theme.cursor_line_bg)
        } else {
            style
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::keys::Action;

    fn btn(action: Action, icon: Icon, group: u8, priority: u8) -> IconButton {
        IconButton {
            id: ButtonId::Action(action),
            icon,
            label: format!("{icon:?}"),
            key: Some("F1".to_string()),
            description: "does it".to_string(),
            group,
            enabled: true,
            active: false,
            tone: Tone::Normal,
            priority,
        }
    }

    fn result_bar() -> Vec<IconButton> {
        vec![
            btn(Action::Quit, Icon::Copy, 1, 1),
            btn(Action::Run, Icon::CopyAs, 1, 2),
            btn(Action::Cancel, Icon::Search, 2, 1),
            btn(Action::Format, Icon::Export, 4, 3),
        ]
    }

    fn row(buf: &Buffer) -> String {
        (0..buf.area.width)
            .map(|x| buf[(x, 0)].symbol().to_string())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    fn draw(
        b: &[IconButton],
        set: IconSet,
        hovered: Option<ButtonId>,
        max: u16,
    ) -> (Buffer, HitMap, u16) {
        let theme = Theme::default();
        let bar = IconBar {
            buttons: b,
            theme: &theme,
            panel: None,
            set,
            hovered,
        };
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 1));
        let mut hits = HitMap::default();
        let used = bar.draw(&mut buf, 0, 0, max, Some(&mut hits));
        (buf, hits, used)
    }

    #[test]
    fn draws_icons_only_one_space_in_group_two_between() {
        let (buf, _, used) = draw(&result_bar(), IconSet::Emoji, None, 40);
        assert_eq!(row(&buf), "⧉ ⎘  ⌕  ⤓");
        assert_eq!(used, 9);
    }

    #[test]
    fn disabled_is_dim_without_target_but_with_tip() {
        let mut b = result_bar();
        b[0].enabled = false;
        let (buf, hits, _) = draw(&b, IconSet::Emoji, None, 40);
        assert_eq!(buf[(0, 0)].fg, Theme::default().dim);
        assert!(!matches!(hits.at(0, 0), Some(Target::Button { .. })));
        let (_, tip) = hits.tip_at(0, 0).expect("a tip");
        assert!(!tip.enabled);
        assert_eq!(tip.name, "Copy");
        assert_eq!(tip.description, "does it");
        // The enabled one keeps its target.
        assert!(matches!(hits.at(2, 0), Some(Target::Button { .. })));
    }

    #[test]
    fn hovered_is_inverted() {
        let b = result_bar();
        let theme = Theme::default();
        let (buf, _, _) = draw(&b, IconSet::Emoji, Some(b[2].id), 40);
        assert_eq!(buf[(5, 0)].symbol(), "⌕");
        assert_eq!(buf[(5, 0)].bg, theme.accent);
        assert_eq!(buf[(5, 0)].fg, theme.on_accent);
        assert_ne!(buf[(0, 0)].bg, theme.accent);
    }

    #[test]
    fn active_filter_uses_the_full_glyph() {
        let mut f = btn(Action::Quit, Icon::OutputFilter, 1, 1);
        let (buf, _, _) = draw(std::slice::from_ref(&f), IconSet::Emoji, None, 40);
        assert_eq!(row(&buf), "▽");
        f.active = true;
        let (buf, _, _) = draw(&[f], IconSet::Emoji, None, 40);
        assert_eq!(row(&buf), "▼");
    }

    #[test]
    fn narrow_bar_drops_highest_priority_number_first() {
        // "⧉ ⎘  ⌕  ⤓" is 9 wide: at 8 the Export (priority 3) goes, and the
        // bar ends on "⌕" with no gap after it.
        let (buf, _, used) = draw(&result_bar(), IconSet::Emoji, None, 8);
        assert_eq!(row(&buf), "⧉ ⎘  ⌕");
        assert_eq!(used, 6);
        // Then CopyAs (priority 2).
        let (buf, _, _) = draw(&result_bar(), IconSet::Emoji, None, 5);
        assert_eq!(row(&buf), "⧉  ⌕");
        // Rightmost on a tie: Search before Copy.
        let (buf, _, _) = draw(&result_bar(), IconSet::Emoji, None, 3);
        assert_eq!(row(&buf), "⧉");
        let (buf, _, used) = draw(&result_bar(), IconSet::Emoji, None, 0);
        assert_eq!(row(&buf), "");
        assert_eq!(used, 0);
    }

    #[test]
    fn nerd_glyph_is_followed_by_a_space() {
        let (buf, hits, _) = draw(&result_bar(), IconSet::Nerd, None, 40);
        let mut x = 0;
        let mut glyphs = 0;
        while x < 40 {
            let s = buf[(x, 0)].symbol();
            if s != " " {
                glyphs += 1;
                assert_eq!(buf[(x + 1, 0)].symbol(), " ", "after the glyph at {x}");
                // The click target covers the glyph and its space.
                assert_eq!(hits.tip_at(x + 1, 0).map(|(r, _)| r.x), Some(x));
                x += 2;
            } else {
                x += 1;
            }
        }
        assert_eq!(glyphs, 4);
    }
}
