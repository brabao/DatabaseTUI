//! The panel-navigation layer shared by the Files, Databases, Result and
//! Output panels: keys become [`Nav`] moves, which each panel applies to its
//! own selection (`nav` on the panel's state).
//!
//! Both keymaps move with the arrows, `PgUp`/`PgDn`, `Home`/`End` and
//! `Ctrl+Home`/`Ctrl+End`; `Shift` extends the grid's selection. With the
//! vim keymap the layer also reads `h j k l`, `gg`, `G`, `{n}G`, `{n}gg`,
//! `0`, `^`, `$`, `Ctrl+d`/`Ctrl+u` and counts (the vim column of
//! [`NAV_HELP`]).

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
    /// The first row, keeping the column (vim `gg`).
    FirstRow,
    /// The last row, keeping the column (vim `G`); the grid asks for more
    /// rows while the result is incomplete.
    LastRow,
}

impl Nav {
    /// Description of the move in the help and the shortcuts reference
    /// (`docs/*/reference/shortcuts.md`).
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
            Nav::Top | Nav::FirstRow => Msg::NavTop,
            Nav::Bottom | Nav::LastRow => Msg::NavBottom,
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

/// The largest count a navigation key takes.
const MAX_COUNT: usize = 99_999;

/// Translates keys into [`NavStep`]s, keeping the pending part of a
/// sequence between keys.
#[derive(Debug, Clone, Default)]
pub struct NavKeys {
    /// The count typed so far (vim).
    count: Option<usize>,
    /// Whether a `g` is waiting for its second key (vim).
    g: bool,
}

impl NavKeys {
    /// Drops any pending part of a sequence (a count, `g`). The app calls
    /// it whenever a key goes elsewhere (the panel's input line, the action
    /// table, a modal) and when the focus changes, so nothing goes stale.
    pub fn reset(&mut self) {
        self.count = None;
        self.g = false;
    }

    /// The pending keys in vim notation (`12`, `3g`), for the status bar;
    /// empty when nothing is pending.
    pub fn pending(&self) -> String {
        let count = self.count.map(|c| c.to_string()).unwrap_or_default();
        format!("{count}{}", if self.g { "g" } else { "" })
    }

    /// Translates `k`; `vim` says whether the vim keymap is on.
    pub fn translate(&mut self, k: &KeyEvent, vim: bool) -> NavStep {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if !vim {
            self.reset();
        }
        let (count, g) = (self.count.take(), std::mem::take(&mut self.g));
        let once = |nav, count: Option<usize>| {
            NavStep::Nav(NavInput {
                nav,
                count: count.unwrap_or(1),
                extend: false,
            })
        };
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
            KeyCode::Char(c) if vim && !alt => {
                if g {
                    // `gg` and `{n}gg`; `g` and any other key cancel.
                    return match (c, ctrl) {
                        ('g', false) => once(count.map_or(Nav::FirstRow, Nav::Row), None),
                        _ => NavStep::Cancelled,
                    };
                }
                if ctrl {
                    return match c {
                        'd' => once(Nav::HalfPageDown, count),
                        'u' => once(Nav::HalfPageUp, count),
                        _ => NavStep::None,
                    };
                }
                let nav = match c {
                    '1'..='9' | '0' if c != '0' || count.is_some() => {
                        let d = c as usize - '0' as usize;
                        let n = count.unwrap_or(0).saturating_mul(10).saturating_add(d);
                        self.count = Some(n.min(MAX_COUNT));
                        return NavStep::Pending;
                    }
                    'g' => {
                        (self.count, self.g) = (count, true);
                        return NavStep::Pending;
                    }
                    'j' => Nav::Down,
                    'k' => Nav::Up,
                    'h' => Nav::Left,
                    'l' => Nav::Right,
                    'G' => return once(count.map_or(Nav::LastRow, Nav::Row), None),
                    '0' | '^' => Nav::Home,
                    '$' => Nav::End,
                    _ => return NavStep::None,
                };
                return once(nav, count);
            }
            _ => return NavStep::None,
        };
        NavStep::Nav(NavInput {
            nav,
            count: count.unwrap_or(1),
            extend: k.modifiers.contains(KeyModifiers::SHIFT),
        })
    }
}

/// The navigation keys in the help and the shortcuts reference
/// (`docs/*/reference/shortcuts.md`): `(move, standard keys, vim keys)`.
/// The title is [`Nav::title`].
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

    fn step(k: &mut NavKeys, code: KeyCode) -> NavStep {
        k.translate(&ev(code, KeyModifiers::NONE), true)
    }

    fn feed(k: &mut NavKeys, keys: &str) -> NavStep {
        keys.chars()
            .map(|c| step(k, KeyCode::Char(c)))
            .last()
            .unwrap()
    }

    fn counted(nav: Nav, count: usize) -> NavStep {
        NavStep::Nav(NavInput {
            nav,
            count,
            extend: false,
        })
    }

    #[test]
    fn vim_translation() {
        let mut k = NavKeys::default();
        assert_eq!(feed(&mut k, "j"), counted(Nav::Down, 1));
        assert_eq!(feed(&mut k, "5j"), counted(Nav::Down, 5));
        assert_eq!(feed(&mut k, "10j"), counted(Nav::Down, 10));
        assert_eq!(feed(&mut k, "3k"), counted(Nav::Up, 3));
        assert_eq!(feed(&mut k, "h"), counted(Nav::Left, 1));
        assert_eq!(feed(&mut k, "2l"), counted(Nav::Right, 2));
        assert_eq!(feed(&mut k, "gg"), counted(Nav::FirstRow, 1));
        assert_eq!(feed(&mut k, "G"), counted(Nav::LastRow, 1));
        assert_eq!(feed(&mut k, "3G"), counted(Nav::Row(3), 1));
        assert_eq!(feed(&mut k, "12gg"), counted(Nav::Row(12), 1));
        assert_eq!(feed(&mut k, "0"), counted(Nav::Home, 1));
        assert_eq!(feed(&mut k, "^"), counted(Nav::Home, 1));
        assert_eq!(feed(&mut k, "$"), counted(Nav::End, 1));
        let ctrl = |c| ev(KeyCode::Char(c), KeyModifiers::CONTROL);
        assert_eq!(k.translate(&ctrl('d'), true), counted(Nav::HalfPageDown, 1));
        assert_eq!(k.translate(&ctrl('u'), true), counted(Nav::HalfPageUp, 1));
        // A count applies to the arrows too; they work as before.
        assert_eq!(feed(&mut k, "4"), NavStep::Pending);
        assert_eq!(step(&mut k, KeyCode::Down), counted(Nav::Down, 4));
        assert_eq!(step(&mut k, KeyCode::Up), counted(Nav::Up, 1));
        // The count is capped.
        assert_eq!(feed(&mut k, "9999999j"), counted(Nav::Down, 99_999));
        // Standard keymap: letters are not navigation.
        let j = ev(KeyCode::Char('j'), KeyModifiers::NONE);
        assert_eq!(k.translate(&j, false), NavStep::None);
    }

    #[test]
    fn vim_pending_sequences() {
        let mut k = NavKeys::default();
        assert_eq!(feed(&mut k, "g"), NavStep::Pending);
        assert_eq!(k.pending(), "g");
        assert_eq!(feed(&mut k, "x"), NavStep::Cancelled);
        assert_eq!(k.pending(), "");
        assert_eq!(feed(&mut k, "5"), NavStep::Pending);
        assert_eq!(feed(&mut k, "2"), NavStep::Pending);
        assert_eq!(k.pending(), "52");
        assert_eq!(step(&mut k, KeyCode::Esc), NavStep::Cancelled);
        assert_eq!(k.pending(), "");
        assert_eq!(feed(&mut k, "j"), counted(Nav::Down, 1));
        feed(&mut k, "3g");
        assert_eq!(k.pending(), "3g");
        k.reset();
        assert_eq!(k.pending(), "");
        // A key that is no navigation drops the count.
        feed(&mut k, "3");
        assert_eq!(feed(&mut k, "x"), NavStep::None);
        assert_eq!(feed(&mut k, "j"), counted(Nav::Down, 1));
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
