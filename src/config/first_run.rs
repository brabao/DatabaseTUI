//! The first start: when `config.toml` does not exist, the welcome screen
//! ([`crate::ui::welcome`]) asks for the language, the theme, the keymap and
//! the icons, and [`write()`] creates the file with them. This module holds
//! what that needs apart from the screen: whether it is needed, the choices
//! it starts from (read from the environment, never from the terminal) and
//! the file's text.

use std::io::Write as _;
use std::path::Path;

use super::settings::Keymap;
use crate::i18n::Locale;
use crate::ui::icons::IconSet;

/// The built-in palette the welcome screen offers (`[theme] name`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeName {
    /// `"dark"`, the default.
    Dark,
    /// `"light"`, for light terminal backgrounds.
    Light,
}

impl ThemeName {
    /// The value of `[theme] name`.
    pub fn key(self) -> &'static str {
        match self {
            ThemeName::Dark => "dark",
            ThemeName::Light => "light",
        }
    }
}

/// What the welcome screen asks for, as the user left it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choices {
    /// `language`.
    pub locale: Locale,
    /// `[theme] name`.
    pub theme: ThemeName,
    /// `keymap`.
    pub keymap: Keymap,
    /// `icons`.
    pub icons: IconSet,
}

/// The environment values [`Choices::initial`] reads; `main` fills them in
/// from the process (an unset or empty variable is `None`).
#[derive(Debug, Clone, Default)]
pub struct Env {
    /// `LC_ALL`, else `LANG`.
    pub lang: Option<String>,
    /// `COLORFGBG` (`"15;0"`: light text on a dark background).
    pub colorfgbg: Option<String>,
    /// `TERM_PROGRAM`.
    pub term_program: Option<String>,
    /// `TERM`.
    pub term: Option<String>,
    /// Whether `KITTY_WINDOW_ID` is set.
    pub kitty: bool,
}

impl Env {
    /// Reads the variables from the process.
    pub fn from_process() -> Env {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Env {
            lang: var("LC_ALL").or_else(|| var("LANG")),
            colorfgbg: var("COLORFGBG"),
            term_program: var("TERM_PROGRAM"),
            term: var("TERM"),
            kitty: var("KITTY_WINDOW_ID").is_some(),
        }
    }
}

impl Choices {
    /// The choices the screen starts from:
    /// - the language of the environment;
    /// - the light theme when `COLORFGBG` names a light background (white,
    ///   7 or 15, as its last field), else the dark one;
    /// - the standard keymap;
    /// - Nerd Font icons in terminals that ship the Nerd Font symbols
    ///   themselves (WezTerm, kitty, Ghostty), so they show without any font
    ///   installed; emoji everywhere else.
    pub fn initial(env: &Env) -> Choices {
        let light = env
            .colorfgbg
            .as_deref()
            .and_then(|v| v.rsplit(';').next())
            .is_some_and(|bg| matches!(bg.trim(), "7" | "15"));
        let program = env
            .term_program
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        let term = env.term.as_deref().unwrap_or("");
        let nerd = env.kitty
            || matches!(program.as_str(), "wezterm" | "ghostty" | "kitty")
            || matches!(term, "xterm-kitty" | "xterm-ghostty" | "wezterm");
        Choices {
            locale: crate::i18n::detect(None, env.lang.as_deref()),
            theme: if light {
                ThemeName::Light
            } else {
                ThemeName::Dark
            },
            keymap: Keymap::Standard,
            icons: if nerd { IconSet::Nerd } else { IconSet::Emoji },
        }
    }

    /// The text of the `config.toml` these choices create: the keys chosen
    /// and a comment, in the chosen language, pointing to the reference of
    /// every other key.
    pub fn file_text(&self) -> String {
        let (lang, header, every, site) = match self.locale {
            Locale::En => (
                "en",
                "databasetui settings, created on the first start.",
                "Every option",
                "en",
            ),
            Locale::PtBr => (
                "pt-BR",
                "Configurações do databasetui, criadas na primeira execução.",
                "Todas as opções",
                "pt-br",
            ),
        };
        let keymap = match self.keymap {
            Keymap::Standard => "standard",
            Keymap::Vim => "vim",
        };
        let icons = match self.icons {
            IconSet::Emoji => "emoji",
            IconSet::Nerd => "nerd",
            IconSet::None => "none",
        };
        format!(
            "# {header}\n\
             # {every}: https://brabao.github.io/DatabaseTUI/{site}/reference/config/\n\
             language = \"{lang}\"\n\
             keymap = \"{keymap}\"\n\
             icons = \"{icons}\"\n\
             \n\
             [theme]\n\
             name = \"{}\"\n",
            self.theme.key()
        )
    }
}

/// Whether the welcome screen runs: `path` (the `config.toml`) does not
/// exist. When that cannot be told (a folder that cannot be read), it does
/// not: the app starts as it always did.
pub fn needed(path: &Path) -> bool {
    matches!(path.try_exists(), Ok(false))
}

/// Creates `path` with `choices`' text. Never replaces a file: when one
/// appeared in the meantime (another instance finished its own welcome),
/// nothing is written and `Ok(false)` says so; the caller reads that file.
pub fn write(path: &Path, choices: &Choices) -> std::io::Result<bool> {
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e),
    };
    let text = choices.file_text();
    if let Err(e) = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
    {
        // A half-written file would mean defaults and a warning on every
        // start; without one the welcome screen comes back instead.
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::settings::Settings;

    fn env(f: impl FnOnce(&mut Env)) -> Env {
        let mut e = Env::default();
        f(&mut e);
        e
    }

    #[test]
    fn initial_defaults() {
        let c = Choices::initial(&Env::default());
        assert_eq!(
            c,
            Choices {
                locale: Locale::En,
                theme: ThemeName::Dark,
                keymap: Keymap::Standard,
                icons: IconSet::Emoji,
            }
        );
    }

    #[test]
    fn initial_language_from_the_environment() {
        let c = Choices::initial(&env(|e| e.lang = Some("pt_BR.UTF-8".into())));
        assert_eq!(c.locale, Locale::PtBr);
        let c = Choices::initial(&env(|e| e.lang = Some("de_DE.UTF-8".into())));
        assert_eq!(c.locale, Locale::En);
    }

    #[test]
    fn initial_theme_from_colorfgbg() {
        for (v, theme) in [
            ("15;0", ThemeName::Dark),
            ("0;15", ThemeName::Light),
            ("0;7", ThemeName::Light),
            ("0;default;15", ThemeName::Light),
            ("7;0", ThemeName::Dark),
            ("garbage", ThemeName::Dark),
        ] {
            let c = Choices::initial(&env(|e| e.colorfgbg = Some(v.into())));
            assert_eq!(c.theme, theme, "{v}");
        }
    }

    #[test]
    fn initial_icons_nerd_only_where_the_terminal_ships_the_symbols() {
        let nerd = [
            env(|e| e.term_program = Some("WezTerm".into())),
            env(|e| e.term_program = Some("ghostty".into())),
            env(|e| e.kitty = true),
            env(|e| e.term = Some("xterm-kitty".into())),
            env(|e| e.term = Some("xterm-ghostty".into())),
        ];
        for e in nerd {
            assert_eq!(Choices::initial(&e).icons, IconSet::Nerd, "{e:?}");
        }
        let emoji = [
            env(|e| e.term_program = Some("iTerm.app".into())),
            env(|e| e.term_program = Some("Apple_Terminal".into())),
            env(|e| e.term_program = Some("vscode".into())),
            env(|e| e.term = Some("xterm-256color".into())),
        ];
        for e in emoji {
            assert_eq!(Choices::initial(&e).icons, IconSet::Emoji, "{e:?}");
        }
    }

    #[test]
    fn the_file_reads_back_as_the_choices() {
        let dir = tempfile::tempdir().unwrap();
        for locale in [Locale::En, Locale::PtBr] {
            for theme in [ThemeName::Dark, ThemeName::Light] {
                for keymap in [Keymap::Standard, Keymap::Vim] {
                    for icons in [IconSet::Emoji, IconSet::Nerd, IconSet::None] {
                        let c = Choices {
                            locale,
                            theme,
                            keymap,
                            icons,
                        };
                        let path = dir.path().join("config.toml");
                        let _ = std::fs::remove_file(&path);
                        assert!(write(&path, &c).unwrap());
                        let (s, warnings) = Settings::read_with_warnings(&path).unwrap();
                        assert!(warnings.is_empty(), "{warnings:?}");
                        assert_eq!(s.keymap, keymap);
                        assert_eq!(s.icons, icons);
                        assert_eq!(crate::i18n::detect(s.language.as_deref(), None), locale);
                        let name = s.theme.as_ref().and_then(|t| t.get("name"));
                        assert_eq!(name.and_then(|v| v.as_str()), Some(theme.key()));
                        // Everything not chosen keeps its default.
                        assert_eq!(s.mouse, Settings::default().mouse);
                        assert_eq!(s.updates, Settings::default().updates);
                    }
                }
            }
        }
    }

    #[test]
    fn file_text_pt() {
        let c = Choices {
            locale: Locale::PtBr,
            theme: ThemeName::Light,
            keymap: Keymap::Vim,
            icons: IconSet::Nerd,
        };
        assert_eq!(
            c.file_text(),
            "# Configurações do databasetui, criadas na primeira execução.\n\
             # Todas as opções: https://brabao.github.io/DatabaseTUI/pt-br/reference/config/\n\
             language = \"pt-BR\"\n\
             keymap = \"vim\"\n\
             icons = \"nerd\"\n\
             \n\
             [theme]\n\
             name = \"light\"\n"
        );
    }

    #[test]
    fn needed_only_without_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(needed(&path));
        std::fs::write(&path, "").unwrap();
        assert!(!needed(&path));
    }

    #[test]
    fn write_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "mouse = false\n").unwrap();
        let c = Choices::initial(&Env::default());
        assert!(!write(&path, &c).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mouse = false\n");
    }

    #[test]
    fn write_reports_a_missing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("config.toml");
        let c = Choices::initial(&Env::default());
        assert!(write(&path, &c).is_err());
        assert!(!path.exists());
    }
}
