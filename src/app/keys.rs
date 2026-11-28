//! Global key bindings table: the source for the help modal and the status bar.

use crate::i18n::Msg;

/// Every global shortcut as `(key label, action text)`. The key label is a
/// literal; the action is translated through i18n.
pub const GLOBAL_KEYS: &[(&str, Msg)] = &[
    ("F5 / Ctrl+Enter", Msg::KeyRun),
    ("F9", Msg::KeyCancel),
    ("F6", Msg::KeyConnection),
    ("Ctrl+T", Msg::KeyNewConsole),
    ("Ctrl+W", Msg::KeyCloseTab),
    ("Ctrl+PgDn", Msg::KeyNextTab),
    ("Ctrl+PgUp", Msg::KeyPrevTab),
    ("Ctrl+S", Msg::KeySave),
    ("Ctrl+Q", Msg::KeyQuit),
    ("F12 / ?", Msg::KeyHelp),
    ("F1 / Alt+1", Msg::KeyToggleFiles),
    ("F2 / Alt+2", Msg::KeyToggleDatabases),
    ("F3 / Alt+3", Msg::KeyToggleResult),
    ("F4 / Alt+4", Msg::KeyToggleOutput),
    ("F11 / Alt+m", Msg::KeyFullscreen),
    ("Tab / Shift+Tab", Msg::KeyFocusCycle),
    ("Alt+←→↑↓", Msg::KeyFocusMove),
    ("Esc", Msg::KeyBackToEditor),
];

/// Shortcuts of the focused panel, one help section per panel:
/// `(panel title, [(key label, action text)])`.
pub const PANEL_KEYS: &[(Msg, &[(&str, Msg)])] = &[
    (
        Msg::FilesTitle,
        &[
            ("Enter / →", Msg::KeyOpenExpand),
            ("←", Msg::KeyCollapse),
            ("a", Msg::KeyNewFile),
            ("A", Msg::KeyNewFolder),
            ("r", Msg::KeyRename),
            ("d", Msg::KeyDelete),
        ],
    ),
    (
        Msg::DbTreeTitle,
        &[
            ("Enter / →", Msg::KeyExpand),
            ("←", Msg::KeyCollapse),
            ("a", Msg::KeyNewConnection),
            ("e", Msg::KeyEditConnection),
            ("d", Msg::KeyDeleteConnection),
            ("R", Msg::KeyReloadConnection),
        ],
    ),
    (
        Msg::OutputTitle,
        &[("Enter", Msg::KeyReopenSql), ("f", Msg::KeyOutputFilter)],
    ),
];

/// Key labels (in [`GLOBAL_KEYS`]) shown in the status-bar hint, in order.
/// Help and Quit come first so they survive truncation on narrow terminals.
const HINT_KEYS: &[&str] = &["F12 / ?", "Ctrl+Q", "F5 / Ctrl+Enter", "F6", "Ctrl+T"];

/// Builds the status-bar hint from a few [`GLOBAL_KEYS`] entries.
pub fn status_hint() -> String {
    HINT_KEYS
        .iter()
        .filter_map(|k| GLOBAL_KEYS.iter().find(|(label, _)| label == k))
        .map(|(k, m)| format!("{k} {}", crate::i18n::tr(*m)))
        .collect::<Vec<_>>()
        .join("  ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::tr;

    #[test]
    fn keys_are_unique_and_translated() {
        for (i, (k, m)) in GLOBAL_KEYS.iter().enumerate() {
            assert!(!tr(*m).is_empty());
            assert!(GLOBAL_KEYS[i + 1..].iter().all(|(k2, _)| k2 != k));
        }
    }

    #[test]
    fn panel_keys_are_unique_per_panel_and_translated() {
        for (title, keys) in PANEL_KEYS {
            assert!(!tr(*title).is_empty());
            for (i, (k, m)) in keys.iter().enumerate() {
                assert!(!tr(*m).is_empty());
                assert!(keys[i + 1..].iter().all(|(k2, _)| k2 != k), "{k}");
            }
        }
    }

    #[test]
    fn hint_contains_run_and_quit() {
        let h = status_hint();
        assert!(h.contains(&format!("F5 / Ctrl+Enter {}", tr(Msg::KeyRun))));
        assert!(h.contains(tr(Msg::KeyQuit)));
        assert_eq!(HINT_KEYS.len(), h.split("  ").count());
    }

    #[test]
    fn hint_starts_with_help_and_quit_within_80_columns() {
        use unicode_width::UnicodeWidthStr;
        let h = status_hint();
        let head = format!("F12 / ? {}  Ctrl+Q {}", tr(Msg::KeyHelp), tr(Msg::KeyQuit));
        assert!(h.starts_with(&head), "{h}");
        // Help and Quit must stay visible on an 80-column status bar even
        // when a message takes the right half.
        assert!(head.width() < 40, "{head}");
    }
}
