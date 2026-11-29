//! Bottom status line: key hint on the left, colored message on the right.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::widgets::Widget;
use unicode_width::UnicodeWidthStr;

use crate::result::fit;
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
    /// Right-aligned message with its level; takes priority over the hint.
    pub message: Option<(&'a str, MessageLevel)>,
    /// Colors.
    pub theme: &'a Theme,
}

impl Widget for StatusBar<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let w = area.width as usize;
        buf.set_string(
            area.x,
            area.y,
            " ".repeat(w),
            Style::default().fg(self.theme.dim),
        );
        let msg_w = self
            .message
            .map_or(0, |(m, _)| (m.width() + 1).min(w.saturating_sub(1)));
        let hint_w = w.saturating_sub(msg_w + 1);
        let hint = fit(self.hint, u16::try_from(hint_w).unwrap_or(u16::MAX));
        buf.set_string(
            area.x.saturating_add(1),
            area.y,
            hint.trim_end(),
            Style::default().fg(self.theme.dim),
        );
        if let Some((m, level)) = self.message {
            let color = match level {
                MessageLevel::Info => self.theme.ok,
                MessageLevel::Warning => self.theme.warning,
                MessageLevel::Error => self.theme.error,
            };
            let text = fit(m, u16::try_from(msg_w).unwrap_or(u16::MAX));
            let x = area.x + area.width - msg_w as u16;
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
            message: msg,
            theme: &theme,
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
