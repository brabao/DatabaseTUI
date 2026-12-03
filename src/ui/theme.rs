//! Color theme with a btop-like dark palette on the 256-color range.

use ratatui::style::Color;

/// Semantic colors used across the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// Accent color (titles, active items).
    pub accent: Color,
    /// Text drawn on the accent color (the vim mode label).
    pub on_accent: Color,
    /// Border of an unfocused panel.
    pub border: Color,
    /// Border of the focused panel.
    pub border_focused: Color,
    /// Default foreground.
    pub text: Color,
    /// De-emphasized foreground (gutter, hints).
    pub dim: Color,
    /// SQL keywords.
    pub keyword: Color,
    /// SQL string literals.
    pub string: Color,
    /// SQL numeric literals.
    pub number: Color,
    /// SQL comments.
    pub comment: Color,
    /// SQL identifiers.
    pub identifier: Color,
    /// `NULL` cells in result grids.
    pub null: Color,
    /// Background of selected text.
    pub selection_bg: Color,
    /// Background of the cursor line.
    pub cursor_line_bg: Color,
    /// Background of find matches.
    pub search_bg: Color,
    /// Background of the current find match.
    pub search_current_bg: Color,
    /// Background of snippet placeholders.
    pub placeholder_bg: Color,
    /// Error messages.
    pub error: Color,
    /// Warnings.
    pub warning: Color,
    /// Success messages.
    pub ok: Color,
    /// Marker for production connections.
    pub production: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Theme {
            accent: Color::Indexed(73),
            on_accent: Color::Indexed(234),
            border: Color::Indexed(240),
            border_focused: Color::Indexed(73),
            text: Color::Indexed(252),
            dim: Color::Indexed(244),
            keyword: Color::Indexed(111),
            string: Color::Indexed(114),
            number: Color::Indexed(215),
            comment: Color::Indexed(243),
            identifier: Color::Indexed(153),
            null: Color::Indexed(168),
            selection_bg: Color::Indexed(24),
            cursor_line_bg: Color::Indexed(236),
            search_bg: Color::Indexed(58),
            search_current_bg: Color::Indexed(130),
            placeholder_bg: Color::Indexed(238),
            error: Color::Indexed(196),
            warning: Color::Indexed(214),
            ok: Color::Indexed(114),
            production: Color::Indexed(160),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_is_indexed_and_focus_uses_accent() {
        let t = Theme::default();
        assert_eq!(t.border_focused, t.accent);
        assert_ne!(t.border, t.border_focused);
        assert!(matches!(t.keyword, Color::Indexed(_)));
        assert!(matches!(t.cursor_line_bg, Color::Indexed(_)));
        assert_ne!(t.keyword, t.string);
        for bg in [t.search_bg, t.search_current_bg] {
            assert!(matches!(bg, Color::Indexed(_)));
            assert_ne!(bg, t.selection_bg);
            assert_ne!(bg, t.cursor_line_bg);
        }
        assert_ne!(t.search_bg, t.search_current_bg);
    }
}
