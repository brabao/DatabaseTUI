//! User settings from `<config_dir>/config.toml`: language, clipboard mode,
//! keymap, connect timeout and editor defaults. The file is only ever read,
//! never written.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Deserializer};

use crate::clipboard::ClipboardMode;
use crate::i18n::{trf, Msg};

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

/// Default of [`Settings::connect_timeout`].
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Accepted range of `connect_timeout_secs`, in seconds.
const CONNECT_TIMEOUT_SECS: std::ops::RangeInclusive<u64> = 1..=120;

/// Everything read from `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// UI language (`pt-BR` or `en`); the environment decides when absent.
    pub language: Option<String>,
    /// How copies reach the system clipboard.
    pub clipboard: ClipboardMode,
    /// Editor key scheme (`standard` or `vim`).
    pub keymap: Keymap,
    /// Editor defaults.
    pub editor: EditorDefaults,
    /// How long opening a network connection may take
    /// (`connect_timeout_secs`, 1 to 120 seconds).
    #[serde(rename = "connect_timeout_secs", deserialize_with = "connect_timeout")]
    pub connect_timeout: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            language: None,
            clipboard: ClipboardMode::default(),
            keymap: Keymap::default(),
            editor: EditorDefaults::default(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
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
