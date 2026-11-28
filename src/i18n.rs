//! Internationalisation: every user-visible string goes through [`tr`] / [`trf`].
//!
//! To add a string, add a [`Msg`] variant and give it a translation in both
//! locales inside [`tr`]; the exhaustive `match` makes the compiler enforce it.

use std::fmt::Display;
use std::sync::OnceLock;

/// A supported interface language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    /// English (default).
    En,
    /// Brazilian Portuguese.
    PtBr,
}

static LOCALE: OnceLock<Locale> = OnceLock::new();

/// Sets the process-wide locale. Only the first call has any effect.
pub fn init(locale: Locale) {
    let _ = LOCALE.set(locale);
}

/// Returns the process-wide locale, or [`Locale::En`] if [`init`] was not called.
pub fn locale() -> Locale {
    LOCALE.get().copied().unwrap_or(Locale::En)
}

/// Chooses the locale from the `language` config value, falling back to the
/// `LANG`/`LC_ALL` environment value. Anything starting with `pt` is pt-BR.
pub fn detect(config_language: Option<&str>, env_lang: Option<&str>) -> Locale {
    let from = |s: &str| {
        if s.trim().to_ascii_lowercase().starts_with("pt") {
            Locale::PtBr
        } else {
            Locale::En
        }
    };
    match (config_language, env_lang) {
        (Some(c), _) => from(c),
        (None, Some(e)) => from(e),
        (None, None) => Locale::En,
    }
}

/// Identifies one translatable interface string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Msg {
    /// Shown instead of the UI when the terminal is smaller than 80x24.
    TerminalTooSmall,
    /// Title of the Files panel.
    FilesTitle,
    /// Hint shown when the workspace has no files.
    FilesEmpty,
}

/// Returns the text for `msg` in the current locale.
pub fn tr(msg: Msg) -> &'static str {
    match (locale(), msg) {
        (Locale::En, Msg::TerminalTooSmall) => "Terminal too small (min. 80×24)",
        (Locale::PtBr, Msg::TerminalTooSmall) => "Terminal pequeno demais (mín. 80×24)",
        (Locale::En, Msg::FilesTitle) => "Files",
        (Locale::PtBr, Msg::FilesTitle) => "Arquivos",
        (Locale::En, Msg::FilesEmpty) => "No files. Press a to create one.",
        (Locale::PtBr, Msg::FilesEmpty) => "Sem arquivos. Tecle a para criar.",
    }
}

/// Like [`tr`], replacing each `{name}` placeholder with the matching argument.
pub fn trf(msg: Msg, args: &[(&str, &dyn Display)]) -> String {
    format_template(tr(msg), args)
}

fn format_template(template: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = template.to_string();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), &value.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_locale() {
        assert_eq!(detect(Some("pt-BR"), None), Locale::PtBr);
        assert_eq!(detect(None, Some("pt_BR.UTF-8")), Locale::PtBr);
        assert_eq!(detect(Some("en"), Some("pt_BR.UTF-8")), Locale::En);
        assert_eq!(detect(None, Some("C")), Locale::En);
        assert_eq!(detect(None, None), Locale::En);
    }

    #[test]
    fn trf_replaces_named_args() {
        assert_eq!(super::format_template("{n} rows", &[("n", &3)]), "3 rows");
    }
}
