//! The tooltip of an icon button: a small box with the button's icon, name
//! and key on the first line and what it does below, drawn over everything
//! once the pointer rests on the button (see `App::pointer_moved`).
//!
//! ```text
//!  ▶ ■  ◇ ◆ ≡
//!     ┌──────────────────────────────┐
//!     │ ◇ Explain             Ctrl+E │
//!     │ Show the query plan          │
//!     └──────────────────────────────┘
//! ```

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Widget};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::ui::hit::Tip;
use crate::ui::Theme;

/// The widest a description line gets.
const WRAP: usize = 40;
/// The most lines a description takes.
const MAX_LINES: usize = 3;

/// The tooltip of one button.
pub struct Tooltip<'a> {
    /// What it says.
    pub tip: &'a Tip,
    /// The button's cells.
    pub anchor: Rect,
    /// Below the button (a top border) or above it (the status bar).
    pub below: bool,
    /// The colors.
    pub theme: &'a Theme,
}

/// Columns `s` takes.
fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// `text` in lines of at most [`WRAP`] columns, broken between words (a
/// longer word is cut), and at most [`MAX_LINES`] of them: the last one
/// ends in `…` when text is left over.
fn wrap(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let mut word = word.to_string();
        loop {
            let need = if cur.is_empty() { 0 } else { 1 } + width(&word);
            if width(&cur) + need <= WRAP {
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(&word);
                break;
            }
            if cur.is_empty() {
                // A word wider than a line: cut it.
                let mut head = String::new();
                let mut rest = word.chars();
                for c in rest.by_ref() {
                    if width(&head) + c.width().unwrap_or(0) > WRAP {
                        break;
                    }
                    head.push(c);
                }
                let tail: String = word.chars().skip(head.chars().count()).collect();
                lines.push(head);
                word = tail;
                if word.is_empty() {
                    break;
                }
                continue;
            }
            lines.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.len() > MAX_LINES {
        lines.truncate(MAX_LINES);
        let last = &mut lines[MAX_LINES - 1];
        while width(last) + 1 > WRAP {
            last.pop();
        }
        last.push('…');
    }
    lines
}

impl Tooltip<'_> {
    /// The header's columns: icon, name and, apart from them, the key.
    fn header_width(&self) -> usize {
        let key = self.tip.key.as_deref().map_or(0, |k| 2 + width(k));
        width(&self.tip.head()) + key
    }

    /// Where the box goes on `screen`: below (or above) the button, its
    /// left edge two columns before it, slid inside the screen, never over
    /// the button.
    pub fn area(&self, screen: Rect) -> Rect {
        let lines = wrap(&self.tip.description);
        let text = lines
            .iter()
            .map(|l| width(l))
            .chain(std::iter::once(self.header_width()))
            .max()
            .unwrap_or(0);
        let w = u16::try_from(text + 4)
            .unwrap_or(u16::MAX)
            .min(screen.width);
        let h = u16::try_from(lines.len() + 3)
            .unwrap_or(u16::MAX)
            .min(screen.height);
        let x = self
            .anchor
            .x
            .saturating_sub(2)
            .min(screen.right().saturating_sub(w))
            .max(screen.x);
        let fits_below = self.anchor.bottom() + h <= screen.bottom();
        let fits_above = self.anchor.y >= screen.y + h;
        let y = if (self.below && fits_below) || (!fits_above && fits_below) {
            self.anchor.bottom()
        } else if fits_above {
            self.anchor.y - h
        } else {
            // No room either way: as low as it goes.
            screen.bottom().saturating_sub(h)
        };
        Rect::new(x, y, w, h)
    }
}

/// Clears `area`, and the halves of the wide glyphs its edges cut: one
/// that starts left of the box would spill over its left border, and the
/// one whose first half the box covers leaves a stale second half right of
/// it.
fn clear_whole_glyphs(area: Rect, buf: &mut Buffer) {
    let inside = buf.area.intersection(area);
    let mut cut_right = Vec::new();
    for y in inside.y..inside.bottom() {
        if inside.x > buf.area.x {
            let cell = &mut buf[(inside.x - 1, y)];
            if width(cell.symbol()) > 1 {
                cell.set_symbol(" ");
            }
        }
        if inside.right() < buf.area.right() && width(buf[(inside.right() - 1, y)].symbol()) > 1 {
            cut_right.push(y);
        }
    }
    Clear.render(area, buf);
    for y in cut_right {
        buf[(inside.right(), y)].set_symbol(" ");
    }
}

impl Widget for Tooltip<'_> {
    fn render(self, screen: Rect, buf: &mut Buffer) {
        let area = self.area(screen);
        if area.width < 5 || area.height < 3 {
            return;
        }
        let t = self.theme;
        let bg = Style::default().bg(t.tooltip_bg);
        clear_whole_glyphs(area, buf);
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(bg.fg(t.accent))
            .style(bg)
            .render(area, buf);
        let x = area.x + 2;
        let room = usize::from(area.width - 4);
        let name_fg = if self.tip.enabled { t.text } else { t.dim };
        let head = self.tip.head();
        buf.set_stringn(
            x,
            area.y + 1,
            &head,
            room,
            bg.fg(name_fg).add_modifier(Modifier::BOLD),
        );
        if let Some(key) = &self.tip.key {
            let kw = u16::try_from(width(key)).unwrap_or(u16::MAX);
            let kx = (area.right() - 2).saturating_sub(kw).max(x);
            buf.set_stringn(kx, area.y + 1, key, room, bg.fg(t.dim));
        }
        for (i, line) in wrap(&self.tip.description).iter().enumerate() {
            let y = area.y + 2 + u16::try_from(i).unwrap_or(u16::MAX);
            if y + 1 >= area.bottom() {
                break;
            }
            buf.set_stringn(x, y, line, room, bg.fg(t.text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tip(desc: &str, key: Option<&str>) -> Tip {
        Tip {
            icon: "◇".into(),
            name: "Explain".into(),
            key: key.map(str::to_string),
            description: desc.into(),
            enabled: true,
        }
    }

    fn rows(buf: &Buffer, area: Rect) -> Vec<String> {
        (area.y..area.bottom())
            .map(|y| {
                (area.x..area.right())
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    const SCREEN: Rect = Rect::new(0, 0, 100, 30);

    #[test]
    fn area_below_starts_two_columns_before_the_icon() {
        let theme = Theme::default();
        let t = tip("Show the query plan", Some("Ctrl+E"));
        let tt = Tooltip {
            tip: &t,
            anchor: Rect::new(20, 5, 1, 1),
            below: true,
            theme: &theme,
        };
        let a = tt.area(SCREEN);
        assert_eq!((a.x, a.y), (18, 6));
        assert_eq!(a.height, 4);
    }

    #[test]
    fn area_above_for_the_status_bar() {
        let theme = Theme::default();
        let t = tip("Show the query plan", None);
        let tt = Tooltip {
            tip: &t,
            anchor: Rect::new(50, 29, 1, 1),
            below: false,
            theme: &theme,
        };
        let a = tt.area(SCREEN);
        assert_eq!(a.bottom(), 29);
        assert_eq!(a.x, 48);
    }

    #[test]
    fn tooltip_area_slides_inside_screen() {
        let theme = Theme::default();
        let t = tip("Show the query plan", Some("Ctrl+E"));
        // Below asked for, but there is no room: it goes above.
        let anchor = Rect::new(99, 29, 1, 1);
        let tt = Tooltip {
            tip: &t,
            anchor,
            below: true,
            theme: &theme,
        };
        let a = tt.area(SCREEN);
        assert!(a.right() <= SCREEN.right() && a.bottom() <= SCREEN.bottom());
        assert!(a.intersection(anchor).is_empty(), "{a:?} covers {anchor:?}");
        // At the left edge it does not go past column 0.
        let tt = Tooltip {
            tip: &t,
            anchor: Rect::new(0, 0, 1, 1),
            below: true,
            theme: &theme,
        };
        assert_eq!(tt.area(SCREEN).x, 0);
    }

    #[test]
    fn description_wraps_at_40_columns_max_3_lines() {
        let theme = Theme::default();
        let long = "word ".repeat(60);
        let t = tip(long.trim(), None);
        let tt = Tooltip {
            tip: &t,
            anchor: Rect::new(5, 0, 1, 1),
            below: true,
            theme: &theme,
        };
        let a = tt.area(SCREEN);
        // Borders, a space of padding on each side, 40 columns of text (the
        // cut last line: eight "word"s and the `…`).
        assert_eq!(a.width, 40 + 4);
        assert_eq!(a.height, 2 + 1 + 3);
        let mut buf = Buffer::empty(SCREEN);
        tt.render(SCREEN, &mut buf);
        let r = rows(&buf, a);
        assert!(r[4].trim_end_matches(['│', ' ']).ends_with('…'), "{r:?}");
    }

    #[test]
    fn key_right_aligned_and_absent_key_leaves_no_gap() {
        let theme = Theme::default();
        let t = tip("Show the query plan", Some("Ctrl+E"));
        let tt = Tooltip {
            tip: &t,
            anchor: Rect::new(5, 0, 1, 1),
            below: true,
            theme: &theme,
        };
        let a = tt.area(SCREEN);
        let mut buf = Buffer::empty(SCREEN);
        tt.render(SCREEN, &mut buf);
        let r = rows(&buf, a);
        assert!(r[1].starts_with("│ ◇ Explain"), "{r:?}");
        assert!(r[1].ends_with("Ctrl+E │"), "{r:?}");
        assert!(r[2].starts_with("│ Show the query plan"), "{r:?}");
        // Without a key the box is as wide as its widest line.
        let t = tip("Plan", None);
        let tt = Tooltip {
            tip: &t,
            anchor: Rect::new(5, 0, 1, 1),
            below: true,
            theme: &theme,
        };
        assert_eq!(
            tt.area(SCREEN).width,
            "◇ Explain".chars().count() as u16 + 4
        );
    }

    #[test]
    fn name_without_an_icon_starts_at_the_padding() {
        let theme = Theme::default();
        let mut t = tip("Plan", None);
        t.icon = String::new();
        let tt = Tooltip {
            tip: &t,
            anchor: Rect::new(5, 0, 1, 1),
            below: true,
            theme: &theme,
        };
        let a = tt.area(SCREEN);
        let mut buf = Buffer::empty(SCREEN);
        tt.render(SCREEN, &mut buf);
        let r = rows(&buf, a);
        assert!(r[1].starts_with("│ Explain"), "{r:?}");
        assert_eq!(a.width, "Explain".chars().count() as u16 + 4);
    }

    #[test]
    fn edges_on_half_an_emoji_keep_their_border() {
        let theme = Theme::default();
        let t = tip("A longer plan line", None);
        // Anchored so both edges land on an emoji's second half.
        let tt = Tooltip {
            tip: &t,
            anchor: Rect::new(7, 0, 1, 1),
            below: true,
            theme: &theme,
        };
        let a = tt.area(SCREEN);
        assert_eq!((a.x % 2, a.right() % 2), (1, 1));
        let mut buf = Buffer::empty(SCREEN);
        for y in 0..SCREEN.height {
            buf.set_string(0, y, "🐘".repeat(50), Style::default());
        }
        tt.render(SCREEN, &mut buf);
        for y in a.y..a.bottom() {
            // No glyph left of the box spills two columns into its border.
            let left = buf[(a.x - 1, y)].symbol();
            assert!(width(left) <= 1, "row {y}: {left:?}");
            // Right of the box, the emoji's cut half is drawn blank.
            let right = buf[(a.right(), y)].symbol();
            assert_eq!(right, " ", "row {y}");
        }
    }

    #[test]
    fn disabled_name_is_dim() {
        let theme = Theme::default();
        let mut t = tip("Plan", None);
        t.enabled = false;
        let tt = Tooltip {
            tip: &t,
            anchor: Rect::new(5, 0, 1, 1),
            below: true,
            theme: &theme,
        };
        let a = tt.area(SCREEN);
        let mut buf = Buffer::empty(SCREEN);
        tt.render(SCREEN, &mut buf);
        assert_eq!(buf[(a.x + 4, a.y + 1)].fg, theme.dim);
        assert_eq!(buf[(a.x + 4, a.y + 1)].bg, theme.tooltip_bg);
    }
}
