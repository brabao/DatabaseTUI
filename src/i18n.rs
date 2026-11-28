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
    /// Title of the Output panel.
    OutputTitle,
    /// Hint shown when no query has been executed yet.
    OutputEmpty,
    /// Title suffix shown while the Output panel is filtered by connection.
    OutputFilterConnection,
    /// Summary of a SELECT: rows returned.
    OutputRows,
    /// Summary of an INSERT: rows inserted.
    OutputInserted,
    /// Summary of an UPDATE: rows updated.
    OutputUpdated,
    /// Summary of a DELETE: rows deleted.
    OutputDeleted,
    /// Summary of a successful statement without a row count.
    OutputOk,
    /// Summary of a failed statement.
    OutputError,
    /// Summary of a cancelled statement.
    OutputCancelled,
    /// Title of the Files panel.
    FilesTitle,
    /// Hint shown when the workspace has no files.
    FilesEmpty,
    /// Title of the Databases panel.
    DbTreeTitle,
    /// Hint shown when there are no saved connections.
    DbTreeEmpty,
    /// Suffix of a tree node whose metadata is being loaded.
    DbTreeLoading,
    /// Tree folder listing a table's columns.
    FolderColumns,
    /// Tree folder listing a table's keys.
    FolderKeys,
    /// Tree folder listing a table's indexes.
    FolderIndexes,
    /// Suffix marking a view in the tree.
    ViewSuffix,
    /// Marker of a unique index in the tree.
    IndexUnique,
    /// Result panel title for a query; args `n`, `more` (`+` or empty), `ms`.
    ResultTitle,
    /// Result panel title for a data-changing statement; args `n`, `ms`.
    ResultAffected,
    /// Result panel title for a statement that returned nothing; arg `ms`.
    ResultDone,
    /// Result panel title when nothing has run yet.
    ResultTitleEmpty,
    /// Hint shown in the result panel before any query runs.
    ResultHint,
    /// Prefix of an error message in the result panel.
    ResultErrorPrefix,
    /// Key help: run statement.
    KeyRun,
    /// Key help: cancel run.
    KeyCancel,
    /// Key help: choose connection.
    KeyConnection,
    /// Key help: new console.
    KeyNewConsole,
    /// Key help: close tab.
    KeyCloseTab,
    /// Key help: next tab.
    KeyNextTab,
    /// Key help: previous tab.
    KeyPrevTab,
    /// Key help: save.
    KeySave,
    /// Key help: quit.
    KeyQuit,
    /// Key help: help.
    KeyHelp,
    /// Key help: toggle files.
    KeyToggleFiles,
    /// Key help: toggle databases.
    KeyToggleDatabases,
    /// Key help: toggle result.
    KeyToggleResult,
    /// Key help: toggle output.
    KeyToggleOutput,
    /// Key help: editor fullscreen.
    KeyFullscreen,
    /// Key help: cycle focus (outside editor).
    KeyFocusCycle,
    /// Key help: move focus.
    KeyFocusMove,
    /// Key help: back to editor.
    KeyBackToEditor,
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
        (Locale::En, Msg::DbTreeTitle) => "Databases",
        (Locale::PtBr, Msg::DbTreeTitle) => "Bancos",
        (Locale::En, Msg::DbTreeEmpty) => "No connections. Press a to add one.",
        (Locale::PtBr, Msg::DbTreeEmpty) => "Sem conexões. Tecle a para criar.",
        (Locale::En, Msg::DbTreeLoading) => "loading…",
        (Locale::PtBr, Msg::DbTreeLoading) => "carregando…",
        (Locale::En, Msg::FolderColumns) => "columns",
        (Locale::PtBr, Msg::FolderColumns) => "colunas",
        (Locale::En, Msg::FolderKeys) => "keys",
        (Locale::PtBr, Msg::FolderKeys) => "chaves",
        (Locale::En, Msg::FolderIndexes) => "indexes",
        (Locale::PtBr, Msg::FolderIndexes) => "índices",
        (Locale::En | Locale::PtBr, Msg::ViewSuffix) => "(view)",
        (Locale::En | Locale::PtBr, Msg::IndexUnique) => "unique",
        (Locale::En, Msg::ResultTitle) => "Result — {n} rows{more} · {ms} ms",
        (Locale::PtBr, Msg::ResultTitle) => "Result — {n} linhas{more} · {ms} ms",
        (Locale::En, Msg::ResultAffected) => "{n} rows affected · {ms} ms",
        (Locale::PtBr, Msg::ResultAffected) => "{n} linhas afetadas · {ms} ms",
        (Locale::En, Msg::ResultDone) => "Done · {ms} ms",
        (Locale::PtBr, Msg::ResultDone) => "Concluído · {ms} ms",
        (Locale::En | Locale::PtBr, Msg::ResultTitleEmpty) => "Result",
        (Locale::En, Msg::ResultHint) => "No result yet. Press F5 to run.",
        (Locale::PtBr, Msg::ResultHint) => "Sem resultado. Tecle F5 para executar.",
        (Locale::En, Msg::OutputTitle) => "Output",
        (Locale::PtBr, Msg::OutputTitle) => "Saída",
        (Locale::En, Msg::OutputEmpty) => "No queries executed yet.",
        (Locale::PtBr, Msg::OutputEmpty) => "Nenhuma consulta executada.",
        (Locale::En, Msg::OutputFilterConnection) => "filter: connection",
        (Locale::PtBr, Msg::OutputFilterConnection) => "filtro: conexão",
        (Locale::En, Msg::OutputRows) => "{n} rows",
        (Locale::PtBr, Msg::OutputRows) => "{n} linhas",
        (Locale::En, Msg::OutputInserted) => "{n} inserted",
        (Locale::PtBr, Msg::OutputInserted) => "{n} inseridas",
        (Locale::En, Msg::OutputUpdated) => "{n} updated",
        (Locale::PtBr, Msg::OutputUpdated) => "{n} atualizadas",
        (Locale::En, Msg::OutputDeleted) => "{n} deleted",
        (Locale::PtBr, Msg::OutputDeleted) => "{n} apagadas",
        (Locale::En, Msg::OutputOk) => "ok",
        (Locale::PtBr, Msg::OutputOk) => "ok",
        (Locale::En, Msg::OutputError) => "error: {msg}",
        (Locale::PtBr, Msg::OutputError) => "erro: {msg}",
        (Locale::En, Msg::OutputCancelled) => "cancelled",
        (Locale::PtBr, Msg::OutputCancelled) => "cancelada",
        (Locale::En, Msg::ResultErrorPrefix) => "Error: ",
        (Locale::PtBr, Msg::ResultErrorPrefix) => "Erro: ",
        (Locale::En, Msg::KeyRun) => "Run statement",
        (Locale::PtBr, Msg::KeyRun) => "Executar",
        (Locale::En, Msg::KeyCancel) => "Cancel run",
        (Locale::PtBr, Msg::KeyCancel) => "Cancelar execução",
        (Locale::En, Msg::KeyConnection) => "Choose connection",
        (Locale::PtBr, Msg::KeyConnection) => "Escolher conexão",
        (Locale::En, Msg::KeyNewConsole) => "New console",
        (Locale::PtBr, Msg::KeyNewConsole) => "Novo console",
        (Locale::En, Msg::KeyCloseTab) => "Close tab",
        (Locale::PtBr, Msg::KeyCloseTab) => "Fechar aba",
        (Locale::En, Msg::KeyNextTab) => "Next tab",
        (Locale::PtBr, Msg::KeyNextTab) => "Próxima aba",
        (Locale::En, Msg::KeyPrevTab) => "Previous tab",
        (Locale::PtBr, Msg::KeyPrevTab) => "Aba anterior",
        (Locale::En, Msg::KeySave) => "Save",
        (Locale::PtBr, Msg::KeySave) => "Salvar",
        (Locale::En, Msg::KeyQuit) => "Quit",
        (Locale::PtBr, Msg::KeyQuit) => "Sair",
        (Locale::En, Msg::KeyHelp) => "Help",
        (Locale::PtBr, Msg::KeyHelp) => "Ajuda",
        (Locale::En, Msg::KeyToggleFiles) => "Toggle Files",
        (Locale::PtBr, Msg::KeyToggleFiles) => "Alternar Arquivos",
        (Locale::En, Msg::KeyToggleDatabases) => "Toggle Databases",
        (Locale::PtBr, Msg::KeyToggleDatabases) => "Alternar Bancos",
        (Locale::En, Msg::KeyToggleResult) => "Toggle Result",
        (Locale::PtBr, Msg::KeyToggleResult) => "Alternar Resultado",
        (Locale::En, Msg::KeyToggleOutput) => "Toggle Output",
        (Locale::PtBr, Msg::KeyToggleOutput) => "Alternar Saída",
        (Locale::En, Msg::KeyFullscreen) => "Editor fullscreen",
        (Locale::PtBr, Msg::KeyFullscreen) => "Editor em tela cheia",
        (Locale::En, Msg::KeyFocusCycle) => "Cycle focus (outside editor)",
        (Locale::PtBr, Msg::KeyFocusCycle) => "Mudar foco (fora do editor)",
        (Locale::En, Msg::KeyFocusMove) => "Move focus",
        (Locale::PtBr, Msg::KeyFocusMove) => "Mover foco",
        (Locale::En, Msg::KeyBackToEditor) => "Back to editor",
        (Locale::PtBr, Msg::KeyBackToEditor) => "Voltar ao editor",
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
