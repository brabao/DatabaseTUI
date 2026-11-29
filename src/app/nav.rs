//! The panel-navigation layer shared by the Files, Databases, Result and
//! Output panels: keys become [`Nav`] moves, which each panel applies to its
//! own selection (`nav` on the panel's state).
//!
//! Both keymaps move with the arrows, `PgUp`/`PgDn`, `Home`/`End` and
//! `Ctrl+Home`/`Ctrl+End`; `Shift` extends the grid's selection. The vim
//! column of [`NAV_HELP`] (`h j k l`, `gg`, `G`, counts, ...) is not active
//! yet.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::i18n::Msg;

/// A movement inside a panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    /// One row up.
    Up,
    /// One row down.
    Down,
    /// Left: the previous column in the grid; in the trees, collapse the
    /// node or go to its parent.
    Left,
    /// Right: the next column in the grid; in the trees, expand the node or
    /// open the file.
    Right,
    /// One page up.
    PageUp,
    /// One page down.
    PageDown,
    /// Half a page up.
    HalfPageUp,
    /// Half a page down.
    HalfPageDown,
    /// The start: the first column in the grid, the first row elsewhere.
    Home,
    /// The end: the last column in the grid, the last row elsewhere.
    End,
    /// The first row (the first cell in the grid).
    Top,
    /// The last row (the last loaded cell in the grid).
    Bottom,
    /// Row `n`, counted from 1.
    Row(usize),
}

impl Nav {
    /// Description of the move in the help and the README.
    pub fn title(self) -> Msg {
        match self {
            Nav::Up => Msg::NavUp,
            Nav::Down => Msg::NavDown,
            Nav::Left => Msg::NavLeft,
            Nav::Right => Msg::NavRight,
            // Vim's half pages are listed on the page rows of the help.
            Nav::PageUp | Nav::HalfPageUp => Msg::NavPageUp,
            Nav::PageDown | Nav::HalfPageDown => Msg::NavPageDown,
            Nav::Home => Msg::NavHome,
            Nav::End => Msg::NavEnd,
            Nav::Top => Msg::NavTop,
            Nav::Bottom => Msg::NavBottom,
            Nav::Row(_) => Msg::NavRow,
        }
    }
}

/// One move to apply, with how many times and whether it extends the
/// selection (grid only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavInput {
    /// The move.
    pub nav: Nav,
    /// How many times (at least 1; ignored by absolute moves).
    pub count: usize,
    /// Whether the move extends the selection (`Shift`).
    pub extend: bool,
}

impl NavInput {
    /// `nav` once, without extending.
    pub fn once(nav: Nav) -> NavInput {
        NavInput {
            nav,
            count: 1,
            extend: false,
        }
    }
}

/// What a key meant to the navigation layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavStep {
    /// A move to apply.
    Nav(NavInput),
    /// The key started or continued a sequence (a count, `g`).
    Pending,
    /// The key cancelled a pending sequence (`Esc` with vim).
    Cancelled,
    /// Not a navigation key.
    None,
}

/// Translates keys into [`NavStep`]s, keeping the pending part of a
/// sequence between keys.
#[derive(Debug, Clone, Default)]
pub struct NavKeys {}

impl NavKeys {
    /// Drops any pending part of a sequence (a count, `g`). The app calls
    /// it whenever a key goes elsewhere (the panel's input line, the action
    /// table, a modal) and when the focus changes, so nothing goes stale.
    pub fn reset(&mut self) {}

    /// Translates `k`; `vim` says whether the vim keymap is on.
    pub fn translate(&mut self, k: &KeyEvent, vim: bool) -> NavStep {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let nav = match k.code {
            KeyCode::Up => Nav::Up,
            KeyCode::Down => Nav::Down,
            KeyCode::Left => Nav::Left,
            KeyCode::Right => Nav::Right,
            KeyCode::PageUp => Nav::PageUp,
            KeyCode::PageDown => Nav::PageDown,
            KeyCode::Home if ctrl => Nav::Top,
            KeyCode::End if ctrl => Nav::Bottom,
            KeyCode::Home => Nav::Home,
            KeyCode::End => Nav::End,
            KeyCode::Esc if vim => return NavStep::Cancelled,
            _ => return NavStep::None,
        };
        NavStep::Nav(NavInput {
            nav,
            count: 1,
            extend: k.modifiers.contains(KeyModifiers::SHIFT),
        })
    }
}

/// The navigation keys in the help and the README:
/// `(move, standard keys, vim keys)`. The title is [`Nav::title`].
pub const NAV_HELP: &[(Nav, &str, &str)] = &[
    (Nav::Up, "↑", "k"),
    (Nav::Down, "↓", "j"),
    (Nav::Left, "←", "h"),
    (Nav::Right, "→", "l"),
    (Nav::PageUp, "PgUp", "Ctrl+u"),
    (Nav::PageDown, "PgDn", "Ctrl+d"),
    (Nav::Home, "Home", "0"),
    (Nav::End, "End", "$"),
    (Nav::Top, "Ctrl+Home", "gg"),
    (Nav::Bottom, "Ctrl+End", "G"),
];

/// The number of rows a half-page move covers for a page of `page` rows.
pub fn half(page: usize) -> usize {
    (page / 2).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{text, Locale};

    fn ev(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    fn nav(nav: Nav, extend: bool) -> NavStep {
        NavStep::Nav(NavInput {
            nav,
            count: 1,
            extend,
        })
    }

    #[test]
    fn standard_translation() {
        let mut k = NavKeys::default();
        let n = KeyModifiers::NONE;
        let cases = [
            (KeyCode::Up, n, nav(Nav::Up, false)),
            (KeyCode::Down, KeyModifiers::SHIFT, nav(Nav::Down, true)),
            (KeyCode::Home, KeyModifiers::CONTROL, nav(Nav::Top, false)),
            (KeyCode::End, KeyModifiers::CONTROL, nav(Nav::Bottom, false)),
            (KeyCode::Home, n, nav(Nav::Home, false)),
            (KeyCode::End, n, nav(Nav::End, false)),
            (KeyCode::PageDown, n, nav(Nav::PageDown, false)),
            (KeyCode::PageUp, n, nav(Nav::PageUp, false)),
            (KeyCode::Left, n, nav(Nav::Left, false)),
            (KeyCode::Right, n, nav(Nav::Right, false)),
            (KeyCode::Char('j'), n, NavStep::None),
            (KeyCode::Enter, n, NavStep::None),
            (KeyCode::Esc, n, NavStep::None),
        ];
        for (code, mods, want) in cases {
            assert_eq!(k.translate(&ev(code, mods), false), want, "{code:?}");
        }
        assert_eq!(k.translate(&ev(KeyCode::Esc, n), true), NavStep::Cancelled);
    }

    #[test]
    fn help_rows_are_titled_and_distinct() {
        for l in [Locale::En, Locale::PtBr] {
            for (i, (a, std_a, vim_a)) in NAV_HELP.iter().enumerate() {
                assert!(!text(l, a.title()).is_empty());
                for (b, std_b, vim_b) in &NAV_HELP[i + 1..] {
                    assert_ne!(text(l, a.title()), text(l, b.title()));
                    assert_ne!(std_a, std_b);
                    assert_ne!(vim_a, vim_b);
                }
            }
        }
    }

    #[test]
    fn row_and_half_pages_have_titles() {
        assert_eq!(Nav::Row(3).title(), Msg::NavRow);
        assert_eq!(Nav::HalfPageUp.title(), Msg::NavPageUp);
        assert_eq!(Nav::HalfPageDown.title(), Msg::NavPageDown);
        let mut k = NavKeys::default();
        k.reset();
        assert_eq!(
            k.translate(&ev(KeyCode::Up, KeyModifiers::NONE), false),
            nav(Nav::Up, false)
        );
    }

    #[test]
    fn half_page_is_at_least_one_row() {
        assert_eq!(half(0), 1);
        assert_eq!(half(1), 1);
        assert_eq!(half(9), 4);
    }
}
