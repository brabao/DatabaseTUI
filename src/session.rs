//! The editor session saved across restarts (`<data_dir>/session.toml`):
//! the open tabs (a workspace file, or a console with its text), each tab's
//! connection, database and cursor, the active tab and the visible panels.
//!
//! This module only defines the file's shape and reads/serializes it; the
//! app builds a [`SessionState`] from its tabs and the background
//! persistence task writes it.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::app::layout::PanelSizes;

/// Version of the session file format written by this build.
pub const SESSION_VERSION: u32 = 1;

/// One editor tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabState {
    /// Stable tab key (`EditorTab::key`), shared with history entries.
    pub key: String,
    /// Workspace file shown by the tab, relative to the workspace root with
    /// `/` separators; `None` for a console.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Tab title (`console-N` or the file name).
    pub title: String,
    /// Id of the saved connection chosen for the tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    /// Database of that connection the tab uses (`None`: its default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    /// Cursor as zero-based (line, char column).
    #[serde(default)]
    pub cursor: (usize, usize),
    /// Text of a console (files are read from disk instead).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Which panels are shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelState {
    /// Files panel shown.
    pub files: bool,
    /// Databases panel shown.
    pub databases: bool,
    /// Bottom dock tab shown (`"result"`, `"output"` or `"ai"`), `None` when hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom: Option<String>,
    /// Editor-only mode.
    #[serde(default)]
    pub fullscreen: bool,
    /// Sizes of the resizable panels; `None` (and absent from the file)
    /// for the defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sizes: Option<PanelSizes>,
}

impl Default for PanelState {
    fn default() -> Self {
        PanelState {
            files: true,
            databases: true,
            bottom: Some("result".into()),
            fullscreen: false,
            sizes: None,
        }
    }
}

/// The AI provider and model chosen on the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiChoice {
    /// The `[ai.providers]` entry of `config.toml`.
    pub provider: String,
    /// The model id.
    pub model: String,
}

/// The whole saved session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionState {
    /// File format version ([`SESSION_VERSION`]).
    pub version: u32,
    /// Index of the active tab in `tabs`.
    #[serde(default)]
    pub active: usize,
    /// Visible panels.
    #[serde(default)]
    pub panels: PanelState,
    /// The AI model picked in the list; `None` for the one of
    /// `config.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiChoice>,
    /// Open tabs, in order.
    #[serde(default)]
    pub tabs: Vec<TabState>,
}

/// Why a session file could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// The file exists but could not be read.
    #[error("cannot read the session file: {0}")]
    Io(#[from] std::io::Error),
    /// The file is not a valid session.
    #[error("invalid session file: {0}")]
    Invalid(String),
    /// The file was written by an unknown format version.
    #[error("unsupported session file version {0}")]
    Version(i64),
}

/// Only the version, read before the rest so an unknown version is reported
/// as such instead of as a shape mismatch.
#[derive(Deserialize)]
struct VersionOnly {
    version: i64,
}

/// Reads the session at `path`: `Ok(None)` when there is no file, an error
/// when it cannot be read, is invalid or has an unknown `version`.
pub fn load(path: &Path) -> Result<Option<SessionState>, SessionError> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let v: VersionOnly = toml::from_str(&text).map_err(|e| invalid(&e))?;
    if v.version != i64::from(SESSION_VERSION) {
        return Err(SessionError::Version(v.version));
    }
    toml::from_str(&text).map(Some).map_err(|e| invalid(&e))
}

/// A one-line description of a TOML error (its `Display` spans lines).
fn invalid(e: &toml::de::Error) -> SessionError {
    SessionError::Invalid(e.message().to_string())
}

/// Serializes `s` as the TOML text of `session.toml`.
pub fn to_toml(s: &SessionState) -> String {
    // Invariant: every field is a string, integer, bool, tuple or table of
    // them, which the TOML serializer always accepts.
    toml::to_string(s).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SessionState {
        SessionState {
            version: SESSION_VERSION,
            active: 1,
            panels: PanelState {
                files: false,
                databases: true,
                bottom: Some("output".into()),
                fullscreen: false,
                sizes: Some(PanelSizes {
                    left_pct: Some(30),
                    files_pct: 50,
                    bottom_pct: 25,
                }),
            },
            ai: Some(AiChoice {
                provider: "openrouter".into(),
                model: "x-ai/grok-4.7".into(),
            }),
            tabs: vec![
                TabState {
                    key: "t1".into(),
                    file: Some("d/a.sql".into()),
                    title: "a.sql".into(),
                    connection: Some("c1".into()),
                    database: Some("app".into()),
                    cursor: (2, 3),
                    text: None,
                },
                TabState {
                    key: "t2".into(),
                    file: None,
                    title: "console-3".into(),
                    connection: None,
                    database: None,
                    cursor: (0, 7),
                    text: Some("select 'ção'\n".into()),
                },
            ],
        }
    }

    #[test]
    fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.toml");
        let s = sample();
        std::fs::write(&path, to_toml(&s)).unwrap();
        assert_eq!(load(&path).unwrap(), Some(s));
    }

    #[test]
    fn left_pct_is_optional() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.toml");
        // A hand-written 22 is a user choice, not the default rule.
        std::fs::write(&path, "version = 1\n[panels]\nfiles = true\ndatabases = true\n[panels.sizes]\nleft_pct = 22\n").unwrap();
        let s = load(&path).unwrap().unwrap();
        assert_eq!(s.panels.sizes.unwrap().left_pct, Some(22));
        // The default rule is not written.
        let mut s = sample();
        s.panels.sizes = Some(PanelSizes::default());
        assert!(!to_toml(&s).contains("left_pct"));
        std::fs::write(&path, to_toml(&s)).unwrap();
        assert_eq!(load(&path).unwrap(), Some(s));
    }

    #[test]
    fn missing_is_none_invalid_is_err() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.toml");
        assert!(load(&path).unwrap().is_none());
        std::fs::write(&path, "version = 9").unwrap();
        assert!(matches!(load(&path), Err(SessionError::Version(9))));
        std::fs::write(&path, "version = 1\ntabs = [oops").unwrap();
        assert!(matches!(load(&path), Err(SessionError::Invalid(_))));
        std::fs::write(&path, "tabs = []").unwrap();
        assert!(matches!(load(&path), Err(SessionError::Invalid(_))));
        // Only the version is required.
        std::fs::write(&path, "version = 1").unwrap();
        let s = load(&path).unwrap().unwrap();
        assert!(s.tabs.is_empty());
        assert_eq!(s.panels, PanelState::default());
    }
}
