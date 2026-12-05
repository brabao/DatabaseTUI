//! User settings from `<config_dir>/config.toml`: language, clipboard mode,
//! keymap, connect timeout, editor defaults and autocompletion. The file is
//! only ever read, never written.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Deserializer};

use super::keys::KeySettings;
use crate::clipboard::ClipboardMode;
use crate::i18n::{trf, Msg};
use crate::sql::complete::KeywordCase;
use crate::ui::theme::ColorMode;

/// How the editor indents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IndentStyle {
    /// Indent with spaces.
    #[default]
    Space,
    /// Indent with tab characters.
    Tab,
}

/// The editor's key scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Keymap {
    /// Conventional editing keys (the default).
    #[default]
    Standard,
    /// Modal editing in the style of vim.
    Vim,
}

/// The `[editor]` table: defaults for files without `.editorconfig` rules
/// and for consoles.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct EditorDefaults {
    /// Spaces or tabs.
    pub indent_style: IndentStyle,
    /// Width of one indent level when indenting with spaces.
    pub indent_size: usize,
    /// Display width of a tab; the indent size when absent.
    pub tab_width: Option<usize>,
    /// Ensure a final newline when saving.
    pub insert_final_newline: bool,
    /// Strip trailing spaces and tabs when saving.
    pub trim_trailing_whitespace: bool,
}

impl Default for EditorDefaults {
    fn default() -> Self {
        EditorDefaults {
            indent_style: IndentStyle::Space,
            indent_size: 4,
            tab_width: None,
            insert_final_newline: false,
            trim_trailing_whitespace: false,
        }
    }
}

/// Default of [`FormatSettings::max_line_length`].
pub const DEFAULT_FORMAT_MAX_LINE_LENGTH: usize = 120;

/// Accepted range of [`FormatSettings::max_line_length`].
const FORMAT_MAX_LINE_LENGTH: std::ops::RangeInclusive<usize> = 40..=1000;

/// Accepted range of [`FormatSettings::lines_between_statements`].
const FORMAT_LINES_BETWEEN: std::ops::RangeInclusive<usize> = 0..=2;

/// The `[format]` table: how the SQL formatter lays text out. The indent
/// comes from `[editor]` / `.editorconfig`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct FormatSettings {
    /// The case of keywords (`preserve` leaves them as written).
    pub keyword_case: KeywordCase,
    /// Blank lines between statements (0 to 2).
    #[serde(deserialize_with = "lines_between_statements")]
    pub lines_between_statements: usize,
    /// The width lines wrap at (40 to 1000) when `.editorconfig` has no
    /// `max_line_length`.
    #[serde(deserialize_with = "format_max_line_length")]
    pub max_line_length: usize,
}

impl Default for FormatSettings {
    fn default() -> Self {
        FormatSettings {
            keyword_case: KeywordCase::Upper,
            lines_between_statements: 1,
            max_line_length: DEFAULT_FORMAT_MAX_LINE_LENGTH,
        }
    }
}

/// Reads a `usize` that must lie in `range`; out of range is an error, so
/// the file falls back to the defaults with a warning.
fn ranged<'de, D: Deserializer<'de>>(
    d: D,
    name: &str,
    range: std::ops::RangeInclusive<usize>,
) -> Result<usize, D::Error> {
    let v = usize::deserialize(d)?;
    if range.contains(&v) {
        Ok(v)
    } else {
        Err(serde::de::Error::custom(format!(
            "{name} must be between {} and {}, got {v}",
            range.start(),
            range.end()
        )))
    }
}

fn lines_between_statements<'de, D: Deserializer<'de>>(d: D) -> Result<usize, D::Error> {
    ranged(d, "lines_between_statements", FORMAT_LINES_BETWEEN)
}

fn format_max_line_length<'de, D: Deserializer<'de>>(d: D) -> Result<usize, D::Error> {
    ranged(d, "max_line_length", FORMAT_MAX_LINE_LENGTH)
}

/// Default of [`CompletionSettings::auto_open_delay`].
pub const DEFAULT_AUTO_OPEN_DELAY: Duration = Duration::from_millis(60);

/// Accepted range of `auto_open_delay_ms`, in milliseconds.
const AUTO_OPEN_DELAY_MS: std::ops::RangeInclusive<u64> = 0..=1000;

/// The `[completion]` table: how the autocompletion list behaves.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct CompletionSettings {
    /// Whether the list opens by itself while typing.
    pub auto_open: bool,
    /// How long after the last key the list opens by itself
    /// (`auto_open_delay_ms`, 0 to 1000 milliseconds).
    #[serde(rename = "auto_open_delay_ms", deserialize_with = "auto_open_delay")]
    pub auto_open_delay: Duration,
    /// The case keywords are inserted in.
    pub keyword_case: KeywordCase,
}

impl Default for CompletionSettings {
    fn default() -> Self {
        CompletionSettings {
            auto_open: true,
            auto_open_delay: DEFAULT_AUTO_OPEN_DELAY,
            keyword_case: KeywordCase::Preserve,
        }
    }
}

/// Reads `auto_open_delay_ms`; a value out of range is an error, so the
/// file falls back to the defaults with a warning like any other bad value.
fn auto_open_delay<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    let ms = u64::deserialize(d)?;
    if AUTO_OPEN_DELAY_MS.contains(&ms) {
        Ok(Duration::from_millis(ms))
    } else {
        Err(serde::de::Error::custom(format!(
            "auto_open_delay_ms must be between {} and {}, got {ms}",
            AUTO_OPEN_DELAY_MS.start(),
            AUTO_OPEN_DELAY_MS.end()
        )))
    }
}

/// Default of [`Settings::connect_timeout`].
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Accepted range of `connect_timeout_secs`, in seconds.
const CONNECT_TIMEOUT_SECS: std::ops::RangeInclusive<u64> = 1..=120;

/// Everything read from `config.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// UI language (`pt-BR` or `en`); the environment decides when absent.
    pub language: Option<String>,
    /// How copies reach the system clipboard.
    pub clipboard: ClipboardMode,
    /// Editor key scheme (`standard` or `vim`).
    pub keymap: Keymap,
    /// Whether the mouse is captured (clicks, wheel and drag act in the
    /// app); `false` leaves it to the terminal (text selection).
    pub mouse: bool,
    /// Editor defaults.
    pub editor: EditorDefaults,
    /// How long opening a network connection may take
    /// (`connect_timeout_secs`, 1 to 120 seconds).
    #[serde(rename = "connect_timeout_secs", deserialize_with = "connect_timeout")]
    pub connect_timeout: Duration,
    /// Autocompletion (`[completion]`).
    pub completion: CompletionSettings,
    /// The SQL formatter (`[format]`).
    pub format: FormatSettings,
    /// The raw `[theme]` value, validated field by field by
    /// [`crate::ui::theme::Theme::resolve`] so a bad color never discards
    /// the rest of the file. `None` when the section is absent.
    pub theme: Option<toml::Value>,
    /// The color mode detected from the environment by `main`; never read
    /// from the file (`[theme] colors` overrides it).
    #[serde(skip)]
    pub color_mode: ColorMode,
    /// The `[keys]` section as written, validated by
    /// [`crate::app::keys::Bindings::build`] so a bad entry never discards
    /// the rest of the file.
    pub keys: KeySettings,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: None,
            clipboard: ClipboardMode::default(),
            keymap: Keymap::default(),
            mouse: true,
            editor: EditorDefaults::default(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            completion: CompletionSettings::default(),
            format: FormatSettings::default(),
            theme: None,
            color_mode: ColorMode::default(),
            keys: KeySettings::default(),
        }
    }
}

/// Reads `connect_timeout_secs`; a value out of range is an error, so the
/// file falls back to the defaults with a warning like any other bad value.
fn connect_timeout<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    let secs = u64::deserialize(d)?;
    if CONNECT_TIMEOUT_SECS.contains(&secs) {
        Ok(Duration::from_secs(secs))
    } else {
        Err(serde::de::Error::custom(format!(
            "connect_timeout_secs must be between {} and {}, got {secs}",
            CONNECT_TIMEOUT_SECS.start(),
            CONNECT_TIMEOUT_SECS.end()
        )))
    }
}

impl Settings {
    /// Reads `path`; a missing file gives the defaults. Errors carry the
    /// bare reason (see [`Settings::warning`] for the status-bar text).
    pub fn read(path: &Path) -> Result<Settings, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| e.message().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Reads `path`. A missing file gives the defaults silently; an unreadable
    /// or invalid one gives the defaults and a warning for the status bar.
    /// The file is never modified.
    pub fn load(path: &Path) -> (Settings, Option<String>) {
        match Settings::read(path) {
            Ok(s) => (s, None),
            Err(msg) => (Settings::default(), Some(Settings::warning(&msg))),
        }
    }

    /// The status-bar warning for a [`Settings::read`] error, in the current
    /// locale.
    pub fn warning(msg: &str) -> String {
        trf(Msg::ConfigInvalid, &[("msg", &msg)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_missing_invalid_and_full() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(Settings::load(&path), (Settings::default(), None));

        std::fs::write(&path, "language = 3").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(s, Settings::default());
        assert!(warn.is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "language = 3");

        std::fs::write(
            &path,
            "language = \"pt-BR\"\nclipboard = \"osc52\"\n[editor]\nindent_style = \"tab\"\n\
             indent_size = 2\ntab_width = 8\ninsert_final_newline = true\n\
             trim_trailing_whitespace = true\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(s.language.as_deref(), Some("pt-BR"));
        assert_eq!(s.clipboard, ClipboardMode::Osc52);
        assert_eq!(
            s.editor,
            EditorDefaults {
                indent_style: IndentStyle::Tab,
                indent_size: 2,
                tab_width: Some(8),
                insert_final_newline: true,
                trim_trailing_whitespace: true,
            }
        );
    }

    #[test]
    fn theme_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "language = \"en\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.theme, warn), (None, None));

        std::fs::write(
            &path,
            "keymap = \"vim\"\n[theme]\nname = \"light\"\nkeyword = \"#7aa2f7\"\nbad = [1]\n\
             [editor]\nindent_size = 2\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        let theme = s.theme.as_ref().unwrap();
        assert_eq!(theme["name"].as_str(), Some("light"));
        assert_eq!(s.keymap, Keymap::Vim);
        assert_eq!(s.editor.indent_size, 2);

        // A `[theme]` that is not even a table keeps the rest of the file.
        std::fs::write(&path, "keymap = \"vim\"\ntheme = 3\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(s.keymap, Keymap::Vim);
        assert_eq!(s.theme, Some(toml::Value::Integer(3)));
    }

    #[test]
    fn keys_section_never_resets_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "keymap = \"vim\"\n[keys]\nrun = 5\nfind = \"Ctrl+G\"\n[keys.files]\nnew_file = [\"n\"]\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(s.keymap, Keymap::Vim);
        assert_eq!(
            s.keys.tables["keys"]["find"],
            super::super::keys::KeySpec::One("Ctrl+G".into())
        );
        std::fs::write(&path, "keymap = \"vim\"\nkeys = 3\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(s.keymap, Keymap::Vim);
        assert_eq!(s.keys.not_tables, vec!["keys".to_string()]);
    }

    #[test]
    fn mouse_is_on_unless_the_file_says_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert!(Settings::default().mouse);
        std::fs::write(&path, "language = \"en\"\n").unwrap();
        assert!(Settings::load(&path).0.mouse);
        std::fs::write(&path, "mouse = false\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.mouse, warn), (false, None));
    }

    #[test]
    fn keymap_parses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "language = \"en\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.keymap, warn), (Keymap::Standard, None));

        std::fs::write(&path, "keymap = \"vim\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.keymap, warn), (Keymap::Vim, None));

        std::fs::write(&path, "keymap = \"emacs\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(s, Settings::default());
        assert!(warn.is_some());
    }

    #[test]
    fn connect_timeout_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(Settings::default().connect_timeout, Duration::from_secs(10));
        for bad in ["0", "999", "-1", "\"10\""] {
            std::fs::write(&path, format!("connect_timeout_secs = {bad}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(s, Settings::default(), "{bad}");
            assert!(warn.is_some(), "{bad}");
        }
        for (secs, want) in [(30, 30), (1, 1), (120, 120)] {
            std::fs::write(&path, format!("connect_timeout_secs = {secs}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(warn, None);
            assert_eq!(s.connect_timeout, Duration::from_secs(want));
        }
    }

    #[test]
    fn completion_section() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let defaults = CompletionSettings {
            auto_open: true,
            auto_open_delay: Duration::from_millis(60),
            keyword_case: KeywordCase::Preserve,
        };
        assert_eq!(Settings::default().completion, defaults);
        std::fs::write(&path, "language = \"en\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.completion, warn), (defaults.clone(), None));

        std::fs::write(
            &path,
            "[completion]\nauto_open = false\nauto_open_delay_ms = 250\n\
             keyword_case = \"upper\"\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(
            s.completion,
            CompletionSettings {
                auto_open: false,
                auto_open_delay: Duration::from_millis(250),
                keyword_case: KeywordCase::Upper,
            }
        );
        for (ms, want) in [(0, 0), (1000, 1000)] {
            std::fs::write(&path, format!("[completion]\nauto_open_delay_ms = {ms}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(warn, None);
            assert_eq!(s.completion.auto_open_delay, Duration::from_millis(want));
            assert!(s.completion.auto_open);
        }
        // Out of range or of the wrong kind: everything back to the
        // defaults, with a warning (the `config.toml` rule).
        for bad in [
            "auto_open_delay_ms = 5000",
            "auto_open_delay_ms = -1",
            "keyword_case = \"title\"",
            "auto_open = \"yes\"",
        ] {
            std::fs::write(&path, format!("keymap = \"vim\"\n[completion]\n{bad}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(s, Settings::default(), "{bad}");
            assert!(warn.is_some(), "{bad}");
        }
    }

    #[test]
    fn format_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let defaults = FormatSettings {
            keyword_case: KeywordCase::Upper,
            lines_between_statements: 1,
            max_line_length: 120,
        };
        assert_eq!(Settings::default().format, defaults);
        std::fs::write(&path, "language = \"en\"\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!((s.format, warn), (defaults, None));

        std::fs::write(
            &path,
            "[format]\nkeyword_case = \"lower\"\nlines_between_statements = 2\n\
             max_line_length = 80\n",
        )
        .unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(
            s.format,
            FormatSettings {
                keyword_case: KeywordCase::Lower,
                lines_between_statements: 2,
                max_line_length: 80,
            }
        );
        for (k, v) in [("lines_between_statements", 0), ("max_line_length", 1000)] {
            std::fs::write(&path, format!("[format]\n{k} = {v}\n")).unwrap();
            assert_eq!(Settings::load(&path).1, None, "{k}={v}");
        }
        for bad in [
            "max_line_length = 39",
            "max_line_length = 1001",
            "lines_between_statements = 3",
            "lines_between_statements = -1",
            "keyword_case = \"title\"",
        ] {
            std::fs::write(&path, format!("keymap = \"vim\"\n[format]\n{bad}\n")).unwrap();
            let (s, warn) = Settings::load(&path);
            assert_eq!(s, Settings::default(), "{bad}");
            assert!(warn.is_some(), "{bad}");
        }
    }

    #[test]
    fn partial_file_keeps_other_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[editor]\nindent_size = 2\n").unwrap();
        let (s, warn) = Settings::load(&path);
        assert_eq!(warn, None);
        assert_eq!(s.editor.indent_size, 2);
        assert_eq!(s.editor.indent_style, IndentStyle::Space);
        assert_eq!(s.clipboard, ClipboardMode::Auto);
    }
}
