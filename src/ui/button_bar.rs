//! A row of clickable buttons drawn on a panel border, the status bar or a
//! dialog: `[▶ Run F5][■ Stop F9]`. The bar shrinks to the room it has
//! (the optional buttons go first, then the keys, then the labels, then the
//! least important buttons; see [`fit`]) and registers each enabled button in
//! the [`HitMap`].

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::app::keys::Action;
use crate::app::layout::{Focus, PanelKey};
use crate::ui::hit::{HitMap, Target};
use crate::ui::Theme;

/// A button of the find bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindButton {
    /// Previous match.
    Prev,
    /// Next match.
    Next,
    /// Toggle case sensitivity.
    Case,
    /// Toggle whole words.
    Word,
    /// Toggle regular expressions.
    Regex,
    /// Replace the current match.
    Replace,
    /// Replace every match.
    ReplaceAll,
    /// Close the find bar.
    Close,
}

/// What a button does when clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonId {
    /// Dispatch this action.
    Action(Action),
    /// Show this panel.
    ShowPanel(PanelKey),
    /// Close the editor tab at this index.
    CloseTabAt(usize),
    /// A find bar button.
    Find(FindButton),
}

/// How a button is colored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// The usual color.
    Normal,
    /// A destructive action.
    Danger,
    /// An action that confirms (the agent's Commit).
    Ok,
    /// An action that undoes (the agent's Rollback).
    Warning,
    /// A panel's show/hide toggle: lit (accent, bold) while the panel
    /// shows, dim while it is hidden.
    Toggle,
}

/// How much of each button is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Icon, label and key.
    Full,
    /// Icon and label.
    NoKey,
    /// The icon only (the label when there is no icon).
    Icon,
}

/// One button of a bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    /// What it does.
    pub id: ButtonId,
    /// Its text.
    pub label: String,
    /// A one- or two-column icon.
    pub icon: Option<&'static str>,
    /// The key bound to its action.
    pub key: Option<String>,
    /// Whether it can be clicked.
    pub enabled: bool,
    /// Whether it shows a state that is on.
    pub active: bool,
    /// Its color.
    pub tone: Tone,
    /// How long it survives a narrow bar: higher goes first.
    pub priority: u8,
}

impl Button {
    /// The text between the brackets at `level`.
    fn content(&self, level: Level) -> String {
        match level {
            Level::Icon => self.icon.map_or_else(|| self.label.clone(), str::to_string),
            Level::Full | Level::NoKey => {
                let mut s = String::new();
                if let Some(icon) = self.icon {
                    s.push_str(icon);
                    s.push(' ');
                }
                s.push_str(&self.label);
                if level == Level::Full {
                    if let Some(key) = &self.key {
                        s.push(' ');
                        s.push_str(key);
                    }
                }
                s
            }
        }
    }

    /// Columns taken at `level`, brackets included.
    fn width(&self, level: Level) -> u16 {
        let w = UnicodeWidthStr::width(self.content(level).as_str()) + 2;
        u16::try_from(w).unwrap_or(u16::MAX)
    }
}

/// The lowest `priority` of an optional button: one that goes before the
/// others shrink.
pub const OPTIONAL: u8 = 3;

/// Columns `shown` take at `level`.
fn total(buttons: &[Button], shown: &[usize], level: Level) -> u32 {
    shown
        .iter()
        .map(|&i| u32::from(buttons[i].width(level)))
        .sum()
}

/// The position in `shown` of the button to drop next among those
/// `droppable`: the highest `priority`, the rightmost on a tie.
fn worst(
    buttons: &[Button],
    shown: &[usize],
    droppable: impl Fn(&Button) -> bool,
) -> Option<usize> {
    shown
        .iter()
        .enumerate()
        .filter(|(_, &i)| droppable(&buttons[i]))
        .max_by_key(|(pos, &i)| (buttons[i].priority, *pos))
        .map(|(pos, _)| pos)
}

/// Picks the level and the buttons (indices, in order) that fit in `max`
/// columns. Each level in turn ([`Level::Full`], [`Level::NoKey`],
/// [`Level::Icon`]) is tried with every button, then without the optional
/// ones (priority [`OPTIONAL`] or more), one at a time (the highest
/// `priority` first, the rightmost on a tie); the first level where they
/// fit wins. When none does, the icons stay and buttons of any priority go,
/// in the same order.
pub fn fit(buttons: &[Button], max: u16) -> (Level, Vec<usize>) {
    let max = u32::from(max);
    let all: Vec<usize> = (0..buttons.len()).collect();
    for level in [Level::Full, Level::NoKey, Level::Icon] {
        let mut shown = all.clone();
        loop {
            if total(buttons, &shown, level) <= max {
                return (level, shown);
            }
            match worst(buttons, &shown, |b| b.priority >= OPTIONAL) {
                Some(pos) => {
                    shown.remove(pos);
                }
                None => break,
            }
        }
    }
    let mut shown = all;
    while total(buttons, &shown, Level::Icon) > max {
        match worst(buttons, &shown, |_| true) {
            Some(pos) => {
                shown.remove(pos);
            }
            None => break,
        }
    }
    (Level::Icon, shown)
}

/// The columns the buttons that are not optional take as icons: what a bar
/// keeps when something else takes the room first.
pub fn min_width(buttons: &[Button]) -> u16 {
    let shown: Vec<usize> = (0..buttons.len())
        .filter(|&i| buttons[i].priority < OPTIONAL)
        .collect();
    u16::try_from(total(buttons, &shown, Level::Icon)).unwrap_or(u16::MAX)
}

/// A bar of buttons.
pub struct ButtonBar<'a> {
    /// The buttons, in order.
    pub buttons: &'a [Button],
    /// The colors.
    pub theme: &'a Theme,
    /// The panel the bar belongs to, for the click targets.
    pub panel: Option<Focus>,
}

impl ButtonBar<'_> {
    /// Draws at `(x, y)` in at most `max` cells; returns the cells used.
    pub fn draw(
        &self,
        buf: &mut Buffer,
        x: u16,
        y: u16,
        max: u16,
        hits: Option<&mut HitMap>,
    ) -> u16 {
        let (level, shown) = fit(self.buttons, max);
        let rects = self.layout(level, &shown, x, y);
        let mut hits = hits;
        for (i, rect) in &rects {
            let b = &self.buttons[*i];
            let text = format!("[{}]", b.content(level));
            buf.set_stringn(rect.x, rect.y, text, usize::from(rect.width), self.style(b));
            if b.enabled {
                if let Some(h) = hits.as_deref_mut() {
                    h.push(
                        *rect,
                        Target::Button {
                            id: b.id,
                            panel: self.panel,
                        },
                    );
                }
            }
        }
        rects.last().map_or(0, |(_, r)| r.right() - x)
    }

    /// The rectangles `draw` would give each shown button (index into
    /// `buttons`).
    pub fn rects(&self, x: u16, y: u16, max: u16) -> Vec<(usize, Rect)> {
        let (level, shown) = fit(self.buttons, max);
        self.layout(level, &shown, x, y)
    }

    fn layout(&self, level: Level, shown: &[usize], x: u16, y: u16) -> Vec<(usize, Rect)> {
        let mut at = x;
        shown
            .iter()
            .map(|&i| {
                let w = self.buttons[i].width(level);
                let r = Rect::new(at, y, w, 1);
                at = at.saturating_add(w);
                (i, r)
            })
            .collect()
    }

    fn style(&self, b: &Button) -> Style {
        if !b.enabled {
            return Style::default().fg(self.theme.dim);
        }
        let style = Style::default().fg(match b.tone {
            Tone::Danger => self.theme.error,
            Tone::Ok => self.theme.ok,
            Tone::Warning => self.theme.warning,
            Tone::Toggle => self.theme.accent,
            Tone::Normal if b.active => self.theme.accent,
            Tone::Normal => self.theme.text,
        });
        if b.active {
            style.add_modifier(Modifier::BOLD)
        } else {
            style
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn btn(label: &str, icon: Option<&'static str>, key: Option<&str>, priority: u8) -> Button {
        Button {
            id: ButtonId::Action(Action::Quit),
            label: label.to_string(),
            icon,
            key: key.map(str::to_string),
            enabled: true,
            active: false,
            tone: Tone::Normal,
            priority,
        }
    }

    fn three() -> Vec<Button> {
        vec![
            btn("Run", Some("▶"), Some("F5"), 1),
            btn("Stop", Some("■"), Some("F9"), 1),
            btn("Format", None, None, 2),
        ]
    }

    fn row(buf: &Buffer, w: u16) -> String {
        (0..w)
            .map(|x| buf[(x, 0)].symbol().to_string())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    fn drawn(b: &[Button], max: u16) -> (String, u16) {
        let theme = Theme::default();
        let bar = ButtonBar {
            buttons: b,
            theme: &theme,
            panel: None,
        };
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 1));
        let used = bar.draw(&mut buf, 0, 0, max, None);
        (row(&buf, 80), used)
    }

    #[test]
    fn fits_full_when_there_is_room() {
        let b = three();
        assert_eq!(fit(&b, 60), (Level::Full, vec![0, 1, 2]));
        assert_eq!(
            drawn(&b, 60),
            ("[▶ Run F5][■ Stop F9][Format]".to_string(), 29)
        );
    }

    #[test]
    fn drops_the_key_first() {
        let b = three();
        let w = "[▶ Run][■ Stop][Format]".width() as u16;
        assert_eq!(fit(&b, w), (Level::NoKey, vec![0, 1, 2]));
        assert_eq!(fit(&b, w + 1).0, Level::NoKey);
        assert_eq!(fit(&b, w - 1).0, Level::Icon);
    }

    #[test]
    fn then_icons_only() {
        let b = three();
        let w = "[▶][■][Format]".width() as u16;
        assert_eq!(fit(&b, w), (Level::Icon, vec![0, 1, 2]));
        assert_eq!(drawn(&b, w).0, "[▶][■][Format]");
    }

    #[test]
    fn then_drops_lowest_priority_last_first() {
        let b = three();
        assert_eq!(fit(&b, 6), (Level::Icon, vec![0, 1]));
        assert_eq!(drawn(&b, 6), ("[▶][■]".to_string(), 6));
    }

    /// The editor's shape: two important buttons with icons, one plain,
    /// then optional ones.
    fn editor_like() -> Vec<Button> {
        vec![
            btn("Run", Some("▶"), Some("F5"), 1),
            btn("Stop", Some("■"), Some("F9"), 1),
            btn("Format", None, None, 2),
            btn("Save", None, Some("^S"), 3),
            btn("Find", Some("⌕"), Some("^F"), 4),
            btn("Replace", None, Some("^H"), 4),
        ]
    }

    #[test]
    fn optional_buttons_go_before_the_keys() {
        let b = editor_like();
        // Everything at full length.
        let all = "[▶ Run F5][■ Stop F9][Format][Save ^S][⌕ Find ^F][Replace ^H]";
        assert_eq!(
            fit(&b, all.width() as u16),
            (Level::Full, vec![0, 1, 2, 3, 4, 5])
        );
        // One column short: Replace (priority 4, rightmost) goes, the keys stay.
        let w = all.width() as u16 - 1;
        assert_eq!(fit(&b, w), (Level::Full, vec![0, 1, 2, 3, 4]));
        // Then Find, then Save.
        let w = "[▶ Run F5][■ Stop F9][Format][Save ^S]".width() as u16;
        assert_eq!(fit(&b, w), (Level::Full, vec![0, 1, 2, 3]));
        let w = "[▶ Run F5][■ Stop F9][Format]".width() as u16;
        assert_eq!(fit(&b, w), (Level::Full, vec![0, 1, 2]));
        assert_eq!(drawn(&b, w).0, "[▶ Run F5][■ Stop F9][Format]");
    }

    #[test]
    fn each_level_tries_every_button_first() {
        let b = editor_like();
        let nokey = "[▶ Run][■ Stop][Format]".width() as u16;
        assert_eq!(fit(&b, nokey), (Level::NoKey, vec![0, 1, 2]));
        // An optional button that is cheap as an icon comes back with icons.
        let b = vec![
            btn("Run", Some("▶"), Some("F5"), 1),
            btn("Find", Some("⌕"), Some("^F"), 4),
        ];
        assert_eq!(fit(&b, "[▶ Run F5]".width() as u16), (Level::Full, vec![0]));
        assert_eq!(fit(&b, "[▶ Run]".width() as u16), (Level::NoKey, vec![0]));
        assert_eq!(fit(&b, "[▶][⌕]".width() as u16), (Level::Icon, vec![0, 1]));
        assert_eq!(fit(&b, "[▶]".width() as u16), (Level::Icon, vec![0]));
    }

    #[test]
    fn then_buttons_of_any_priority_go() {
        let b = editor_like();
        assert_eq!(fit(&b, 6), (Level::Icon, vec![0, 1]));
        assert_eq!(fit(&b, 3), (Level::Icon, vec![0]));
    }

    #[test]
    fn min_width_counts_the_icons_of_the_kept_buttons() {
        let b = editor_like();
        assert_eq!(min_width(&b), "[▶][■][Format]".width() as u16);
        assert_eq!(min_width(&b[3..]), 0);
    }

    #[test]
    fn nothing_fits() {
        let b = three();
        assert!(fit(&b, 2).1.is_empty());
        assert_eq!(drawn(&b, 2), (String::new(), 0));
    }

    #[test]
    fn disabled_is_dim_and_not_registered() {
        let mut b = three();
        b[1].enabled = false;
        let theme = Theme::default();
        let bar = ButtonBar {
            buttons: &b,
            theme: &theme,
            panel: Some(Focus::Editor),
        };
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 1));
        let mut hits = HitMap::default();
        bar.draw(&mut buf, 0, 0, 60, Some(&mut hits));
        let rects = bar.rects(0, 0, 60);
        assert_eq!(buf[(rects[1].1.x, 0)].fg, theme.dim);
        assert_eq!(buf[(rects[0].1.x, 0)].fg, theme.text);
        assert_eq!(hits.at(rects[1].1.x, 0), None);
        assert_eq!(
            hits.at(rects[0].1.x, 0),
            Some(Target::Button {
                id: b[0].id,
                panel: Some(Focus::Editor)
            })
        );
    }

    #[test]
    fn active_uses_accent() {
        let mut b = three();
        b[0].active = true;
        let theme = Theme::default();
        let bar = ButtonBar {
            buttons: &b,
            theme: &theme,
            panel: None,
        };
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 1));
        bar.draw(&mut buf, 0, 0, 60, None);
        assert_eq!(buf[(1, 0)].fg, theme.accent);
        assert!(buf[(1, 0)].modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn danger_uses_error() {
        let mut b = three();
        b[2].tone = Tone::Danger;
        let theme = Theme::default();
        let bar = ButtonBar {
            buttons: &b,
            theme: &theme,
            panel: None,
        };
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 1));
        bar.draw(&mut buf, 0, 0, 60, None);
        let r = bar.rects(0, 0, 60)[2].1;
        assert_eq!(buf[(r.x + 1, 0)].fg, theme.error);
    }

    #[test]
    fn rects_match_draw() {
        let b = three();
        let theme = Theme::default();
        let bar = ButtonBar {
            buttons: &b,
            theme: &theme,
            panel: None,
        };
        let mut buf = Buffer::empty(Rect::new(0, 0, 80, 1));
        let mut hits = HitMap::default();
        let used = bar.draw(&mut buf, 3, 0, 60, Some(&mut hits));
        let rects = bar.rects(3, 0, 60);
        assert_eq!(rects.len(), 3);
        for (_, r) in &rects {
            assert!(hits.at(r.x, 0).is_some() && hits.at(r.right() - 1, 0).is_some());
            assert_eq!(buf[(r.x, 0)].symbol(), "[");
            assert_eq!(buf[(r.right() - 1, 0)].symbol(), "]");
        }
        assert_eq!(rects.last().map(|(_, r)| r.right() - 3), Some(used));
        assert_eq!(rects[0].1.x, 3);
        assert_eq!(rects[1].1.x, rects[0].1.right());
    }
}
