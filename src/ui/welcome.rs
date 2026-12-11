//! The welcome screen of the first start (no `config.toml` yet): the
//! language, the theme, the keymap and the icons, each icon set drawn with
//! its real glyphs so the user picks the one their terminal shows right.
//!
//! It only edits its own [`Choices`] and says what the user decided through
//! [`Outcome`]; `main` runs its loop, writes the file
//! ([`crate::config::first_run::write`]) and then starts the app. There is no
//! way to skip it but leaving the program: `Esc` does nothing.

use crossterm::event::MouseEventKind;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Widget};
use unicode_width::UnicodeWidthStr;

use crate::config::first_run::{Choices, ThemeName};
use crate::config::settings::Keymap;
use crate::db::types::DriverKind;
use crate::i18n::{text, Locale, Msg};
use crate::ui::icons::{glyph, Icon, IconSet};
use crate::ui::theme::{engine_color, folder_color, ColorMode, Theme};

/// The smallest terminal the screen draws in (the app's own minimum).
const MIN: (u16, u16) = (80, 24);
/// The size of the screen's box.
const BOX: (u16, u16) = (78, 21);
/// Where, inside the box, the row labels start.
const LABEL_X: u16 = 2;
/// Where, inside the box, the options start.
const OPTION_X: u16 = 14;
/// The width of each icon set's column.
const ICON_COLUMN: u16 = 20;
/// The gap between two options of a row.
const GAP: u16 = 3;

/// The rows the user moves through, in order; the Start button follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Language,
    Theme,
    Keymap,
    Icons,
}

const GROUPS: [Group; 4] = [Group::Language, Group::Theme, Group::Keymap, Group::Icons];
/// The focus index of the Start button.
const START: usize = GROUPS.len();

const LOCALES: [Locale; 2] = [Locale::En, Locale::PtBr];
const THEMES: [ThemeName; 2] = [ThemeName::Dark, ThemeName::Light];
const KEYMAPS: [Keymap; 2] = [Keymap::Standard, Keymap::Vim];
const ICON_SETS: [IconSet; 3] = [IconSet::Nerd, IconSet::Emoji, IconSet::None];

impl Group {
    /// The row's inner y.
    fn row(self) -> u16 {
        match self {
            Group::Language => 5,
            Group::Theme => 6,
            Group::Keymap => 7,
            Group::Icons => 9,
        }
    }

    fn label(self) -> Msg {
        match self {
            Group::Language => Msg::WelcomeLanguage,
            Group::Theme => Msg::WelcomeTheme,
            Group::Keymap => Msg::WelcomeKeymap,
            Group::Icons => Msg::WelcomeIcons,
        }
    }

    fn count(self) -> usize {
        match self {
            Group::Language => LOCALES.len(),
            Group::Theme => THEMES.len(),
            Group::Keymap => KEYMAPS.len(),
            Group::Icons => ICON_SETS.len(),
        }
    }
}

/// The inner y of the icon set's hint, the Start button and the keys.
const ICONS_HINT_Y: u16 = 14;
const START_Y: u16 = 16;
const KEYS_Y: u16 = 18;

/// What the user decided with a key or a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Still choosing.
    Stay,
    /// Start pressed: create the file with these choices.
    Confirm(Choices),
    /// `Ctrl+C` / `Ctrl+Q`: leave the program, writing nothing.
    Abort,
}

/// Something a click can hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Option(Group, usize),
    Start,
}

/// The welcome screen's state.
#[derive(Debug, Clone)]
pub struct Welcome {
    choices: Choices,
    /// A group's index in [`GROUPS`], or [`START`].
    focus: usize,
}

impl Welcome {
    /// Starts from `choices` ([`Choices::initial`]), on the first row.
    pub fn new(choices: Choices) -> Welcome {
        Welcome { choices, focus: 0 }
    }

    /// The choices as they stand.
    pub fn choices(&self) -> Choices {
        self.choices
    }

    /// The theme the screen draws with: the chosen palette, so changing it
    /// shows it at once.
    pub fn theme(&self, mode: ColorMode) -> Theme {
        let mut table = toml::Table::new();
        table.insert("name".into(), self.choices.theme.key().into());
        Theme::resolve(Some(&toml::Value::Table(table)), mode).0
    }

    fn selected(&self, g: Group) -> usize {
        let c = &self.choices;
        let pos = |found: Option<usize>| found.unwrap_or(0);
        match g {
            Group::Language => pos(LOCALES.iter().position(|l| *l == c.locale)),
            Group::Theme => pos(THEMES.iter().position(|t| *t == c.theme)),
            Group::Keymap => pos(KEYMAPS.iter().position(|k| *k == c.keymap)),
            Group::Icons => pos(ICON_SETS.iter().position(|s| *s == c.icons)),
        }
    }

    fn select(&mut self, g: Group, i: usize) {
        let c = &mut self.choices;
        match g {
            Group::Language => c.locale = LOCALES[i],
            Group::Theme => c.theme = THEMES[i],
            Group::Keymap => c.keymap = KEYMAPS[i],
            Group::Icons => c.icons = ICON_SETS[i],
        }
    }

    /// The labels of `g`'s options, in the screen's language.
    fn labels(&self, g: Group) -> Vec<&'static str> {
        let l = self.choices.locale;
        match g {
            // Each language in its own words.
            Group::Language => vec!["English", "Português"],
            Group::Theme => vec![
                text(l, Msg::WelcomeThemeDark),
                text(l, Msg::WelcomeThemeLight),
            ],
            Group::Keymap => vec![text(l, Msg::WelcomeKeymapStandard), "Vim"],
            Group::Icons => vec!["Nerd Font", "Emoji", text(l, Msg::WelcomeIconsNone)],
        }
    }

    /// Handles a key.
    pub fn handle_key(&mut self, key: KeyEvent) -> Outcome {
        if key.kind == KeyEventKind::Release {
            return Outcome::Stay;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let group = GROUPS.get(self.focus).copied();
        match key.code {
            KeyCode::Char('c' | 'q') if ctrl => return Outcome::Abort,
            _ if ctrl => {}
            KeyCode::Up | KeyCode::Char('k') => self.focus = self.focus.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.focus = (self.focus + 1).min(START),
            KeyCode::Tab => self.focus = (self.focus + 1) % (START + 1),
            KeyCode::BackTab => self.focus = (self.focus + START) % (START + 1),
            KeyCode::Left | KeyCode::Char('h') => {
                if let Some(g) = group {
                    self.select(g, self.selected(g).saturating_sub(1));
                }
            }
            KeyCode::Right | KeyCode::Char('l') => {
                if let Some(g) = group {
                    self.select(g, (self.selected(g) + 1).min(g.count() - 1));
                }
            }
            KeyCode::Char(' ') => match group {
                Some(g) => self.select(g, (self.selected(g) + 1) % g.count()),
                None => return Outcome::Confirm(self.choices),
            },
            KeyCode::Enter => match group {
                Some(_) => self.focus += 1,
                None => return Outcome::Confirm(self.choices),
            },
            _ => {}
        }
        Outcome::Stay
    }

    /// Handles a mouse event on a screen of size `area`: a click on an
    /// option chooses it, one on Start confirms.
    pub fn handle_mouse(&mut self, m: MouseEvent, area: Rect) -> Outcome {
        if m.kind != MouseEventKind::Down(MouseButton::Left) {
            return Outcome::Stay;
        }
        let Some(inner) = inner(area) else {
            return Outcome::Stay;
        };
        let hit = self
            .targets(inner)
            .into_iter()
            .find(|(r, _)| r.contains((m.column, m.row).into()));
        match hit {
            Some((_, Target::Option(g, i))) => {
                self.focus = GROUPS.iter().position(|x| *x == g).unwrap_or(0);
                self.select(g, i);
                Outcome::Stay
            }
            Some((_, Target::Start)) => {
                self.focus = START;
                Outcome::Confirm(self.choices)
            }
            None => Outcome::Stay,
        }
    }

    /// Where each option and the Start button are, inside the box's
    /// `inner` area. Drawing and clicks both go by this.
    fn targets(&self, inner: Rect) -> Vec<(Rect, Target)> {
        let mut out = Vec::new();
        for g in GROUPS {
            let y = inner.y + g.row();
            let mut x = inner.x + OPTION_X;
            for (i, label) in self.labels(g).into_iter().enumerate() {
                let w = 4 + label.width() as u16;
                if g == Group::Icons {
                    // The whole column, previews included.
                    let x = inner.x + OPTION_X + ICON_COLUMN * i as u16;
                    out.push((Rect::new(x, y, ICON_COLUMN - 1, 5), Target::Option(g, i)));
                } else {
                    out.push((Rect::new(x, y, w, 1), Target::Option(g, i)));
                    x += w + GAP;
                }
            }
        }
        let label = self.start_label();
        let w = label.width() as u16;
        let x = inner.x + inner.width.saturating_sub(w) / 2;
        out.push((Rect::new(x, inner.y + START_Y, w, 1), Target::Start));
        out
    }

    fn start_label(&self) -> String {
        format!("[ {} ]", text(self.choices.locale, Msg::WelcomeStart))
    }

    /// Draws the screen over `area` in color mode `mode`.
    pub fn render(&self, area: Rect, buf: &mut Buffer, mode: ColorMode) {
        let t = self.theme(mode);
        let l = self.choices.locale;
        Clear.render(area, buf);
        let Some(inner) = inner(area) else {
            let msg = text(l, Msg::TerminalTooSmall);
            buf.set_stringn(
                area.x,
                area.y,
                msg,
                usize::from(area.width),
                Style::default().fg(t.warning),
            );
            return;
        };
        let text_style = Style::default().fg(t.text);
        let dim = Style::default().fg(t.dim);
        let accent = Style::default().fg(t.accent).add_modifier(Modifier::BOLD);
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(t.border_focused))
            .title(Span::styled(" databasetui ", accent))
            .render(outer(area), buf);
        let put = |buf: &mut Buffer, x: u16, y: u16, s: &str, style: Style| {
            let max = (inner.x + inner.width).saturating_sub(inner.x + x);
            buf.set_stringn(inner.x + x, inner.y + y, s, usize::from(max), style);
        };
        put(buf, LABEL_X, 1, text(l, Msg::WelcomeHeading), accent);
        put(buf, LABEL_X, 2, text(l, Msg::WelcomeIntro), text_style);
        put(buf, LABEL_X, 3, text(l, Msg::WelcomeLater), dim);

        let targets = self.targets(inner);
        for (gi, g) in GROUPS.into_iter().enumerate() {
            let focused = self.focus == gi;
            let y = g.row();
            if focused {
                put(buf, 0, y, "›", accent);
            }
            let label_style = if focused { accent } else { text_style };
            put(buf, LABEL_X, y, text(l, g.label()), label_style);
            let selected = self.selected(g);
            let labels = self.labels(g);
            for (rect, target) in &targets {
                let Target::Option(tg, i) = *target else {
                    continue;
                };
                if tg != g {
                    continue;
                }
                let on = i == selected;
                let mark = if on { "(•) " } else { "( ) " };
                let style = match (on, focused) {
                    (true, true) => Style::default()
                        .fg(t.on_accent)
                        .bg(t.accent)
                        .add_modifier(Modifier::BOLD),
                    (true, false) => accent,
                    _ => text_style,
                };
                let s = format!("{mark}{}", labels[i]);
                buf.set_stringn(rect.x, rect.y, &s, s.width(), style);
            }
            if g == Group::Theme {
                let end = targets
                    .iter()
                    .filter(|(_, tg)| matches!(tg, Target::Option(Group::Theme, _)))
                    .map(|(r, _)| r.x + r.width)
                    .max()
                    .unwrap_or(inner.x);
                let x = end + GAP - inner.x;
                put(buf, x, y, text(l, Msg::WelcomeThemeHint), dim);
            }
        }
        for (i, set) in ICON_SETS.into_iter().enumerate() {
            let x = OPTION_X + ICON_COLUMN * i as u16;
            let y = Group::Icons.row();
            for (dy, line) in preview(set, &t).into_iter().enumerate() {
                buf.set_line(
                    inner.x + x,
                    inner.y + y + 1 + dy as u16,
                    &line,
                    ICON_COLUMN - 1,
                );
            }
        }
        put(
            buf,
            OPTION_X,
            ICONS_HINT_Y,
            text(l, Msg::WelcomeIconsHint),
            dim,
        );

        if let Some((rect, _)) = targets.iter().find(|(_, tg)| *tg == Target::Start) {
            let style = if self.focus == START {
                Style::default()
                    .fg(t.on_accent)
                    .bg(t.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                accent
            };
            let s = self.start_label();
            buf.set_stringn(rect.x, rect.y, &s, s.width(), style);
        }
        put(buf, LABEL_X, KEYS_Y, text(l, Msg::WelcomeKeys), dim);
    }
}

/// The box, centered in `area`.
fn outer(area: Rect) -> Rect {
    crate::ui::modal::centered(area, BOX.0, BOX.1)
}

/// The box's inside, or `None` when `area` is under the minimum size.
fn inner(area: Rect) -> Option<Rect> {
    if area.width < MIN.0 || area.height < MIN.1 {
        return None;
    }
    let o = outer(area);
    Some(Rect::new(o.x + 1, o.y + 1, o.width - 2, o.height - 2))
}

/// The sample of one icon set: a PostgreSQL connection, a database and a
/// schema of the Databases tree, then a row of buttons.
fn preview(set: IconSet, t: &Theme) -> Vec<Line<'static>> {
    let nerd = set == IconSet::Nerd;
    let dim = Style::default().fg(t.dim);
    let text = Style::default().fg(t.text);
    let row = |indent: &str, marker: &str, icon: Icon, color: Option<Color>, name: &str| {
        let mut spans = vec![Span::styled(format!("{indent}{marker} "), dim)];
        if let Some(g) = glyph(set, icon) {
            let style = color.map_or(text, |c| Style::default().fg(c));
            spans.push(Span::styled(format!("{g} "), style));
        }
        spans.push(Span::styled(name.to_string(), text));
        Line::from(spans)
    };
    let engine = engine_color(DriverKind::Postgres).filter(|_| nerd);
    let folder = nerd.then(folder_color);
    let buttons = [
        Icon::Run,
        Icon::Stop,
        Icon::Explain,
        Icon::Format,
        Icon::Find,
    ]
    .iter()
    .filter_map(|i| glyph(set, *i))
    .collect::<Vec<_>>()
    .join(" ");
    vec![
        row("", "▾", Icon::Engine(DriverKind::Postgres), engine, "prod"),
        row("  ", "▾", Icon::Database, None, "shop"),
        row("    ", "▸", Icon::FolderClosed, folder, "public"),
        Line::from(Span::styled(buttons, Style::default().fg(t.accent))),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventState;

    fn initial() -> Choices {
        Choices {
            locale: Locale::En,
            theme: ThemeName::Dark,
            keymap: Keymap::Standard,
            icons: IconSet::Emoji,
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent {
            modifiers: KeyModifiers::CONTROL,
            ..key(KeyCode::Char(c))
        }
    }

    fn click(column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn screen(w: &Welcome, width: u16, height: u16) -> String {
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        w.render(area, &mut buf, ColorMode::TrueColor);
        (0..height)
            .map(|y| {
                let row: String = (0..width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect();
                format!("{}\n", row.trim_end())
            })
            .collect()
    }

    /// Where `needle` is drawn on the screen.
    fn find(w: &Welcome, area: Rect, needle: &str) -> (u16, u16) {
        let mut buf = Buffer::empty(area);
        w.render(area, &mut buf, ColorMode::TrueColor);
        for y in 0..area.height {
            let mut row = String::new();
            let mut cols = Vec::new();
            for x in 0..area.width {
                let s = buf[(x, y)].symbol();
                for _ in 0..s.len() {
                    cols.push(x);
                }
                row.push_str(s);
            }
            if let Some(i) = row.find(needle) {
                return (cols[i], y);
            }
        }
        panic!("{needle:?} not drawn");
    }

    #[test]
    fn keys_walk_the_rows_and_confirm() {
        let mut w = Welcome::new(initial());
        // Esc does nothing: the screen cannot be skipped.
        assert_eq!(w.handle_key(key(KeyCode::Esc)), Outcome::Stay);
        // Language: Português.
        assert_eq!(w.handle_key(key(KeyCode::Right)), Outcome::Stay);
        assert_eq!(w.choices().locale, Locale::PtBr);
        // Right at the last option stays there.
        w.handle_key(key(KeyCode::Right));
        assert_eq!(w.choices().locale, Locale::PtBr);
        // Enter goes to the theme row: Light.
        w.handle_key(key(KeyCode::Enter));
        w.handle_key(key(KeyCode::Char('l')));
        assert_eq!(w.choices().theme, ThemeName::Light);
        // Down to the keymap: Vim with Space.
        w.handle_key(key(KeyCode::Down));
        w.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(w.choices().keymap, Keymap::Vim);
        // Icons: Emoji -> Nerd (left), -> None (right twice).
        w.handle_key(key(KeyCode::Char('j')));
        w.handle_key(key(KeyCode::Left));
        assert_eq!(w.choices().icons, IconSet::Nerd);
        w.handle_key(key(KeyCode::Right));
        w.handle_key(key(KeyCode::Right));
        assert_eq!(w.choices().icons, IconSet::None);
        // Enter on the icons moves to Start, Enter there confirms.
        assert_eq!(w.handle_key(key(KeyCode::Enter)), Outcome::Stay);
        let want = Choices {
            locale: Locale::PtBr,
            theme: ThemeName::Light,
            keymap: Keymap::Vim,
            icons: IconSet::None,
        };
        assert_eq!(w.handle_key(key(KeyCode::Enter)), Outcome::Confirm(want));
    }

    #[test]
    fn focus_moves_and_wraps_only_with_tab() {
        let mut w = Welcome::new(initial());
        w.handle_key(key(KeyCode::Up));
        assert_eq!(w.focus, 0);
        w.handle_key(key(KeyCode::BackTab));
        assert_eq!(w.focus, START);
        w.handle_key(key(KeyCode::Down));
        assert_eq!(w.focus, START);
        w.handle_key(key(KeyCode::Tab));
        assert_eq!(w.focus, 0);
        w.handle_key(key(KeyCode::Char('k')));
        assert_eq!(w.focus, 0);
        // Left and Right on Start change nothing.
        w.focus = START;
        w.handle_key(key(KeyCode::Left));
        assert_eq!(w.choices(), initial());
    }

    #[test]
    fn ctrl_c_and_ctrl_q_abort() {
        let mut w = Welcome::new(initial());
        assert_eq!(w.handle_key(ctrl('c')), Outcome::Abort);
        assert_eq!(w.handle_key(ctrl('q')), Outcome::Abort);
        // Another Ctrl key is not an `l`.
        w.handle_key(ctrl('l'));
        assert_eq!(w.choices(), initial());
    }

    #[test]
    fn releases_are_ignored() {
        let mut w = Welcome::new(initial());
        let mut k = key(KeyCode::Right);
        k.kind = KeyEventKind::Release;
        w.handle_key(k);
        assert_eq!(w.choices(), initial());
    }

    #[test]
    fn clicks_choose_and_confirm() {
        let area = Rect::new(0, 0, 100, 30);
        let mut w = Welcome::new(initial());
        let (x, y) = find(&w, area, "Light");
        assert_eq!(w.handle_mouse(click(x, y), area), Outcome::Stay);
        assert_eq!(w.choices().theme, ThemeName::Light);
        assert_eq!(w.focus, 1);
        // A click on an icon set's preview chooses it.
        let (x, y) = find(&w, area, "public");
        assert_eq!(w.handle_mouse(click(x, y), area), Outcome::Stay);
        assert_eq!(w.choices().icons, IconSet::Nerd);
        let (x, y) = find(&w, area, "Vim");
        w.handle_mouse(click(x, y), area);
        assert_eq!(w.choices().keymap, Keymap::Vim);
        // The text follows the language at once.
        let (x, y) = find(&w, area, "Português");
        w.handle_mouse(click(x, y), area);
        assert_eq!(w.choices().locale, Locale::PtBr);
        let (x, y) = find(&w, area, "Começar");
        let want = Choices {
            locale: Locale::PtBr,
            theme: ThemeName::Light,
            keymap: Keymap::Vim,
            icons: IconSet::Nerd,
        };
        assert_eq!(w.handle_mouse(click(x, y), area), Outcome::Confirm(want));
        // A click elsewhere does nothing.
        assert_eq!(w.handle_mouse(click(0, 0), area), Outcome::Stay);
    }

    #[test]
    fn theme_follows_the_choice() {
        let mut w = Welcome::new(initial());
        let dark = w.theme(ColorMode::TrueColor);
        w.handle_key(key(KeyCode::Down));
        w.handle_key(key(KeyCode::Right));
        let light = w.theme(ColorMode::TrueColor);
        assert_ne!(dark, light);
        let (want, _) = Theme::resolve(
            Some(&toml::from_str::<toml::Value>("name = \"light\"").unwrap()),
            ColorMode::TrueColor,
        );
        assert_eq!(light, want);
    }

    #[test]
    fn too_small_says_so() {
        let w = Welcome::new(initial());
        let s = screen(&w, 79, 24);
        assert!(s.starts_with("Terminal too small"), "{s}");
        assert_eq!(
            w.clone().handle_mouse(click(1, 1), Rect::new(0, 0, 79, 24)),
            Outcome::Stay
        );
    }

    #[test]
    fn snapshots() {
        let mut w = Welcome::new(initial());
        insta::assert_snapshot!("welcome_en_80x24", screen(&w, 80, 24));
        w.handle_key(key(KeyCode::Right));
        w.handle_key(key(KeyCode::Enter));
        w.handle_key(key(KeyCode::Enter));
        w.handle_key(key(KeyCode::Enter));
        insta::assert_snapshot!("welcome_pt_icons_80x24", screen(&w, 80, 24));
    }
}
