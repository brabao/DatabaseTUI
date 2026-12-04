//! `.editorconfig` support: resolves per-file indentation and save-time
//! settings, restricted to the files inside the workspace.

use std::borrow::Cow;
use std::path::Path;

use ec4rs::property::{
    FinalNewline, IndentSize, IndentStyle, MaxLineLen, TabWidth, TrimTrailingWs,
};
use ec4rs::{ConfigFiles, Properties, PropertiesSource};

use crate::config::settings::{EditorDefaults, IndentStyle as DefaultStyle};

/// Effective editor settings of one buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorSettings {
    /// Indent with tab characters instead of spaces.
    pub indent_tabs: bool,
    /// Width of one indent level when indenting with spaces.
    pub indent_size: usize,
    /// Display width of a tab character.
    pub tab_width: usize,
    /// Ensure a final newline when saving.
    pub insert_final_newline: bool,
    /// Strip trailing spaces and tabs when saving.
    pub trim_trailing_whitespace: bool,
    /// The `max_line_length` of `.editorconfig`: `Some(n)` for a limit,
    /// `None` for `off` (no limit). Only meaningful when
    /// [`EditorSettings::max_line_length_set`] is true.
    pub max_line_length: Option<usize>,
    /// Whether `.editorconfig` said anything valid about `max_line_length`.
    /// When false, the formatter uses the `[format]` table of `config.toml`
    /// (see [`EditorSettings::line_limit`]). A flag rather than an
    /// `Option<Option<usize>>` so the three cases (unset, off, limit) read
    /// clearly at the call sites.
    pub max_line_length_set: bool,
}

impl EditorSettings {
    /// The width the formatter wraps at: the `.editorconfig` value when it
    /// gave one (`None` for `off`), else `fallback` (the `[format]`
    /// `max_line_length`).
    pub fn line_limit(&self, fallback: usize) -> Option<usize> {
        if self.max_line_length_set {
            self.max_line_length
        } else {
            Some(fallback)
        }
    }

    /// The settings given by the `[editor]` defaults alone.
    pub fn from_defaults(d: &EditorDefaults) -> Self {
        let indent_size = d.indent_size.max(1);
        EditorSettings {
            indent_tabs: d.indent_style == DefaultStyle::Tab,
            indent_size,
            tab_width: d.tab_width.unwrap_or(indent_size).max(1),
            insert_final_newline: d.insert_final_newline,
            trim_trailing_whitespace: d.trim_trailing_whitespace,
            max_line_length: None,
            max_line_length_set: false,
        }
    }
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self::from_defaults(&EditorDefaults::default())
    }
}

/// Settings for `file`: the `.editorconfig` files from `workspace_root` down
/// to the file's folder (files above the root are ignored) over `defaults`.
/// Missing or invalid properties, and any ec4rs error, fall back to defaults.
pub fn resolve(file: &Path, workspace_root: &Path, defaults: &EditorDefaults) -> EditorSettings {
    let base = EditorSettings::from_defaults(defaults);
    let Ok(files) = ConfigFiles::open(file, None::<&Path>) else {
        return base;
    };
    let mut props = Properties::new();
    let abs = if file.is_relative() {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(file),
            Err(_) => return base,
        }
    } else {
        file.to_path_buf()
    };
    for mut cf in files {
        if !cf
            .path
            .parent()
            .is_some_and(|dir| dir.starts_with(workspace_root))
        {
            continue;
        }
        if (&mut cf).apply_to(&mut props, &abs).is_err() {
            return base;
        }
    }
    // Derive indent/tab sizes per the spec (`tab` aliases and fallbacks).
    props.use_fallbacks();
    let mut s = base;
    if let Ok(style) = props.get::<IndentStyle>() {
        s.indent_tabs = style == IndentStyle::Tabs;
    }
    let tab_given = if let Ok(TabWidth::Value(n)) = props.get::<TabWidth>() {
        Some(n).filter(|n| *n > 0)
    } else {
        None
    };
    let size_given = match props.get::<IndentSize>() {
        Ok(IndentSize::Value(n)) if n > 0 => Some(n),
        _ => None,
    };
    if let Some(n) = size_given {
        s.indent_size = n;
        if tab_given.is_none() && defaults.tab_width.is_none() {
            s.tab_width = n;
        }
    }
    if let Some(n) = tab_given {
        s.tab_width = n;
        if matches!(props.get::<IndentSize>(), Ok(IndentSize::UseTabWidth)) {
            s.indent_size = n;
        }
    }
    if let Ok(FinalNewline::Value(b)) = props.get::<FinalNewline>() {
        s.insert_final_newline = b;
    }
    if let Ok(TrimTrailingWs::Value(b)) = props.get::<TrimTrailingWs>() {
        s.trim_trailing_whitespace = b;
    }
    match props.get::<MaxLineLen>() {
        Ok(MaxLineLen::Value(n)) if n > 0 => {
            s.max_line_length = Some(n);
            s.max_line_length_set = true;
        }
        Ok(MaxLineLen::Off) => {
            s.max_line_length = None;
            s.max_line_length_set = true;
        }
        _ => {}
    }
    s
}

/// Applies the save-time rules to `text`; borrowed when nothing changes.
pub fn apply_on_save<'a>(text: &'a str, s: &EditorSettings) -> Cow<'a, str> {
    if !s.trim_trailing_whitespace && !s.insert_final_newline {
        return Cow::Borrowed(text);
    }
    let mut out = if s.trim_trailing_whitespace {
        text.split('\n')
            .map(|l| l.trim_end_matches([' ', '\t']))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        text.to_string()
    };
    if s.insert_final_newline && !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if out == text {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT_CFG: &str = "root = true\n[*.sql]\nindent_style = tab\nindent_size = 2\n\
                            insert_final_newline = true\ntrim_trailing_whitespace = true\n";

    #[test]
    fn resolves_sql_section_and_nested_override() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().canonicalize().unwrap();
        std::fs::create_dir(ws.join("sub")).unwrap();
        std::fs::write(ws.join(".editorconfig"), ROOT_CFG).unwrap();
        std::fs::write(
            ws.join("sub/.editorconfig"),
            "[*.sql]\nindent_style = space\n",
        )
        .unwrap();
        let d = EditorDefaults::default();

        let a = resolve(&ws.join("a.sql"), &ws, &d);
        assert!(a.indent_tabs);
        assert_eq!(a.indent_size, 2);
        assert_eq!(a.tab_width, 2);
        assert!(a.insert_final_newline && a.trim_trailing_whitespace);

        let b = resolve(&ws.join("sub/b.sql"), &ws, &d);
        assert!(!b.indent_tabs);
        assert_eq!(b.indent_size, 2);

        // A file the sections do not match keeps the defaults.
        assert_eq!(
            resolve(&ws.join("a.txt"), &ws, &d),
            EditorSettings::default()
        );
    }

    #[test]
    fn tab_width_and_indent_size_tab() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().canonicalize().unwrap();
        std::fs::write(
            ws.join(".editorconfig"),
            "root = true\n[*.sql]\nindent_size = tab\ntab_width = 8\n[*.txt]\ntab_width = 3\n\
             indent_size = 2\n[*.md]\nindent_size = bogus\n",
        )
        .unwrap();
        let d = EditorDefaults::default();
        let a = resolve(&ws.join("a.sql"), &ws, &d);
        assert_eq!((a.indent_size, a.tab_width), (8, 8));
        let t = resolve(&ws.join("a.txt"), &ws, &d);
        assert_eq!((t.indent_size, t.tab_width), (2, 3));
        assert_eq!(
            resolve(&ws.join("a.md"), &ws, &d),
            EditorSettings::default()
        );
    }

    #[test]
    fn ignores_files_above_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().canonicalize().unwrap();
        let ws = outer.join("ws");
        std::fs::create_dir(&ws).unwrap();
        std::fs::write(outer.join(".editorconfig"), "[*]\nindent_style = tab\n").unwrap();
        let d = EditorDefaults::default();
        assert_eq!(
            resolve(&ws.join("a.sql"), &ws, &d),
            EditorSettings::default()
        );
    }

    #[test]
    fn apply_on_save_trims_and_adds_newline() {
        let on = EditorSettings {
            insert_final_newline: true,
            trim_trailing_whitespace: true,
            ..EditorSettings::default()
        };
        assert_eq!(apply_on_save("a  \nb\t", &on), "a\nb\n");
        assert_eq!(apply_on_save("", &on), "");
        assert!(matches!(apply_on_save("a\n", &on), Cow::Borrowed(_)));
        let off = EditorSettings::default();
        assert!(matches!(
            apply_on_save("a  \nb\t", &off),
            Cow::Borrowed("a  \nb\t")
        ));
    }

    #[test]
    fn max_line_length() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().canonicalize().unwrap();
        std::fs::write(
            ws.join(".editorconfig"),
            "root = true\n[*.sql]\nmax_line_length = 80\n[*.txt]\nmax_line_length = off\n\
             [*.md]\nmax_line_length = bogus\n",
        )
        .unwrap();
        let d = EditorDefaults::default();
        let a = resolve(&ws.join("a.sql"), &ws, &d);
        assert_eq!((a.max_line_length, a.max_line_length_set), (Some(80), true));
        assert_eq!(a.line_limit(120), Some(80));
        let t = resolve(&ws.join("a.txt"), &ws, &d);
        assert_eq!((t.max_line_length, t.max_line_length_set), (None, true));
        assert_eq!(t.line_limit(120), None);
        // Absent or invalid: the `config.toml` value decides.
        for f in ["a.rs", "a.md"] {
            let u = resolve(&ws.join(f), &ws, &d);
            assert!(!u.max_line_length_set, "{f}");
            assert_eq!(u.line_limit(120), Some(120));
        }
    }
}
