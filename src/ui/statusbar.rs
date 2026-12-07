//! Bottom status line: the vim mode (when active) and the key hint on the
//! left, a colored message on the right.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::Widget;
use unicode_width::UnicodeWidthStr;

use crate::result::fit;
use crate::ui::button_bar::{min_width, Button, ButtonBar};
use crate::ui::hit::HitMap;
use crate::ui::theme::Theme;

/// Severity of a status message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MessageLevel {
    /// Informational.
    Info,
    /// Something needs attention.
    Warning,
    /// An operation failed.
    Error,
}

/// The status bar widget.
pub struct StatusBar<'a> {
    /// Left-hand hint text.
    pub hint: &'a str,
    /// With the vim keymap: the translated mode label (drawn first, on the
    /// accent color) and the pending keys in vim notation (`2d`, `g`).
    pub mode: Option<(&'a str, &'a str)>,
    /// Right-aligned message with its level; takes priority over the hint.
    pub message: Option<(&'a str, MessageLevel)>,
    /// Colors.
    pub theme: &'a Theme,
    /// The clickable buttons: the left group (after the mode label) and the
    /// right group (at the end of the line); `None` draws none.
    pub buttons: Option<(&'a [Button], &'a [Button])>,
    /// Where the buttons register their click targets.
    pub hits: Option<&'a mut HitMap>,
}

/// Columns kept for the hint when buttons take room and there is no
/// message.
const MIN_TEXT: u16 = 20;

impl Widget for StatusBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let w = area.width as usize;
        let cols = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
        buf.set_string(
            area.x,
            area.y,
            " ".repeat(w),
            Style::default().fg(self.theme.dim),
        );
        // Columns taken on the left by the mode label and pending keys.
        let mut left = 0;
        if let Some((label, keys)) = self.mode {
            let raw = format!(" {label} ");
            let block = if raw.width() <= w {
                raw
            } else {
                fit(&raw, cols(w))
            };
            let block_w = block.width();
            buf.set_stringn(
                area.x,
                area.y,
                &block,
                block_w,
                Style::default()
                    .fg(self.theme.on_accent)
                    .bg(self.theme.accent)
                    .add_modifier(Modifier::BOLD),
            );
            left = block_w;
            if !keys.is_empty() && left + 1 < w {
                let k = fit(keys, cols(w - left - 1));
                let k = k.trim_end();
                buf.set_string(
                    area.x + cols(left + 1),
                    area.y,
                    k,
                    Style::default().fg(self.theme.text),
                );
                left += 1 + k.width();
            }
        }
        // The right group first (up to half the line), then the left one
        // (what is left, keeping room for the text). A message gets the
        // room it needs first: the groups shrink to what remains, but never
        // below the icons of their buttons that are not optional.
        let mut hits = self.hits;
        let mut right_used = 0;
        if let Some((l, r)) = self.buttons {
            let bar = |buttons| ButtonBar {
                buttons,
                theme: self.theme,
                panel: None,
            };
            let at = cols(left + 1);
            let msg_need = self.message.map_or(0, |(m, _)| cols(m.width() + 1));
            let half = area.width / 2;
            let right_room = if msg_need == 0 {
                half
            } else {
                area.width
                    .saturating_sub(at)
                    .saturating_sub(msg_need)
                    .saturating_sub(min_width(l) + 1)
                    .max(min_width(r))
                    .min(half)
            };
            let right = bar(r);
            let used = right
                .rects(0, area.y, right_room)
                .last()
                .map_or(0, |(_, rc)| rc.right());
            if used > 0 {
                right.draw(buf, area.right() - used, area.y, used, hits.as_deref_mut());
            }
            right_used = usize::from(used);
            let rest = area.width.saturating_sub(used).saturating_sub(at);
            let room = if msg_need == 0 {
                rest.saturating_sub(MIN_TEXT)
            } else {
                rest.saturating_sub(msg_need + 1)
                    .max(min_width(l))
                    .min(rest)
            };
            let drawn = bar(l).draw(buf, area.x + at, area.y, room, hits);
            if drawn > 0 {
                left += 1 + usize::from(drawn);
            }
        }
        let avail = w - right_used;
        let msg_w = self.message.map_or(0, |(m, _)| {
            (m.width() + 1).min(avail.saturating_sub(left + 1))
        });
        let hint_w = avail.saturating_sub(left + msg_w + 1);
        if hint_w > 0 {
            let hint = fit(self.hint, cols(hint_w));
            buf.set_string(
                area.x + cols(left + 1),
                area.y,
                hint.trim_end(),
                Style::default().fg(self.theme.dim),
            );
        }
        if let Some((m, level)) = self.message {
            let color = match level {
                MessageLevel::Info => self.theme.ok,
                MessageLevel::Warning => self.theme.warning,
                MessageLevel::Error => self.theme.error,
            };
            let text = fit(m, cols(msg_w));
            let x = area.x + cols(avail) - cols(msg_w);
            buf.set_string(x, area.y, text.trim_end(), Style::default().fg(color));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(hint: &str, msg: Option<(&str, MessageLevel)>, w: u16) -> Buffer {
        let theme = Theme::default();
        let area = Rect::new(0, 0, w, 1);
        let mut buf = Buffer::empty(area);
        StatusBar {
            hint,
            mode: None,
            message: msg,
            theme: &theme,
            buttons: None,
            hits: None,
        }
        .render(area, &mut buf);
        buf
    }

    fn line(buf: &Buffer) -> String {
        buf.content().iter().map(|c| c.symbol()).collect()
    }

    #[test]
    fn hint_left_message_right_colored() {
        let theme = Theme::default();
        let buf = render("hint", Some(("boom", MessageLevel::Error)), 30);
        let l = line(&buf);
        assert!(l.starts_with(" hint"));
        assert!(l.trim_end().ends_with("boom"));
        assert_eq!(buf[(26, 0)].fg, theme.error);
        let buf = render("h", Some(("w", MessageLevel::Warning)), 10);
        assert_eq!(buf[(8, 0)].fg, theme.warning);
    }

    #[test]
    fn mode_label_before_hint() {
        let theme = Theme::default();
        let area = Rect::new(0, 0, 60, 1);
        let mut buf = Buffer::empty(area);
        StatusBar {
            hint: "hint",
            mode: Some(("NORMAL", "2d")),
            message: Some(("boom", MessageLevel::Error)),
            theme: &theme,
            buttons: None,
            hits: None,
        }
        .render(area, &mut buf);
        let l = line(&buf);
        assert!(l.starts_with(" NORMAL "), "{l}");
        let (mode, keys, hint) = (l.find("NORMAL"), l.find("2d"), l.find("hint"));
        assert!(mode < keys && keys < hint, "{l}");
        assert!(l.trim_end().ends_with("boom"), "{l}");
        assert_eq!(buf[(1, 0)].bg, theme.accent);
        assert_ne!(buf[(10, 0)].bg, theme.accent);
        // Without pending keys the hint follows the label.
        let mut buf = Buffer::empty(area);
        StatusBar {
            hint: "hint",
            mode: Some(("INSERT", "")),
            message: None,
            theme: &theme,
            buttons: None,
            hits: None,
        }
        .render(area, &mut buf);
        assert!(line(&buf).starts_with(" INSERT  hint"), "{}", line(&buf));
        // A label wider than the bar is cut, never overflowing.
        let area = Rect::new(0, 0, 4, 1);
        let mut buf = Buffer::empty(area);
        StatusBar {
            hint: "hint",
            mode: Some(("VISUAL BLOCK", "2d")),
            message: None,
            theme: &theme,
            buttons: None,
            hits: None,
        }
        .render(area, &mut buf);
    }

    fn status_btn(label: &str, icon: &'static str, priority: u8) -> Button {
        use crate::app::keys::Action;
        use crate::ui::button_bar::{ButtonId, Tone};
        Button {
            id: ButtonId::Action(Action::Help),
            label: label.to_string(),
            icon: Some(icon),
            key: Some("F12".to_string()),
            enabled: true,
            active: false,
            tone: Tone::Normal,
            priority,
        }
    }

    fn with_buttons(msg: Option<&str>, w: u16) -> String {
        let theme = Theme::default();
        let left = [
            status_btn("Files", "F", 2),
            status_btn("Databases", "D", 2),
            status_btn("Extra", "E", 3),
        ];
        let right = [status_btn("Commands", "≡", 2), status_btn("Help", "?", 1)];
        let area = Rect::new(0, 0, w, 1);
        let mut buf = Buffer::empty(area);
        StatusBar {
            hint: "a hint",
            mode: None,
            message: msg.map(|m| (m, MessageLevel::Info)),
            theme: &theme,
            buttons: Some((&left, &right)),
            hits: None,
        }
        .render(area, &mut buf);
        line(&buf)
    }

    #[test]
    fn message_takes_the_room_before_the_buttons() {
        // Without a message: labels on the right, the hint in the middle.
        let l = with_buttons(None, 80);
        assert!(l.contains("[≡ Commands F12][? Help F12]"), "{l}");
        assert!(l.contains("a hint"), "{l}");
        // A short message changes nothing on the right.
        let l = with_buttons(Some("ok"), 80);
        assert!(l.contains("[≡ Commands F12][? Help F12]"), "{l}");
        assert!(l.contains("ok [≡"), "{l}");
        // A long one is shown whole; the groups shrink around it.
        let msg = "m".repeat(50);
        let l = with_buttons(Some(&msg), 80);
        assert!(l.contains(&format!("{msg} [≡ Commands][? Help]")), "{l}");
        assert!(l.starts_with(" [F][D] "), "{l}");
        let msg = "m".repeat(60);
        let l = with_buttons(Some(&msg), 80);
        assert!(l.contains(&format!("{msg} [≡][?]")), "{l}");
        // Longer still: the buttons that are not optional keep their icons
        // and the message is cut.
        let msg = "m".repeat(90);
        let l = with_buttons(Some(&msg), 80);
        assert!(l.starts_with(" [F][D] "), "{l}");
        assert!(!l.contains("[E]"), "{l}");
        assert!(l.trim_end().ends_with("[≡][?]"), "{l}");
        assert!(l.contains('…'), "{l}");
    }

    #[test]
    fn long_text_truncates_and_zero_area_is_safe() {
        let buf = render(
            &"x".repeat(100),
            Some(("a long message", MessageLevel::Info)),
            20,
        );
        assert!(line(&buf).contains('…'));
        let _ = render("h", None, 0);
        let _ = render("h", Some(("m", MessageLevel::Info)), 1);
    }
}
