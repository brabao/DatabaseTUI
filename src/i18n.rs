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
    #[cfg(test)]
    if let Some(l) = TEST_LOCALE.with(std::cell::Cell::get) {
        return l;
    }
    LOCALE.get().copied().unwrap_or(Locale::En)
}

#[cfg(test)]
thread_local! {
    /// The locale [`with_locale`] puts in place on this thread.
    static TEST_LOCALE: std::cell::Cell<Option<Locale>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with locale `l` on this thread (tests: the process-wide locale
/// is set once, by whichever test runs first).
#[cfg(test)]
pub(crate) fn with_locale<T>(l: Locale, f: impl FnOnce() -> T) -> T {
    let before = TEST_LOCALE.with(|c| c.replace(Some(l)));
    let out = f();
    TEST_LOCALE.with(|c| c.set(before));
    out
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
    /// Marker on Output entries run by the AI agent.
    OutputAgentMark,
    /// Output: marks a run of the `databasetui query` command line.
    OutputCliMark,
    /// Mark of a history entry run by the MCP server.
    OutputMcpMark,
    /// Hint shown when the filter or the search hides every execution.
    OutputNoMatch,
    /// Title suffix shown while the Output panel is filtered by connection.
    OutputFilterConnection,
    /// Title suffix shown while the Output panel is filtered by editor tab.
    OutputFilterTab,
    /// Summary of a SELECT: rows returned.
    OutputRows,
    /// Summary of a SELECT whose result has more rows than were loaded.
    OutputRowsMore,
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
    /// History: after a failed or cancelled MongoDB script that may have left something,
    /// with a leading space.
    HistoryMayHaveStayed,
    /// Output: before the outcome of a run that says [`Msg::HistoryMayHaveStayed`], with a
    /// trailing space.
    OutputPartial,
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
    /// Tree folder listing a MongoDB collection's sampled fields.
    FolderFields,
    /// Tree folder listing a table's keys.
    FolderKeys,
    /// Tree folder listing a table's indexes.
    FolderIndexes,
    /// Suffix marking a view in the tree.
    ViewSuffix,
    /// Marker of a unique index in the tree.
    IndexUnique,
    /// Marker of a TTL index in the tree; arg `secs` (seconds until a
    /// document expires).
    IndexTtl,
    /// Marker of a partial index in the tree.
    IndexPartial,
    /// A result's row count in the status bar's summary; args `n`, `more`
    /// (`+` when more rows exist, else empty).
    ResultTitle,
    /// The summary of a result whose run was stopped, after its rows.
    ResultStopped,
    /// The summary of a statement that failed.
    ResultError,
    /// Result panel title for a data-changing statement; arg `n`.
    ResultAffected,
    /// Result panel title for a statement that returned nothing.
    ResultDone,
    /// Result panel title while a statement runs and has sent no columns yet.
    ResultRunning,
    /// A result panel title with the execution time; args `title`, `ms`.
    ResultTimed,
    /// Result panel title when nothing has run yet.
    ResultTitleEmpty,
    /// Hint shown in the result panel before any query runs; arg `key`.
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
    /// Key help: command palette.
    KeyCommandPalette,
    /// Key help: find in the editor.
    KeyFind,
    /// Key help: find and replace in the editor.
    KeyReplace,
    /// Find bar: label of the search field.
    FindLabel,
    /// Find bar: label of the replacement field.
    ReplaceLabel,
    /// Find bar: the pattern is not a valid regex (`{msg}`).
    FindInvalidRegex,
    /// Find bar: the pattern matches nothing.
    FindNoMatch,
    /// Status after replacing all matches (`{n}`).
    ReplacedCount,
    /// Command palette title.
    PaletteTitle,
    /// Command palette hint.
    PaletteHint,
    /// Command palette: nothing matches.
    PaletteNoMatch,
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
    /// Key help: move the divider left.
    KeyResizeLeft,
    /// Key help: move the divider right.
    KeyResizeRight,
    /// Key help: move the divider up.
    KeyResizeUp,
    /// Key help: move the divider down.
    KeyResizeDown,
    /// Key help: reset the panel sizes.
    KeyResetLayout,
    /// Palette: focus the next panel.
    KeyFocusNext,
    /// Palette: focus the previous panel.
    KeyFocusPrev,
    /// Palette: focus the panel to the left.
    KeyFocusLeft,
    /// Palette: focus the panel to the right.
    KeyFocusRight,
    /// Palette: focus the panel above.
    KeyFocusUp,
    /// Palette: focus the panel below.
    KeyFocusDown,
    /// Key help: back to editor.
    KeyBackToEditor,
    /// Help section title of the global shortcuts.
    HelpGlobal,
    /// Key help (Files): open a file or expand a folder.
    KeyOpenExpand,
    /// Key help (Files): new file.
    KeyNewFile,
    /// Key help (Files): new folder.
    KeyNewFolder,
    /// Key help (Files): rename.
    KeyRename,
    /// Key help (Files): delete.
    KeyDelete,
    /// Key help (Databases): expand a node.
    KeyExpand,
    /// Key help (Databases): new connection.
    KeyNewConnection,
    /// Key help (Databases): edit the connection.
    KeyEditConnection,
    /// Key help (Databases): delete the connection.
    KeyDeleteConnection,
    /// Key help (Databases): reload the connection's metadata.
    KeyReloadConnection,
    /// Key help (Databases): open a console on the selected connection.
    KeyNewConsoleHere,
    /// Key help (Output): open the SQL in a new console.
    KeyReopenSql,
    /// Key help (Result): show the previous result tab.
    KeyPrevResult,
    /// Key help (Result): show the next result tab.
    KeyNextResult,
    /// Key help (Output): switch the filter.
    KeyOutputFilter,
    /// Key help (Output): search the history.
    KeyOutputSearch,
    /// Key help (Files, Databases): filter the tree.
    KeyTreeFilter,
    /// Status warning: the Files filter only covers the first entries.
    FilterTruncated,
    /// Key help (Result): select every loaded cell.
    KeySelectAll,
    /// Key help (Result): select the whole columns of the selection.
    KeySelectColumn,
    /// Status bar, selection aggregates: the sum's name.
    AggSum,
    /// Status bar, selection aggregates: the average's name.
    AggAvg,
    /// Status bar, selection aggregates: the minimum's name.
    AggMin,
    /// Status bar, selection aggregates: the maximum's name.
    AggMax,
    /// Status bar, selection aggregates: the count's name.
    AggCount,
    /// Status bar, selection aggregates: only the loaded rows count.
    AggPartial,
    /// Key help (Result): search the grid.
    KeyResultSearch,
    /// Key help (Result): next match of the grid search.
    KeyNextMatch,
    /// Key help (Result): previous match of the grid search.
    KeyPrevMatch,
    /// Status warning: no cell matches the grid search.
    GridNoMatch,
    /// Status warning: `n`/`N` without a grid search.
    GridNoSearch,
    /// Status: a grid search stopped early on a huge result; `n` goes on.
    GridSearchContinues,
    /// Navigation help: one row up.
    NavUp,
    /// Navigation help: one row down.
    NavDown,
    /// Navigation help: left (previous column, collapse, parent).
    NavLeft,
    /// Navigation help: right (next column, expand, open).
    NavRight,
    /// Navigation help: page up.
    NavPageUp,
    /// Navigation help: page down.
    NavPageDown,
    /// Navigation help: the start (first column in the grid).
    NavHome,
    /// Navigation help: the end (last column in the grid).
    NavEnd,
    /// Navigation help: the first row.
    NavTop,
    /// Navigation help: the last row.
    NavBottom,
    /// Navigation help: row n (vim `{n}G`).
    NavRow,
    /// Help section title of the navigation keys.
    HelpNavigation,
    /// Help section: the vim keymap's keys.
    HelpVim,
    /// Help section: the completion list's keys.
    HelpCompletion,
    /// Completion help: `Ctrl+Space / Ctrl+@`.
    CompletionHelpOpen,
    /// Completion help: `Enter / Ctrl+Y`.
    CompletionHelpAccept,
    /// Completion help: `Tab`.
    CompletionHelpReplace,
    /// Completion help: `↑ / ↓ / Ctrl+N / Ctrl+P`.
    CompletionHelpMove,
    /// Completion help: `Esc / Ctrl+E`.
    CompletionHelpClose,
    /// Completion help: `prefix+Tab`.
    CompletionHelpSnippetExpand,
    /// Completion help: `Tab / Shift+Tab` in a snippet.
    CompletionHelpSnippetFields,
    /// Completion help note: the palette key works while the list is
    /// closed; arg `key` (the palette's key).
    CompletionHelpPaletteNote,
    /// Completion help note (vim only): the keys in insert mode; arg `key`
    /// (the palette's key).
    CompletionHelpVimNote,
    /// Result grid help with vim: `v / V / Ctrl+v`.
    GridHelpVisual,
    /// Result grid help with vim: `o`.
    GridHelpOtherCorner,
    /// Result grid help with vim: `Esc`.
    GridHelpLeaveVisual,
    /// Vim help: `i a I A o O`.
    VimHelpInsert,
    /// Vim help: `v V Ctrl+v`.
    VimHelpVisual,
    /// Vim help: `u / Ctrl+r`.
    VimHelpUndo,
    /// Vim help: `.`.
    VimHelpRepeat,
    /// Vim help: `gv`.
    VimHelpReselect,
    /// Vim help: `/ ? n N * #`.
    VimHelpSearch,
    /// Vim help: `<Space>r`.
    VimHelpRun,
    /// Vim help: `<Space>e`.
    VimHelpExplain,
    /// Vim help: `<Space>E`.
    VimHelpExplainAnalyze,
    /// Vim help: `<Space>f`.
    VimHelpFormat,
    /// Vim help: `={motion} / == / =`.
    VimHelpFormatLines,
    /// Vim help: `:w`.
    VimHelpWrite,
    /// Vim help: `:q`.
    VimHelpQuit,
    /// Vim help: `:q!`.
    VimHelpQuitForce,
    /// Vim help: `:wq`.
    VimHelpWriteQuit,
    /// Vim help: `:e {file}`.
    VimHelpEdit,
    /// Vim help: `:{N}`.
    VimHelpGoto,
    /// Vim help: `:s/a/b/g`.
    VimHelpSubstitute,
    /// Vim help: `:noh`.
    VimHelpNoHl,
    /// Shown when there is no statement to run.
    NoStatement,
    /// Shown when cancelling while nothing runs.
    NothingRunning,
    /// Status message after a run was cancelled.
    RunCancelled,
    /// A connection could not be opened; arg `msg`.
    ConnectFailed,
    /// A Docker-linked connection's container does not exist.
    DockerNotFound,
    /// A Docker-linked connection's container is stopped.
    DockerNotRunning,
    /// A Docker-linked connection's container does not publish the port.
    DockerNotPublished,
    /// Docker could not be asked; the saved host and port were used.
    DockerFallback,
    /// An unsupported operation; arg `msg`.
    Unsupported,
    /// A connection needs a password and none is known.
    PasswordRequired,
    /// The server rejected the credentials; arg `msg`.
    AuthFailed,
    /// Connecting took longer than the connect timeout.
    ConnectTimeout,
    /// An open connection dropped; arg `msg`.
    ConnectionLost,
    /// A statement that cannot run inside the open transaction was refused.
    TxBlocksStatement,
    /// A `COMMIT` of a failed transaction rolled it back (PostgreSQL).
    TxFailedRolledBack,
    /// A `COPY ... FROM STDIN` / `TO STDOUT` was refused: the client side of
    /// COPY is not supported.
    CopyClientUnsupported,
    /// The server is not the product the connection is marked as (MySQL
    /// vs MariaDB); args `chosen` and `server`.
    KindMismatch,
    /// A statement (a MySQL `CALL`) returned more result sets than the
    /// first, which were not shown; arg `n`.
    ExtraResultsDropped,
    /// A cancellation request could not be made; arg `msg`.
    CancelFailed,
    /// A cancellation request did not answer and the connection was closed.
    CancelTimeout,
    /// The server is older than the oldest supported version; args
    /// `product`, `version` and `min`.
    ServerTooOld,
    /// The connection dropped with a transaction open, which the server
    /// rolled back.
    TxLost,
    /// A session worker panicked; arg `message`.
    WorkerDied,
    /// A pending result is being read to its end and dropped (cancelling
    /// it would abort the open transaction).
    Draining,
    /// Commit or Rollback with no transaction open in the active tab.
    NoTransaction,
    /// Status: the transaction the dialog asked about ended before the answer, and another is
    /// open now.
    TxAskedOver,
    /// Title of the dialog asking what to do with an open transaction.
    TxCloseTitle,
    /// The dialog's question; arg `tab` (the tab's title).
    TxCloseMessage,
    /// The dialog's question about the agent's transaction; arg `tab` (the
    /// editor tab's title).
    TxCloseAgentMessage,
    /// Key hint of the transaction dialog.
    TxCloseHint,
    /// The commit or rollback asked by the transaction dialog did not
    /// answer in time; the action was not done.
    TxWaitTimeout,
    /// The commit or rollback asked by the transaction dialog is waiting
    /// for its answer.
    TxBusy,
    /// An action was not done because the transaction dialog's commit or
    /// rollback is still waiting for its answer.
    TxBusyRefused,
    /// A commit succeeded.
    TxCommitted,
    /// A rollback succeeded.
    TxRolledBack,
    /// Status after switching the transaction mode; arg `name`.
    TxModeNow,
    /// Name of the autocommit mode.
    TxModeAutoName,
    /// Name of the manual transaction mode.
    TxModeManualName,
    /// Confirmation of `F9` while a result is drained in a transaction.
    AbortTxConfirm,
    /// Confirmation of a new run while a statement runs inside an open
    /// transaction (any engine but MySQL and MariaDB).
    RerunAbortsTx,
    /// Title of the database step of the tab's connection picker; arg `name`.
    DatabasePickerTitle,
    /// Hint of the database step of the picker.
    DatabasePickerHint,
    /// The database step's list is empty (or could not be loaded).
    DatabasePickerEmpty,
    /// The tab's connection no longer exists.
    UnknownConnection,
    /// History could not be opened or written; arg `msg`.
    HistoryUnavailable,
    /// `config.toml` could not be read; arg `msg`.
    ConfigInvalid,
    /// A `[ai]` setting is invalid and its default is used; args `key`, `value`.
    AiSettingInvalid,
    /// A provider `kind` that is recognized but not supported yet; args `key`, `kind`.
    AiProviderUnsupported,
    /// The provider rejected the API key.
    AiErrorAuth,
    /// The provider is rate limiting requests.
    AiErrorRateLimited,
    /// The provider is overloaded.
    AiErrorOverloaded,
    /// The provider rejected the request; arg `msg`.
    AiErrorBadRequest,
    /// Network failure talking to the provider; arg `msg`.
    AiErrorNetwork,
    /// The provider's reply was not understood; arg `msg`.
    AiErrorProtocol,
    /// Title of the AI tab of the bottom dock.
    AiTitle,
    /// The AI tab of a tab without connection; arg `key` (the picker's).
    AiNoConnection,
    /// No API key for the AI provider.
    AiNoKey,
    /// Title of the API key dialog.
    AiKeyTitle,
    /// What the API key dialog asks for.
    AiKeyIntro,
    /// The key of the environment variable rules over the saved one.
    AiKeyEnvWins,
    /// The label before the masked key.
    AiKeyLabel,
    /// Keys of the API key dialog.
    AiKeyHint,
    /// The keyring is being asked for the API key.
    AiKeyChecking,
    /// The API key dialog got an empty key.
    AiKeyEmpty,
    /// The key could not go to the keyring: it lives in memory only.
    AiKeyMemoryOnly,
    /// The saved key was deleted.
    AiKeyDeleted,
    /// The user declined the first-use notice: the question was not sent.
    AiNoticeDeclined,
    /// The provider rejected the key; arg `key` (the "set the key" key).
    AiAuthHint,
    /// Title of the first-use notice of the AI agent.
    AiNoticeTitle,
    /// What the first-use notice says; arg `provider`.
    AiNoticeBody,
    /// What the notice adds for OpenRouter.
    AiNoticeRouter,
    /// What the notice adds for a model of this machine; arg `url`.
    AiNoticeLocal,
    /// What the notice adds for an Ollama server elsewhere; arg `url`.
    AiNoticeServer,
    /// What the notice adds for one of Ollama's cloud models.
    AiNoticeCloud,
    /// The AI tab uses Ollama and no model was chosen.
    AiNoModel,
    /// The key dialog was asked for a provider that takes none; arg `provider`.
    AiKeyNotNeeded,
    /// Price column: the model runs on the user's own machine or server.
    AiModelsLocal,
    /// Price column: the model is paid by an Ollama account.
    AiModelsCloud,
    /// The Ollama server is asked about its models before a question.
    AiModelsChecking,
    /// An Ollama server has no model that can call tools.
    AiModelsNoneLocal,
    /// Nothing answers at the Ollama server's address; arg `url`.
    AiErrorNotRunning,
    /// Title of the model list.
    AiModelsTitle,
    /// Keys of the model list.
    AiModelsHint,
    /// The model list is on its way.
    AiModelsLoading,
    /// A model list could not be read; args `provider`, `msg`.
    AiModelsFailed,
    /// Below the model list: what its marks and prices are.
    AiModelsLegend,
    /// Column: the tokens a model can read.
    AiModelsContext,
    /// Column: the price of input and output tokens.
    AiModelsPrice,
    /// The price of a free model.
    AiModelsFree,
    /// The price of a model paid with the provider's own key.
    AiModelsDirect,
    /// The model was chosen; arg `model`.
    AiModelChosen,
    /// The account has no credit for the request.
    AiErrorNoCredit,
    /// `[ai] provider` names no provider entry; arg `name`.
    AiConfigInvalid,
    /// A question while the agent still answers; arg `key` (cancel).
    AiBusy,
    /// The AI tab before the first question.
    AiEmpty,
    /// The model declined to answer.
    AiRefused,
    /// The answer hit the output limit.
    AiMaxTokens,
    /// The question reached `max_steps` tool calls.
    AiStepLimit,
    /// Marks a reply cut by a failure or a cancel.
    AiInterrupted,
    /// Status: the question was sent.
    AiStatusSending,
    /// Status: the model is answering.
    AiStatusThinking,
    /// Status: a tool call runs.
    AiStatusRunningSql,
    /// Status while the agent's session opens, before the user is asked about
    /// a statement.
    AiStatusConnecting,
    /// Status while the agent's session does what was sent to it before, and
    /// the user is asked about a statement after that.
    AiStatusWaitingTurn,
    /// Status: the question failed; arg `msg`.
    AiStatusError,
    /// Prefix of the user's questions in the transcript.
    AiYou,
    /// Prefix of the agent's text in the transcript.
    AiAgent,
    /// The collapsed reasoning in the transcript.
    AiThought,
    /// Label before the mode in the AI tab's header.
    AiModeLabel,
    /// Name of the Read-only mode.
    AiModeReadOnly,
    /// Name of the Free mode.
    AiModeFree,
    /// The Free mode's open transaction in the header; arg `n` (the
    /// statements that wrote in it).
    AiTxOpen,
    /// The agent's transaction with exactly one change.
    AiTxOpenOne,
    /// Status bar: a background check installed release `{v}`.
    UpdateInstalled,
    /// Status bar: release `{v}` exists (`updates = "notify"`).
    UpdateAvailable,
    /// Status bar: release `{v}` exists; this copy came from `cargo install`
    /// (`{url}`: the repository).
    UpdateAvailableCargo,
    /// Status bar: release `{v}` exists; folder `{dir}` cannot be written.
    UpdateAvailableReadOnly,
    /// Status bar's right side, until the restart: `{v}` was installed.
    UpdateTailInstalled,
    /// Status bar's right side: `{v}` is available.
    UpdateTailAvailable,
    /// Title of the dialog asking before a statement of the agent.
    AiConfirmTitle,
    /// The agent's statement commits the open transaction at once
    /// (MySQL/MariaDB).
    AiConfirmImplicitCommit,
    /// The agent's statement is destructive on a production connection;
    /// arg `reason`.
    AiConfirmDestructive,
    /// The connection the agent's statement would run on; arg `name`
    /// (`connection` or `connection/database`).
    AiConfirmConnection,
    /// The agent's session is not where the last yes was for: nothing ran.
    AiConfirmMoved,
    /// The server did not say which database the agent's session is in:
    /// nothing ran.
    AiConfirmUnread,
    /// Status of a conversation whose statement waits for the user's
    /// consent, until its AI tab is focused.
    AiWaitingConfirm,
    /// Tokens of the last question; args `input`, `output`, `cache`.
    AiTokens,
    /// Rows a call returned; arg `n`.
    AiCallRows,
    /// A call the user declined.
    AiCallDeclined,
    /// A call the user cancelled.
    AiCallCancelled,
    /// A statement past `query_timeout`; arg `secs`.
    AiCallTimeout,
    /// A session that did not open within `query_timeout`; arg `secs`.
    AiCallConnectTimeout,
    /// A statement that did not run because the server does not say which
    /// database the session is in; arg `msg`, what it said.
    AiCallDatabaseUnknown,
    /// A structure load past `query_timeout`; arg `secs`.
    AiCallStructureTimeout,
    /// A schema the agent asked for does not exist; arg `name`.
    AiCallNoSchema,
    /// A table the agent asked for does not exist; arg `name`.
    AiCallNoTable,
    /// A call while the editor tab has no connection.
    AiCallNoConnection,
    /// A call that could not get a database session.
    AiCallNoSession,
    /// A call whose connection was edited or deleted meanwhile.
    AiCallConnectionChanged,
    /// A tool call the model sent malformed.
    AiCallBadCall,
    /// Guard refusal: no statement.
    AiRejectEmpty,
    /// Guard refusal: more than one statement.
    AiRejectSeveral,
    /// Guard refusal: not a query, in Read-only mode.
    AiRejectNotReadOnly,
    /// Guard refusal: `INTO OUTFILE` / `INTO DUMPFILE`.
    AiRejectIntoOutfile,
    /// Guard refusal: a MySQL executable comment.
    AiRejectExecutableComment,
    /// Guard refusal: transaction control.
    AiRejectTxControl,
    /// Guard refusal: cannot run inside a transaction.
    AiRejectOutsideTransaction,
    /// Guard refusal: changes `sql_mode`, `standard_conforming_strings`,
    /// the client character set or `autocommit`.
    AiRejectSessionSetting,
    /// No call selected for a call action.
    AiNoCallSelected,
    /// The selected call is not SQL.
    AiCallNotSql,
    /// Status after copying a call's SQL.
    AiCopiedSql,
    /// Help/palette: show, focus or hide the AI tab.
    KeyToggleAi,
    /// Help/palette: send the question.
    KeyAiSend,
    /// Help/palette: start a new conversation.
    KeyAiNewConversation,
    /// Help/palette: switch the agent's mode.
    KeyAiToggleMode,
    /// Palette: set the AI API key.
    KeyAiSetKey,
    /// Palette: choose the AI model.
    KeyAiChooseModel,
    /// Help/palette: expand or collapse the selected call.
    KeyAiExpandCall,
    /// Help/palette: copy the selected call's SQL.
    KeyAiCopySql,
    /// Help/palette: open the selected call's SQL in a new console.
    KeyAiOpenInConsole,
    /// `[theme]` is not a table; arg `value`.
    ThemeNotATable,
    /// Unknown `[theme] name`; args `value`, `names`.
    ThemeBadName,
    /// Invalid `[theme] colors`; args `value`, `modes`.
    ThemeBadColors,
    /// Unknown key in `[theme]`; arg `key`.
    ThemeUnknownKey,
    /// Invalid color in `[theme]`; args `key`, `value`.
    ThemeBadColor,
    /// A `[keys]` table that is not a table; arg `table`.
    KeysNotATable,
    /// An unknown table under `[keys]`; arg `table`.
    KeysUnknownTable,
    /// An unknown action in a `[keys]` table; args `name`, `table`.
    KeysUnknownAction,
    /// A key that cannot be used; args `key`, `table`, `name`, `why`.
    KeysBadKey,
    /// A user key already another action's default key; args `key`,
    /// `other`, `table`, `name`.
    KeysConflict,
    /// A user key already another user entry's; args `key`, `other`,
    /// `table`, `name`.
    KeysConflictUser,
    /// A user key hides a vim command; args `key`, `table`, `name`.
    KeysVimShadow,
    /// A user key hides a panel navigation key; args `key`, `table`, `name`.
    KeysNavShadow,
    /// A user global key hides an editing key of the standard editor; args
    /// `key`, `table`, `name`.
    KeysEditorShadow,
    /// Why a key cannot be read: nothing to read.
    KeyWhyEmpty,
    /// Why a key cannot be read: unknown modifier; arg `name`.
    KeyWhyUnknownModifier,
    /// Why a key cannot be read: repeated modifier; arg `name`.
    KeyWhyRepeatedModifier,
    /// Why a key cannot be read: unknown key name; arg `name`.
    KeyWhyUnknownKey,
    /// Why a key cannot be read: `Shift+` on a symbol.
    KeyWhyShiftSymbol,
    /// Why an entry cannot be used: the same key twice.
    KeyWhyRepeated,
    /// Why an entry cannot be used: neither a key nor a list of keys.
    KeyWhyNotAKey,
    /// Why an entry cannot be used: `[keys.vim]` takes one key.
    KeyWhyOneKey,
    /// Why a leader cannot be used: it must be a plain character.
    KeyWhyLeaderPlain,
    /// Why a key after the leader cannot be used: it must be a plain
    /// character.
    KeyWhyLeaderChar,
    /// Help note: the keys marked `*` (typing keys, without Ctrl/Alt) work outside the editor only.
    HelpTextKeysNote,
    /// A copy was too big for OSC 52 and no system clipboard is in use.
    ClipboardTooLarge,
    /// Key help (Result): copy the selection.
    KeyCopy,
    /// Key help (Result): copy the selection choosing the format.
    KeyCopyAs,
    /// A single cell value was copied.
    CopiedCell,
    /// A range was copied; args `n` (rows) and `format`.
    CopiedRows,
    /// The text view of a result was copied; arg `n` (lines).
    CopiedText,
    /// There is no result data to copy.
    NothingToCopy,
    /// No cell is selected (nothing to view).
    NoCell,
    /// A grid action was asked for in the text view; arg `key` (the key
    /// back to the grid).
    ResultTextGridOnly,
    /// Key help (Result): view the whole cell value.
    KeyViewCell,
    /// Key help (Output): view the whole SQL of the entry.
    KeyViewSql,
    /// Key help (Output): copy the SQL of the entry.
    KeyCopySql,
    /// Key help (Output): put the editor cursor where the entry's error is
    /// (on an entry that is not an error, opens its SQL in a new console).
    KeyGoToError,
    /// A failed statement with a known error position; args `line`, `col`
    /// (1-based, the column in chars) and `msg`.
    ErrorAt,
    /// "Go to error": the failed statement is no longer in its tab.
    ErrorStatementGone,
    /// "Go to error": the tab that ran the failed statement was closed.
    ErrorTabGone,
    /// Hint of the text viewer.
    TextViewHint,
    /// Title of the "Copy as…" dialog.
    CopyAsTitle,
    /// Hint of the "Copy as…" dialog.
    CopyAsHint,
    /// Label of the format row in the "Copy as…" dialog.
    CopyAsFormat,
    /// Label of the header toggle in the "Copy as…" dialog.
    CopyAsHeaders,
    /// Key help (Result): export the result to a file.
    KeyExport,
    /// There is no result data to export.
    NothingToExport,
    /// Title of the export dialog.
    ExportTitle,
    /// Hint of the export dialog.
    ExportHint,
    /// The export dialog while the export's connection opens.
    ExportConnecting,
    /// Hint of the export dialog while it connects.
    ExportConnectingHint,
    /// Label of the scope row in the export dialog.
    ExportScopeLabel,
    /// Scope choice: the rows already loaded.
    ExportScopeLoaded,
    /// Scope choice: every row, running the statement again.
    ExportScopeAll,
    /// Label of the table row in the export dialog.
    ExportTable,
    /// Validation: empty table name for SQL INSERT.
    ExportTableRequired,
    /// Overwrite confirmation; arg `path`.
    OverwriteFile,
    /// Export progress; arg `n` (rows written).
    Exporting,
    /// Export finished; args `n` (rows) and `path`.
    Exported,
    /// Export failed; arg `msg`.
    ExportFailed,
    /// The export was cancelled.
    ExportCancelled,
    /// Columns appeared after a tabular export wrote its header and were
    /// left out of the file; arg `n`.
    ExportColumnsLeftOut,
    /// The export destination folder does not exist; arg `dir`.
    ExportDirMissing,
    /// Another export to the same destination is still writing its
    /// temporary file; arg `path` (that temporary file).
    ExportInProgress,
    /// connections.toml could not be read; arg `msg`.
    ConnectionsLoadFailed,
    /// connections.toml could not be written; arg `msg`.
    ConnectionsSaveFailed,
    /// Saving is blocked because connections.toml could not be read.
    ConnectionsReadOnly,
    /// file-connections.toml could not be read; arg `msg`.
    FileConnectionsInvalid,
    /// file-connections.toml could not be written; arg `msg`.
    FileConnectionsSaveFailed,
    /// Files of the restored session that no longer exist; arg `n`.
    SessionMissingFiles,
    /// Unsaved changes recovered from drafts after a crash; arg `n` (tabs).
    DraftsRecovered,
    /// session.toml was invalid and was renamed to session.toml.bak; arg `msg`.
    SessionInvalid,
    /// session.toml was invalid and could not be backed up (the session will
    /// not be saved); arg `msg`.
    SessionBackupFailed,
    /// Another instance holds the data folder: nothing is persisted here.
    InstanceLocked,
    /// The session could not be written; arg `msg`.
    SessionSaveFailed,
    /// Printed on exit when a background write did not finish in time.
    ShutdownWritesUnfinished,
    /// A connection was saved; arg `name`.
    ConnectionSaved,
    /// A file was saved; arg `name`.
    Saved,
    /// Workspace error: path outside the workspace.
    WsOutside,
    /// Workspace error: invalid name.
    WsInvalidName,
    /// Workspace error: target exists.
    WsExists,
    /// Workspace error: file is not UTF-8.
    WsNotUtf8,
    /// Workspace error: a rename failed and could not be undone; args `msg`
    /// and `path` (where the file was left).
    WsRenameNotUndone,
    /// Workspace error: I/O failure; arg `msg`.
    WsIo,
    /// Key hint of a confirmation dialog.
    ConfirmHint,
    /// Key hint of a text prompt.
    PromptHint,
    /// Title of the discard-changes confirmation.
    UnsavedTitle,
    /// Discard-changes question; arg `title`.
    DiscardChanges,
    /// Quit confirmation listing dirty tabs; arg `tabs`.
    QuitDirty,
    /// Title of a delete confirmation.
    DeleteTitle,
    /// Delete-file question; arg `name`.
    DeleteFile,
    /// Delete-connection question; arg `name`.
    DeleteConnection,
    /// Title of the save-as prompt.
    SaveAsTitle,
    /// Title of the new-file prompt.
    NewFileTitle,
    /// Title of the new-folder prompt.
    NewDirTitle,
    /// Title of the rename prompt.
    RenameTitle,
    /// Title of the tab connection picker.
    PickerTitle,
    /// Picker hint when no connection exists.
    PickerEmpty,
    /// Key hint of the connection picker.
    PickerHint,
    /// Title of the new-connection form.
    FormNewTitle,
    /// Title of the edit-connection form.
    FormEditTitle,
    /// Connection form field: name.
    FormName,
    /// The connection form's Group label.
    FormGroup,
    /// Connection form field: engine.
    FormKind,
    /// Connection form field: SQLite file path.
    FormPath,
    /// Connection form field: production flag.
    FormProduction,
    /// Key hint of the connection form.
    FormHint,
    /// Validation: empty name.
    FormNameRequired,
    /// Validation: empty path.
    FormPathRequired,
    /// Connection form field: server host.
    FormHost,
    /// Connection form field: server port.
    FormPort,
    /// Connection form field: user name.
    FormUser,
    /// Connection form field: password (masked).
    FormPassword,
    /// Connection form field: where the password comes from.
    FormPasswordMode,
    /// Connection form field: default database.
    FormDatabase,
    /// Connection form field: TLS policy.
    FormTls,
    /// Connection form field: extra CA certificate.
    FormTlsCa,
    /// Connection form field: transaction mode of new tabs.
    FormTransactions,
    /// Hint in the empty password field while editing a connection.
    FormPasswordKeep,
    /// Validation: empty host.
    FormHostRequired,
    /// Validation: empty user.
    FormUserRequired,
    /// Validation: port outside 1-65535.
    FormPortInvalid,
    /// The connection test is running.
    FormTesting,
    /// The connection test succeeded (`{product}`, `{version}`).
    FormTestOk,
    /// The connection test succeeded through an SSH tunnel (`{hop}`,
    /// `{algorithm}`: its host key's, `{product}`, `{version}`).
    FormTestSshOk,
    /// Connection form field: SSH tunnel on or off.
    FormSsh,
    /// Connection form field: the SSH host (an `ssh_config` alias or a
    /// host name).
    FormSshHost,
    /// Connection form field: the SSH user.
    FormSshUser,
    /// Connection form field: the SSH port.
    FormSshPort,
    /// Connection form field: the SSH private key.
    FormSshKey,
    /// Connection form field: where SSH passwords and passphrases are kept.
    FormSshSecrets,
    /// SSH secrets setting `none`.
    SshSecretsNone,
    /// After the database host while the SSH tunnel is on.
    FormHostViaSsh,
    /// Where the connection comes from (form label).
    FormOrigin,
    /// The Docker container (form label).
    FormContainer,
    /// Origin choice: typed by hand.
    FormOriginManual,
    /// Origin choice: a Docker container.
    FormOriginDocker,
    /// Title of the container list.
    FormDockerTitle,
    /// The container list while Docker is asked.
    FormDockerSearching,
    /// The container list when there is none.
    FormDockerNone,
    /// The container list when Docker did not answer.
    FormDockerUnavailable,
    /// A stopped container in the list.
    FormDockerStopped,
    /// A running container that publishes no port.
    FormDockerNoPort,
    /// Picking a container that publishes no port.
    FormDockerUnpublished,
    /// Hint: the value came from the container.
    FormDockerFromContainer,
    /// Hint: the port is looked up at each connect.
    FormDockerPortLive,
    /// Hint: the value came from a container variable.
    FormDockerFromVar,
    /// A saved container Docker does not list.
    FormDockerNotFound,
    /// Validation: the SSH tunnel is on and its host is empty.
    FormSshHostRequired,
    /// Status: the database host and port came from the alias's
    /// `LocalForward` (`{host}`, `{port}`).
    FormFilledFromLocalForward,
    /// An empty SSH field shows what `ssh_config` gives (`{value}`).
    FormSshFromConfig,
    /// An empty SSH field shows the default it takes (`{value}`).
    FormSshDefault,
    /// The empty SSH key field when only the default keys apply.
    FormSshDefaultKey,
    /// Pasted MongoDB URI: not a `mongodb://` or `mongodb+srv://` URI.
    FormUriInvalid,
    /// Pasted MongoDB URI: no host.
    FormUriNoHost,
    /// Pasted MongoDB URI: the port is not a number from 1 to 65535.
    FormUriBadPort,
    /// Pasted MongoDB URI: an invalid `%` escape.
    FormUriEncoding,
    /// Pasted MongoDB URI: an option that holds a secret (`{name}`).
    FormUriSecret,
    /// Pasted MongoDB URI: an unsupported authentication mechanism (`{name}`).
    FormUriMechanism,
    /// Pasted MongoDB URI: an unencoded `@` after the host, from a `/`, `?` or `@`
    /// left unencoded in the user or password.
    FormUriUnencoded,
    /// Pasted MongoDB URI: a `mongodb+srv://` URI with a port.
    FormUriSrvPort,
    /// Connection form field: a MongoDB URI to paste, which fills the fields.
    FormUri,
    /// Connection form field: `mongodb+srv://` on or off.
    FormSrv,
    /// Connection form field: the database the MongoDB user is defined in.
    FormAuthSource,
    /// Connection form field: the MongoDB replica set name.
    FormReplicaSet,
    /// Connection form field: the other MongoDB URI options.
    FormMongoOptions,
    /// MongoDB TLS choice: the driver's default.
    FormTlsMongoDefault,
    /// Hint in the empty paste-URI field.
    FormUriHint,
    /// Pasted MongoDB URI: only the first of `{n}` hosts was kept.
    FormUriFirstHost,
    /// Validation: `mongodb+srv://` with an SSH tunnel.
    FormSrvSsh,
    /// Validation: MongoDB proxy options with an SSH tunnel.
    FormMongoProxySsh,
    /// Validation: the MongoDB options hold a secret or another mechanism.
    FormMongoOptionsRefused,
    /// Note of a MongoDB plan: it was made with a transaction open.
    MongoExplainOutsideTx,
    /// MongoDB tab: Format is for SQL only.
    MongoFormatSqlOnly,
    /// MongoDB tab: a transaction opened; args `commit` and `rollback` (their keys) and `secs`
    /// (how long the server keeps it).
    MongoTxOpened,
    /// MongoDB tab: the server is standalone, so there is no manual transaction mode.
    MongoStandaloneNoTx,
    /// AI tab: why the agent does not write on a standalone MongoDB server, and what is left.
    AiMongoStandalone,
    /// MongoDB barrier: a non-read was refused in a read-only session (`{op}`, `{class}`).
    MongoReadOnlyRefused,
    /// MongoDB barrier: an administrative command was refused outside the app (`{op}`).
    MongoRefusedAdmin,
    /// MongoDB barrier: refused on a production connection outside the app (`{op}`, `{class}`).
    MongoRefusedProduction,
    /// MongoDB barrier: the operation was not confirmed (`{op}`).
    MongoOpDeclined,
    /// Production confirmation of a MongoDB operation: the question.
    MongoConfirmOp,
    /// Confirmation of a MongoDB operation: its collection is capped.
    MongoConfirmCapped,
    /// Confirmation of a MongoDB operation of the AI agent: the question.
    AiConfirmOp,
    /// Key hint of the confirmation of the agent's MongoDB operation.
    AiConfirmOpHint,
    /// Key hint of the confirmation of the agent's MongoDB operation when it scrolls.
    AiConfirmOpScrollHint,
    /// Confirmation of a MongoDB operation, a tab's or the agent's: no rollback undoes it.
    MongoConfirmLeavesTx,
    /// Confirmation of a MongoDB operation of a tab: it commits the tab's transaction first.
    MongoConfirmSavesEarlier,
    /// Confirmation of the agent's MongoDB operation: it commits the agent's transaction first.
    AiConfirmSavesEarlier,
    /// A list in the AI tab: the writes of the agent's MongoDB script that were saved.
    AiWritesSaved,
    /// The same: the ones that were not.
    AiWritesNotSaved,
    /// The same: the ones nobody knows about.
    AiWritesUnknown,
    /// The same: the ones in the transaction that is still open.
    AiWritesWaiting,
    /// In one of those lists, what the statements before this one wrote.
    AiWritesEarlier,
    /// In one of those lists, what one statement wrote, too much to list.
    AiWritesOneStatement,
    /// The same for `{n}` statements.
    AiWritesStatements,
    /// In one of those lists, a call of `{method}` on the collection `{place}`.
    AiWritesOn,
    /// The same when `{method}` reads elsewhere (`$out`, `$merge`).
    AiWritesInto,
    /// After one that stands for `{n}` equal ones.
    AiWritesTimes,
    /// After one that failed halfway.
    AiWritesPartial,
    /// In one of those lists, `{n}` of the writes `{from}` to `{to}`, which are too many.
    AiWritesMore,
    /// Status bar: `{counts}` of the agent's writes had each fate, and `{key}` shows the lists.
    AiWritesStatus,
    /// The same when the server ended the only transaction, with `{n}` writes in it.
    AiWritesExpired,
    /// One of the counts of [`Msg::AiWritesStatus`].
    AiWritesCountSaved,
    /// One of the counts of [`Msg::AiWritesStatus`].
    AiWritesCountLost,
    /// One of the counts of [`Msg::AiWritesStatus`].
    AiWritesCountUnknown,
    /// The agent of tab `{title}` waits for an answer and its AI tab is not focused: `{key}` are
    /// the keys that show the question.
    AiQuestionWaiting,
    /// AI tab, on MongoDB: the agent's script is running.
    AiStatusRunningScript,
    /// AI tab, on MongoDB: the selected call ran no script.
    AiCallNotScript,
    /// AI tab, on MongoDB: the selected call's script was copied.
    AiCopiedScript,
    /// Key hint of the MongoDB operation's confirmation.
    MongoConfirmOpHint,
    /// Key hint of the MongoDB operation's confirmation when it scrolls.
    MongoConfirmOpScrollHint,
    /// Status: the script of a tab in the background waits for a
    /// confirmation (`{title}`: the tab).
    MongoQuestionWaiting,
    /// Status: the active tab's script waits for the answer to its question.
    MongoWaiting,
    /// The question about a `bulkWrite` with nothing destructive: its operations (`{n}`) and how
    /// many there are of each kind (`{kinds}`: `insertOne: 2, updateOne: 1`); some of them follow.
    MongoBulkOperations,
    /// The question about a `bulkWrite`: its operations (`{n}`, `{kinds}`) and how many are
    /// destructive (`{k}`); these follow.
    MongoBulkDestructive,
    /// The question about a `bulkWrite` on something of the server's own: its operations (`{n}`,
    /// `{kinds}`), which follow.
    MongoBulkAllAdmin,
    /// The question about an `insertMany`, but for the server's own
    /// collections: its documents (`{n}`) and their total size (`{size}`); the first one follows.
    MongoInsertDocuments,
    /// The line of a question about an operation too long to be shown whole.
    MongoQuestionPart,
    /// For the AI agent's model, in English: what it asked for has `{n}` characters, and a
    /// question shows at most `{max}`.
    MongoQuestionTooLong,
    /// Operation class: write.
    MongoClassWrite,
    /// Operation class: destructive.
    MongoClassDestructive,
    /// Operation class: administrative.
    MongoClassAdmin,
    /// MongoDB shell: the last line of a statement's output once it passed 1 MiB.
    MongoOutputCut,
    /// MongoDB shell: the script hit the engine's memory limit (`{mb}`).
    MongoOutOfMemory,
    /// MongoDB shell: a value nested deeper than the BSON limit (`{n}`), or cyclic.
    MongoTooDeep,
    /// MongoDB shell: a value larger than the BSON document limit (`{mb}`).
    MongoTooLarge,
    /// MongoDB shell: the statement ended with a promise that never settles.
    MongoPromisePending,
    /// MongoDB shell: a promise was rejected with no handler, and its reason is not known.
    MongoUnhandledRejection,
    /// MongoDB shell: a JavaScript value with no BSON form (`{type}`).
    MongoUnsupportedValue,
    /// MongoDB shell: not a valid value of a BSON type (`{type}`): a constructor's argument
    /// or a branded object's content (`{value}`).
    MongoInvalidBsonValue,
    /// MongoDB shell: a number (`{value}`) that does not fit a BSON type (`{type}`).
    MongoBsonOutOfRange,
    /// MongoDB shell: a name that is not a method of a shell object (`{name}`, `{kind}`,
    /// `{list}`: every method of that object, in alphabetical order).
    MongoNoMethod,
    /// MongoDB shell: the `{kind}` of [`Msg::MongoNoMethod`] for the database object.
    MongoKindDatabase,
    /// MongoDB shell: the `{kind}` of [`Msg::MongoNoMethod`] for a collection.
    MongoKindCollection,
    /// MongoDB shell: the `{kind}` of [`Msg::MongoNoMethod`] for a cursor.
    MongoKindCursor,
    /// MongoDB shell: a cursor method that changes the query, called after a read.
    MongoCursorUsed,
    /// MongoDB shell: `explain()` of a cursor that was read.
    MongoExplainUsed,
    /// MongoDB shell: `explain()` of an `aggregate` that already wrote, with its `{stage}`
    /// (`$out` or `$merge`).
    MongoExplainRan,
    /// MongoDB shell: `explain()` got something other than one of the verbosities in `{list}`.
    MongoExplainVerbosity,
    /// MongoDB: a statement to explain does not end with a cursor that nothing read.
    MongoExplainNeedsCursor,
    /// MongoDB: the operation `{op}` of a statement to explain is not a read.
    MongoExplainRefused,
    /// MongoDB: a statement to explain reads a cursor of the open transaction.
    MongoExplainTxCursor,
    /// MongoDB shell: a read in the user's transaction got a `readConcern`.
    MongoReadConcernInTx,
    /// The same, of a script that runs whole in a transaction the user did not ask for.
    MongoReadConcernInScript,
    /// MongoDB shell: the `readConcern` of `{op}` has a `{level}` outside `{list}`.
    MongoReadConcernLevel,
    /// MongoDB shell: a pipeline that writes, with stage `{stage}`, got a `linearizable`
    /// `readConcern`.
    MongoReadConcernWrites,
    /// MongoDB shell: a read of a cursor whose transaction ended.
    MongoCursorTxEnded,
    /// MongoDB: a commit got no definite answer.
    MongoCommitUnknown,
    /// MongoDB: a commit gave up before it was sent, and the transaction is still open.
    MongoTxCommitNotSent,
    /// MongoDB: nothing else runs in the transaction, because of `{error}`.
    MongoTxFailed,
    /// MongoDB: the transaction was undone, because of `{error}`.
    MongoTxUndone,
    /// MongoDB, as the `{error}` of [`Msg::MongoTxFailed`] and [`Msg::MongoTxUndone`]: an
    /// operation was cancelled halfway.
    MongoTxInterrupted,
    /// MongoDB: the server ended the open transaction by itself.
    MongoTxExpired,
    /// MongoDB: the open transaction, looked at between two statements, had failed.
    MongoTxCheckFailed,
    /// MongoDB tab, a line of the Output, and the status when a dialog about the transaction
    /// waited: operation `{op}`, which no transaction takes, committed the open one.
    MongoTxSavedBy,
    /// MongoDB shell: a shell method (`{name}`) called on something that is not `{kind}`.
    MongoNotBound,
    /// MongoDB shell: argument `{n}` of `{op}` is not a document.
    MongoArgDocument,
    /// MongoDB shell: argument `{n}` of `{op}` is not an array of documents.
    MongoArgDocuments,
    /// MongoDB shell: argument `{n}` of `{op}` is not a string.
    MongoArgString,
    /// MongoDB shell: argument `{n}` of `{op}` is not a whole number in range.
    MongoArgNumber,
    /// MongoDB shell: the pipeline of `{op}` is not an array of documents.
    MongoArgPipeline,
    /// MongoDB shell: `getCollectionInfos` got a filter that is not plain equality.
    MongoInfosFilter,
    /// MongoDB shell: a new cursor past the most an engine keeps open (`{n}`).
    MongoTooManyCursors,
    /// MongoDB shell: the open cursors hold more than `{mb}` MiB in the engine.
    MongoCursorMemory,
    /// MongoDB shell: the log line of `use` (`{name}`).
    MongoSwitchedDb,
    /// MongoDB shell: `it`, which the grid does not need.
    MongoItNotNeeded,
    /// MongoDB cancel: the server refused `killOp`; the operation ends by itself.
    MongoKillOpDenied,
    /// MongoDB shell: the engine was restarted after a statement that ignored a cancel.
    MongoContextLost,
    /// MongoDB log: a statement failed after `{n}` write operations had run.
    MongoWritesKept,
    /// MongoDB: a statement failed after `{n}` write operations had run, with one more that
    /// got no answer.
    MongoWritesKeptInFlight,
    /// MongoDB log: a write to many documents failed, and nobody knows how many it had changed.
    MongoMayBePartial,
    /// A statement stopped or replaced by a new run had already run to its end: `{summary}`.
    StoppedRunDone,
    /// A statement that a new run replaced was cancelled after it had written: `{msg}` says
    /// what stays.
    ReplacedRunCancelled,
    /// MongoDB cancel: after `{n}` write operations had run.
    MongoCancelledAfterWrites,
    /// MongoDB cancel: after `{n}` write operations had run, with one more unanswered.
    MongoCancelledInFlight,
    /// MongoDB connect: a `mongodb+srv://` connection with an SSH tunnel.
    MongoSrvWithSsh,
    /// MongoDB metadata: collection `{name}` is not in database `{db}`.
    MongoNoCollection,
    /// MongoDB write: applied, but its write concern was not met (`{error}`).
    MongoWriteConcernFailed,
    /// MongoDB `insertMany`: failed (`{error}`) after `{n}` documents were inserted.
    MongoInsertManyFailed,
    /// MongoDB write: an option (`{name}`) that `{op}` does not take; `{list}` are the ones
    /// it does.
    MongoUnknownOption,
    /// MongoDB write: the update of `{op}` is empty or has a field with no update operator.
    MongoUpdateOperators,
    /// MongoDB write: the replacement of `{op}` starts with an update operator.
    MongoReplacementOperators,
    /// MongoDB write: `{op}` got an empty array of documents.
    MongoNoDocuments,
    /// MongoDB write: `{op}` asked for a write concern with `w: 0`.
    MongoUnacknowledged,
    /// MongoDB write: the filter of `{op}` holds `undefined` at `{path}`.
    MongoUndefinedInFilter,
    /// MongoDB write: the raw command of `{op}` holds `undefined` at `{path}`.
    MongoUndefinedInCommand,
    /// MongoDB `bulkWrite`: failed (`{error}`) with `{done}` of its `{total}` items done.
    MongoBulkFailed,
    /// MongoDB `bulkWrite`: item `{n}` (from 0) of `{op}` is not one operation; `{list}` are
    /// the operations there are.
    MongoBulkItem,
    /// MongoDB `bulkWrite`: what is at `{path}` in the items of `{op}` is not a document.
    MongoPathDocument,
    /// MongoDB DDL: argument `{n}` of `{op}` is not `true` or `false`.
    MongoArgBoolean,
    /// MongoDB DDL: argument `{n}` of `{op}` does not say which index.
    MongoArgIndex,
    /// MongoDB DDL: `{op}` got as an option (`{name}`) what is not one of its options.
    MongoNotAnOption,
    /// MongoDB write: `{op}` got more than the `{max}` arguments it takes.
    MongoTooManyArguments,
    /// MongoDB `findOneAnd*`: `returnDocument` and `returnNewDocument` ask for opposite things.
    MongoReturnDocumentConflict,
    /// SSH resolution line: the agent is used.
    FormSshAgent,
    /// SSH resolution line: this key is used (`{key}`).
    FormSshKeyNamed,
    /// SSH resolution line: the default keys are used.
    FormSshDefaultKeys,
    /// SSH resolution: the jump hosts (`{hops}`).
    FormSshVia,
    /// SSH resolution: the proxy command (`{command}`).
    FormSshViaCommand,
    /// Password mode `keyring`.
    PasswordModeKeyring,
    /// Password mode `ask`.
    PasswordModeAsk,
    /// Password mode `none`.
    PasswordModeNone,
    /// Transactions setting `default`.
    TxDefaultDefault,
    /// Transactions setting `auto`.
    TxDefaultAuto,
    /// Transactions setting `manual`.
    TxDefaultManual,
    /// Saving a password in the keyring failed; it stays in memory.
    KeyringStoreFailed,
    /// The keyring turned out unavailable (warned once per process).
    KeyringUnavailable,
    /// Why the keyring failed: no usable keyring.
    SecretUnavailable,
    /// Why the keyring failed: it did not answer in time.
    SecretTimeout,
    /// Why the keyring failed: it answered with an error.
    SecretBackend,
    /// Title of the password dialog (`{name}`: the connection).
    PasswordTitle,
    /// Key hint of the password dialog.
    PasswordHint,
    /// The password dialog was dismissed: the action that needed the
    /// connection is dropped.
    ConnectAborted,
    /// Status-bar hint while the active tab's session connects (`{key}`:
    /// the key that gives up).
    ConnectingHint,
    /// Status-bar hint while the active tab's session logs in to its SSH
    /// tunnel (`{alias}`: the connection's SSH host, `{key}`: the key that
    /// gives up).
    ConnectingViaHint,
    /// Title of the unknown SSH host key dialog.
    SshHostKeyTitle,
    /// Unknown SSH host key dialog: label of the name the key is filed under.
    SshHostKeyHost,
    /// Unknown SSH host key dialog: label of the key's algorithm.
    SshHostKeyAlgorithm,
    /// Unknown SSH host key dialog: label of the key's fingerprint.
    SshHostKeyFingerprint,
    /// Unknown SSH host key dialog: label of the `known_hosts` file the key
    /// goes to.
    SshHostKeySaveTo,
    /// Unknown SSH host key dialog: the key will not be written anywhere
    /// (`UserKnownHostsFile none`).
    SshHostKeyNoFile,
    /// Unknown SSH host key dialog: the first hop in front of the one
    /// asked about (`{via}`).
    SshHostKeyVia,
    /// Unknown SSH host key dialog: the question.
    SshHostKeyQuestion,
    /// Key hint of the unknown SSH host key dialog.
    SshHostKeyHint,
    /// Title of the SSH key passphrase dialog (`{path}`: the key file).
    SshPassphraseTitle,
    /// Label of the SSH key passphrase field.
    SshPassphraseLabel,
    /// Title of the SSH password dialog (`{hop}`: the SSH server).
    SshPasswordTitle,
    /// Title of a keyboard-interactive round the server gave no name
    /// (`{hop}`: the SSH server).
    SshLoginTitle,
    /// SSH question dialog: the previous answer was refused.
    SshAnswerRefused,
    /// Key hint of the SSH question dialog.
    SshPromptHint,
    /// Key hint of the SSH question dialog with several fields.
    SshPromptFieldsHint,
    /// Title of the query parameters dialog.
    ParamsTitle,
    /// Title of the dialog that asks which part of a statement to run.
    RunPartTitle,
    /// Its title when the run is an EXPLAIN.
    RunPartExplainTitle,
    /// Its title when the run is an EXPLAIN ANALYZE.
    RunPartAnalyzeTitle,
    /// Its hint.
    RunPartHint,
    /// The parameters dialog's note: values go in as typed.
    ParamsNote,
    /// Key hint of the parameters dialog with one field.
    ParamsHint,
    /// Key hint of the parameters dialog with several fields.
    ParamsFieldsHint,
    /// The parameters dialog's fields on screen (`{from}`, `{to}`) of
    /// `{n}`.
    ParamsMore,
    /// Boolean yes.
    Yes,
    /// Boolean no.
    No,
    /// Title of the help dialog.
    HelpTitle,
    /// Key hint of the help dialog.
    HelpHint,
    /// Label of the aligned-text export format.
    FormatText,
    /// Palette action: switch between the standard and the vim keymap.
    KeyToggleKeymap,
    /// Palette: show or hide the clickable buttons.
    KeyToggleButtons,
    /// Status: the buttons are now shown.
    ButtonsOn,
    /// Status: the buttons are now hidden.
    ButtonsOff,
    /// Status: the buttons were turned on, but the mouse is off.
    ButtonsNeedMouse,
    /// Button: the Output filter showing every entry (as
    /// [`Msg::OutputFilterTab`] and [`Msg::OutputFilterConnection`] name
    /// the others).
    BtnFilterAll,
    /// Button: editor fullscreen.
    BtnMax,
    /// Button: the command palette.
    BtnPalette,
    /// Button: the help dialog.
    BtnHelp,
    /// Button: confirm a dialog.
    BtnConfirm,
    /// Button: cancel a dialog.
    BtnCancel,
    /// Button: accept a prompt.
    BtnOk,
    /// Button: run despite the warning.
    BtnRunAnyway,
    /// Button: allow what the AI asks.
    BtnAllow,
    /// Button: refuse what the AI asks.
    BtnDeny,
    /// Button: save a form.
    BtnSave,
    /// Button: test the connection of the form.
    BtnTestConnection,
    /// Button: connect with the typed password.
    BtnConnect,
    /// Button: commit the transaction.
    BtnCommit,
    /// Button: roll back the transaction.
    BtnRollback,
    /// Button: choose the selected item.
    BtnChoose,
    /// Button: add a new connection from the picker.
    BtnNew,
    /// Button: go back from the database picker.
    BtnBack,
    /// Button: copy.
    BtnCopy,
    /// Button: export.
    BtnExport,
    /// Button: delete the saved API key.
    BtnDeleteKey,
    /// Button: trust the SSH host key.
    BtnTrust,
    /// Button: refuse the SSH host key.
    BtnRefuse,
    /// Button: send the SSH answers.
    BtnSend,
    /// Button: toggle line wrapping.
    BtnWrap,
    /// Button: close a dialog.
    BtnClose,
    /// Button: run.
    BtnRun,
    /// Button: stop the running command.
    BtnStop,
    /// Button: explain the statement.
    BtnExplain,
    /// Button: explain and analyze the statement.
    BtnExplainAnalyze,
    /// Button: format the SQL.
    BtnFormat,
    /// Button: open the find bar.
    BtnFind,
    /// Button: open the find bar with replace.
    BtnReplace,
    /// Button: replace every match.
    BtnReplaceAll,
    /// The find bar's case option (a tooltip's name).
    BtnCase,
    /// The find bar's whole-word option (a tooltip's name).
    BtnWord,
    /// The find bar's regex option (a tooltip's name).
    BtnRegex,
    /// Button (and editor header when the tab has no connection): choose
    /// the tab's connection.
    BtnChooseConnection,
    /// Button: create a file.
    BtnNewFile,
    /// Button: create a folder.
    BtnNewFolder,
    /// Button: rename the selected entry.
    BtnRename,
    /// Button: edit the selected connection.
    BtnEdit,
    /// Button: delete the selected entry.
    BtnDelete,
    /// Button: filter the panel.
    BtnFilter,
    /// Button: reload the selected node.
    BtnReload,
    /// Button: create a connection.
    BtnNewConnection,
    /// Button label (Databases): open a console on the selection.
    BtnNewConsoleHere,
    /// Button: open the Copy as dialog.
    BtnCopyAs,
    /// Button: previous result or match.
    BtnPrev,
    /// Button: next result or match.
    BtnNext,
    /// Button: view the selected cell's whole value.
    BtnViewValue,
    /// Button: select every cell of the grid.
    BtnSelectAll,
    /// Button: switch the plan between tree and raw text.
    BtnTreeText,
    /// Button: show the result as text, or the grid again.
    BtnText,
    /// Button: show the details of the selected plan node.
    BtnDetails,
    /// Button: expand or collapse the selected node or call.
    BtnExpand,
    /// Button: copy the plan's raw text.
    BtnCopyPlan,
    /// Button: go to the error of the selected Output entry.
    BtnGoToError,
    /// Button: open the SQL in a new console.
    BtnOpenInConsole,
    /// Button: view the whole SQL of the selected entry.
    BtnViewSql,
    /// Button: copy the selected SQL.
    BtnCopySql,
    /// Button: start a new AI conversation.
    BtnNewConversation,
    /// Button: set the AI API key.
    BtnApiKey,
    /// Button: set the missing AI API key.
    BtnSetKey,
    /// Button: choose the AI model.
    BtnModel,
    /// Tooltip: Run the statement under the cursor, or the selection
    TipRun,
    /// Tooltip: Stop what is running
    TipStop,
    /// Tooltip: Show the query plan
    TipExplain,
    /// Tooltip: Run the query and show the measured plan
    TipExplainAnalyze,
    /// Tooltip: Format the SQL
    TipFormat,
    /// Tooltip: Make the transaction's changes permanent
    TipCommit,
    /// Tooltip: Undo the transaction's changes
    TipRollback,
    /// Tooltip: Find in the editor
    TipFind,
    /// Tooltip: {conn} · {db} / {engine} · click to change
    TipConnection,
    /// Tooltip: Switch between autocommit and manual transactions
    TipTxMode,
    /// Tooltip: Save the file
    TipSave,
    /// Tooltip: Close the tab
    TipCloseTab,
    /// Tooltip: Open a new console
    TipNewTab,
    /// Tooltip: Create a file in the selected folder
    TipNewFile,
    /// Tooltip: Create a folder in the selected folder
    TipNewFolder,
    /// Tooltip: Rename the selected file or folder
    TipRename,
    /// Tooltip: Delete the selected file or folder
    TipDelete,
    /// Tooltip: Filter the tree by name
    TipFilterTree,
    /// Tooltip: Add a connection
    TipNewConnection,
    /// Tooltip (Databases): open a console on the selection.
    TipNewConsoleHere,
    /// Tooltip: Edit the selected connection
    TipEditConnection,
    /// Tooltip: Remove the selected connection
    TipDeleteConnection,
    /// Tooltip: Reload the selected item from the database
    TipReload,
    /// Tooltip: Copy the selected cells
    TipCopy,
    /// Tooltip: Copy the rows as CSV, JSON, Markdown or INSERTs
    TipCopyAs,
    /// Tooltip: Search the result
    TipSearchResult,
    /// Tooltip: Go to the previous match
    TipPrevMatch,
    /// Tooltip: Go to the next match
    TipNextMatch,
    /// Tooltip: Show the whole value of the cell
    TipViewValue,
    /// Tooltip: Select every cell
    TipSelectAll,
    /// Tooltip: Save the result as CSV, JSON…
    TipExport,
    /// Tooltip: Show the previous result
    TipPrevResult,
    /// Tooltip: Show the next result
    TipNextResult,
    /// Tooltip: Switch between the plan tree and its text
    TipPlanRaw,
    /// Tooltip: Show the result as text (JSON)
    TipResultText,
    /// Tooltip: Show the selected node's details
    TipPlanDetails,
    /// Tooltip: Expand or collapse the selected node
    TipPlanExpand,
    /// Tooltip: Copy the plan as text
    TipCopyPlan,
    /// Tooltip: Filter: {filter}
    TipOutputFilter,
    /// Tooltip: Search the log
    TipOutputSearch,
    /// Tooltip: Jump to the error in the editor
    TipGoToError,
    /// Tooltip: Open the SQL in a new console
    TipOpenInConsole,
    /// Tooltip: Show the whole SQL
    TipViewSql,
    /// Tooltip: Copy the SQL
    TipCopySql,
    /// Tooltip: Send the question to the agent
    TipAiSend,
    /// Tooltip: Stop the agent
    TipAiStop,
    /// Tooltip: Start a new conversation
    TipNewConversation,
    /// Tooltip: Mode: Read-only · the agent only reads data
    TipModeReadOnly,
    /// Tooltip: Mode: Free · the agent may change data, inside a transaction that you commit
    TipModeFree,
    /// Tooltip: Set the API key
    TipApiKey,
    /// Tooltip: Choose the AI model
    TipModel,
    /// Tooltip: Show or hide the selected call's details
    TipExpandCall,
    /// Tooltip: Show or hide Files
    TipShowFiles,
    /// Tooltip: Show or hide Databases
    TipShowDatabases,
    /// Tooltip: Show or hide the Result
    TipShowResult,
    /// Tooltip: Show or hide the Output
    TipShowOutput,
    /// Tooltip: Show or hide the AI agent
    TipShowAi,
    /// Tooltip: Give the editor the whole screen
    TipFullscreen,
    /// Tooltip: Search every command
    TipPalette,
    /// Tooltip: Show the keys
    TipHelp,
    /// Tooltip: Match case
    TipCase,
    /// Tooltip: Match whole words
    TipWord,
    /// Tooltip: Use a regular expression
    TipRegex,
    /// Tooltip: Go to the previous match
    TipFindPrev,
    /// Tooltip: Go to the next match
    TipFindNext,
    /// Tooltip: Close the find bar
    TipFindClose,
    /// Tooltip: Choose the tab's connection
    TipChooseConnection,
    /// Tooltip: Replace this match
    TipReplace,
    /// Tooltip: Replace every match
    TipReplaceAll,
    /// Action: commit the active tab's transaction.
    KeyCommit,
    /// Action: roll back the active tab's transaction.
    KeyRollback,
    /// Palette action: switch the active tab between autocommit and
    /// manual transactions.
    KeyToggleTxMode,
    /// Status after switching keymaps; `{name}` is the new keymap's name.
    KeymapNow,
    /// Name of the standard keymap.
    KeymapStandardName,
    /// Name of the vim keymap.
    KeymapVimName,
    /// Vim mode label: normal.
    VimNormal,
    /// Vim mode label: insert.
    VimInsert,
    /// Vim mode label: visual (charwise).
    VimVisual,
    /// Vim mode label: visual line.
    VimVisualLine,
    /// Vim mode label: visual block.
    VimVisualBlock,
    /// Error: a count times the text it repeats is too large.
    VimCountTooLarge,
    /// Warning: a paste was dropped because the text changed while the
    /// clipboard was answering.
    VimPasteStale,
    /// Info: a vim search went past the end of the text and went on from
    /// the other end.
    VimSearchWrapped,
    /// Error: a vim search found nothing (`{pattern}`).
    VimPatternNotFound,
    /// Error: a vim search pattern is not valid (`{msg}`: the reason).
    VimInvalidPattern,
    /// Error: an unknown `:` command (`{cmd}`).
    VimUnknownCommand,
    /// Error: a `:` command needs an argument (`:e`).
    VimArgumentRequired,
    /// Error: a `:` range outside the text, backwards, or not allowed.
    VimBadRange,
    /// Error: flags `:s` does not know (`{flags}`).
    VimBadFlags,
    /// Error: `'<`/`'>` used before any visual selection.
    VimNoVisual,
    /// Error: `:s//…/` with no search made before.
    VimNoPreviousPattern,
    /// Status: what `:s` did (`{n}` replacements on `{lines}` lines).
    VimSubstituted,
    /// Error: `:e` names no existing file (`{path}`).
    VimNoSuchFile,
    /// Production confirmation: a `DELETE` with no `WHERE`.
    DestructiveDeleteNoWhere,
    /// Production confirmation: an `UPDATE` with no `WHERE`.
    DestructiveUpdateNoWhere,
    /// Production confirmation: a `DROP` statement.
    DestructiveDrop,
    /// Production confirmation: a `TRUNCATE` statement.
    DestructiveTruncate,
    /// Title of the production confirmation (destructive statements on a
    /// production connection).
    ProductionTitle,
    /// The production confirmation's last line when it lists only part of
    /// the destructive statements; arg `n` (how many more).
    DestructiveMore,
    /// Status: the production confirmation was refused; nothing ran.
    RunCancelledByUser,
    /// SSH: the hop's address could not be resolved (`{msg}`).
    SshResolveFailed,
    /// SSH: the hop could not be reached (`{msg}`).
    SshConnectFailed,
    /// SSH: the `ProxyCommand` exited (`{code}`).
    SshProxyCommandExit,
    /// SSH: the `ProxyCommand` ended without an exit code.
    SshProxyCommandKilled,
    /// SSH: the host key changed (`{fingerprint}`, `{file}`, `{line}`,
    /// `{known}`).
    SshHostKeyChanged,
    /// SSH: the host key is revoked (`{fingerprint}`).
    SshHostKeyRevoked,
    /// SSH: the host key is unknown under strict checking
    /// (`{fingerprint}`).
    SshHostKeyUnknown,
    /// SSH: the user did not trust the host key.
    SshHostKeyRejected,
    /// SSH: authentication failed (`{tried}`: what was tried).
    SshAuthFailed,
    /// SSH: authentication failed with nothing to try.
    SshAuthNothingTried,
    /// SSH: the agent, in the list of what was tried.
    SshMethodAgent,
    /// SSH: the agent's keys, in the list of what was tried (`{n}`).
    SshMethodAgentKeys,
    /// SSH: a key with its certificate, in the list of what was tried
    /// (`{path}`).
    SshMethodCertificate,
    /// SSH: keyboard-interactive, in the list of what was tried.
    SshMethodKbd,
    /// SSH: password, in the list of what was tried.
    SshMethodPassword,
    /// SSH: the agent could not be used (`{msg}`).
    SshAgentFailed,
    /// SSH: the last hop could not open the database's address (`{host}`,
    /// `{port}`, `{reason}`).
    SshForwardRefused,
    /// SSH: the private socket could not be used (`{path}`, `{msg}`).
    SshLocalSocket,
    /// SSH: a feature that is not supported (`{what}`).
    SshUnsupported,
    /// SSH: the tunnel went down (`{msg}`).
    SshLost,
    /// SSH: a load that may not ask anything found no tunnel open.
    SshNotEstablished,
    /// SSH: the server closed the login while a question waited.
    SshServerGaveUp,
    /// SSH: the user declined a question of the login.
    SshDeclined,
    /// SSH: added to a failed authentication when the server closed the
    /// login after too many attempts.
    SshAuthTooMany,
    /// SSH: added to a failed authentication when a passphrase, password
    /// or keyboard-interactive round was needed but may not be asked.
    SshAuthNonInteractive,
    /// SSH: a network step took longer than its limit (`{secs}`).
    SshTimedOut,
    /// SSH warning: a trusted host key could not be saved (`{file}`,
    /// `{msg}`).
    SshHostKeyNotSaved,
    /// SSH warning: a named identity file does not exist (`{path}`).
    SshIdentityMissing,
    /// SSH warning: a key or certificate file cannot be used (`{path}`,
    /// `{msg}`).
    SshKeyUnusable,
    /// SSH: a `ProxyJump` cycle (`{path}`).
    SshJumpCycle,
    /// SSH: a chain of more hops than allowed (`{max}`).
    SshTooManyHops,
    /// SSH: why a tunnel went down, the server closed it (`{msg}`).
    SshClosedByServer,
    /// SSH: why a tunnel went down, the connection broke (`{msg}`).
    SshConnectionClosed,
    /// SSH: why a tunnel went down, keepalives went unanswered.
    SshKeepaliveTimeout,
    /// SSH: the tunnel's SSH connection was closed (a reason without
    /// details).
    SshTunnelClosed,
    /// SSH: the private socket directory is not a directory.
    SshSocketNotDir,
    /// SSH: the private socket directory belongs to another user
    /// (`{uid}`).
    SshSocketOwner,
    /// SSH: the private socket directory is open to others (`{mode}`).
    SshSocketMode,
    /// SSH: the socket path is too long (`{len}`, `{max}`).
    SshSocketTooLong,
    /// `ssh_config`: the file is not UTF-8.
    SshConfigNotUtf8,
    /// `ssh_config`: the file could not be read (`{msg}`).
    SshConfigReadFailed,
    /// `ssh_config`: an `Include` cycle (`{path}`).
    SshConfigIncludeCycle,
    /// `ssh_config`: `Include`s nested too deep (`{max}`).
    SshConfigIncludeDepth,
    /// `ssh_config`: a keyword without a value (`{keyword}`).
    SshConfigMissingArgument,
    /// `ssh_config`: an invalid value (`{keyword}`, `{value}`).
    SshConfigBadValue,
    /// `ssh_config`: a quote that is not closed.
    SshConfigBadQuotes,
    /// `ssh_config`: an invalid `Match` line.
    SshConfigBadMatch,
    /// `ssh_config`: a `Match` criterion that is not supported
    /// (`{criterion}`).
    SshConfigMatchUnsupported,
    /// `ssh_config`: a keyword that is not supported and would change the
    /// connection (`{keyword}`).
    SshConfigUnsupported,
    /// A keyword that would change host key checking and is not supported: the connection is refused.
    SshConfigRefused,
    /// `ssh_config`: an unknown `%` token (`{token}`, `{value}`).
    SshConfigUnknownToken,
    /// `ssh_config`: an environment variable that is not set (`{name}`,
    /// `{value}`).
    SshConfigUnsetVariable,
    /// `ssh_config`: a `${` without its `}` (`{value}`).
    SshConfigBadVariable,
    /// `ssh_config`: a `%` token not supported yet (`{token}`, `{value}`).
    SshConfigTokenUnsupported,
    /// `snippets.toml` is invalid; args `line` and `msg`.
    SnippetsInvalid,
    /// A snippet body has a `${` without its closing brace.
    SnippetUnclosed,
    /// A snippet body has a malformed `${...}` placeholder.
    SnippetBadPlaceholder,
    /// A snippet lists an unknown dialect; arg `value`.
    SnippetUnknownDialect,
    /// Description of the built-in `sel` snippet.
    SnippetDescSel,
    /// Description of the built-in `selw` snippet.
    SnippetDescSelw,
    /// Description of the built-in `selc` snippet.
    SnippetDescSelc,
    /// Description of the built-in `cnt` snippet.
    SnippetDescCnt,
    /// Description of the built-in `ins` snippet.
    SnippetDescIns,
    /// Description of the built-in `upd` snippet.
    SnippetDescUpd,
    /// Description of the built-in `del` snippet.
    SnippetDescDel,
    /// Description of the built-in `cte` snippet.
    SnippetDescCte,
    /// Description of the built-in `join` snippet.
    SnippetDescJoin,
    /// Description of the built-in `ljoin` snippet.
    SnippetDescLjoin,
    /// Description of the built-in `grp` snippet.
    SnippetDescGrp,
    /// Description of the built-in `ord` snippet.
    SnippetDescOrd,
    /// Description of the built-in `case` snippet.
    SnippetDescCase,
    /// Completion list footer: metadata still loading.
    CompletionLoading,
    /// Completion list footer: metadata needs an explicit connection.
    CompletionNeedsLogin,
    /// Completion list footer: metadata failed to load.
    CompletionMetaFailed,
    /// Completion list body when nothing matches.
    CompletionNoSuggestions,
    /// Output notice: completion metadata of a schema failed to load
    /// (`{schema}`, `{msg}`).
    CompletionMetaNotice,
    /// Output notice: an explicit completion load could not reach the
    /// connection (`{conn}`, `{msg}`).
    CompletionConnNotice,
    /// Palette: read `snippets.toml` again.
    KeyReloadSnippets,
    /// Palette, on a MongoDB tab: show the JavaScript that a `SELECT` becomes.
    KeyShowJavaScript,
    /// Status: [`Msg::KeyShowJavaScript`] was asked, by a key, on a tab that is not of MongoDB.
    JavaScriptMongoOnly,
    /// Status: [`Msg::KeyShowJavaScript`] was asked for the statement that starts with `{part}`,
    /// which is not a `SELECT`.
    AlreadyJavaScript,
    /// Status: `snippets.toml` was read again.
    SnippetsReloaded,
    /// Status: an action needs the active tab to have a connection.
    TabWithoutConnection,
    /// Key help and palette: explain the statement (`Ctrl+E`).
    KeyExplain,
    /// Key help and palette: explain and analyze the statement (`Alt+E`).
    KeyExplainAnalyze,
    /// Key help and palette: format the SQL (`Ctrl+Alt+L`, `Alt+Shift+F`).
    KeyFormat,
    /// Status: the SQL was formatted.
    Formatted,
    /// Status: the SQL of the tab `{name}` was formatted (formatting asked
    /// with the focus outside the editor).
    FormattedTab,
    /// Status: the SQL was formatted; `{n}` statements were left as they were.
    FormattedSkipped,
    /// Status: formatting changed nothing.
    AlreadyFormatted,
    /// Status: nothing to format, as every statement is unsupported.
    NothingToFormat,
    /// Status: the lines to format start inside a string or comment, so
    /// nothing was formatted.
    FormatStartsInsideToken,
    /// Title of a result tab showing a plan.
    PlanTitle,
    /// Output summary of an explained statement.
    OutputPlan,
    /// Status: the statement to explain is already an EXPLAIN; arg `key`.
    AlreadyExplain,
    /// Title of the EXPLAIN ANALYZE confirmation.
    AnalyzeTitle,
    /// The EXPLAIN ANALYZE confirmation, above the statements that write.
    AnalyzeConfirm,
    /// The EXPLAIN ANALYZE confirmation on MySQL and MariaDB: what the
    /// rollback cannot undo.
    AnalyzeNonTransactional,
    /// Plan title: the numbers are the planner's estimates.
    PlanEstimated,
    /// Plan title: the statement, which writes, ran and was undone.
    PlanAnalyzed,
    /// Plan title: the statement, a query, ran (nothing to undo).
    PlanAnalyzedRead,
    /// Plan title: the database's planning time.
    PlanPlanningMs,
    /// Plan title: the database's execution time.
    PlanExecMs,
    /// Plan column: the operation.
    PlanColOperation,
    /// Plan column: the table or index.
    PlanColObject,
    /// Plan column: the planner's cost.
    PlanColCost,
    /// Plan column: estimated rows.
    PlanColRows,
    /// Plan column: estimated and actual rows.
    PlanColRowsActual,
    /// Plan column: how many times the node ran.
    PlanColLoops,
    /// Plan column: total time of the node.
    PlanColTime,
    /// Plan column: the node's own share of the plan.
    PlanColShare,
    /// Plan tab: the keys under the tree; args `raw`, `details`, `copy`.
    PlanFooter,
    /// Plan tab: the keys under a plan that has no tree; arg `copy`.
    PlanFooterRaw,
    /// Plan note: the database does not measure the plan.
    PlanNoteNoAnalyze,
    /// Plan note: the server has no tree of this plan (an old MySQL, or a
    /// statement its tree cannot show): only the raw text is available.
    PlanNoteNoTree,
    /// Plan note: the plan could not be converted.
    PlanNoteUnreadable,
    /// Plan tab: the database sent no plan.
    PlanEmpty,
    /// Status: no plan node to show.
    PlanNoNode,
    /// Plan details: a node without other attributes.
    PlanNoProps,
    /// Status: the raw text of the plan was copied.
    CopiedPlan,
    /// Key help and palette: expand or collapse a plan node.
    KeyPlanToggle,
    /// Key help and palette: collapse a plan node or go to its parent.
    KeyPlanCollapse,
    /// Key help and palette: expand a plan node.
    KeyPlanExpand,
    /// Key help and palette: the details of a plan node.
    KeyPlanDetails,
    /// Key help and palette: switch between the plan tree and its raw text.
    KeyPlanRaw,
    /// Key help and palette: switch a result between the grid and text.
    KeyResultText,
    /// Key help and palette: copy the raw text of the plan.
    KeyPlanCopyRaw,
    /// Welcome screen (first start): the greeting.
    WelcomeHeading,
    /// Welcome screen: what it is for.
    WelcomeIntro,
    /// Welcome screen: everything can change later.
    WelcomeLater,
    /// Welcome screen: the language row.
    WelcomeLanguage,
    /// Welcome screen: the theme row.
    WelcomeTheme,
    /// Welcome screen: the dark theme.
    WelcomeThemeDark,
    /// Welcome screen: the light theme.
    WelcomeThemeLight,
    /// Welcome screen: hint beside the theme row.
    WelcomeThemeHint,
    /// Welcome screen: the keymap row.
    WelcomeKeymap,
    /// Welcome screen: the standard keymap.
    WelcomeKeymapStandard,
    /// Welcome screen: the icons row.
    WelcomeIcons,
    /// Welcome screen: no icons.
    WelcomeIconsNone,
    /// Welcome screen: hint under the icon previews.
    WelcomeIconsHint,
    /// Welcome screen: the confirm button.
    WelcomeStart,
    /// Welcome screen: the keys.
    WelcomeKeys,
    /// Status bar: `config.toml` could not be created after the welcome
    /// screen (`{path}`, `{msg}`).
    WelcomeSaveFailed,
    /// SELECT on MongoDB: a line after it is not SQL (`{part}`).
    SqlScript,
    /// SELECT on MongoDB: `{part}` where `{wanted}` goes.
    SqlUnexpected,
    /// SELECT on MongoDB: the text ends before `{wanted}`.
    SqlUnfinished,
    /// SELECT on MongoDB: a column or a value, in a sentence.
    SqlWantedValue,
    /// SELECT on MongoDB: a comparison, in a sentence.
    SqlWantedComparison,
    /// SELECT on MongoDB: a name, in a sentence.
    SqlWantedName,
    /// SELECT on MongoDB: a collection, in a sentence.
    SqlWantedCollection,
    /// SELECT on MongoDB: a text, in a sentence.
    SqlWantedText,
    /// SELECT on MongoDB: a whole number, in a sentence.
    SqlWantedCount,
    /// SELECT on MongoDB: one of two words (`{a}`, `{b}`), in a sentence.
    SqlWantedEither,
    /// SELECT on MongoDB: another clause, in a sentence.
    SqlWantedClause,
    /// SELECT on MongoDB: clause `{part}` is out of order.
    SqlClauseOrder,
    /// SELECT on MongoDB: `{part}` is a reserved word used as a name.
    SqlReservedName,
    /// SELECT on MongoDB: an empty name.
    SqlNameEmpty,
    /// SELECT on MongoDB: name `{part}` starts with `$`.
    SqlNameDollar,
    /// SELECT on MongoDB: name `{part}` has a dot.
    SqlNameDot,
    /// SELECT on MongoDB: name `{part}` has the character NUL.
    SqlNameNul,
    /// SELECT on MongoDB: `{part}` has a character (`{code}`) that looks like one of SQL.
    SqlOddCharacter,
    /// SELECT on MongoDB: word `{part}` has `{char}`, which only a quoted name has.
    SqlNameCharacter,
    /// SELECT on MongoDB: text `{part}` has no closing quote.
    SqlUnclosedText,
    /// SELECT on MongoDB: name `{part}` has no closing quote.
    SqlUnclosedName,
    /// SELECT on MongoDB: a comment that does not end.
    SqlUnclosedComment,
    /// SELECT on MongoDB: `{part}` is a placeholder.
    SqlParameter,
    /// SELECT on MongoDB: `WITH`.
    SqlWith,
    /// SELECT on MongoDB: `{part}` is `UNION` or another of its kind.
    SqlSetOperation,
    /// SELECT on MongoDB: a subquery.
    SqlSubquery,
    /// SELECT on MongoDB: a window function.
    SqlWindow,
    /// SELECT on MongoDB: no `FROM`.
    SqlNoFrom,
    /// SELECT on MongoDB: a `,` between collections.
    SqlCommaJoin,
    /// SELECT on MongoDB: `RIGHT JOIN`.
    SqlRightJoin,
    /// SELECT on MongoDB: `{part}` is `FULL JOIN` or `CROSS JOIN`.
    SqlOtherJoin,
    /// SELECT on MongoDB: `{part}` is `NATURAL` or `USING`.
    SqlJoinByName,
    /// SELECT on MongoDB: `{part}` is a position in an array.
    SqlArrayIndex,
    /// SELECT on MongoDB: the operator `::`.
    SqlCastOperator,
    /// SELECT on MongoDB: `CAST` to `{part}`, a boolean.
    SqlCastBoolean,
    /// SELECT on MongoDB: `CAST` to `{part}`, a type with a size.
    SqlCastSize,
    /// SELECT on MongoDB: `CAST` to `{part}`, not one of `{list}`.
    SqlCastType,
    /// SELECT on MongoDB: `{part}` compares with `NULL`.
    SqlNullComparison,
    /// SELECT on MongoDB: `{part}` is a `BETWEEN` with a `NULL` limit.
    SqlNullLimit,
    /// SELECT on MongoDB: `NULL` in a `NOT IN`.
    SqlNullInNotIn,
    /// SELECT on MongoDB: condition `{part}` used as a value.
    SqlConditionAsValue,
    /// SELECT on MongoDB: condition `{part}` in a `SUM` or an `AVG`.
    SqlConditionInSum,
    /// SELECT on MongoDB: condition `{part}` in a `COUNT`.
    SqlConditionInCount,
    /// SELECT on MongoDB: value `{part}` used as a condition.
    SqlValueAsCondition,
    /// SELECT on MongoDB: `{part}` is `IS TRUE` or another of its kind.
    SqlIsTruth,
    /// SELECT on MongoDB: `{part}` in a `SELECT DISTINCT`.
    SqlDistinctAll,
    /// SELECT on MongoDB: `{part}` is `* EXCEPT`.
    SqlAllExcept,
    /// SELECT on MongoDB: aggregate `{part}` has a `DISTINCT`.
    SqlDistinctAggregate,
    /// SELECT on MongoDB: `{part}` is the pattern of a `LIKE` and not a text.
    SqlLikePattern,
    /// SELECT on MongoDB: `ESCAPE`.
    SqlEscape,
    /// SELECT on MongoDB: `{part}` is not a number.
    SqlNumber,
    /// SELECT on MongoDB: number `{part}` does not fit.
    SqlNumberSize,
    /// SELECT on MongoDB: `{part}` rows are more than `{n}`.
    SqlCountSize,
    /// SELECT on MongoDB: `{part}` is not a date.
    SqlDate,
    /// SELECT on MongoDB: `{part}` is a date of a year that is not read.
    SqlDateYear,
    /// SELECT on MongoDB: time `{part}` has more than milliseconds.
    SqlDatePrecision,
    /// SELECT on MongoDB: `{part}` is not an ObjectId.
    SqlObjectId,
    /// SELECT on MongoDB: `{part}` is not a UUID.
    SqlUuid,
    /// SELECT on MongoDB: `{part}` is not an interval, or is out of place.
    SqlInterval,
    /// SELECT on MongoDB: `{part}` is not one of the units of time in `{list}`.
    SqlUnit,
    /// SELECT on MongoDB: `{part}` is not what the server does.
    SqlNullsOrder,
    /// SELECT on MongoDB: `FETCH FIRST`.
    SqlFetch,
    /// SELECT on MongoDB: `{part}` is `FOR UPDATE` or another of its kind.
    SqlLock,
    /// SELECT on MongoDB: `{part}` is a word that changes how other databases run a SELECT.
    SqlHint,
    /// SELECT on MongoDB: operator `{part}`, with nothing to use instead.
    SqlOperator,
    /// SELECT on MongoDB: operator `{part}`, with `{other}` to use instead.
    SqlOperatorUse,
    /// SELECT on MongoDB: `{part}` tests a text with a regular expression.
    SqlRegexp,
    /// SELECT on MongoDB: `{part}` is of other databases and changes nothing.
    SqlNeedless,
    /// SELECT on MongoDB: `{part}`, the list of an IN, has no values.
    SqlEmptyList,
    /// SELECT on MongoDB: the text `{part}` ends at a quote with a `\` before it.
    SqlEscapedQuote,
    /// SELECT on MongoDB: `{part}` counts more than one value.
    SqlCountDistinctMany,
    /// SELECT on MongoDB: `{part}` is not one of the functions in `{list}`.
    SqlUnknownFunction,
    /// SELECT on MongoDB: function `{part}` with other arguments than `{usage}`.
    SqlArguments,
    /// SELECT on MongoDB: more than `{n}` levels.
    SqlTooDeep,
    /// SELECT on MongoDB: qualifier `{part}` where the collection is called `{name}`.
    SqlQualifier,
    /// SELECT on MongoDB: two columns are called `{part}`.
    SqlDuplicateColumn,
    /// SELECT on MongoDB: `{part}` is a second `*`.
    SqlSecondAll,
    /// SELECT on MongoDB: value `{part}` in an `ORDER BY`.
    SqlNoOrder,
    /// SELECT on MongoDB: number `{part}` added to a date or subtracted from it.
    SqlDateAndNumber,
    /// SELECT on MongoDB: `{part}` is where a `SUBSTRING` starts.
    SqlSubstringStart,
    /// SELECT on MongoDB: `{part}` is a field outside the `GROUP BY` and of any aggregate.
    SqlNotGrouped,
    /// SELECT on MongoDB: `{part}`, between `"` in a `HAVING`, is not in the `GROUP BY`.
    SqlQuotedInHaving,
    /// SELECT on MongoDB: `{part}` is the name of a column in a `HAVING`, and `{field}` the
    /// field with that name.
    SqlColumnInHaving,
    /// SELECT on MongoDB: `{part}` is an aggregate in a `WHERE`.
    SqlAggregateInWhere,
    /// SELECT on MongoDB: `{part}` is an aggregate in a `GROUP BY`.
    SqlAggregateInGroupBy,
    /// SELECT on MongoDB: `{part}` is an aggregate inside another.
    SqlNestedAggregate,
    /// SELECT on MongoDB: `{part}` is not a number, in a `SUM` or an `AVG`.
    SqlNotANumber,
    /// SELECT on MongoDB: `{part}` is a `*` in a SELECT with groups.
    SqlAllWithGroup,
    /// SELECT on MongoDB: `{part}` in a `GROUP BY` may be the field `{field}` or a column.
    SqlColumnOrField,
    /// SELECT on MongoDB: `{part}` is a value in a `GROUP BY`.
    SqlNoGroup,
    /// SELECT on MongoDB: `{part}` orders a `SELECT DISTINCT` and is not a column.
    SqlDistinctOrder,
    /// SELECT on MongoDB: `{part}` starts a path and is none of the collections `{list}`.
    SqlNotACollection,
    /// SELECT on MongoDB: collection `{part}`, in an `ON` before its own.
    SqlLaterCollection,
    /// SELECT on MongoDB: collection `{part}` where a field goes, as `{field}`.
    SqlCollectionAsField,
    /// SELECT on MongoDB: field `{part}` with no collection nor in the groups, and `{field}`,
    /// which would be there.
    SqlNoQualifierInGroup,
    /// SELECT on MongoDB: the name `{part}` of a column where it is not seen, and its
    /// `{expression}`.
    SqlColumnNotSeen,
    /// SELECT on MongoDB: the same with an expression that cannot be shown as it is.
    SqlColumnNotShown,
    /// SELECT on MongoDB: path `{part}`, as a `{field}` and as a part of a column.
    SqlFieldOrColumnPart,
    /// SELECT on MongoDB: `{part}` is a constant column in a `GROUP BY`; the field is `{field}`.
    SqlConstantInGroupBy,
    /// SELECT on MongoDB: the name of a column where it is not seen, when there is a `{field}`
    /// too.
    SqlColumnNotSeenOrField,
    /// SELECT on MongoDB: the same where the `{expression}`, an aggregate, may not be.
    SqlAggregateOrField,
    /// SELECT on MongoDB: field `{part}` with no collection, and `{field}` with one.
    SqlNoQualifier,
    /// SELECT on MongoDB: the same of a `{part}` between double quotes.
    SqlQuotedNoQualifier,
    /// SELECT on MongoDB: two collections are called `{part}`.
    SqlDuplicateAlias,
    /// SELECT on MongoDB: the condition `{part}` of an `ON`, with no equality as `{on}`.
    SqlNoJoinEquality,
    /// SELECT on MongoDB: `{part}` is an aggregate in an `ON`.
    SqlAggregateInOn,
    /// Note about a SELECT on MongoDB with no rows: `{field}` is compared with a text
    /// that looks like an ObjectId.
    SqlTextForObjectId,
    /// Note about a SELECT on MongoDB: `{field}` is compared with a text that looks like a date.
    SqlTextForDate,
    /// Note about a SELECT on MongoDB with no rows: `{alias}` of a column in the WHERE.
    SqlAliasInWhere,
    /// Note about a SELECT on MongoDB: `{name}` is a name between double
    /// quotes, and `{text}` the same as a text.
    SqlQuotedName,
    /// Note about a SELECT on MongoDB with no rows: `{name}` is the catalog of another database.
    SqlCatalog,
    /// SQL on MongoDB that is not a SELECT (`{part}`): what to use for an `INSERT`.
    SqlInsteadOfInsert,
    /// The same for an `UPDATE`.
    SqlInsteadOfUpdate,
    /// The same for a `DELETE`.
    SqlInsteadOfDelete,
    /// The same for a `CREATE TABLE`.
    SqlInsteadOfCreate,
    /// The same for a `DROP TABLE`.
    SqlInsteadOfDrop,
    /// The same for an `ALTER TABLE`.
    SqlInsteadOfAlter,
    /// The same for a `TRUNCATE TABLE`.
    SqlInsteadOfTruncate,
    /// The same for an `EXPLAIN SELECT`.
    SqlInsteadOfExplain,
    /// The same for any other statement.
    SqlInsteadOfOther,
    /// The same for a `DESCRIBE`.
    SqlInsteadOfDescribe,
    /// The same for a `SHOW INDEX`.
    SqlInsteadOfIndexes,
    /// MongoDB shell: `{command}` is a command, written in uppercase.
    SqlShellCommand,
    /// MongoDB shell: a statement starts with `{part}`, which goes on with a SELECT.
    SqlAfterBlankLine,
    /// MongoDB shell: a SELECT is between parentheses.
    SqlParentheses,
    /// MongoDB shell: a statement starts with a `#`.
    SqlHashComment,
    /// SELECT on MongoDB: after the server's error of a function that takes only texts.
    SqlOnlyTexts,
    /// SELECT on MongoDB: the engine failed with `{error}` on what it was translated to.
    SqlNotRun,
    /// SELECT on MongoDB: why it was not run, in [`Msg::SqlNotRun`], when `db` is another value.
    SqlDbReplaced,
    /// MongoDB shell: what to write for SQL, when a statement is `SELECT` alone: after the
    /// engine's error about a name that is not defined, or by itself.
    SqlSelectAlone,
    /// MongoDB shell: what to write for SQL, when a statement starts with `SELECT` and no blank
    /// after it: after the engine's error about its syntax, or by itself.
    SqlSelectSpace,
    /// Result grid: the end of the last note that fits, when there are more; arg `key` (the key
    /// of the text view).
    ResultNotesMore,
}

/// Returns the text for `msg` in the current locale.
pub fn tr(msg: Msg) -> &'static str {
    text(locale(), msg)
}

/// The text of `msg` in locale `l`.
pub(crate) fn text(l: Locale, msg: Msg) -> &'static str {
    match (l, msg) {
        (Locale::En, Msg::FormatText) => "Aligned text",
        (Locale::PtBr, Msg::FormatText) => "Texto alinhado",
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
        (Locale::En, Msg::FolderFields) => "fields",
        (Locale::PtBr, Msg::FolderFields) => "campos",
        (Locale::En, Msg::FolderKeys) => "keys",
        (Locale::PtBr, Msg::FolderKeys) => "chaves",
        (Locale::En, Msg::FolderIndexes) => "indexes",
        (Locale::PtBr, Msg::FolderIndexes) => "índices",
        (Locale::En | Locale::PtBr, Msg::ViewSuffix) => "(view)",
        (Locale::En, Msg::IndexUnique) => "unique",
        (Locale::PtBr, Msg::IndexUnique) => "único",
        (Locale::En | Locale::PtBr, Msg::IndexTtl) => "TTL {secs}s",
        (Locale::En, Msg::IndexPartial) => "partial",
        (Locale::PtBr, Msg::IndexPartial) => "parcial",
        (Locale::En, Msg::ResultTitle) => "{n}{more} rows",
        (Locale::PtBr, Msg::ResultTitle) => "{n}{more} linhas",
        (Locale::En, Msg::ResultStopped) => "stopped",
        (Locale::PtBr, Msg::ResultStopped) => "parado",
        (Locale::En, Msg::ResultError) => "Error",
        (Locale::PtBr, Msg::ResultError) => "Erro",
        (Locale::En, Msg::ResultAffected) => "{n} rows affected",
        (Locale::PtBr, Msg::ResultAffected) => "{n} linhas afetadas",
        (Locale::En, Msg::ResultRunning) => "Running…",
        (Locale::PtBr, Msg::ResultRunning) => "Executando…",
        (Locale::En, Msg::ResultDone) => "Done",
        (Locale::PtBr, Msg::ResultDone) => "Concluído",
        (Locale::En | Locale::PtBr, Msg::ResultTimed) => "{title} · {ms} ms",
        (Locale::En | Locale::PtBr, Msg::ResultTitleEmpty) => "Result",
        (Locale::En, Msg::ResultHint) => "No result yet. Press {key} to run.",
        (Locale::PtBr, Msg::ResultHint) => "Sem resultado. Tecle {key} para executar.",
        (Locale::En, Msg::OutputTitle) => "Output",
        (Locale::PtBr, Msg::OutputTitle) => "Saída",
        (Locale::En, Msg::OutputAgentMark) => "AI",
        (Locale::PtBr, Msg::OutputAgentMark) => "IA",
        (Locale::En | Locale::PtBr, Msg::OutputCliMark) => "CLI",
        (Locale::En | Locale::PtBr, Msg::OutputMcpMark) => "MCP",
        (Locale::En, Msg::OutputEmpty) => "No queries executed yet.",
        (Locale::PtBr, Msg::OutputEmpty) => "Nenhuma consulta executada.",
        (Locale::En, Msg::OutputNoMatch) => "No execution matches the filter",
        (Locale::PtBr, Msg::OutputNoMatch) => "Nenhuma execução corresponde ao filtro",
        (Locale::En, Msg::OutputFilterTab) => "filter: current tab",
        (Locale::PtBr, Msg::OutputFilterTab) => "filtro: aba atual",
        (Locale::En, Msg::OutputFilterConnection) => "filter: connection",
        (Locale::PtBr, Msg::OutputFilterConnection) => "filtro: conexão",
        (Locale::En, Msg::OutputRows) => "{n} rows",
        (Locale::PtBr, Msg::OutputRows) => "{n} linhas",
        (Locale::En, Msg::OutputRowsMore) => "{n}+ rows",
        (Locale::PtBr, Msg::OutputRowsMore) => "{n}+ linhas",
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
        (Locale::En, Msg::HistoryMayHaveStayed) => " (some of what it wrote may have stayed)",
        (Locale::PtBr, Msg::HistoryMayHaveStayed) => " (parte do que gravou pode ter ficado)",
        (Locale::En, Msg::OutputPartial) => "partial: ",
        (Locale::PtBr, Msg::OutputPartial) => "parcial: ",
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
        (Locale::En, Msg::KeyCommandPalette) => "Command palette",
        (Locale::PtBr, Msg::KeyCommandPalette) => "Paleta de comandos",
        (Locale::En, Msg::KeyFind) => "Find",
        (Locale::PtBr, Msg::KeyFind) => "Buscar",
        (Locale::En, Msg::KeyReplace) => "Replace",
        (Locale::PtBr, Msg::KeyReplace) => "Substituir",
        (Locale::En, Msg::FindLabel) => "Find",
        (Locale::PtBr, Msg::FindLabel) => "Buscar",
        (Locale::En, Msg::ReplaceLabel) => "Replace",
        (Locale::PtBr, Msg::ReplaceLabel) => "Substituir",
        (Locale::En, Msg::FindInvalidRegex) => "Invalid regex: {msg}",
        (Locale::PtBr, Msg::FindInvalidRegex) => "Regex inválida: {msg}",
        (Locale::En, Msg::FindNoMatch) => "No results",
        (Locale::PtBr, Msg::FindNoMatch) => "Nenhum resultado",
        (Locale::En, Msg::ReplacedCount) => "{n} occurrences replaced",
        (Locale::PtBr, Msg::ReplacedCount) => "{n} ocorrências substituídas",
        (Locale::En, Msg::PaletteTitle) => "Command palette",
        (Locale::PtBr, Msg::PaletteTitle) => "Paleta de comandos",
        (Locale::En, Msg::PaletteHint) => "↑↓ choose · Enter run · Esc close",
        (Locale::PtBr, Msg::PaletteHint) => "↑↓ escolher · Enter executar · Esc fechar",
        (Locale::En, Msg::PaletteNoMatch) => "No command found",
        (Locale::PtBr, Msg::PaletteNoMatch) => "Nenhum comando encontrado",
        (Locale::En, Msg::KeyToggleFiles) => "Files: show, focus, hide",
        (Locale::PtBr, Msg::KeyToggleFiles) => "Arquivos: mostrar, focar, ocultar",
        (Locale::En, Msg::KeyToggleDatabases) => "Databases: show, focus, hide",
        (Locale::PtBr, Msg::KeyToggleDatabases) => "Bancos: mostrar, focar, ocultar",
        (Locale::En, Msg::KeyToggleResult) => "Result: show, focus, hide",
        (Locale::PtBr, Msg::KeyToggleResult) => "Resultado: mostrar, focar, ocultar",
        (Locale::En, Msg::KeyToggleOutput) => "Output: show, focus, hide",
        (Locale::PtBr, Msg::KeyToggleOutput) => "Saída: mostrar, focar, ocultar",
        (Locale::En, Msg::KeyFullscreen) => "Editor fullscreen",
        (Locale::PtBr, Msg::KeyFullscreen) => "Editor em tela cheia",
        (Locale::En, Msg::KeyFocusCycle) => "Cycle focus (outside editor)",
        (Locale::PtBr, Msg::KeyFocusCycle) => "Mudar foco (fora do editor)",
        (Locale::En, Msg::KeyResizeLeft) => "Move divider left",
        (Locale::PtBr, Msg::KeyResizeLeft) => "Mover divisória para a esquerda",
        (Locale::En, Msg::KeyResizeRight) => "Move divider right",
        (Locale::PtBr, Msg::KeyResizeRight) => "Mover divisória para a direita",
        (Locale::En, Msg::KeyResizeUp) => "Move divider up",
        (Locale::PtBr, Msg::KeyResizeUp) => "Mover divisória para cima",
        (Locale::En, Msg::KeyResizeDown) => "Move divider down",
        (Locale::PtBr, Msg::KeyResizeDown) => "Mover divisória para baixo",
        (Locale::En, Msg::KeyResetLayout) => "Reset panel sizes",
        (Locale::PtBr, Msg::KeyResetLayout) => "Restaurar tamanhos dos painéis",
        (Locale::En, Msg::KeyFocusMove) => "Move focus",
        (Locale::PtBr, Msg::KeyFocusMove) => "Mover foco",
        (Locale::En, Msg::KeyFocusNext) => "Focus next panel",
        (Locale::PtBr, Msg::KeyFocusNext) => "Focar o próximo painel",
        (Locale::En, Msg::KeyFocusPrev) => "Focus previous panel",
        (Locale::PtBr, Msg::KeyFocusPrev) => "Focar o painel anterior",
        (Locale::En, Msg::KeyFocusLeft) => "Focus panel to the left",
        (Locale::PtBr, Msg::KeyFocusLeft) => "Focar o painel à esquerda",
        (Locale::En, Msg::KeyFocusRight) => "Focus panel to the right",
        (Locale::PtBr, Msg::KeyFocusRight) => "Focar o painel à direita",
        (Locale::En, Msg::KeyFocusUp) => "Focus panel above",
        (Locale::PtBr, Msg::KeyFocusUp) => "Focar o painel acima",
        (Locale::En, Msg::KeyFocusDown) => "Focus panel below",
        (Locale::PtBr, Msg::KeyFocusDown) => "Focar o painel abaixo",
        (Locale::En, Msg::KeyBackToEditor) => "Back to editor",
        (Locale::PtBr, Msg::KeyBackToEditor) => "Voltar ao editor",
        (Locale::En, Msg::HelpGlobal) => "Global",
        (Locale::PtBr, Msg::HelpGlobal) => "Globais",
        (Locale::En, Msg::KeyOpenExpand) => "Open file / expand folder",
        (Locale::PtBr, Msg::KeyOpenExpand) => "Abrir arquivo / expandir pasta",
        (Locale::En, Msg::KeyNewFile) => "New file",
        (Locale::PtBr, Msg::KeyNewFile) => "Novo arquivo",
        (Locale::En, Msg::KeyNewFolder) => "New folder",
        (Locale::PtBr, Msg::KeyNewFolder) => "Nova pasta",
        (Locale::En, Msg::KeyRename) => "Rename",
        (Locale::PtBr, Msg::KeyRename) => "Renomear",
        (Locale::En, Msg::KeyDelete) => "Delete file",
        (Locale::PtBr, Msg::KeyDelete) => "Excluir arquivo",
        (Locale::En, Msg::KeyExpand) => "Expand / collapse node",
        (Locale::PtBr, Msg::KeyExpand) => "Expandir / recolher nó",
        (Locale::En, Msg::KeyNewConnection) => "New connection",
        (Locale::PtBr, Msg::KeyNewConnection) => "Nova conexão",
        (Locale::En, Msg::KeyEditConnection) => "Edit connection",
        (Locale::PtBr, Msg::KeyEditConnection) => "Editar conexão",
        (Locale::En, Msg::KeyDeleteConnection) => "Delete connection",
        (Locale::PtBr, Msg::KeyDeleteConnection) => "Excluir conexão",
        (Locale::En, Msg::KeyReloadConnection) => "Reload metadata",
        (Locale::PtBr, Msg::KeyReloadConnection) => "Recarregar metadados",
        (Locale::En, Msg::KeyNewConsoleHere) => "New console on this connection",
        (Locale::PtBr, Msg::KeyNewConsoleHere) => "Novo console nesta conexão",
        (Locale::En, Msg::KeyReopenSql) => "Open SQL in a new console",
        (Locale::PtBr, Msg::KeyReopenSql) => "Abrir SQL em novo console",
        (Locale::En, Msg::KeyPrevResult) => "Previous result",
        (Locale::PtBr, Msg::KeyPrevResult) => "Resultado anterior",
        (Locale::En, Msg::KeyNextResult) => "Next result",
        (Locale::PtBr, Msg::KeyNextResult) => "Próximo resultado",
        (Locale::En, Msg::KeyOutputFilter) => "Filter: all / tab / tab's connection",
        (Locale::PtBr, Msg::KeyOutputFilter) => "Filtro: todas / aba / conexão da aba",
        (Locale::En, Msg::KeyOutputSearch) => "Search the history",
        (Locale::PtBr, Msg::KeyOutputSearch) => "Pesquisar no histórico",
        (Locale::En, Msg::KeyTreeFilter) => "Filter the tree",
        (Locale::PtBr, Msg::KeyTreeFilter) => "Filtrar árvore",
        (Locale::En, Msg::FilterTruncated) => "Filter limited to the first {limit} entries",
        (Locale::PtBr, Msg::FilterTruncated) => "Filtro limitado às primeiras {limit} entradas",
        (Locale::En, Msg::KeySelectAll) => "Select all",
        (Locale::PtBr, Msg::KeySelectAll) => "Selecionar tudo",
        (Locale::En, Msg::KeySelectColumn) => "Select whole column",
        (Locale::PtBr, Msg::KeySelectColumn) => "Selecionar coluna inteira",
        (Locale::En, Msg::AggSum) => "Sum",
        (Locale::PtBr, Msg::AggSum) => "Soma",
        (Locale::En, Msg::AggAvg) => "Avg",
        (Locale::PtBr, Msg::AggAvg) => "Média",
        (Locale::En, Msg::AggMin) => "Min",
        (Locale::PtBr, Msg::AggMin) => "Mín",
        (Locale::En, Msg::AggMax) => "Max",
        (Locale::PtBr, Msg::AggMax) => "Máx",
        (Locale::En, Msg::AggCount) => "Count",
        (Locale::PtBr, Msg::AggCount) => "Qtd",
        (Locale::En, Msg::AggPartial) => "partial: loaded rows only",
        (Locale::PtBr, Msg::AggPartial) => "parcial: só linhas carregadas",
        (Locale::En, Msg::KeyResultSearch) => "Search the grid",
        (Locale::PtBr, Msg::KeyResultSearch) => "Buscar na grade",
        (Locale::En, Msg::KeyNextMatch) => "Next match",
        (Locale::PtBr, Msg::KeyNextMatch) => "Próxima ocorrência",
        (Locale::En, Msg::KeyPrevMatch) => "Previous match",
        (Locale::PtBr, Msg::KeyPrevMatch) => "Ocorrência anterior",
        (Locale::En, Msg::GridSearchContinues) => "Large result: search paused, repeat to continue",
        (Locale::PtBr, Msg::GridSearchContinues) => {
            "Resultado grande: busca pausada, repita para continuar"
        }
        (Locale::En, Msg::GridNoSearch) => "No previous search",
        (Locale::PtBr, Msg::GridNoSearch) => "Nenhuma busca anterior",
        (Locale::En, Msg::GridNoMatch) => "No cell matches",
        (Locale::PtBr, Msg::GridNoMatch) => "Nenhuma célula corresponde",
        (Locale::En, Msg::NavUp) => "Up",
        (Locale::PtBr, Msg::NavUp) => "Para cima",
        (Locale::En, Msg::NavDown) => "Down",
        (Locale::PtBr, Msg::NavDown) => "Para baixo",
        (Locale::En, Msg::NavLeft) => "Left / collapse / go to parent",
        (Locale::PtBr, Msg::NavLeft) => "Esquerda / recolher / ir ao pai",
        (Locale::En, Msg::NavRight) => "Right / expand / open file",
        (Locale::PtBr, Msg::NavRight) => "Direita / expandir / abrir arquivo",
        (Locale::En, Msg::NavPageUp) => "Page up",
        (Locale::PtBr, Msg::NavPageUp) => "Página acima",
        (Locale::En, Msg::NavPageDown) => "Page down",
        (Locale::PtBr, Msg::NavPageDown) => "Página abaixo",
        (Locale::En, Msg::NavHome) => "First item (grid: first column)",
        (Locale::PtBr, Msg::NavHome) => "Primeiro item (grade: primeira coluna)",
        (Locale::En, Msg::NavEnd) => "Last item (grid: last column)",
        (Locale::PtBr, Msg::NavEnd) => "Último item (grade: última coluna)",
        (Locale::En, Msg::NavTop) => "First row (grid: first cell)",
        (Locale::PtBr, Msg::NavTop) => "Primeira linha (grade: primeira célula)",
        (Locale::En, Msg::NavBottom) => "Last row (grid: last loaded cell)",
        (Locale::En, Msg::NavRow) => "Go to row n",
        (Locale::PtBr, Msg::NavRow) => "Ir à linha n",
        (Locale::PtBr, Msg::NavBottom) => "Última linha (grade: última célula carregada)",
        (Locale::En, Msg::HelpCompletion) => "Completion",
        (Locale::PtBr, Msg::HelpCompletion) => "Autocomplete",
        (Locale::En, Msg::CompletionHelpOpen) => "Open the list now",
        (Locale::PtBr, Msg::CompletionHelpOpen) => "Abrir a lista agora",
        (Locale::En, Msg::CompletionHelpAccept) => "Accept the suggestion",
        (Locale::PtBr, Msg::CompletionHelpAccept) => "Aceitar a sugestão",
        (Locale::En, Msg::CompletionHelpReplace) => "Accept and replace the rest of the word",
        (Locale::PtBr, Msg::CompletionHelpReplace) => "Aceitar e substituir o resto da palavra",
        (Locale::En, Msg::CompletionHelpMove) => "Move in the list",
        (Locale::PtBr, Msg::CompletionHelpMove) => "Mover na lista",
        (Locale::En, Msg::CompletionHelpClose) => "Close the list only",
        (Locale::PtBr, Msg::CompletionHelpClose) => "Fechar só a lista",
        (Locale::En, Msg::CompletionHelpSnippetExpand) => {
            "Expand the typed snippet prefix"
        }
        (Locale::PtBr, Msg::CompletionHelpSnippetExpand) => {
            "Expandir o prefixo de snippet"
        }
        (Locale::En, Msg::CompletionHelpSnippetFields) => "Next / previous snippet field",
        (Locale::PtBr, Msg::CompletionHelpSnippetFields) => "Campo seguinte / anterior do snippet",
        (Locale::En, Msg::CompletionHelpPaletteNote) => {
            "{key} opens the palette while the list is closed."
        }
        (Locale::PtBr, Msg::CompletionHelpPaletteNote) => {
            "{key} abre a paleta enquanto a lista está fechada."
        }
        (Locale::En, Msg::CompletionHelpVimNote) => {
            "Vim insert: Ctrl+N / Ctrl+P open the list (palette: Esc, {key})."
        }
        (Locale::PtBr, Msg::CompletionHelpVimNote) => {
            "Vim, inserção: Ctrl+N/Ctrl+P abrem a lista (paleta: Esc, {key})."
        }
        (Locale::En, Msg::HelpVim) => "Vim",
        (Locale::PtBr, Msg::HelpVim) => "Vim",
        (Locale::En, Msg::GridHelpVisual) => "Select cells / whole rows / whole columns",
        (Locale::PtBr, Msg::GridHelpVisual) => "Selecionar células / linhas / colunas inteiras",
        (Locale::En, Msg::GridHelpOtherCorner) => "Go to the other corner of the selection",
        (Locale::PtBr, Msg::GridHelpOtherCorner) => "Ir para o outro canto da seleção",
        (Locale::En, Msg::GridHelpLeaveVisual) => "Leave visual mode",
        (Locale::PtBr, Msg::GridHelpLeaveVisual) => "Sair do modo visual",
        (Locale::En, Msg::VimHelpInsert) => "Enter insert mode",
        (Locale::PtBr, Msg::VimHelpInsert) => "Entrar no modo de inserção",
        (Locale::En, Msg::VimHelpVisual) => "Visual, visual line and visual block",
        (Locale::PtBr, Msg::VimHelpVisual) => "Visual, visual de linha e visual de bloco",
        (Locale::En, Msg::VimHelpUndo) => "Undo / redo",
        (Locale::PtBr, Msg::VimHelpUndo) => "Desfazer / refazer",
        (Locale::En, Msg::VimHelpRepeat) => "Repeat the last change",
        (Locale::PtBr, Msg::VimHelpRepeat) => "Repetir a última mudança",
        (Locale::En, Msg::VimHelpReselect) => "Select the last selection again",
        (Locale::PtBr, Msg::VimHelpReselect) => "Selecionar de novo",
        (Locale::En, Msg::VimHelpSearch) => "Search the text",
        (Locale::PtBr, Msg::VimHelpSearch) => "Buscar no texto",
        (Locale::En, Msg::VimHelpRun) => "Run the query",
        (Locale::PtBr, Msg::VimHelpRun) => "Executar a consulta",
        (Locale::En, Msg::VimHelpExplain) => "Explain the query",
        (Locale::PtBr, Msg::VimHelpExplain) => "EXPLAIN da consulta",
        (Locale::En, Msg::VimHelpExplainAnalyze) => "Explain analyze the query",
        (Locale::PtBr, Msg::VimHelpExplainAnalyze) => "EXPLAIN ANALYZE da consulta",
        (Locale::En, Msg::VimHelpFormat) => "Format SQL (the file or the selection)",
        (Locale::PtBr, Msg::VimHelpFormat) => "Formatar SQL (o arquivo ou a seleção)",
        (Locale::En, Msg::VimHelpFormatLines) => "Format lines (motion, line, selection)",
        (Locale::PtBr, Msg::VimHelpFormatLines) => "Formatar linhas (movimento, linha, seleção)",
        (Locale::En, Msg::VimHelpWrite) => "Save the file",
        (Locale::PtBr, Msg::VimHelpWrite) => "Salvar o arquivo",
        (Locale::En, Msg::VimHelpQuit) => "Close the tab (or quit)",
        (Locale::PtBr, Msg::VimHelpQuit) => "Fechar a aba (ou sair)",
        (Locale::En, Msg::VimHelpQuitForce) => "Close discarding changes",
        (Locale::PtBr, Msg::VimHelpQuitForce) => "Fechar descartando mudanças",
        (Locale::En, Msg::VimHelpWriteQuit) => "Save and close",
        (Locale::PtBr, Msg::VimHelpWriteQuit) => "Salvar e fechar",
        (Locale::En, Msg::VimHelpEdit) => "Open a file",
        (Locale::PtBr, Msg::VimHelpEdit) => "Abrir um arquivo",
        (Locale::En, Msg::VimHelpGoto) => "Go to line N",
        (Locale::PtBr, Msg::VimHelpGoto) => "Ir à linha N",
        (Locale::En, Msg::VimHelpSubstitute) => "Substitute with a pattern",
        (Locale::PtBr, Msg::VimHelpSubstitute) => "Substituir por padrão",
        (Locale::En, Msg::VimHelpNoHl) => "Clear the search highlight",
        (Locale::PtBr, Msg::VimHelpNoHl) => "Limpar o destaque da busca",
        (Locale::En, Msg::HelpNavigation) => "Navigation (panels)",
        (Locale::PtBr, Msg::HelpNavigation) => "Navegação (painéis)",
        (Locale::En, Msg::NoStatement) => "No statement under the cursor",
        (Locale::PtBr, Msg::NoStatement) => "Nenhum statement sob o cursor",
        (Locale::En, Msg::NothingRunning) => "Nothing is running",
        (Locale::PtBr, Msg::NothingRunning) => "Nada em execução",
        (Locale::En, Msg::RunCancelled) => "Run cancelled",
        (Locale::PtBr, Msg::RunCancelled) => "Execução cancelada",
        (Locale::En, Msg::ConnectFailed) => "Connection failed: {msg}",
        (Locale::PtBr, Msg::ConnectFailed) => "Falha ao conectar: {msg}",
        (Locale::En, Msg::DockerNotFound) => {
            "container {name} not found in Docker (did you run docker compose up?)"
        }
        (Locale::PtBr, Msg::DockerNotFound) => {
            "container {name} não encontrado no Docker (rodou docker compose up?)"
        }
        (Locale::En, Msg::DockerNotRunning) => "container {name} is not running",
        (Locale::PtBr, Msg::DockerNotRunning) => "o container {name} não está rodando",
        (Locale::En, Msg::DockerNotPublished) => {
            "container {name} does not publish port {port} (add ports: to the compose file)"
        }
        (Locale::PtBr, Msg::DockerNotPublished) => {
            "o container {name} não publica a porta {port} (adicione ports: no compose)"
        }
        (Locale::En, Msg::DockerFallback) => "Docker unavailable: used the saved {host}:{port}",
        (Locale::PtBr, Msg::DockerFallback) => "Docker indisponível: usou {host}:{port} salvos",
        (Locale::En, Msg::Unsupported) => "Unsupported: {msg}",
        (Locale::PtBr, Msg::Unsupported) => "Não suportado: {msg}",
        (Locale::En, Msg::PasswordRequired) => "Password required",
        (Locale::PtBr, Msg::PasswordRequired) => "Senha necessária",
        (Locale::En, Msg::AuthFailed) => "Authentication failed: {msg}",
        (Locale::PtBr, Msg::AuthFailed) => "Autenticação falhou: {msg}",
        (Locale::En, Msg::ConnectTimeout) => "Timed out while connecting",
        (Locale::PtBr, Msg::ConnectTimeout) => "Tempo esgotado ao conectar",
        (Locale::En, Msg::ConnectionLost) => "Connection lost: {msg}",
        (Locale::PtBr, Msg::ConnectionLost) => "Conexão perdida: {msg}",
        (Locale::En, Msg::KindMismatch) => {
            "Connection set up as {chosen}, but the server is {server}"
        }
        (Locale::PtBr, Msg::KindMismatch) => {
            "Conexão marcada como {chosen}, mas o servidor é {server}"
        }
        (Locale::En, Msg::ExtraResultsDropped) => {
            "The procedure returned {n} more results, not shown"
        }
        (Locale::PtBr, Msg::ExtraResultsDropped) => {
            "O procedimento devolveu mais {n} resultados, não exibidos"
        }
        (Locale::En, Msg::CancelFailed) => "Cancel request failed: {msg}",
        (Locale::PtBr, Msg::CancelFailed) => "Falha ao pedir o cancelamento: {msg}",
        (Locale::En, Msg::CancelTimeout) => {
            "The cancel request did not answer; the connection was closed"
        }
        (Locale::PtBr, Msg::CancelTimeout) => {
            "O pedido de cancelamento não respondeu; a conexão foi fechada"
        }
        (Locale::En, Msg::ServerTooOld) => {
            "{product} {version} is older than the oldest supported version ({min}); some features may fail"
        }
        (Locale::PtBr, Msg::ServerTooOld) => {
            "{product} {version} é anterior à versão mínima suportada ({min}); alguns recursos podem falhar"
        }
        (Locale::En, Msg::TxLost) => "The open transaction was rolled back by the server",
        (Locale::PtBr, Msg::TxLost) => "A transação aberta foi desfeita pelo servidor",
        (Locale::En, Msg::WorkerDied) => "Internal session error: {message}",
        (Locale::PtBr, Msg::WorkerDied) => "Erro interno na sessão: {message}",
        (Locale::En, Msg::Draining) => "Discarding the result…",
        (Locale::PtBr, Msg::Draining) => "Descartando resultado…",
        (Locale::En, Msg::TxAskedOver) => "That transaction is already over: nothing was done.",
        (Locale::PtBr, Msg::TxAskedOver) => "Aquela transação já terminou: nada foi feito.",
        (Locale::En, Msg::NoTransaction) => "No open transaction",
        (Locale::PtBr, Msg::NoTransaction) => "Nenhuma transação aberta",
        (Locale::En, Msg::TxCloseTitle) => "Open transaction",
        (Locale::PtBr, Msg::TxCloseTitle) => "Transação aberta",
        (Locale::En, Msg::TxCloseMessage) => {
            "{tab} has an open transaction. Commit or roll it back first?"
        }
        (Locale::PtBr, Msg::TxCloseMessage) => {
            "{tab} tem uma transação aberta. Fazer commit ou rollback antes?"
        }
        (Locale::En, Msg::TxCloseAgentMessage) => {
            "The agent of {tab} has an open transaction. Commit or roll it back first?"
        }
        (Locale::PtBr, Msg::TxCloseAgentMessage) => {
            "O agente de {tab} tem uma transação aberta. Fazer commit ou rollback antes?"
        }
        (Locale::En, Msg::TxCloseHint) => "C commit · R rollback · Esc cancel",
        (Locale::PtBr, Msg::TxCloseHint) => "C commit · R rollback · Esc cancelar",
        (Locale::En, Msg::TxWaitTimeout) => {
            "The commit or rollback did not answer within 10 s; nothing was closed"
        }
        (Locale::PtBr, Msg::TxWaitTimeout) => {
            "O commit ou rollback não respondeu em 10 s; nada foi fechado"
        }
        (Locale::En, Msg::TxBusy) => "Waiting for the commit or rollback…",
        (Locale::PtBr, Msg::TxBusy) => "Aguardando o commit ou rollback…",
        (Locale::En, Msg::TxBusyRefused) => {
            "Waiting for the commit/rollback: action not done"
        }
        (Locale::PtBr, Msg::TxBusyRefused) => {
            "Aguardando o commit/rollback: ação não executada"
        }
        (Locale::En, Msg::TxCommitted) => "Transaction committed",
        (Locale::PtBr, Msg::TxCommitted) => "Commit feito",
        (Locale::En, Msg::TxRolledBack) => "Transaction rolled back",
        (Locale::PtBr, Msg::TxRolledBack) => "Rollback feito",
        (Locale::En, Msg::TxModeNow) => "Transactions: {name}",
        (Locale::PtBr, Msg::TxModeNow) => "Transações: {name}",
        (Locale::En, Msg::TxModeAutoName) => "autocommit",
        (Locale::PtBr, Msg::TxModeAutoName) => "autocommit",
        (Locale::En, Msg::TxModeManualName) => "manual",
        (Locale::PtBr, Msg::TxModeManualName) => "manual",
        (Locale::En, Msg::AbortTxConfirm) => {
            "Cancelling now aborts the open transaction. Continue?"
        }
        (Locale::PtBr, Msg::AbortTxConfirm) => {
            "Cancelar agora aborta a transação aberta. Continuar?"
        }
        (Locale::En, Msg::RerunAbortsTx) => {
            "Running again cancels the running statement, which can abort the open transaction. Continue?"
        }
        (Locale::PtBr, Msg::RerunAbortsTx) => {
            "Rodar de novo cancela o statement em andamento, o que pode abortar a transação aberta. Continuar?"
        }
        (Locale::En, Msg::DatabasePickerTitle) => "Database of {name}",
        (Locale::PtBr, Msg::DatabasePickerTitle) => "Database de {name}",
        (Locale::En, Msg::DatabasePickerHint) => "Enter choose · Esc back",
        (Locale::PtBr, Msg::DatabasePickerHint) => "Enter escolher · Esc voltar",
        (Locale::En, Msg::DatabasePickerEmpty) => "No databases listed; Enter uses the default.",
        (Locale::PtBr, Msg::DatabasePickerEmpty) => {
            "Nenhuma database listada; Enter usa a padrão."
        }
        (Locale::En, Msg::TxBlocksStatement) => {
            "This command does not run inside a transaction: commit or roll back first"
        }
        (Locale::PtBr, Msg::TxBlocksStatement) => {
            "Este comando não roda dentro de uma transação: faça commit ou rollback antes"
        }
        (Locale::En, Msg::TxFailedRolledBack) => {
            "The transaction had failed: COMMIT rolled everything back"
        }
        (Locale::PtBr, Msg::TxFailedRolledBack) => "A transação tinha falhado: o COMMIT desfez tudo",
        (Locale::En, Msg::CopyClientUnsupported) => {
            "COPY to/from the client is not supported; use a file on the server or \\copy in psql"
        }
        (Locale::PtBr, Msg::CopyClientUnsupported) => {
            "COPY de/para o cliente não é suportado; use um arquivo no servidor ou o \\copy do psql"
        }
        (Locale::En, Msg::UnknownConnection) => "The tab's connection no longer exists",
        (Locale::PtBr, Msg::UnknownConnection) => "A conexão da aba não existe mais",
        (Locale::En, Msg::HistoryUnavailable) => "History unavailable: {msg}",
        (Locale::PtBr, Msg::HistoryUnavailable) => "Histórico indisponível: {msg}",
        (Locale::En, Msg::ConfigInvalid) => "Invalid config.toml ({msg}); using the defaults",
        (Locale::PtBr, Msg::ConfigInvalid) => "config.toml inválido ({msg}); usando os padrões",
        (Locale::En, Msg::AiSettingInvalid) => {
            "Invalid config.toml setting {key} = {value}; using the default"
        }
        (Locale::PtBr, Msg::AiSettingInvalid) => {
            "Configuração inválida em config.toml: {key} = {value}; usando o padrão"
        }
        (Locale::En, Msg::AiProviderUnsupported) => {
            "{key} = {kind} is not supported yet; using the default kind"
        }
        (Locale::PtBr, Msg::AiProviderUnsupported) => {
            "{key} = {kind} ainda não é suportado; usando o tipo padrão"
        }
        (Locale::En, Msg::AiErrorAuth) => "Invalid API key (the provider rejected it)",
        (Locale::PtBr, Msg::AiErrorAuth) => "Chave de API inválida (o provedor a rejeitou)",
        (Locale::En, Msg::AiErrorRateLimited) => "Rate limited by the provider; try again shortly",
        (Locale::PtBr, Msg::AiErrorRateLimited) => {
            "Limite de requisições do provedor atingido; tente novamente em instantes"
        }
        (Locale::En, Msg::AiErrorOverloaded) => "The provider is overloaded; try again shortly",
        (Locale::PtBr, Msg::AiErrorOverloaded) => {
            "O provedor está sobrecarregado; tente novamente em instantes"
        }
        (Locale::En, Msg::AiErrorBadRequest) => "The provider rejected the request: {msg}",
        (Locale::PtBr, Msg::AiErrorBadRequest) => "O provedor rejeitou a requisição: {msg}",
        (Locale::En, Msg::AiErrorNetwork) => "Network error talking to the provider: {msg}",
        (Locale::PtBr, Msg::AiErrorNetwork) => "Erro de rede ao falar com o provedor: {msg}",
        (Locale::En, Msg::AiErrorProtocol) => "Unexpected reply from the provider: {msg}",
        (Locale::PtBr, Msg::AiErrorProtocol) => "Resposta inesperada do provedor: {msg}",
        (Locale::En, Msg::AiTitle) => "AI",
        (Locale::PtBr, Msg::AiTitle) => "IA",
        (Locale::En, Msg::AiNoConnection) => {
            "This tab has no connection: press {key} to choose one, then ask the agent"
        }
        (Locale::PtBr, Msg::AiNoConnection) => {
            "Esta aba não tem conexão: tecle {key} para escolher uma e pergunte ao agente"
        }
        (Locale::En, Msg::AiNoKey) => {
            "No {provider} API key: press Enter to type one, set {var}, or choose another model in the palette ({key})"
        }
        (Locale::PtBr, Msg::AiNoKey) => {
            "Sem chave de API da {provider}: tecle Enter para digitar uma, defina {var} ou escolha outro modelo na paleta ({key})"
        }
        (Locale::En, Msg::AiKeyTitle) => "{provider} API key",
        (Locale::PtBr, Msg::AiKeyTitle) => "Chave de API: {provider}",
        (Locale::En, Msg::AiKeyIntro) => {
            "Type your {provider} API key. It is saved in the system keyring."
        }
        (Locale::PtBr, Msg::AiKeyIntro) => {
            "Digite a sua chave de API ({provider}). Ela é guardada no chaveiro do sistema."
        }
        (Locale::En, Msg::AiKeyEnvWins) => {
            "{var} is set and rules: a key saved here is not used while it is."
        }
        (Locale::PtBr, Msg::AiKeyEnvWins) => {
            "{var} está definida e manda: uma chave salva aqui não é usada enquanto ela existir."
        }
        (Locale::En, Msg::AiKeyLabel) => "API key",
        (Locale::PtBr, Msg::AiKeyLabel) => "Chave de API",
        (Locale::En, Msg::AiKeyHint) => "Enter save · Ctrl+D delete the saved key · Esc cancel",
        (Locale::PtBr, Msg::AiKeyHint) => "Enter salvar · Ctrl+D apagar a chave salva · Esc cancelar",
        (Locale::En, Msg::AiKeyChecking) => "Checking the system keyring for the API key…",
        (Locale::PtBr, Msg::AiKeyChecking) => "Procurando a chave de API no chaveiro do sistema…",
        (Locale::En, Msg::AiKeyEmpty) => "Type a key first",
        (Locale::PtBr, Msg::AiKeyEmpty) => "Digite uma chave primeiro",
        (Locale::En, Msg::AiKeyMemoryOnly) => {
            "The keyring is unavailable: the API key is kept in memory until you quit"
        }
        (Locale::PtBr, Msg::AiKeyMemoryOnly) => {
            "O chaveiro não está disponível: a chave de API fica só na memória até você sair"
        }
        (Locale::En, Msg::AiKeyDeleted) => "The saved API key was deleted",
        (Locale::PtBr, Msg::AiKeyDeleted) => "A chave de API salva foi apagada",
        (Locale::En, Msg::AiNoticeDeclined) => "Question not sent: the notice was not accepted",
        (Locale::PtBr, Msg::AiNoticeDeclined) => {
            "Pergunta não enviada: o aviso não foi aceito"
        }
        (Locale::En, Msg::AiAuthHint) => "Press {key} to set a new API key",
        (Locale::PtBr, Msg::AiAuthHint) => "Tecle {key} para definir outra chave de API",
        (Locale::En, Msg::AiNoticeTitle) => "AI agent",
        (Locale::PtBr, Msg::AiNoticeTitle) => "Agente de IA",
        (Locale::En, Msg::AiNoticeBody) => {
            "Your questions, the structure of this connection's database and the results of the queries the agent runs are sent to {provider}. Only the connection's own permissions limit what it can read. Accept to continue; this is asked once per connection and provider."
        }
        (Locale::PtBr, Msg::AiNoticeBody) => {
            "Suas perguntas, a estrutura do banco desta conexão e os resultados das consultas que o agente executa são enviados a {provider}. Só as permissões da própria conexão limitam o que ele pode ler. Aceite para continuar; isto é perguntado uma vez por conexão e provedor."
        }
        (Locale::En, Msg::AiNoticeRouter) => {
            "OpenRouter passes them on to the company that runs the model you choose, now or later; its privacy settings are in your OpenRouter account."
        }
        (Locale::PtBr, Msg::AiNoticeRouter) => {
            "O OpenRouter os repassa à empresa que roda o modelo escolhido, agora ou depois; as opções de privacidade ficam na sua conta do OpenRouter."
        }
        (Locale::En, Msg::AiNoticeLocal) => {
            "The model runs on this computer ({url}): nothing leaves it."
        }
        (Locale::PtBr, Msg::AiNoticeLocal) => {
            "O modelo roda neste computador ({url}): nada sai dele."
        }
        (Locale::En, Msg::AiNoticeServer) => "They go to the Ollama server at {url}.",
        (Locale::PtBr, Msg::AiNoticeServer) => "Eles vão para o servidor Ollama em {url}.",
        (Locale::En, Msg::AiNoticeCloud) => {
            "This is a cloud model: your Ollama server passes them on to Ollama's own servers, which run it."
        }
        (Locale::PtBr, Msg::AiNoticeCloud) => {
            "Este é um modelo na nuvem: o seu servidor Ollama os repassa aos servidores da própria Ollama, que o rodam."
        }
        (Locale::En, Msg::AiNoModel) => {
            "No Ollama model chosen: press Enter to choose one of those installed"
        }
        (Locale::PtBr, Msg::AiNoModel) => {
            "Nenhum modelo do Ollama escolhido: tecle Enter para escolher um dos instalados"
        }
        (Locale::En, Msg::AiKeyNotNeeded) => "{provider} takes no API key",
        (Locale::PtBr, Msg::AiKeyNotNeeded) => "{provider} não usa chave de API",
        (Locale::En, Msg::AiModelsLocal) => "local",
        (Locale::PtBr, Msg::AiModelsLocal) => "local",
        (Locale::En, Msg::AiModelsCloud) => "Ollama account",
        (Locale::PtBr, Msg::AiModelsCloud) => "conta Ollama",
        (Locale::En, Msg::AiModelsChecking) => "Asking Ollama about the model…",
        (Locale::PtBr, Msg::AiModelsChecking) => "Consultando o Ollama sobre o modelo…",
        (Locale::En, Msg::AiModelsNoneLocal) => "no installed model can call tools",
        (Locale::PtBr, Msg::AiModelsNoneLocal) => "nenhum modelo instalado usa ferramentas",
        (Locale::En, Msg::AiErrorNotRunning) => "Ollama does not answer at {url}: is it running?",
        (Locale::PtBr, Msg::AiErrorNotRunning) => {
            "O Ollama não responde em {url}: ele está rodando?"
        }
        (Locale::En, Msg::AiModelsTitle) => "AI model",
        (Locale::PtBr, Msg::AiModelsTitle) => "Modelo da IA",
        (Locale::En, Msg::AiModelsHint) => "Type to search · Enter choose · Esc cancel",
        (Locale::PtBr, Msg::AiModelsHint) => "Digite para buscar · Enter escolher · Esc cancelar",
        (Locale::En, Msg::AiModelsLoading) => "Loading the OpenRouter models…",
        (Locale::PtBr, Msg::AiModelsLoading) => "Carregando os modelos do OpenRouter…",
        (Locale::En, Msg::AiModelsFailed) => "{provider}: {msg}",
        (Locale::PtBr, Msg::AiModelsFailed) => "{provider}: {msg}",
        (Locale::En, Msg::AiModelsLegend) => "● in use · ★ recommended · US$ per million tokens",
        (Locale::PtBr, Msg::AiModelsLegend) => "● em uso · ★ recomendado · US$ por milhão de tokens",
        (Locale::En, Msg::AiModelsContext) => "context",
        (Locale::PtBr, Msg::AiModelsContext) => "contexto",
        (Locale::En, Msg::AiModelsPrice) => "in / out",
        (Locale::PtBr, Msg::AiModelsPrice) => "entra / sai",
        (Locale::En, Msg::AiModelsFree) => "free",
        (Locale::PtBr, Msg::AiModelsFree) => "grátis",
        (Locale::En, Msg::AiModelsDirect) => "own key",
        (Locale::PtBr, Msg::AiModelsDirect) => "chave própria",
        (Locale::En, Msg::AiModelChosen) => "AI model: {model}",
        (Locale::PtBr, Msg::AiModelChosen) => "Modelo da IA: {model}",
        (Locale::En, Msg::AiErrorNoCredit) => {
            "Not enough credit at the provider for this answer: add credit there, or choose a cheaper model"
        }
        (Locale::PtBr, Msg::AiErrorNoCredit) => {
            "Crédito insuficiente no provedor para esta resposta: adicione créditos lá ou escolha um modelo mais barato"
        }
        (Locale::En, Msg::AiConfigInvalid) => {
            "[ai] provider = {name} names no [ai.providers] entry: fix config.toml"
        }
        (Locale::PtBr, Msg::AiConfigInvalid) => {
            "[ai] provider = {name} não é uma entrada de [ai.providers]: corrija o config.toml"
        }
        (Locale::En, Msg::AiBusy) => "The agent is still answering: wait, or press {key} to cancel",
        (Locale::PtBr, Msg::AiBusy) => {
            "O agente ainda está respondendo: espere, ou tecle {key} para cancelar"
        }
        (Locale::En, Msg::AiEmpty) => "Ask the agent about this database; Enter sends",
        (Locale::PtBr, Msg::AiEmpty) => "Pergunte ao agente sobre este banco; Enter envia",
        (Locale::En, Msg::AiRefused) => "The model declined to answer",
        (Locale::PtBr, Msg::AiRefused) => "O modelo se recusou a responder",
        (Locale::En, Msg::AiMaxTokens) => "The answer hit the size limit and was cut",
        (Locale::PtBr, Msg::AiMaxTokens) => "A resposta chegou ao limite de tamanho e foi cortada",
        (Locale::En, Msg::AiStepLimit) => {
            "Step limit reached ([ai.agent] max_steps); ask again to go on"
        }
        (Locale::PtBr, Msg::AiStepLimit) => {
            "Limite de passos atingido ([ai.agent] max_steps); pergunte de novo para continuar"
        }
        (Locale::En, Msg::AiInterrupted) => "(interrupted)",
        (Locale::PtBr, Msg::AiInterrupted) => "(interrompido)",
        (Locale::En, Msg::AiStatusSending) => "sending…",
        (Locale::PtBr, Msg::AiStatusSending) => "enviando…",
        (Locale::En, Msg::AiStatusThinking) => "thinking…",
        (Locale::PtBr, Msg::AiStatusThinking) => "pensando…",
        (Locale::En, Msg::AiStatusRunningSql) => "running SQL…",
        (Locale::PtBr, Msg::AiStatusRunningSql) => "executando SQL…",
        (Locale::En, Msg::AiStatusConnecting) => "connecting…",
        (Locale::PtBr, Msg::AiStatusConnecting) => "conectando…",
        (Locale::En, Msg::AiStatusWaitingTurn) => "waiting for the command before it…",
        (Locale::PtBr, Msg::AiStatusWaitingTurn) => "esperando o comando anterior…",
        (Locale::En, Msg::AiStatusError) => "error: {msg}",
        (Locale::PtBr, Msg::AiStatusError) => "erro: {msg}",
        (Locale::En, Msg::AiYou) => "you",
        (Locale::PtBr, Msg::AiYou) => "você",
        (Locale::En, Msg::AiAgent) => "agent",
        (Locale::PtBr, Msg::AiAgent) => "agente",
        (Locale::En, Msg::AiThought) => "thought",
        (Locale::PtBr, Msg::AiThought) => "pensou",
        (Locale::En, Msg::AiModeLabel) => "mode",
        (Locale::PtBr, Msg::AiModeLabel) => "modo",
        (Locale::En, Msg::AiModeReadOnly) => "Read-only",
        (Locale::PtBr, Msg::AiModeReadOnly) => "Leitura",
        (Locale::En, Msg::AiModeFree) => "Free",
        (Locale::PtBr, Msg::AiModeFree) => "Livre",
        (Locale::En, Msg::AiTxOpen) => "transaction open ({n} changes)",
        (Locale::PtBr, Msg::AiTxOpen) => "transação aberta ({n} alterações)",
        (Locale::En, Msg::AiTxOpenOne) => "transaction open (1 change)",
        (Locale::PtBr, Msg::AiTxOpenOne) => "transação aberta (1 alteração)",
        (Locale::En, Msg::UpdateInstalled) => {
            "databasetui {v} installed — restart to use the new version"
        }
        (Locale::PtBr, Msg::UpdateInstalled) => {
            "databasetui {v} instalado — reinicie para usar a nova versão"
        }
        (Locale::En, Msg::UpdateAvailable) => {
            "databasetui {v} is available — run `databasetui update` to install it"
        }
        (Locale::PtBr, Msg::UpdateAvailable) => {
            "databasetui {v} disponível — rode `databasetui update` para instalar"
        }
        (Locale::En, Msg::UpdateAvailableCargo) => {
            "databasetui {v} is available — update with: cargo install --locked --git {url}"
        }
        (Locale::PtBr, Msg::UpdateAvailableCargo) => {
            "databasetui {v} disponível — atualize com: cargo install --locked --git {url}"
        }
        (Locale::En, Msg::UpdateAvailableReadOnly) => {
            "databasetui {v} is available — {dir} is not writable; run `databasetui update` as its owner"
        }
        (Locale::PtBr, Msg::UpdateAvailableReadOnly) => {
            "databasetui {v} disponível — sem permissão para gravar em {dir}; rode `databasetui update` como dono da pasta"
        }
        (Locale::En, Msg::UpdateTailInstalled) => "↑ {v} · restart",
        (Locale::PtBr, Msg::UpdateTailInstalled) => "↑ {v} · reinicie",
        (Locale::En, Msg::UpdateTailAvailable) => "↑ {v} available",
        (Locale::PtBr, Msg::UpdateTailAvailable) => "↑ {v} disponível",
        (Locale::En, Msg::AiConfirmTitle) => "The agent wants to run",
        (Locale::PtBr, Msg::AiConfirmTitle) => "O agente quer executar",
        (Locale::En, Msg::AiConfirmImplicitCommit) => {
            "This statement commits at once everything pending in the agent's transaction, \
             and itself cannot be rolled back."
        }
        (Locale::PtBr, Msg::AiConfirmImplicitCommit) => {
            "Este comando efetiva na hora tudo o que está pendente na transação do agente, \
             e ele mesmo não pode ser desfeito."
        }
        (Locale::En, Msg::AiConfirmDestructive) => "{reason} on a production connection.",
        (Locale::PtBr, Msg::AiConfirmDestructive) => "{reason} numa conexão de produção.",
        (Locale::En, Msg::AiConfirmConnection) => "Connection: {name}",
        (Locale::PtBr, Msg::AiConfirmConnection) => "Conexão: {name}",
        (Locale::En, Msg::AiConfirmMoved) => {
            "Nothing ran: the database is no longer the one you were asked about."
        }
        (Locale::PtBr, Msg::AiConfirmMoved) => {
            "Nada foi executado: o banco não é mais o da pergunta anterior."
        }
        (Locale::En, Msg::AiConfirmUnread) => {
            "It has not run yet: the server had not said which database the agent's session is in."
        }
        (Locale::PtBr, Msg::AiConfirmUnread) => {
            "Ainda não foi executado: o servidor não tinha dito em que banco está a sessão do agente."
        }
        (Locale::En, Msg::AiWaitingConfirm) => {
            "waiting for your confirmation: focus this AI tab to answer"
        }
        (Locale::PtBr, Msg::AiWaitingConfirm) => {
            "aguardando sua confirmação: foque esta aba IA para responder"
        }
        (Locale::En, Msg::AiTokens) => "tokens {input} in · {output} out · {cache} cached",
        (Locale::PtBr, Msg::AiTokens) => "tokens {input} entrada · {output} saída · {cache} cache",
        (Locale::En, Msg::AiCallRows) => "{n} rows",
        (Locale::PtBr, Msg::AiCallRows) => "{n} lin",
        (Locale::En, Msg::AiCallDeclined) => "you declined it",
        (Locale::PtBr, Msg::AiCallDeclined) => "você recusou",
        (Locale::En, Msg::AiCallCancelled) => "cancelled",
        (Locale::PtBr, Msg::AiCallCancelled) => "cancelada",
        (Locale::En, Msg::AiCallTimeout) => "timed out after {secs} s",
        (Locale::PtBr, Msg::AiCallTimeout) => "tempo esgotado após {secs} s",
        (Locale::En, Msg::AiCallConnectTimeout) => "the connection did not open in {secs} s",
        (Locale::PtBr, Msg::AiCallConnectTimeout) => "a conexão não abriu em {secs} s",
        (Locale::En, Msg::AiCallDatabaseUnknown) => {
            "nothing ran: the server does not say which database the session is in ({msg})"
        }
        (Locale::PtBr, Msg::AiCallDatabaseUnknown) => {
            "nada foi executado: o servidor não diz em que banco a sessão está ({msg})"
        }
        (Locale::En, Msg::AiCallStructureTimeout) => {
            "loading the structure timed out after {secs} s"
        }
        (Locale::PtBr, Msg::AiCallStructureTimeout) => {
            "tempo esgotado carregando a estrutura após {secs} s"
        }
        (Locale::En, Msg::AiCallNoSchema) => "no schema {name}",
        (Locale::PtBr, Msg::AiCallNoSchema) => "schema {name} não existe",
        (Locale::En, Msg::AiCallNoTable) => "no table {name}",
        (Locale::PtBr, Msg::AiCallNoTable) => "tabela {name} não existe",
        (Locale::En, Msg::AiCallNoConnection) => "the editor tab has no connection",
        (Locale::PtBr, Msg::AiCallNoConnection) => "a aba do editor não tem conexão",
        (Locale::En, Msg::AiCallNoSession) => "no database session",
        (Locale::PtBr, Msg::AiCallNoSession) => "sem sessão com o banco",
        (Locale::En, Msg::AiCallConnectionChanged) => "the connection was changed",
        (Locale::PtBr, Msg::AiCallConnectionChanged) => "a conexão foi alterada",
        (Locale::En, Msg::AiCallBadCall) => "invalid tool call",
        (Locale::PtBr, Msg::AiCallBadCall) => "chamada de ferramenta inválida",
        (Locale::En, Msg::AiRejectEmpty) => "refused: no statement",
        (Locale::PtBr, Msg::AiRejectEmpty) => "recusada: nenhum comando",
        (Locale::En, Msg::AiRejectSeveral) => "refused: more than one statement",
        (Locale::PtBr, Msg::AiRejectSeveral) => "recusada: mais de um comando",
        (Locale::En, Msg::AiRejectNotReadOnly) => "refused: not a query (Read-only mode)",
        (Locale::PtBr, Msg::AiRejectNotReadOnly) => "recusada: não é consulta (modo Leitura)",
        (Locale::En, Msg::AiRejectIntoOutfile) => "refused: INTO OUTFILE/DUMPFILE",
        (Locale::PtBr, Msg::AiRejectIntoOutfile) => "recusada: INTO OUTFILE/DUMPFILE",
        (Locale::En, Msg::AiRejectExecutableComment) => "refused: executable comment",
        (Locale::PtBr, Msg::AiRejectExecutableComment) => "recusada: comentário executável",
        (Locale::En, Msg::AiRejectTxControl) => "refused: transaction control is yours",
        (Locale::PtBr, Msg::AiRejectTxControl) => "recusada: controle de transação é seu",
        (Locale::En, Msg::AiRejectOutsideTransaction) => {
            "refused: cannot run inside a transaction"
        }
        (Locale::PtBr, Msg::AiRejectOutsideTransaction) => {
            "recusada: não roda dentro de transação"
        }
        (Locale::En, Msg::AiRejectSessionSetting) => {
            "refused: changes a session setting (sql_mode, standard_conforming_strings, \
             character set, autocommit)"
        }
        (Locale::PtBr, Msg::AiRejectSessionSetting) => {
            "recusada: muda um ajuste da sessão (sql_mode, standard_conforming_strings, \
             conjunto de caracteres, autocommit)"
        }
        (Locale::En, Msg::AiNoCallSelected) => "Select a call first (↑ with the input empty)",
        (Locale::PtBr, Msg::AiNoCallSelected) => {
            "Selecione uma chamada primeiro (↑ com a entrada vazia)"
        }
        (Locale::En, Msg::AiCallNotSql) => "This call has no SQL",
        (Locale::PtBr, Msg::AiCallNotSql) => "Esta chamada não tem SQL",
        (Locale::En, Msg::AiCopiedSql) => "SQL copied",
        (Locale::PtBr, Msg::AiCopiedSql) => "SQL copiado",
        (Locale::En, Msg::KeyToggleAi) => "AI: show, focus, hide",
        (Locale::PtBr, Msg::KeyToggleAi) => "IA: mostrar, focar, ocultar",
        (Locale::En, Msg::KeyAiSend) => "AI: send the question",
        (Locale::PtBr, Msg::KeyAiSend) => "IA: enviar a pergunta",
        (Locale::En, Msg::KeyAiNewConversation) => "AI: new conversation",
        (Locale::PtBr, Msg::KeyAiNewConversation) => "IA: nova conversa",
        (Locale::En, Msg::KeyAiToggleMode) => "AI: switch Read-only / Free mode",
        (Locale::PtBr, Msg::KeyAiToggleMode) => "IA: alternar modo Leitura / Livre",
        (Locale::En, Msg::KeyAiSetKey) => "AI: set the API key",
        (Locale::PtBr, Msg::KeyAiSetKey) => "IA: configurar a chave de API",
        (Locale::En, Msg::KeyAiChooseModel) => "AI: choose the model",
        (Locale::PtBr, Msg::KeyAiChooseModel) => "IA: escolher o modelo",
        (Locale::En, Msg::KeyAiExpandCall) => "AI: expand / collapse the call",
        (Locale::PtBr, Msg::KeyAiExpandCall) => "IA: expandir / recolher a chamada",
        (Locale::En, Msg::KeyAiCopySql) => "AI: copy the call's SQL",
        (Locale::PtBr, Msg::KeyAiCopySql) => "IA: copiar o SQL da chamada",
        (Locale::En, Msg::KeyAiOpenInConsole) => "AI: open the call's SQL in a new console",
        (Locale::PtBr, Msg::KeyAiOpenInConsole) => "IA: abrir o SQL da chamada num console novo",
        (Locale::En, Msg::ThemeNotATable) => "[theme] must be a table, got {value}; using the defaults",
        (Locale::PtBr, Msg::ThemeNotATable) => {
            "[theme] deve ser uma tabela, veio {value}; usando os padrões"
        }
        (Locale::En, Msg::ThemeBadName) => {
            "[theme] name {value} is unknown (use {names}); using dark"
        }
        (Locale::PtBr, Msg::ThemeBadName) => {
            "[theme] name {value} desconhecido (use {names}); usando dark"
        }
        (Locale::En, Msg::ThemeBadColors) => {
            "[theme] colors {value} is invalid (use {modes}); using auto"
        }
        (Locale::PtBr, Msg::ThemeBadColors) => {
            "[theme] colors {value} inválido (use {modes}); usando auto"
        }
        (Locale::En, Msg::ThemeUnknownKey) => "[theme] has an unknown key: {key}",
        (Locale::PtBr, Msg::ThemeUnknownKey) => "[theme] tem uma chave desconhecida: {key}",
        (Locale::En, Msg::ThemeBadColor) => {
            "[theme] {key} = {value} is not a color (use \"#rrggbb\" or 0 to 255); using the default"
        }
        (Locale::PtBr, Msg::ThemeBadColor) => {
            "[theme] {key} = {value} não é uma cor (use \"#rrggbb\" ou 0 a 255); usando o padrão"
        }
        (Locale::En, Msg::KeysNotATable) => "[keys]: [{table}] must be a table; ignored",
        (Locale::PtBr, Msg::KeysNotATable) => "[keys]: [{table}] tem de ser uma tabela; ignorada",
        (Locale::En, Msg::KeysUnknownTable) => "[keys]: unknown table [{table}]",
        (Locale::PtBr, Msg::KeysUnknownTable) => "[keys]: tabela desconhecida [{table}]",
        (Locale::En, Msg::KeysUnknownAction) => "[keys]: unknown action \"{name}\" in [{table}]",
        (Locale::PtBr, Msg::KeysUnknownAction) => {
            "[keys]: ação desconhecida \"{name}\" em [{table}]"
        }
        (Locale::En, Msg::KeysBadKey) => "[keys]: invalid key \"{key}\" in {table}.{name}: {why}",
        (Locale::PtBr, Msg::KeysBadKey) => {
            "[keys]: tecla inválida \"{key}\" em {table}.{name}: {why}"
        }
        (Locale::En, Msg::KeysConflict) => {
            "[keys]: {key} is already {other}; {table}.{name} keeps its default (remap {other} too)"
        }
        (Locale::PtBr, Msg::KeysConflict) => {
            "[keys]: {key} já é de {other}; {table}.{name} ficou com o padrão (remapeie {other} também)"
        }
        (Locale::En, Msg::KeysConflictUser) => {
            "[keys]: {key} is already {other}; {table}.{name} keeps its default"
        }
        (Locale::PtBr, Msg::KeysConflictUser) => {
            "[keys]: {key} já é de {other}; {table}.{name} ficou com o padrão"
        }
        (Locale::En, Msg::KeysVimShadow) => {
            "[keys]: {key} in {table}.{name} hides the vim command"
        }
        (Locale::PtBr, Msg::KeysVimShadow) => {
            "[keys]: {key} em {table}.{name} esconde o comando do vim"
        }
        (Locale::En, Msg::KeysNavShadow) => {
            "[keys]: {key} in {table}.{name} hides the panels' navigation key"
        }
        (Locale::PtBr, Msg::KeysNavShadow) => {
            "[keys]: {key} em {table}.{name} esconde a tecla de navegação dos painéis"
        }
        (Locale::En, Msg::KeysEditorShadow) => {
            "[keys]: {key} in {table}.{name} hides the editor's editing key"
        }
        (Locale::PtBr, Msg::KeysEditorShadow) => {
            "[keys]: {key} em {table}.{name} esconde a tecla de edição do editor"
        }
        (Locale::En, Msg::KeyWhyEmpty) => "no key",
        (Locale::PtBr, Msg::KeyWhyEmpty) => "falta a tecla",
        (Locale::En, Msg::KeyWhyUnknownModifier) => "unknown modifier {name}",
        (Locale::PtBr, Msg::KeyWhyUnknownModifier) => "modificador desconhecido {name}",
        (Locale::En, Msg::KeyWhyRepeatedModifier) => "{name} repeated",
        (Locale::PtBr, Msg::KeyWhyRepeatedModifier) => "{name} repetido",
        (Locale::En, Msg::KeyWhyUnknownKey) => "unknown key {name}",
        (Locale::PtBr, Msg::KeyWhyUnknownKey) => "tecla desconhecida {name}",
        (Locale::En, Msg::KeyWhyShiftSymbol) => {
            "Shift+ goes with letters and named keys; write the symbol itself"
        }
        (Locale::PtBr, Msg::KeyWhyShiftSymbol) => {
            "Shift+ vale com letras e teclas com nome; escreva o próprio símbolo"
        }
        (Locale::En, Msg::KeyWhyRepeated) => "the same key twice",
        (Locale::PtBr, Msg::KeyWhyRepeated) => "a mesma tecla duas vezes",
        (Locale::En, Msg::KeyWhyNotAKey) => "not a key or a list of keys",
        (Locale::PtBr, Msg::KeyWhyNotAKey) => "não é uma tecla nem uma lista de teclas",
        (Locale::En, Msg::KeyWhyOneKey) => "takes exactly one key",
        (Locale::PtBr, Msg::KeyWhyOneKey) => "leva exatamente uma tecla",
        (Locale::En, Msg::KeyWhyLeaderPlain) => "the leader is one character without Ctrl/Alt",
        (Locale::PtBr, Msg::KeyWhyLeaderPlain) => "a leader é um caractere sem Ctrl/Alt",
        (Locale::En, Msg::KeyWhyLeaderChar) => {
            "the key after the leader is one character without Ctrl/Alt"
        }
        (Locale::PtBr, Msg::KeyWhyLeaderChar) => {
            "a tecla depois da leader é um caractere sem Ctrl/Alt"
        }
        (Locale::En, Msg::HelpTextKeysNote) => {
            "* Keys without Ctrl/Alt work only outside the editor."
        }
        (Locale::PtBr, Msg::HelpTextKeysNote) => {
            "* Teclas sem Ctrl/Alt valem só fora do editor."
        }
        (Locale::En, Msg::ClipboardTooLarge) => {
            "Too large for the terminal clipboard (OSC 52); use export"
        }
        (Locale::PtBr, Msg::ClipboardTooLarge) => {
            "Grande demais para o clipboard do terminal (OSC 52); use exportar"
        }
        (Locale::En, Msg::KeyCopy) => "Copy selection",
        (Locale::PtBr, Msg::KeyCopy) => "Copiar seleção",
        (Locale::En, Msg::KeyCopyAs) => "Copy as…",
        (Locale::PtBr, Msg::KeyCopyAs) => "Copiar como…",
        (Locale::En, Msg::CopiedCell) => "Value copied",
        (Locale::PtBr, Msg::CopiedCell) => "Valor copiado",
        (Locale::En, Msg::CopiedRows) => "{n} rows copied ({format})",
        (Locale::PtBr, Msg::CopiedRows) => "{n} linhas copiadas ({format})",
        (Locale::En, Msg::CopiedText) => "Text copied ({n} lines)",
        (Locale::PtBr, Msg::CopiedText) => "Texto copiado ({n} linhas)",
        (Locale::En, Msg::NoCell) => "No cell selected",
        (Locale::PtBr, Msg::NoCell) => "Nenhuma célula selecionada",
        (Locale::En, Msg::ResultTextGridOnly) => "This works in the grid; {key} goes back to it.",
        (Locale::PtBr, Msg::ResultTextGridOnly) => "Isto funciona na grade; {key} volta para ela.",
        (Locale::En, Msg::KeyViewCell) => "View value",
        (Locale::PtBr, Msg::KeyViewCell) => "Ver valor",
        (Locale::En, Msg::KeyViewSql) => "View full SQL",
        (Locale::PtBr, Msg::KeyViewSql) => "Ver SQL completo",
        (Locale::En, Msg::KeyCopySql) => "Copy SQL",
        (Locale::PtBr, Msg::KeyCopySql) => "Copiar SQL",
        (Locale::En, Msg::KeyGoToError) => "Go to the error",
        (Locale::PtBr, Msg::KeyGoToError) => "Ir para o erro",
        (Locale::En, Msg::ErrorAt) => "Line {line}, column {col}: {msg}",
        (Locale::PtBr, Msg::ErrorAt) => "Linha {line}, coluna {col}: {msg}",
        (Locale::En, Msg::ErrorStatementGone) => "The statement is no longer in the editor",
        (Locale::PtBr, Msg::ErrorStatementGone) => "O statement não está mais no editor",
        (Locale::En, Msg::ErrorTabGone) => "The tab of this error was closed",
        (Locale::PtBr, Msg::ErrorTabGone) => "A aba desse erro foi fechada",
        (Locale::En, Msg::TextViewHint) => "y copy · w wrap lines · Esc close",
        (Locale::PtBr, Msg::TextViewHint) => "y copiar · w quebrar linhas · Esc fechar",
        (Locale::En, Msg::NothingToCopy) => "Nothing to copy",
        (Locale::PtBr, Msg::NothingToCopy) => "Nada para copiar",
        (Locale::En, Msg::CopyAsTitle) => "Copy as…",
        (Locale::PtBr, Msg::CopyAsTitle) => "Copiar como…",
        (Locale::En, Msg::CopyAsHint) => "←→ format · Space header · Enter copy · Esc cancel",
        (Locale::PtBr, Msg::CopyAsHint) => {
            "←→ formato · Espaço cabeçalho · Enter copiar · Esc cancelar"
        }
        (Locale::En, Msg::CopyAsFormat) => "Format",
        (Locale::PtBr, Msg::CopyAsFormat) => "Formato",
        (Locale::En, Msg::CopyAsHeaders) => "Header",
        (Locale::PtBr, Msg::CopyAsHeaders) => "Cabeçalho",
        (Locale::En, Msg::KeyExport) => "Export…",
        (Locale::PtBr, Msg::KeyExport) => "Exportar…",
        (Locale::En, Msg::NothingToExport) => "Nothing to export",
        (Locale::PtBr, Msg::NothingToExport) => "Nada para exportar",
        (Locale::En, Msg::ExportTitle) => "Export result",
        (Locale::PtBr, Msg::ExportTitle) => "Exportar resultado",
        (Locale::En, Msg::ExportConnecting) => "Connecting…",
        (Locale::PtBr, Msg::ExportConnecting) => "Conectando…",
        (Locale::En, Msg::ExportConnectingHint) => "Esc cancel",
        (Locale::PtBr, Msg::ExportConnectingHint) => "Esc cancelar",
        (Locale::En, Msg::ExportHint) => {
            "Tab field · ←→ change · Space header · Enter export · Esc cancel"
        }
        (Locale::PtBr, Msg::ExportHint) => {
            "Tab campo · ←→ alterar · Espaço cabeçalho · Enter exportar · Esc cancelar"
        }
        (Locale::En, Msg::ExportScopeLabel) => "Scope",
        (Locale::PtBr, Msg::ExportScopeLabel) => "Escopo",
        (Locale::En, Msg::ExportScopeLoaded) => "loaded rows",
        (Locale::PtBr, Msg::ExportScopeLoaded) => "linhas carregadas",
        (Locale::En, Msg::ExportScopeAll) => "all rows (runs the query again)",
        (Locale::PtBr, Msg::ExportScopeAll) => "todas as linhas (executa a consulta de novo)",
        (Locale::En, Msg::ExportTable) => "Table",
        (Locale::PtBr, Msg::ExportTable) => "Tabela",
        (Locale::En, Msg::ExportTableRequired) => "Table is required",
        (Locale::PtBr, Msg::ExportTableRequired) => "A tabela é obrigatória",
        (Locale::En, Msg::OverwriteFile) => "Replace {path}?",
        (Locale::PtBr, Msg::OverwriteFile) => "Substituir {path}?",
        (Locale::En, Msg::Exporting) => "Exporting… {n} rows",
        (Locale::PtBr, Msg::Exporting) => "Exportando… {n} linhas",
        (Locale::En, Msg::Exported) => "{n} rows exported to {path}",
        (Locale::PtBr, Msg::Exported) => "{n} linhas exportadas para {path}",
        (Locale::En, Msg::ExportFailed) => "Export failed: {msg}",
        (Locale::PtBr, Msg::ExportFailed) => "Falha ao exportar: {msg}",
        (Locale::En, Msg::ExportCancelled) => "Export cancelled",
        (Locale::PtBr, Msg::ExportCancelled) => "Exportação cancelada",
        (Locale::En, Msg::ExportColumnsLeftOut) => {
            "{n} column(s) appeared after the header and were left out; JSON and JSON Lines include every column."
        }
        (Locale::PtBr, Msg::ExportColumnsLeftOut) => {
            "{n} coluna(s) apareceram depois do cabeçalho e ficaram de fora; JSON e JSON Lines incluem todas as colunas."
        }
        (Locale::En, Msg::ExportDirMissing) => "Folder does not exist: {dir}",
        (Locale::PtBr, Msg::ExportDirMissing) => "A pasta não existe: {dir}",
        (Locale::En, Msg::ExportInProgress) => {
            "Another export to this file is in progress ({path})"
        }
        (Locale::PtBr, Msg::ExportInProgress) => {
            "Outra exportação para este arquivo está em andamento ({path})"
        }
        (Locale::En, Msg::ConnectionsLoadFailed) => "Could not read connections: {msg}",
        (Locale::PtBr, Msg::ConnectionsLoadFailed) => "Erro ao ler conexões: {msg}",
        (Locale::En, Msg::ConnectionsSaveFailed) => "Could not save connections: {msg}",
        (Locale::PtBr, Msg::ConnectionsSaveFailed) => "Erro ao salvar conexões: {msg}",
        (Locale::En, Msg::ConnectionsReadOnly) => {
            "Connections file is unreadable; not overwriting it"
        }
        (Locale::PtBr, Msg::ConnectionsReadOnly) => {
            "Arquivo de conexões ilegível; não será sobrescrito"
        }
        (Locale::En, Msg::FileConnectionsInvalid) => {
            "Could not read file-connections.toml ({msg}); files will not remember connections"
        }
        (Locale::PtBr, Msg::FileConnectionsInvalid) => {
            "Erro ao ler file-connections.toml ({msg}); os arquivos não lembrarão a conexão"
        }
        (Locale::En, Msg::FileConnectionsSaveFailed) => {
            "Could not save file-connections.toml: {msg}"
        }
        (Locale::PtBr, Msg::FileConnectionsSaveFailed) => {
            "Erro ao salvar file-connections.toml: {msg}"
        }
        (Locale::En, Msg::SessionMissingFiles) => {
            "{n} file(s) from the last session no longer exist"
        }
        (Locale::PtBr, Msg::SessionMissingFiles) => {
            "{n} arquivo(s) da última sessão não existem mais"
        }
        (Locale::En, Msg::DraftsRecovered) => "Recovered unsaved changes in {n} tab(s)",
        (Locale::PtBr, Msg::DraftsRecovered) => "Alterações não salvas recuperadas em {n} aba(s)",
        (Locale::En, Msg::SessionInvalid) => {
            "Could not restore the last session ({msg}); kept a copy as session.toml.bak"
        }
        (Locale::PtBr, Msg::SessionInvalid) => {
            "Erro ao restaurar a última sessão ({msg}); cópia guardada em session.toml.bak"
        }
        (Locale::En, Msg::SessionBackupFailed) => {
            "Could not restore the last session ({msg}) nor back it up; the session will not be saved"
        }
        (Locale::PtBr, Msg::SessionBackupFailed) => {
            "Erro ao restaurar a última sessão ({msg}) e ao guardar uma cópia; a sessão não será salva"
        }
        (Locale::En, Msg::InstanceLocked) => {
            "Another databasetui instance is using this data folder; this window's session and drafts will not be saved"
        }
        (Locale::PtBr, Msg::InstanceLocked) => {
            "Outra instância do databasetui está usando esta pasta de dados; a sessão e os rascunhos desta janela não serão salvos"
        }
        (Locale::En, Msg::SessionSaveFailed) => "Could not save the session: {msg}",
        (Locale::PtBr, Msg::SessionSaveFailed) => "Erro ao salvar a sessão: {msg}",
        (Locale::En, Msg::ShutdownWritesUnfinished) => {
            "Some changes may not have been saved: a background write did not finish in time"
        }
        (Locale::PtBr, Msg::ShutdownWritesUnfinished) => {
            "Algumas alterações podem não ter sido salvas: uma gravação em segundo plano não terminou a tempo"
        }
        (Locale::En, Msg::ConnectionSaved) => "Connection saved: {name}",
        (Locale::PtBr, Msg::ConnectionSaved) => "Conexão salva: {name}",
        (Locale::En, Msg::Saved) => "Saved {name}",
        (Locale::PtBr, Msg::Saved) => "Salvo: {name}",
        (Locale::En, Msg::WsOutside) => "Path is outside the workspace",
        (Locale::PtBr, Msg::WsOutside) => "Caminho fora do workspace",
        (Locale::En, Msg::WsInvalidName) => "Invalid name",
        (Locale::PtBr, Msg::WsInvalidName) => "Nome inválido",
        (Locale::En, Msg::WsExists) => "Already exists",
        (Locale::PtBr, Msg::WsExists) => "Já existe",
        (Locale::En, Msg::WsNotUtf8) => "File is not valid UTF-8",
        (Locale::PtBr, Msg::WsNotUtf8) => "O arquivo não é UTF-8 válido",
        (Locale::En, Msg::WsRenameNotUndone) => {
            "Rename failed ({msg}) and could not be undone; the file is at {path}"
        }
        (Locale::PtBr, Msg::WsRenameNotUndone) => {
            "A renomeação falhou ({msg}) e não pôde ser desfeita; o arquivo está em {path}"
        }
        (Locale::En, Msg::WsIo) => "I/O error: {msg}",
        (Locale::PtBr, Msg::WsIo) => "Erro de E/S: {msg}",
        (Locale::En, Msg::ConfirmHint) => "Enter confirm · Esc cancel",
        (Locale::PtBr, Msg::ConfirmHint) => "Enter confirmar · Esc cancelar",
        (Locale::En, Msg::PromptHint) => "Enter ok · Esc cancel",
        (Locale::PtBr, Msg::PromptHint) => "Enter ok · Esc cancelar",
        (Locale::En, Msg::UnsavedTitle) => "Unsaved changes",
        (Locale::PtBr, Msg::UnsavedTitle) => "Alterações não salvas",
        (Locale::En, Msg::DiscardChanges) => "Discard changes to {title}?",
        (Locale::PtBr, Msg::DiscardChanges) => "Descartar alterações em {title}?",
        (Locale::En, Msg::QuitDirty) => "Unsaved changes in: {tabs}. Quit anyway?",
        (Locale::PtBr, Msg::QuitDirty) => "Há alterações não salvas em: {tabs}. Sair mesmo assim?",
        (Locale::En, Msg::DeleteTitle) => "Delete",
        (Locale::PtBr, Msg::DeleteTitle) => "Excluir",
        (Locale::En, Msg::DeleteFile) => "Delete {name}?",
        (Locale::PtBr, Msg::DeleteFile) => "Excluir {name}?",
        (Locale::En, Msg::DeleteConnection) => "Delete connection {name}?",
        (Locale::PtBr, Msg::DeleteConnection) => "Excluir a conexão {name}?",
        (Locale::En, Msg::SaveAsTitle) => "Save as (file name in the workspace)",
        (Locale::PtBr, Msg::SaveAsTitle) => "Salvar como (nome do arquivo no workspace)",
        (Locale::En, Msg::NewFileTitle) => "New file",
        (Locale::PtBr, Msg::NewFileTitle) => "Novo arquivo",
        (Locale::En, Msg::NewDirTitle) => "New folder",
        (Locale::PtBr, Msg::NewDirTitle) => "Nova pasta",
        (Locale::En, Msg::RenameTitle) => "Rename",
        (Locale::PtBr, Msg::RenameTitle) => "Renomear",
        (Locale::En, Msg::PickerTitle) => "Tab connection",
        (Locale::PtBr, Msg::PickerTitle) => "Conexão da aba",
        (Locale::En, Msg::PickerEmpty) => "No saved connections.",
        (Locale::PtBr, Msg::PickerEmpty) => "Nenhuma conexão salva.",
        (Locale::En, Msg::PickerHint) => "Enter choose · a new · Esc cancel",
        (Locale::PtBr, Msg::PickerHint) => "Enter escolher · a nova · Esc cancelar",
        (Locale::En, Msg::FormNewTitle) => "New connection",
        (Locale::PtBr, Msg::FormNewTitle) => "Nova conexão",
        (Locale::En, Msg::FormEditTitle) => "Edit connection",
        (Locale::PtBr, Msg::FormEditTitle) => "Editar conexão",
        (Locale::En, Msg::FormName) => "Name",
        (Locale::PtBr, Msg::FormName) => "Nome",
        (Locale::En, Msg::FormGroup) => "Group",
        (Locale::PtBr, Msg::FormGroup) => "Grupo",
        (Locale::En, Msg::FormKind) => "Type",
        (Locale::PtBr, Msg::FormKind) => "Tipo",
        (Locale::En, Msg::FormPath) => "Path",
        (Locale::PtBr, Msg::FormPath) => "Caminho",
        (Locale::En, Msg::FormProduction) => "Production",
        (Locale::PtBr, Msg::FormProduction) => "Produção",
        (Locale::En, Msg::FormHint) => "Enter save · Ctrl+T test · Esc cancel",
        (Locale::PtBr, Msg::FormHint) => "Enter salvar · Ctrl+T testar · Esc cancelar",
        (Locale::En, Msg::FormNameRequired) => "Name is required",
        (Locale::PtBr, Msg::FormNameRequired) => "O nome é obrigatório",
        (Locale::En, Msg::FormPathRequired) => "Path is required",
        (Locale::PtBr, Msg::FormPathRequired) => "O caminho é obrigatório",
        (Locale::En | Locale::PtBr, Msg::FormHost) => "Host",
        (Locale::En, Msg::FormPort) => "Port",
        (Locale::PtBr, Msg::FormPort) => "Porta",
        (Locale::En, Msg::FormUser) => "User",
        (Locale::PtBr, Msg::FormUser) => "Usuário",
        (Locale::En, Msg::FormPassword) => "Password",
        (Locale::PtBr, Msg::FormPassword) => "Senha",
        (Locale::En, Msg::FormPasswordMode) => "Password mode",
        (Locale::PtBr, Msg::FormPasswordMode) => "Modo da senha",
        (Locale::En | Locale::PtBr, Msg::FormDatabase) => "Database",
        (Locale::En | Locale::PtBr, Msg::FormTls) => "TLS",
        (Locale::En | Locale::PtBr, Msg::FormTlsCa) => "CA",
        (Locale::En, Msg::FormTransactions) => "Transactions",
        (Locale::PtBr, Msg::FormTransactions) => "Transações",
        (Locale::En, Msg::FormPasswordKeep) => "leave empty to keep the saved password",
        (Locale::PtBr, Msg::FormPasswordKeep) => "deixe vazio para manter a senha salva",
        (Locale::En, Msg::FormHostRequired) => "Enter the host",
        (Locale::PtBr, Msg::FormHostRequired) => "Informe o host",
        (Locale::En, Msg::FormUserRequired) => "Enter the user",
        (Locale::PtBr, Msg::FormUserRequired) => "Informe o usuário",
        (Locale::En, Msg::FormPortInvalid) => "Invalid port",
        (Locale::PtBr, Msg::FormPortInvalid) => "Porta inválida",
        (Locale::En, Msg::FormTesting) => "Testing…",
        (Locale::PtBr, Msg::FormTesting) => "Testando…",
        (Locale::En | Locale::PtBr, Msg::FormTestOk) => "OK — {product} {version}",
        (Locale::En | Locale::PtBr, Msg::FormTestSshOk) => {
            "SSH ok: {hop} ({algorithm}) · {product} {version}"
        }
        (Locale::En, Msg::FormSsh) => "SSH tunnel",
        (Locale::PtBr, Msg::FormSsh) => "Túnel SSH",
        (Locale::En | Locale::PtBr, Msg::FormSshHost) => "SSH host",
        (Locale::En, Msg::FormSshUser) => "SSH user",
        (Locale::PtBr, Msg::FormSshUser) => "SSH usuário",
        (Locale::En, Msg::FormSshPort) => "SSH port",
        (Locale::PtBr, Msg::FormSshPort) => "SSH porta",
        (Locale::En, Msg::FormSshKey) => "SSH key",
        (Locale::PtBr, Msg::FormSshKey) => "SSH chave",
        (Locale::En, Msg::FormSshSecrets) => "SSH secrets",
        (Locale::PtBr, Msg::FormSshSecrets) => "Segredos SSH",
        (Locale::En, Msg::SshSecretsNone) => "none",
        (Locale::PtBr, Msg::SshSecretsNone) => "nenhum",
        (Locale::En, Msg::FormHostViaSsh) => "(as seen from SSH)",
        (Locale::PtBr, Msg::FormHostViaSsh) => "(visto a partir do SSH)",
        (Locale::En, Msg::FormOrigin) => "Origin",
        (Locale::PtBr, Msg::FormOrigin) => "Origem",
        (Locale::En, Msg::FormContainer) => "Container",
        (Locale::PtBr, Msg::FormContainer) => "Container",
        (Locale::En, Msg::FormOriginManual) => "manual",
        (Locale::PtBr, Msg::FormOriginManual) => "manual",
        (Locale::En, Msg::FormOriginDocker) => "docker",
        (Locale::PtBr, Msg::FormOriginDocker) => "docker",
        (Locale::En, Msg::FormDockerTitle) => "Docker containers",
        (Locale::PtBr, Msg::FormDockerTitle) => "Containers Docker",
        (Locale::En, Msg::FormDockerSearching) => "Looking for containers…",
        (Locale::PtBr, Msg::FormDockerSearching) => "Procurando containers…",
        (Locale::En, Msg::FormDockerNone) => "No database containers",
        (Locale::PtBr, Msg::FormDockerNone) => "Nenhum container de banco",
        (Locale::En, Msg::FormDockerUnavailable) => "Docker did not answer",
        (Locale::PtBr, Msg::FormDockerUnavailable) => "O Docker não respondeu",
        (Locale::En, Msg::FormDockerStopped) => "stopped",
        (Locale::PtBr, Msg::FormDockerStopped) => "parado",
        (Locale::En, Msg::FormDockerNoPort) => "no published port",
        (Locale::PtBr, Msg::FormDockerNoPort) => "sem porta publicada",
        (Locale::En, Msg::FormDockerUnpublished) => "Publish the database port first (ports: in the compose file)",
        (Locale::PtBr, Msg::FormDockerUnpublished) => "Publique a porta do banco antes (ports: no compose)",
        (Locale::En, Msg::FormDockerFromContainer) => "from the container",
        (Locale::PtBr, Msg::FormDockerFromContainer) => "do container",
        (Locale::En, Msg::FormDockerPortLive) => "re-read at each connect",
        (Locale::PtBr, Msg::FormDockerPortLive) => "relida a cada conexão",
        (Locale::En, Msg::FormDockerFromVar) => "from {var}",
        (Locale::PtBr, Msg::FormDockerFromVar) => "de {var}",
        (Locale::En, Msg::FormDockerNotFound) => "not found",
        (Locale::PtBr, Msg::FormDockerNotFound) => "não encontrado",
        (Locale::En, Msg::FormSshHostRequired) => "Enter the SSH host",
        (Locale::PtBr, Msg::FormSshHostRequired) => "Informe o SSH host",
        (Locale::En, Msg::FormFilledFromLocalForward) => {
            "Host and port filled from the alias's LocalForward ({host}:{port})"
        }
        (Locale::PtBr, Msg::FormFilledFromLocalForward) => {
            "Host e porta preenchidos a partir do LocalForward do alias ({host}:{port})"
        }
        (Locale::En, Msg::FormSshFromConfig) => "(from ~/.ssh/config: {value})",
        (Locale::PtBr, Msg::FormSshFromConfig) => "(do ~/.ssh/config: {value})",
        (Locale::En, Msg::FormSshDefault) => "(default: {value})",
        (Locale::PtBr, Msg::FormSshDefault) => "(padrão: {value})",
        (Locale::En, Msg::FormSshDefaultKey) => "(default)",
        (Locale::PtBr, Msg::FormSshDefaultKey) => "(padrão)",
        (Locale::En, Msg::FormUriInvalid) => "Not a MongoDB URI (mongodb:// or mongodb+srv://).",
        (Locale::PtBr, Msg::FormUriInvalid) => {
            "Não é uma URI do MongoDB (mongodb:// ou mongodb+srv://)."
        }
        (Locale::En, Msg::FormUriNoHost) => "The URI has no host.",
        (Locale::PtBr, Msg::FormUriNoHost) => "A URI não tem host.",
        (Locale::En, Msg::FormUriBadPort) => "The URI's port is not a number from 1 to 65535.",
        (Locale::PtBr, Msg::FormUriBadPort) => "A porta da URI não é um número de 1 a 65535.",
        (Locale::En, Msg::FormUriEncoding) => "The URI has an invalid % escape.",
        (Locale::PtBr, Msg::FormUriEncoding) => "A URI tem um escape % inválido.",
        (Locale::En, Msg::FormUriSecret) => {
            "The URI option {name} holds a secret and is not saved; remove it."
        }
        (Locale::PtBr, Msg::FormUriSecret) => {
            "A opção {name} da URI guarda um segredo e não é gravada; tire-a."
        }
        (Locale::En, Msg::FormUriMechanism) => {
            "Authentication {name} is not supported yet (SCRAM only)."
        }
        (Locale::PtBr, Msg::FormUriMechanism) => {
            "A autenticação {name} ainda não é suportada (só SCRAM)."
        }
        (Locale::En, Msg::FormUriUnencoded) => {
            "Percent-encode @, / and ? in the user and password (%40, %2F, %3F), and @ in the database and options."
        }
        (Locale::PtBr, Msg::FormUriUnencoded) => {
            "Codifique @, / e ? no usuário e na senha (%40, %2F, %3F), e @ no database e nas opções."
        }
        (Locale::En, Msg::FormUriSrvPort) => "A mongodb+srv:// URI takes no port.",
        (Locale::PtBr, Msg::FormUriSrvPort) => "Uma URI mongodb+srv:// não leva porta.",
        (Locale::En, Msg::FormUri) => "Paste URI",
        (Locale::PtBr, Msg::FormUri) => "Colar URI",
        (Locale::En | Locale::PtBr, Msg::FormSrv) => "SRV",
        (Locale::En, Msg::FormAuthSource) => "Auth source",
        (Locale::PtBr, Msg::FormAuthSource) => "Base de auth",
        (Locale::En | Locale::PtBr, Msg::FormReplicaSet) => "Replica set",
        (Locale::En, Msg::FormMongoOptions) => "Options",
        (Locale::PtBr, Msg::FormMongoOptions) => "Opções",
        (Locale::En, Msg::FormTlsMongoDefault) => "default",
        (Locale::PtBr, Msg::FormTlsMongoDefault) => "padrão",
        (Locale::En, Msg::FormUriHint) => "mongodb:// or mongodb+srv://, fills the fields",
        (Locale::PtBr, Msg::FormUriHint) => "mongodb:// ou mongodb+srv://, preenche os campos",
        (Locale::En, Msg::FormUriFirstHost) => {
            "Kept the first of {n} hosts; the driver finds the other members from it."
        }
        (Locale::PtBr, Msg::FormUriFirstHost) => {
            "Ficou o primeiro de {n} hosts; o driver encontra os outros membros a partir dele."
        }
        (Locale::En, Msg::FormSrvSsh) => {
            "mongodb+srv:// does not go through an SSH tunnel; turn SRV off and use one member's host."
        }
        (Locale::PtBr, Msg::FormSrvSsh) => {
            "mongodb+srv:// não passa por túnel SSH; desligue o SRV e use o host de um membro."
        }
        (Locale::En, Msg::FormMongoProxySsh) => {
            "The proxy options cannot be used with an SSH tunnel."
        }
        (Locale::PtBr, Msg::FormMongoProxySsh) => "As opções de proxy não combinam com túnel SSH.",
        (Locale::En, Msg::FormMongoOptionsRefused) => {
            "Options: remove passwords, key files and authentication other than SCRAM."
        }
        (Locale::PtBr, Msg::FormMongoOptionsRefused) => {
            "Opções: tire senhas, arquivos de chave e autenticação que não seja SCRAM."
        }
        (Locale::En, Msg::MongoExplainOutsideTx) => {
            "The plan does not see what the open transaction wrote."
        }
        (Locale::PtBr, Msg::MongoExplainOutsideTx) => {
            "O plano não vê o que a transação aberta escreveu."
        }
        (Locale::En, Msg::MongoFormatSqlOnly) => {
            "Formatting is for SQL; MongoDB scripts are left as they are."
        }
        (Locale::PtBr, Msg::MongoFormatSqlOnly) => {
            "A formatação é para SQL; scripts do MongoDB ficam como estão."
        }
        (Locale::En, Msg::MongoTxOpened) => {
            "Transaction open for about {secs} s: {commit} commits, {rollback} rolls back."
        }
        (Locale::PtBr, Msg::MongoTxOpened) => {
            "Transação aberta por cerca de {secs} s: {commit} confirma, {rollback} desfaz."
        }
        (Locale::En, Msg::MongoStandaloneNoTx) => {
            "Standalone MongoDB server: no transactions, writes are saved at once."
        }
        (Locale::PtBr, Msg::MongoStandaloneNoTx) => {
            "MongoDB standalone: sem transações, cada escrita é salva na hora."
        }
        (Locale::En, Msg::AiMongoStandalone) => {
            "Standalone MongoDB: no transactions to confirm, so use the Read-only mode."
        }
        (Locale::PtBr, Msg::AiMongoStandalone) => {
            "MongoDB standalone: sem transação para confirmar, use o modo Leitura."
        }
        (Locale::En, Msg::MongoReadOnlyRefused) => {
            "Read-only session: {op} ({class}) was refused before reaching the server."
        }
        (Locale::PtBr, Msg::MongoReadOnlyRefused) => {
            "Sessão somente leitura: {op} ({class}) foi recusado antes de chegar ao servidor."
        }
        (Locale::En, Msg::MongoRefusedAdmin) => {
            "{op} is an administrative command, which does not run outside the app."
        }
        (Locale::PtBr, Msg::MongoRefusedAdmin) => {
            "{op} é um comando administrativo, que não roda fora do aplicativo."
        }
        (Locale::En, Msg::MongoRefusedProduction) => {
            "{op} ({class}) does not run on a production connection outside the app."
        }
        (Locale::PtBr, Msg::MongoRefusedProduction) => {
            "{op} ({class}) não roda numa conexão de produção fora do aplicativo."
        }
        (Locale::En, Msg::MongoOpDeclined) => "{op} was not confirmed; the script stopped there.",
        (Locale::PtBr, Msg::MongoOpDeclined) => "{op} não foi confirmada; o script parou ali.",
        (Locale::En, Msg::MongoConfirmOp) => "The script is waiting. Run this operation?",
        (Locale::PtBr, Msg::MongoConfirmOp) => "O script está esperando. Rodar esta operação?",
        (Locale::En, Msg::MongoConfirmCapped) => {
            "Capped collection: new documents remove the oldest ones."
        }
        (Locale::PtBr, Msg::MongoConfirmCapped) => {
            "Coleção capped: documentos novos apagam os mais antigos."
        }
        (Locale::En, Msg::AiConfirmOp) => "The agent is waiting. Run this operation?",
        (Locale::PtBr, Msg::AiConfirmOp) => "O agente está esperando. Rodar esta operação?",
        (Locale::En, Msg::AiConfirmOpHint) => "y run · n/Esc decline",
        (Locale::PtBr, Msg::AiConfirmOpHint) => "y roda · n/Esc recusa",
        (Locale::En, Msg::AiConfirmOpScrollHint) => "y run · n/Esc decline · ↑↓ scroll",
        (Locale::PtBr, Msg::AiConfirmOpScrollHint) => "y roda · n/Esc recusa · ↑↓ rola",
        (Locale::En, Msg::MongoConfirmLeavesTx) => {
            "This runs outside the transaction and cannot be rolled back."
        }
        (Locale::PtBr, Msg::MongoConfirmLeavesTx) => {
            "Isto roda fora da transação e não pode ser desfeito."
        }
        (Locale::En, Msg::MongoConfirmSavesEarlier) => "It also saves what you wrote before it.",
        (Locale::PtBr, Msg::MongoConfirmSavesEarlier) => "Também salva o que você escreveu antes.",
        (Locale::En, Msg::AiConfirmSavesEarlier) => "It also saves what the agent wrote before it.",
        (Locale::PtBr, Msg::AiConfirmSavesEarlier) => "Também salva o que o agente escreveu antes.",
        (Locale::En, Msg::AiWritesSaved) => "Saved",
        (Locale::PtBr, Msg::AiWritesSaved) => "Salvas",
        (Locale::En, Msg::AiWritesNotSaved) => "Not saved",
        (Locale::PtBr, Msg::AiWritesNotSaved) => "Não salvas",
        (Locale::En, Msg::AiWritesUnknown) => "Nobody knows whether these were saved: check the data",
        (Locale::PtBr, Msg::AiWritesUnknown) => "Ninguém sabe se estas foram salvas: confira os dados",
        (Locale::En, Msg::AiWritesWaiting) => "In the open transaction",
        (Locale::PtBr, Msg::AiWritesWaiting) => "Na transação aberta",
        (Locale::En, Msg::AiWritesEarlier) => "what earlier statements wrote",
        (Locale::PtBr, Msg::AiWritesEarlier) => "o que comandos anteriores escreveram",
        (Locale::En, Msg::AiWritesOneStatement) => "what one statement wrote",
        (Locale::PtBr, Msg::AiWritesOneStatement) => "o que um comando escreveu",
        (Locale::En, Msg::AiWritesStatements) => "what {n} statements wrote",
        (Locale::PtBr, Msg::AiWritesStatements) => "o que {n} comandos escreveram",
        (Locale::En, Msg::AiWritesInto) => "{method} into {place}",
        (Locale::PtBr, Msg::AiWritesInto) => "{method} para {place}",
        (Locale::En, Msg::AiWritesOn) => "{method} on {place}",
        (Locale::PtBr, Msg::AiWritesOn) => "{method} em {place}",
        (Locale::En, Msg::AiWritesTimes) => "{n} times",
        (Locale::PtBr, Msg::AiWritesTimes) => "{n} vezes",
        (Locale::En, Msg::AiWritesPartial) => "it may have changed only some documents",
        (Locale::PtBr, Msg::AiWritesPartial) => "pode ter mudado só alguns documentos",
        (Locale::En, Msg::AiWritesMore) => "{n} more between {from} and {to}, not listed",
        (Locale::PtBr, Msg::AiWritesMore) => "mais {n} entre {from} e {to}, fora da lista",
        (Locale::En, Msg::AiWritesStatus) => {
            "Agent's writes: {counts}. AI tab: {key}."
        }
        (Locale::PtBr, Msg::AiWritesStatus) => {
            "Escritas do agente: {counts}. Aba IA: {key}."
        }
        (Locale::En, Msg::AiWritesExpired) => {
            "The server ended the transaction. Lost writes: {n}. AI tab: {key}."
        }
        (Locale::PtBr, Msg::AiWritesExpired) => {
            "O servidor encerrou a transação. Perdidas: {n}. Aba IA: {key}."
        }
        (Locale::En, Msg::AiWritesCountSaved) => "saved {n}",
        (Locale::PtBr, Msg::AiWritesCountSaved) => "salvas {n}",
        (Locale::En, Msg::AiWritesCountLost) => "lost {n}",
        (Locale::PtBr, Msg::AiWritesCountLost) => "perdidas {n}",
        (Locale::En, Msg::AiWritesCountUnknown) => "unknown {n}",
        (Locale::PtBr, Msg::AiWritesCountUnknown) => "incertas {n}",
        (Locale::En, Msg::AiQuestionWaiting) => "{key}: {title}'s agent waits for you",
        (Locale::PtBr, Msg::AiQuestionWaiting) => "{key}: agente de {title} espera você",
        (Locale::En, Msg::AiStatusRunningScript) => "running the script…",
        (Locale::PtBr, Msg::AiStatusRunningScript) => "executando o script…",
        (Locale::En, Msg::AiCallNotScript) => "This call has no script",
        (Locale::PtBr, Msg::AiCallNotScript) => "Esta chamada não tem script",
        (Locale::En, Msg::AiCopiedScript) => "Script copied",
        (Locale::PtBr, Msg::AiCopiedScript) => "Script copiado",
        (Locale::En, Msg::MongoConfirmOpHint) => "y run · n/Esc stop the script",
        (Locale::PtBr, Msg::MongoConfirmOpHint) => "y roda · n/Esc para o script",
        (Locale::En, Msg::MongoConfirmOpScrollHint) => "y run · n/Esc stop the script · ↑↓ scroll",
        (Locale::PtBr, Msg::MongoConfirmOpScrollHint) => "y roda · n/Esc para o script · ↑↓ rola",
        (Locale::En, Msg::MongoQuestionWaiting) => {
            "{title}: an operation is waiting for your confirmation"
        }
        (Locale::PtBr, Msg::MongoQuestionWaiting) => {
            "{title}: uma operação espera a sua confirmação"
        }
        (Locale::En, Msg::MongoWaiting) => "Waiting for confirmation",
        (Locale::PtBr, Msg::MongoWaiting) => "Esperando confirmação",
        (Locale::En, Msg::MongoBulkOperations) => "{n} operations ({kinds}): ",
        (Locale::PtBr, Msg::MongoBulkOperations) => "{n} operações ({kinds}): ",
        (Locale::En, Msg::MongoBulkDestructive) => "{n} operations ({kinds}), {k} destructive: ",
        (Locale::PtBr, Msg::MongoBulkDestructive) => "{n} operações ({kinds}), {k} destrutivas: ",
        (Locale::En, Msg::MongoBulkAllAdmin) => "{n} operations ({kinds}), all administrative: ",
        (Locale::PtBr, Msg::MongoBulkAllAdmin) => {
            "{n} operações ({kinds}), todas administrativas: "
        }
        (Locale::En, Msg::MongoInsertDocuments) => "{n} documents, {size}, the first: ",
        (Locale::PtBr, Msg::MongoInsertDocuments) => "{n} documentos, {size}, o primeiro: ",
        (Locale::En, Msg::MongoQuestionPart) => "Only part of this operation is shown.",
        (Locale::PtBr, Msg::MongoQuestionPart) => "Só uma parte desta operação é mostrada.",
        (Locale::En | Locale::PtBr, Msg::MongoQuestionTooLong) => {
            "This operation is too long to be shown to the person who must approve it ({n} characters, at most {max}). Use a smaller operation."
        }
        (Locale::En, Msg::MongoClassWrite) => "write",
        (Locale::PtBr, Msg::MongoClassWrite) => "escrita",
        (Locale::En, Msg::MongoClassDestructive) => "destructive",
        (Locale::PtBr, Msg::MongoClassDestructive) => "destrutiva",
        (Locale::En, Msg::MongoClassAdmin) => "administrative",
        (Locale::PtBr, Msg::MongoClassAdmin) => "administrativa",
        (Locale::En, Msg::MongoOutputCut) => "… output cut at 1 MB",
        (Locale::PtBr, Msg::MongoOutputCut) => "… saída cortada em 1 MB",
        (Locale::En, Msg::MongoOutOfMemory) => {
            "The script used more than {mb} MB of memory and was stopped."
        }
        (Locale::PtBr, Msg::MongoOutOfMemory) => {
            "O script usou mais de {mb} MB de memória e foi parado."
        }
        (Locale::En, Msg::MongoTooDeep) => {
            "The value is nested more than {n} levels deep (or refers to itself)."
        }
        (Locale::PtBr, Msg::MongoTooDeep) => {
            "O valor tem mais de {n} níveis de aninhamento (ou refere a si mesmo)."
        }
        (Locale::En, Msg::MongoTooLarge) => {
            "The value is larger than {mb} MB, MongoDB's document limit."
        }
        (Locale::PtBr, Msg::MongoTooLarge) => {
            "O valor passa de {mb} MB, o limite de documento do MongoDB."
        }
        (Locale::En, Msg::MongoUnhandledRejection) => {
            "A promise was rejected and nothing handled it."
        }
        (Locale::PtBr, Msg::MongoUnhandledRejection) => {
            "Uma promessa foi rejeitada e nada tratou a rejeição."
        }
        (Locale::En, Msg::MongoPromisePending) => {
            "The script ended with a promise that never settles."
        }
        (Locale::PtBr, Msg::MongoPromisePending) => {
            "O script terminou com uma promessa que nunca se resolve."
        }
        (Locale::En, Msg::MongoUnsupportedValue) => {
            "A value of type {type} cannot be converted to BSON."
        }
        (Locale::PtBr, Msg::MongoUnsupportedValue) => {
            "Um valor do tipo {type} não pode ser convertido para BSON."
        }
        (Locale::En, Msg::MongoInvalidBsonValue) => "Invalid value for {type}: {value}.",
        (Locale::PtBr, Msg::MongoInvalidBsonValue) => "Valor inválido para {type}: {value}.",
        (Locale::En, Msg::MongoBsonOutOfRange) => "{value} is out of range for {type}.",
        (Locale::PtBr, Msg::MongoBsonOutOfRange) => "{value} está fora do intervalo de {type}.",
        (Locale::En, Msg::MongoNoMethod) => "'{name}' is not a method of {kind}. Available: {list}",
        (Locale::PtBr, Msg::MongoNoMethod) => {
            "'{name}' não é um método de {kind}. Disponíveis: {list}"
        }
        (Locale::En, Msg::MongoKindDatabase) => "a database",
        (Locale::PtBr, Msg::MongoKindDatabase) => "um database",
        (Locale::En, Msg::MongoKindCollection) => "a collection",
        (Locale::PtBr, Msg::MongoKindCollection) => "uma coleção",
        (Locale::En, Msg::MongoKindCursor) => "a cursor",
        (Locale::PtBr, Msg::MongoKindCursor) => "um cursor",
        (Locale::En, Msg::MongoCursorUsed) => {
            "This cursor was already read; run the query again to change it."
        }
        (Locale::PtBr, Msg::MongoCursorUsed) => {
            "Este cursor já foi lido; rode a consulta de novo para mudá-lo."
        }
        (Locale::En, Msg::MongoExplainUsed) => {
            "cursor.explain: the cursor was already read."
        }
        (Locale::PtBr, Msg::MongoExplainUsed) => "cursor.explain: o cursor já foi lido.",
        (Locale::En, Msg::MongoExplainRan) => {
            "cursor.explain: this pipeline writes ({stage}) and has already run. Explain it without that stage."
        }
        (Locale::PtBr, Msg::MongoExplainRan) => {
            "cursor.explain: este pipeline escreve ({stage}) e já foi executado. Peça o explain sem esse estágio."
        }
        (Locale::En, Msg::MongoExplainVerbosity) => {
            "cursor.explain: unknown verbosity (it takes: {list})"
        }
        (Locale::PtBr, Msg::MongoExplainVerbosity) => {
            "cursor.explain: verbosidade desconhecida (aceita: {list})"
        }
        (Locale::En, Msg::MongoExplainNeedsCursor) => {
            "Explain needs a statement that ends with a find or an aggregate, not yet read."
        }
        (Locale::PtBr, Msg::MongoExplainNeedsCursor) => {
            "O explain precisa de um statement que termine com um find ou um aggregate, ainda não lido."
        }
        (Locale::En, Msg::MongoExplainRefused) => "Explain runs only reads: {op} was not run.",
        (Locale::PtBr, Msg::MongoExplainRefused) => {
            "O explain só roda leituras: {op} não foi executado."
        }
        (Locale::En, Msg::MongoExplainTxCursor) => {
            "Explain runs outside the open transaction, and this cursor was read in it."
        }
        (Locale::PtBr, Msg::MongoExplainTxCursor) => {
            "O explain roda fora da transação aberta, e este cursor era lido nela."
        }
        (Locale::En, Msg::MongoReadConcernInTx) => {
            "A read in a transaction takes no readConcern."
        }
        (Locale::PtBr, Msg::MongoReadConcernInTx) => {
            "Uma leitura numa transação não aceita readConcern."
        }
        (Locale::En, Msg::MongoReadConcernInScript) => {
            "This script runs in a transaction: a read in it takes no readConcern."
        }
        (Locale::PtBr, Msg::MongoReadConcernInScript) => {
            "Este script roda numa transação: uma leitura nele não aceita readConcern."
        }
        (Locale::En, Msg::MongoReadConcernLevel) => {
            "{op}: unknown readConcern level {level} (it takes: {list})"
        }
        (Locale::PtBr, Msg::MongoReadConcernLevel) => {
            "{op}: nível de readConcern desconhecido {level} (aceita: {list})"
        }
        (Locale::En, Msg::MongoReadConcernWrites) => {
            "aggregate: a pipeline with {stage} takes no linearizable readConcern."
        }
        (Locale::PtBr, Msg::MongoReadConcernWrites) => {
            "aggregate: um pipeline com {stage} não aceita readConcern linearizable."
        }
        (Locale::En, Msg::MongoCursorTxEnded) => {
            "This cursor was read in a transaction that ended; read it whole first, with toArray()."
        }
        (Locale::PtBr, Msg::MongoCursorTxEnded) => {
            "Este cursor era lido numa transação que terminou; leia-o inteiro antes, com toArray()."
        }
        (Locale::En, Msg::MongoCommitUnknown) => {
            "The server did not confirm the commit: what was in the transaction may have been saved. Check the data before you run it again."
        }
        (Locale::PtBr, Msg::MongoCommitUnknown) => {
            "O servidor não confirmou o commit: o que estava na transação pode ter sido salvo. Confira os dados antes de rodar de novo."
        }
        (Locale::En, Msg::MongoTxCommitNotSent) => {
            "Commit not sent: the server is not answering. Try again, or roll back."
        }
        (Locale::PtBr, Msg::MongoTxCommitNotSent) => {
            "Confirmação não enviada: o servidor não responde. Tente de novo ou desfaça."
        }
        (Locale::En, Msg::MongoTxFailed) => "The transaction failed: {error}",
        (Locale::PtBr, Msg::MongoTxFailed) => "A transação falhou: {error}",
        (Locale::En, Msg::MongoTxUndone) => "The transaction was undone: {error}",
        (Locale::PtBr, Msg::MongoTxUndone) => "A transação foi desfeita: {error}",
        (Locale::En, Msg::MongoTxInterrupted) => "an operation in it was interrupted",
        (Locale::PtBr, Msg::MongoTxInterrupted) => "uma operação dela foi interrompida",
        (Locale::En, Msg::MongoTxExpired) => {
            "The server ended the transaction (60 s by default): nothing in it was saved."
        }
        (Locale::PtBr, Msg::MongoTxExpired) => {
            "O servidor encerrou a transação (60 s por padrão): nada dela foi salvo."
        }
        (Locale::En, Msg::MongoTxCheckFailed) => {
            "The transaction failed and was undone: nothing in it was saved."
        }
        (Locale::PtBr, Msg::MongoTxCheckFailed) => {
            "A transação falhou e foi desfeita: nada dela foi salvo."
        }
        (Locale::En, Msg::MongoTxSavedBy) => {
            "{op} saved what was written before it: it cannot run in a transaction."
        }
        (Locale::PtBr, Msg::MongoTxSavedBy) => {
            "{op} salvou o que foi escrito antes: não pode rodar em uma transação."
        }
        (Locale::En, Msg::MongoNotBound) => "'{name}' must be called on {kind}.",
        (Locale::PtBr, Msg::MongoNotBound) => "'{name}' precisa ser chamado em {kind}.",
        (Locale::En, Msg::MongoArgDocument) => "{op}: argument {n} must be a document.",
        (Locale::PtBr, Msg::MongoArgDocument) => {
            "{op}: o argumento {n} precisa ser um documento."
        }
        (Locale::En, Msg::MongoArgDocuments) => {
            "{op}: argument {n} must be an array of documents."
        }
        (Locale::PtBr, Msg::MongoArgDocuments) => {
            "{op}: o argumento {n} precisa ser um array de documentos."
        }
        (Locale::En, Msg::MongoArgString) => "{op}: argument {n} must be a string.",
        (Locale::PtBr, Msg::MongoArgString) => "{op}: o argumento {n} precisa ser uma string.",
        (Locale::En, Msg::MongoArgNumber) => "{op}: argument {n} is not a valid number.",
        (Locale::PtBr, Msg::MongoArgNumber) => "{op}: o argumento {n} não é um número válido.",
        (Locale::En, Msg::MongoArgPipeline) => {
            "{op}: the pipeline must be an array of documents."
        }
        (Locale::PtBr, Msg::MongoArgPipeline) => {
            "{op}: o pipeline precisa ser um array de documentos."
        }
        (Locale::En, Msg::MongoInfosFilter) => {
            "getCollectionInfos takes only equality filters, such as {name: \"orders\"}."
        }
        (Locale::PtBr, Msg::MongoInfosFilter) => {
            "getCollectionInfos aceita só filtros de igualdade, como {name: \"pedidos\"}."
        }
        (Locale::En, Msg::MongoTooManyCursors) => {
            "Too many open cursors (at most {n}); a cursor nothing refers to any more is \
             closed after the statement."
        }
        (Locale::PtBr, Msg::MongoTooManyCursors) => {
            "Cursores abertos demais (no máximo {n}); um cursor a que nada mais se refere é \
             fechado depois da instrução."
        }
        (Locale::En, Msg::MongoCursorMemory) => {
            "The open cursors hold more than {mb} MiB; read them to the end or let go of \
             the ones you no longer need."
        }
        (Locale::PtBr, Msg::MongoCursorMemory) => {
            "Os cursores abertos guardam mais de {mb} MiB; leia-os até o fim ou solte os \
             que não usa mais."
        }
        (Locale::En, Msg::MongoSwitchedDb) => "switched to db {name}",
        (Locale::PtBr, Msg::MongoSwitchedDb) => "banco atual: {name}",
        (Locale::En, Msg::MongoItNotNeeded) => {
            "'it' is not needed: the grid loads more documents as you scroll."
        }
        (Locale::PtBr, Msg::MongoItNotNeeded) => {
            "'it' não é necessário: a grade carrega mais documentos conforme você rola."
        }
        (Locale::En, Msg::MongoKillOpDenied) => {
            "the operation was not stopped on the server (no permission for killOp); it ends \
             there by itself"
        }
        (Locale::PtBr, Msg::MongoKillOpDenied) => {
            "a operação não foi parada no servidor (sem permissão para killOp); ela termina lá \
             sozinha"
        }
        (Locale::En, Msg::MongoContextLost) => {
            "The previous statement did not stop when cancelled, so the JavaScript engine was \
             restarted: variables from earlier statements are gone."
        }
        (Locale::PtBr, Msg::MongoContextLost) => {
            "O statement anterior não parou ao ser cancelado e o motor JavaScript foi \
             reiniciado: as variáveis dos statements anteriores se perderam."
        }
        (Locale::En, Msg::MongoWritesKept) => {
            "Write operations completed before the error: {n}. What they wrote stays."
        }
        (Locale::PtBr, Msg::MongoWritesKept) => {
            "Operações de escrita completadas antes do erro: {n}. O que elas gravaram fica."
        }
        (Locale::En, Msg::MongoWritesKeptInFlight) => {
            "Write operations completed before the error: {n}. One more had no answer and may have been applied. What was written stays."
        }
        (Locale::PtBr, Msg::MongoWritesKeptInFlight) => {
            "Operações de escrita completadas antes do erro: {n}. Mais uma ficou sem resposta e pode ter sido aplicada. O que foi gravado fica."
        }
        (Locale::En, Msg::MongoMayBePartial) => {
            "The operation that failed may have changed some documents before the error."
        }
        (Locale::PtBr, Msg::MongoMayBePartial) => {
            "A operação que falhou pode ter mudado alguns documentos antes do erro."
        }
        (Locale::En, Msg::ReplacedRunCancelled) => "Previous statement: {msg}",
        (Locale::PtBr, Msg::ReplacedRunCancelled) => "Statement anterior: {msg}",
        (Locale::En, Msg::StoppedRunDone) => "The stopped statement had completed: {summary}",
        (Locale::PtBr, Msg::StoppedRunDone) => "A execução interrompida já tinha terminado: {summary}",
        (Locale::En, Msg::MongoCancelledAfterWrites) => {
            "Cancelled. Write operations completed: {n}; what they wrote stays."
        }
        (Locale::PtBr, Msg::MongoCancelledAfterWrites) => {
            "Cancelado. Operações de escrita completadas: {n}; o que elas gravaram fica."
        }
        (Locale::En, Msg::MongoCancelledInFlight) => {
            "Cancelled. Write operations completed: {n}; one more was running and may have been applied."
        }
        (Locale::PtBr, Msg::MongoCancelledInFlight) => {
            "Cancelado. Operações de escrita completadas: {n}; mais uma estava em andamento e pode ter sido aplicada."
        }
        (Locale::En, Msg::MongoSrvWithSsh) => {
            "mongodb+srv:// cannot go through an SSH tunnel: the tunnel reaches a single host. \
             Use the host and port of one member."
        }
        (Locale::PtBr, Msg::MongoSrvWithSsh) => {
            "mongodb+srv:// não passa por túnel SSH: o túnel chega a um único host. Use o host e \
             a porta de um membro."
        }
        (Locale::En, Msg::MongoNoCollection) => {
            "collection '{name}' does not exist in database '{db}'"
        }
        (Locale::PtBr, Msg::MongoNoCollection) => "a coleção '{name}' não existe no banco '{db}'",
        (Locale::En, Msg::MongoWriteConcernFailed) => {
            "Written, but the write concern failed: {error}"
        }
        (Locale::PtBr, Msg::MongoWriteConcernFailed) => {
            "Gravado, mas o write concern falhou: {error}"
        }
        (Locale::En, Msg::MongoInsertManyFailed) => "{error} (documents inserted: {n})",
        (Locale::PtBr, Msg::MongoInsertManyFailed) => "{error} (documentos inseridos: {n})",
        (Locale::En, Msg::MongoUnknownOption) => "{op}: unknown option {name} (it takes: {list})",
        (Locale::PtBr, Msg::MongoUnknownOption) => {
            "{op}: opção desconhecida {name} (aceita: {list})"
        }
        (Locale::En, Msg::MongoUpdateOperators) => {
            "{op}: the update must have only operators, such as $set."
        }
        (Locale::PtBr, Msg::MongoUpdateOperators) => {
            "{op}: a atualização precisa ter só operadores, como $set."
        }
        (Locale::En, Msg::MongoReplacementOperators) => {
            "{op}: the replacement must not have update operators, such as $set."
        }
        (Locale::PtBr, Msg::MongoReplacementOperators) => {
            "{op}: o documento novo não pode ter operadores de atualização, como $set."
        }
        (Locale::En, Msg::MongoNoDocuments) => "{op}: the array has no documents.",
        (Locale::PtBr, Msg::MongoNoDocuments) => "{op}: o array não tem documentos.",
        (Locale::En, Msg::MongoUnacknowledged) => {
            "{op}: a writeConcern with w: 0 is not supported, as the server would not answer."
        }
        (Locale::PtBr, Msg::MongoUnacknowledged) => {
            "{op}: writeConcern com w: 0 não é aceito, porque o servidor não responderia."
        }
        (Locale::En, Msg::MongoUndefinedInFilter) => "{op}: {path} is undefined in the filter",
        (Locale::PtBr, Msg::MongoUndefinedInFilter) => "{op}: {path} é undefined no filtro",
        (Locale::En, Msg::MongoUndefinedInCommand) => "{op}: {path} is undefined in the command",
        (Locale::PtBr, Msg::MongoUndefinedInCommand) => "{op}: {path} é undefined no comando",
        (Locale::En, Msg::MongoBulkFailed) => "{error} (operations completed: {done} of {total})",
        (Locale::PtBr, Msg::MongoBulkFailed) => {
            "{error} (operações completadas: {done} de {total})"
        }
        (Locale::En, Msg::MongoBulkItem) => {
            "{op}: [{n}] must be a document with one operation, among: {list}"
        }
        (Locale::PtBr, Msg::MongoBulkItem) => {
            "{op}: [{n}] precisa ser um documento com uma operação, entre: {list}"
        }
        (Locale::En, Msg::MongoPathDocument) => "{op}: {path} must be a document.",
        (Locale::PtBr, Msg::MongoPathDocument) => "{op}: {path} precisa ser um documento.",
        (Locale::En, Msg::MongoArgBoolean) => "{op}: argument {n} must be true or false.",
        (Locale::PtBr, Msg::MongoArgBoolean) => "{op}: o argumento {n} precisa ser true ou false.",
        (Locale::En, Msg::MongoArgIndex) => {
            "{op}: argument {n} must be the name or the keys of an index, or, in dropIndexes, a list of names."
        }
        (Locale::PtBr, Msg::MongoArgIndex) => {
            "{op}: o argumento {n} precisa ser o nome ou as chaves de um índice ou, em dropIndexes, uma lista de nomes."
        }
        (Locale::En, Msg::MongoNotAnOption) => "{op}: {name} is not accepted as an option.",
        (Locale::PtBr, Msg::MongoNotAnOption) => "{op}: {name} não é aceito como opção.",
        (Locale::En, Msg::MongoTooManyArguments) => "{op}: too many arguments (at most {max}).",
        (Locale::PtBr, Msg::MongoTooManyArguments) => "{op}: argumentos demais (no máximo {max}).",
        (Locale::En, Msg::MongoReturnDocumentConflict) => {
            "returnDocument and returnNewDocument disagree; use only one of them."
        }
        (Locale::PtBr, Msg::MongoReturnDocumentConflict) => {
            "returnDocument e returnNewDocument se contradizem; use só uma delas."
        }
        (Locale::En | Locale::PtBr, Msg::FormSshAgent) => "agent",
        (Locale::En, Msg::FormSshKeyNamed) => "key {key}",
        (Locale::PtBr, Msg::FormSshKeyNamed) => "chave {key}",
        (Locale::En, Msg::FormSshDefaultKeys) => "default keys",
        (Locale::PtBr, Msg::FormSshDefaultKeys) => "chaves padrão",
        (Locale::En | Locale::PtBr, Msg::FormSshVia) => "via {hops}",
        (Locale::En | Locale::PtBr, Msg::FormSshViaCommand) => "via ProxyCommand {command}",
        (Locale::En | Locale::PtBr, Msg::PasswordModeKeyring) => "keyring",
        (Locale::En, Msg::PasswordModeAsk) => "ask",
        (Locale::PtBr, Msg::PasswordModeAsk) => "perguntar",
        (Locale::En, Msg::PasswordModeNone) => "none",
        (Locale::PtBr, Msg::PasswordModeNone) => "nenhuma",
        (Locale::En, Msg::TxDefaultDefault) => "default",
        (Locale::PtBr, Msg::TxDefaultDefault) => "padrão",
        (Locale::En | Locale::PtBr, Msg::TxDefaultAuto) => "auto",
        (Locale::En | Locale::PtBr, Msg::TxDefaultManual) => "manual",
        (Locale::En, Msg::KeyringStoreFailed) => {
            "Could not save the password in the keyring: it is kept for this session only"
        }
        (Locale::PtBr, Msg::KeyringStoreFailed) => {
            "Não foi possível guardar a senha no keyring: ela fica só nesta sessão"
        }
        (Locale::En, Msg::KeyringUnavailable) => {
            "Keyring unavailable: passwords will be asked for and kept for this session only"
        }
        (Locale::PtBr, Msg::KeyringUnavailable) => {
            "Keyring indisponível: senhas serão pedidas e guardadas só nesta sessão"
        }
        (Locale::En, Msg::SecretUnavailable) => "no usable keyring service",
        (Locale::PtBr, Msg::SecretUnavailable) => "nenhum serviço de keyring utilizável",
        (Locale::En, Msg::SecretTimeout) => "the keyring did not answer in time",
        (Locale::PtBr, Msg::SecretTimeout) => "o keyring não respondeu a tempo",
        (Locale::En, Msg::SecretBackend) => "the keyring answered with an error",
        (Locale::PtBr, Msg::SecretBackend) => "o keyring respondeu com um erro",
        (Locale::En, Msg::PasswordTitle) => "Password for {name}",
        (Locale::PtBr, Msg::PasswordTitle) => "Senha de {name}",
        (Locale::En, Msg::PasswordHint) => "Enter connect · Esc cancel",
        (Locale::PtBr, Msg::PasswordHint) => "Enter conectar · Esc cancelar",
        (Locale::En, Msg::ConnectAborted) => "Connection cancelled",
        (Locale::PtBr, Msg::ConnectAborted) => "Conexão cancelada",
        (Locale::En, Msg::ConnectingHint) => "Connecting… {key} cancels",
        (Locale::PtBr, Msg::ConnectingHint) => "Conectando… {key} cancela",
        (Locale::En, Msg::ConnectingViaHint) => "Connecting via {alias}… {key} cancels",
        (Locale::PtBr, Msg::ConnectingViaHint) => "Conectando via {alias}… {key} cancela",
        (Locale::En, Msg::SshHostKeyTitle) => "Unknown SSH host",
        (Locale::PtBr, Msg::SshHostKeyTitle) => "Host SSH desconhecido",
        (Locale::En | Locale::PtBr, Msg::SshHostKeyHost) => "Host",
        (Locale::En, Msg::SshHostKeyAlgorithm) => "Algorithm",
        (Locale::PtBr, Msg::SshHostKeyAlgorithm) => "Algoritmo",
        (Locale::En | Locale::PtBr, Msg::SshHostKeyFingerprint) => "Fingerprint",
        (Locale::En, Msg::SshHostKeySaveTo) => "Saved to",
        (Locale::PtBr, Msg::SshHostKeySaveTo) => "Gravar em",
        (Locale::En | Locale::PtBr, Msg::SshHostKeyVia) => "via {via}",
        (Locale::En, Msg::SshHostKeyNoFile) => "(will not be saved)",
        (Locale::PtBr, Msg::SshHostKeyNoFile) => "(não será gravado)",
        (Locale::En, Msg::SshHostKeyQuestion) => "Trust this host key and connect?",
        (Locale::PtBr, Msg::SshHostKeyQuestion) => "Confiar nesta chave e conectar?",
        (Locale::En, Msg::SshHostKeyHint) => "y trust · n/Esc refuse",
        (Locale::PtBr, Msg::SshHostKeyHint) => "y confia · n/Esc recusa",
        (Locale::En, Msg::SshPassphraseTitle) => "Passphrase for {path}",
        (Locale::PtBr, Msg::SshPassphraseTitle) => "Passphrase de {path}",
        (Locale::En | Locale::PtBr, Msg::SshPassphraseLabel) => "Passphrase",
        (Locale::En, Msg::SshPasswordTitle) => "SSH password for {hop}",
        (Locale::PtBr, Msg::SshPasswordTitle) => "Senha SSH de {hop}",
        (Locale::En, Msg::SshLoginTitle) => "SSH login to {hop}",
        (Locale::PtBr, Msg::SshLoginTitle) => "Login SSH em {hop}",
        (Locale::En, Msg::SshAnswerRefused) => "The previous answer was refused",
        (Locale::PtBr, Msg::SshAnswerRefused) => "A resposta anterior foi recusada",
        (Locale::En, Msg::SshPromptHint) => "Enter send · Esc cancel",
        (Locale::PtBr, Msg::SshPromptHint) => "Enter envia · Esc desiste",
        (Locale::En, Msg::SshPromptFieldsHint) => "Enter send · Tab next field · Esc cancel",
        (Locale::PtBr, Msg::SshPromptFieldsHint) => "Enter envia · Tab muda de campo · Esc desiste",
        (Locale::En, Msg::ParamsTitle) => "Parameters",
        (Locale::PtBr, Msg::ParamsTitle) => "Parâmetros",
        (Locale::En, Msg::RunPartTitle) => "Run",
        (Locale::PtBr, Msg::RunPartTitle) => "Executar",
        (Locale::En | Locale::PtBr, Msg::RunPartExplainTitle) => "Explain",
        (Locale::En | Locale::PtBr, Msg::RunPartAnalyzeTitle) => "Explain Analyze",
        (Locale::En, Msg::RunPartHint) => "↑↓ choose the part · Enter runs · Esc cancels",
        (Locale::PtBr, Msg::RunPartHint) => "↑↓ escolhe a parte · Enter executa · Esc cancela",
        (Locale::En, Msg::ParamsNote) => "Values go in as typed: quote strings ('abc').",
        (Locale::PtBr, Msg::ParamsNote) => "O valor entra como digitado: strings com aspas ('abc').",
        (Locale::En, Msg::ParamsHint) => "Enter run · Esc cancel",
        (Locale::PtBr, Msg::ParamsHint) => "Enter executa · Esc desiste",
        (Locale::En, Msg::ParamsFieldsHint) => "Enter run · Tab next field · Esc cancel",
        (Locale::PtBr, Msg::ParamsFieldsHint) => "Enter executa · Tab muda de campo · Esc desiste",
        (Locale::En, Msg::ParamsMore) => "{from}–{to} of {n}",
        (Locale::PtBr, Msg::ParamsMore) => "{from}–{to} de {n}",
        (Locale::En, Msg::Yes) => "yes",
        (Locale::PtBr, Msg::Yes) => "sim",
        (Locale::En, Msg::No) => "no",
        (Locale::PtBr, Msg::No) => "não",
        (Locale::En, Msg::HelpTitle) => "Keyboard shortcuts",
        (Locale::PtBr, Msg::HelpTitle) => "Atalhos de teclado",
        (Locale::En, Msg::HelpHint) => "↑↓ PgUp/PgDn scroll  Esc close",
        (Locale::PtBr, Msg::HelpHint) => "↑↓ PgUp/PgDn rolar  Esc fechar",
        (Locale::En, Msg::KeyToggleKeymap) => "Toggle standard/vim keymap",
        (Locale::PtBr, Msg::KeyToggleKeymap) => "Alternar teclado padrão/vim",
        (Locale::En, Msg::KeyToggleButtons) => "Show/hide buttons",
        (Locale::PtBr, Msg::KeyToggleButtons) => "Mostrar/ocultar botões",
        (Locale::En, Msg::ButtonsOn) => "Buttons: on",
        (Locale::PtBr, Msg::ButtonsOn) => "Botões: ligados",
        (Locale::En, Msg::ButtonsOff) => "Buttons: off",
        (Locale::PtBr, Msg::ButtonsOff) => "Botões: desligados",
        (Locale::En, Msg::ButtonsNeedMouse) => {
            "Buttons: on, but they need the mouse (mouse = true in config.toml)"
        }
        (Locale::PtBr, Msg::ButtonsNeedMouse) => {
            "Botões: ligados, mas eles precisam do mouse (mouse = true no config.toml)"
        }
        (Locale::En, Msg::BtnFilterAll) => "filter: all",
        (Locale::PtBr, Msg::BtnFilterAll) => "filtro: todas",
        (Locale::En | Locale::PtBr, Msg::BtnMax) => "Max",
        (Locale::En, Msg::BtnPalette) => "Commands",
        (Locale::PtBr, Msg::BtnPalette) => "Comandos",
        (Locale::En, Msg::BtnHelp) => "Help",
        (Locale::PtBr, Msg::BtnHelp) => "Ajuda",
        (Locale::En, Msg::BtnConfirm) => "Confirm",
        (Locale::PtBr, Msg::BtnConfirm) => "Confirmar",
        (Locale::En, Msg::BtnCancel) => "Cancel",
        (Locale::PtBr, Msg::BtnCancel) => "Cancelar",
        (Locale::En, Msg::BtnOk) => "OK",
        (Locale::PtBr, Msg::BtnOk) => "OK",
        (Locale::En, Msg::BtnRunAnyway) => "Run anyway",
        (Locale::PtBr, Msg::BtnRunAnyway) => "Executar mesmo assim",
        (Locale::En, Msg::BtnAllow) => "Allow",
        (Locale::PtBr, Msg::BtnAllow) => "Permitir",
        (Locale::En, Msg::BtnDeny) => "Deny",
        (Locale::PtBr, Msg::BtnDeny) => "Negar",
        (Locale::En, Msg::BtnSave) => "Save",
        (Locale::PtBr, Msg::BtnSave) => "Salvar",
        (Locale::En, Msg::BtnTestConnection) => "Test connection",
        (Locale::PtBr, Msg::BtnTestConnection) => "Testar conexão",
        (Locale::En, Msg::BtnConnect) => "Connect",
        (Locale::PtBr, Msg::BtnConnect) => "Conectar",
        (Locale::En, Msg::BtnCommit) => "Commit",
        (Locale::PtBr, Msg::BtnCommit) => "Commit",
        (Locale::En, Msg::BtnRollback) => "Rollback",
        (Locale::PtBr, Msg::BtnRollback) => "Rollback",
        (Locale::En, Msg::BtnChoose) => "Choose",
        (Locale::PtBr, Msg::BtnChoose) => "Escolher",
        (Locale::En, Msg::BtnNew) => "New",
        (Locale::PtBr, Msg::BtnNew) => "Nova",
        (Locale::En, Msg::BtnBack) => "Back",
        (Locale::PtBr, Msg::BtnBack) => "Voltar",
        (Locale::En, Msg::BtnCopy) => "Copy",
        (Locale::PtBr, Msg::BtnCopy) => "Copiar",
        (Locale::En, Msg::BtnExport) => "Export",
        (Locale::PtBr, Msg::BtnExport) => "Exportar",
        (Locale::En, Msg::BtnDeleteKey) => "Delete saved key",
        (Locale::PtBr, Msg::BtnDeleteKey) => "Apagar chave salva",
        (Locale::En, Msg::BtnTrust) => "Trust",
        (Locale::PtBr, Msg::BtnTrust) => "Confiar",
        (Locale::En, Msg::BtnRefuse) => "Refuse",
        (Locale::PtBr, Msg::BtnRefuse) => "Recusar",
        (Locale::En, Msg::BtnSend) => "Send",
        (Locale::PtBr, Msg::BtnSend) => "Enviar",
        (Locale::En, Msg::BtnWrap) => "Wrap lines",
        (Locale::PtBr, Msg::BtnWrap) => "Quebrar linhas",
        (Locale::En, Msg::BtnClose) => "Close",
        (Locale::PtBr, Msg::BtnClose) => "Fechar",
        (Locale::En, Msg::BtnRun) => "Run",
        (Locale::PtBr, Msg::BtnRun) => "Executar",
        (Locale::En, Msg::BtnStop) => "Stop",
        (Locale::PtBr, Msg::BtnStop) => "Parar",
        (Locale::En | Locale::PtBr, Msg::BtnExplain) => "Explain",
        (Locale::En | Locale::PtBr, Msg::BtnExplainAnalyze) => "Explain Analyze",
        (Locale::En, Msg::BtnFormat) => "Format",
        (Locale::PtBr, Msg::BtnFormat) => "Formatar",
        (Locale::En, Msg::BtnFind) => "Find",
        (Locale::PtBr, Msg::BtnFind) => "Buscar",
        (Locale::En, Msg::BtnReplace) => "Replace",
        (Locale::PtBr, Msg::BtnReplace) => "Substituir",
        (Locale::En, Msg::BtnReplaceAll) => "Replace all",
        (Locale::PtBr, Msg::BtnReplaceAll) => "Substituir tudo",
        (Locale::En, Msg::BtnCase) => "Case",
        (Locale::PtBr, Msg::BtnCase) => "Maiúsculas",
        (Locale::En, Msg::BtnWord) => "Whole word",
        (Locale::PtBr, Msg::BtnWord) => "Palavra inteira",
        (Locale::En | Locale::PtBr, Msg::BtnRegex) => "Regex",
        (Locale::En, Msg::BtnChooseConnection) => "Choose connection",
        (Locale::PtBr, Msg::BtnChooseConnection) => "Escolher conexão",
        (Locale::En, Msg::BtnNewFile) => "New file",
        (Locale::PtBr, Msg::BtnNewFile) => "Novo arquivo",
        (Locale::En, Msg::BtnNewFolder) => "New folder",
        (Locale::PtBr, Msg::BtnNewFolder) => "Nova pasta",
        (Locale::En, Msg::BtnRename) => "Rename",
        (Locale::PtBr, Msg::BtnRename) => "Renomear",
        (Locale::En, Msg::BtnEdit) => "Edit",
        (Locale::PtBr, Msg::BtnEdit) => "Editar",
        (Locale::En, Msg::BtnDelete) => "Delete",
        (Locale::PtBr, Msg::BtnDelete) => "Excluir",
        (Locale::En, Msg::BtnFilter) => "Filter",
        (Locale::PtBr, Msg::BtnFilter) => "Filtrar",
        (Locale::En, Msg::BtnReload) => "Reload",
        (Locale::PtBr, Msg::BtnReload) => "Recarregar",
        (Locale::En, Msg::BtnNewConnection) => "New connection",
        (Locale::PtBr, Msg::BtnNewConnection) => "Nova conexão",
        (Locale::En, Msg::BtnNewConsoleHere) => "New console",
        (Locale::PtBr, Msg::BtnNewConsoleHere) => "Novo console",
        (Locale::En, Msg::BtnCopyAs) => "Copy as",
        (Locale::PtBr, Msg::BtnCopyAs) => "Copiar como",
        (Locale::En, Msg::BtnPrev) => "Previous",
        (Locale::PtBr, Msg::BtnPrev) => "Anterior",
        (Locale::En, Msg::BtnNext) => "Next",
        (Locale::PtBr, Msg::BtnNext) => "Próximo",
        (Locale::En, Msg::BtnViewValue) => "View value",
        (Locale::PtBr, Msg::BtnViewValue) => "Ver valor",
        (Locale::En, Msg::BtnSelectAll) => "Select all",
        (Locale::PtBr, Msg::BtnSelectAll) => "Selecionar tudo",
        (Locale::En, Msg::BtnTreeText) => "Tree/Text",
        (Locale::PtBr, Msg::BtnTreeText) => "Árvore/Texto",
        (Locale::En, Msg::BtnText) => "Text",
        (Locale::PtBr, Msg::BtnText) => "Texto",
        (Locale::En, Msg::BtnDetails) => "Details",
        (Locale::PtBr, Msg::BtnDetails) => "Detalhes",
        (Locale::En, Msg::BtnExpand) => "Expand",
        (Locale::PtBr, Msg::BtnExpand) => "Expandir",
        (Locale::En, Msg::BtnCopyPlan) => "Copy plan",
        (Locale::PtBr, Msg::BtnCopyPlan) => "Copiar plano",
        (Locale::En, Msg::BtnGoToError) => "Go to error",
        (Locale::PtBr, Msg::BtnGoToError) => "Ir ao erro",
        (Locale::En, Msg::BtnOpenInConsole) => "Open in console",
        (Locale::PtBr, Msg::BtnOpenInConsole) => "Abrir em console",
        (Locale::En, Msg::BtnViewSql) => "View SQL",
        (Locale::PtBr, Msg::BtnViewSql) => "Ver SQL",
        (Locale::En, Msg::BtnCopySql) => "Copy SQL",
        (Locale::PtBr, Msg::BtnCopySql) => "Copiar SQL",
        (Locale::En, Msg::BtnNewConversation) => "New conversation",
        (Locale::PtBr, Msg::BtnNewConversation) => "Nova conversa",
        (Locale::En, Msg::BtnApiKey) => "API key",
        (Locale::PtBr, Msg::BtnApiKey) => "Chave da API",
        (Locale::En, Msg::BtnSetKey) => "Set key",
        (Locale::PtBr, Msg::BtnSetKey) => "Definir chave",
        (Locale::En, Msg::TipRun) => "Run the statement under the cursor, or the selection",
        (Locale::PtBr, Msg::TipRun) => "Executa o comando sob o cursor, ou a seleção",
        (Locale::En, Msg::TipStop) => "Stop what is running",
        (Locale::PtBr, Msg::TipStop) => "Para o que está executando",
        (Locale::En, Msg::TipExplain) => "Show the query plan",
        (Locale::PtBr, Msg::TipExplain) => "Mostra o plano da consulta",
        (Locale::En, Msg::TipExplainAnalyze) => "Run the query and show the measured plan",
        (Locale::PtBr, Msg::TipExplainAnalyze) => "Executa a consulta e mostra o plano medido",
        (Locale::En, Msg::TipFormat) => "Format the SQL",
        (Locale::PtBr, Msg::TipFormat) => "Formata o SQL",
        (Locale::En, Msg::TipCommit) => "Make the transaction's changes permanent",
        (Locale::PtBr, Msg::TipCommit) => "Torna permanentes as alterações da transação",
        (Locale::En, Msg::TipRollback) => "Undo the transaction's changes",
        (Locale::PtBr, Msg::TipRollback) => "Desfaz as alterações da transação",
        (Locale::En, Msg::TipFind) => "Find in the editor",
        (Locale::PtBr, Msg::TipFind) => "Busca no editor",
        (Locale::En, Msg::TipConnection) => "{conn} · {db} / {engine} · click to change",
        (Locale::PtBr, Msg::TipConnection) => "{conn} · {db} / {engine} · clique para trocar",
        (Locale::En, Msg::TipTxMode) => "Switch between autocommit and manual transactions",
        (Locale::PtBr, Msg::TipTxMode) => "Alterna entre autocommit e transações manuais",
        (Locale::En, Msg::TipSave) => "Save the file",
        (Locale::PtBr, Msg::TipSave) => "Salva o arquivo",
        (Locale::En, Msg::TipCloseTab) => "Close the tab",
        (Locale::PtBr, Msg::TipCloseTab) => "Fecha a aba",
        (Locale::En, Msg::TipNewTab) => "Open a new console",
        (Locale::PtBr, Msg::TipNewTab) => "Abre um novo console",
        (Locale::En, Msg::TipNewFile) => "Create a file in the selected folder",
        (Locale::PtBr, Msg::TipNewFile) => "Cria um arquivo na pasta selecionada",
        (Locale::En, Msg::TipNewFolder) => "Create a folder in the selected folder",
        (Locale::PtBr, Msg::TipNewFolder) => "Cria uma pasta na pasta selecionada",
        (Locale::En, Msg::TipRename) => "Rename the selected file or folder",
        (Locale::PtBr, Msg::TipRename) => "Renomeia o arquivo ou a pasta selecionada",
        (Locale::En, Msg::TipDelete) => "Delete the selected file or folder",
        (Locale::PtBr, Msg::TipDelete) => "Exclui o arquivo ou a pasta selecionada",
        (Locale::En, Msg::TipFilterTree) => "Filter the tree by name",
        (Locale::PtBr, Msg::TipFilterTree) => "Filtra a árvore pelo nome",
        (Locale::En, Msg::TipNewConnection) => "Add a connection",
        (Locale::PtBr, Msg::TipNewConnection) => "Adiciona uma conexão",
        (Locale::En, Msg::TipNewConsoleHere) => "Open a console on the selected connection",
        (Locale::PtBr, Msg::TipNewConsoleHere) => "Abre um console na conexão selecionada",
        (Locale::En, Msg::TipEditConnection) => "Edit the selected connection",
        (Locale::PtBr, Msg::TipEditConnection) => "Edita a conexão selecionada",
        (Locale::En, Msg::TipDeleteConnection) => "Remove the selected connection",
        (Locale::PtBr, Msg::TipDeleteConnection) => "Remove a conexão selecionada",
        (Locale::En, Msg::TipReload) => "Reload the selected item from the database",
        (Locale::PtBr, Msg::TipReload) => "Recarrega o item selecionado do banco",
        (Locale::En, Msg::TipCopy) => "Copy the selected cells",
        (Locale::PtBr, Msg::TipCopy) => "Copia as células selecionadas",
        (Locale::En, Msg::TipCopyAs) => "Copy the rows as CSV, JSON, Markdown or INSERTs",
        (Locale::PtBr, Msg::TipCopyAs) => "Copia as linhas como CSV, JSON, Markdown ou INSERTs",
        (Locale::En, Msg::TipSearchResult) => "Search the result",
        (Locale::PtBr, Msg::TipSearchResult) => "Busca no resultado",
        (Locale::En, Msg::TipPrevMatch) => "Go to the previous match",
        (Locale::PtBr, Msg::TipPrevMatch) => "Vai para a ocorrência anterior",
        (Locale::En, Msg::TipNextMatch) => "Go to the next match",
        (Locale::PtBr, Msg::TipNextMatch) => "Vai para a próxima ocorrência",
        (Locale::En, Msg::TipViewValue) => "Show the whole value of the cell",
        (Locale::PtBr, Msg::TipViewValue) => "Mostra o valor inteiro da célula",
        (Locale::En, Msg::TipSelectAll) => "Select every cell",
        (Locale::PtBr, Msg::TipSelectAll) => "Seleciona todas as células",
        (Locale::En, Msg::TipExport) => "Save the result as CSV, JSON…",
        (Locale::PtBr, Msg::TipExport) => "Salva o resultado como CSV, JSON…",
        (Locale::En, Msg::TipPrevResult) => "Show the previous result",
        (Locale::PtBr, Msg::TipPrevResult) => "Mostra o resultado anterior",
        (Locale::En, Msg::TipNextResult) => "Show the next result",
        (Locale::PtBr, Msg::TipNextResult) => "Mostra o próximo resultado",
        (Locale::En, Msg::TipPlanRaw) => "Switch between the plan tree and its text",
        (Locale::PtBr, Msg::TipPlanRaw) => "Alterna entre a árvore do plano e o texto",
        (Locale::En, Msg::TipResultText) => "Show the result as text (JSON)",
        (Locale::PtBr, Msg::TipResultText) => "Mostrar o resultado como texto (JSON)",
        (Locale::En, Msg::TipPlanDetails) => "Show the selected node's details",
        (Locale::PtBr, Msg::TipPlanDetails) => "Mostra os detalhes do nó selecionado",
        (Locale::En, Msg::TipPlanExpand) => "Expand or collapse the selected node",
        (Locale::PtBr, Msg::TipPlanExpand) => "Expande ou recolhe o nó selecionado",
        (Locale::En, Msg::TipCopyPlan) => "Copy the plan as text",
        (Locale::PtBr, Msg::TipCopyPlan) => "Copia o plano como texto",
        (Locale::En, Msg::TipOutputFilter) => "Filter: {filter}",
        (Locale::PtBr, Msg::TipOutputFilter) => "Filtro: {filter}",
        (Locale::En, Msg::TipOutputSearch) => "Search the log",
        (Locale::PtBr, Msg::TipOutputSearch) => "Busca no histórico",
        (Locale::En, Msg::TipGoToError) => "Jump to the error in the editor",
        (Locale::PtBr, Msg::TipGoToError) => "Vai para o erro no editor",
        (Locale::En, Msg::TipOpenInConsole) => "Open the SQL in a new console",
        (Locale::PtBr, Msg::TipOpenInConsole) => "Abre o SQL num novo console",
        (Locale::En, Msg::TipViewSql) => "Show the whole SQL",
        (Locale::PtBr, Msg::TipViewSql) => "Mostra o SQL inteiro",
        (Locale::En, Msg::TipCopySql) => "Copy the SQL",
        (Locale::PtBr, Msg::TipCopySql) => "Copia o SQL",
        (Locale::En, Msg::TipAiSend) => "Send the question to the agent",
        (Locale::PtBr, Msg::TipAiSend) => "Envia a pergunta ao agente",
        (Locale::En, Msg::TipAiStop) => "Stop the agent",
        (Locale::PtBr, Msg::TipAiStop) => "Para o agente",
        (Locale::En, Msg::TipNewConversation) => "Start a new conversation",
        (Locale::PtBr, Msg::TipNewConversation) => "Começa uma nova conversa",
        (Locale::En, Msg::TipModeReadOnly) => "Mode: Read-only · the agent only reads data",
        (Locale::PtBr, Msg::TipModeReadOnly) => "Modo: Leitura · o agente só lê dados",
        (Locale::En, Msg::TipModeFree) => "Mode: Free · the agent may change data, inside a transaction that you commit",
        (Locale::PtBr, Msg::TipModeFree) => "Modo: Livre · o agente pode alterar dados, dentro de uma transação que você confirma",
        (Locale::En, Msg::TipApiKey) => "Set the API key",
        (Locale::PtBr, Msg::TipApiKey) => "Define a chave da API",
        (Locale::En, Msg::BtnModel) => "Model",
        (Locale::PtBr, Msg::BtnModel) => "Modelo",
        (Locale::En, Msg::TipModel) => "Choose the AI model",
        (Locale::PtBr, Msg::TipModel) => "Escolhe o modelo da IA",
        (Locale::En, Msg::TipExpandCall) => "Show or hide the selected call's details",
        (Locale::PtBr, Msg::TipExpandCall) => "Mostra ou esconde os detalhes da chamada selecionada",
        (Locale::En, Msg::TipShowFiles) => "Show or hide Files",
        (Locale::PtBr, Msg::TipShowFiles) => "Mostra ou esconde Arquivos",
        (Locale::En, Msg::TipShowDatabases) => "Show or hide Databases",
        (Locale::PtBr, Msg::TipShowDatabases) => "Mostra ou esconde Bancos",
        (Locale::En, Msg::TipShowResult) => "Show or hide the Result",
        (Locale::PtBr, Msg::TipShowResult) => "Mostra ou esconde o Result",
        (Locale::En, Msg::TipShowOutput) => "Show or hide the Output",
        (Locale::PtBr, Msg::TipShowOutput) => "Mostra ou esconde o Output",
        (Locale::En, Msg::TipShowAi) => "Show or hide the AI agent",
        (Locale::PtBr, Msg::TipShowAi) => "Mostra ou esconde o agente de IA",
        (Locale::En, Msg::TipFullscreen) => "Give the editor the whole screen",
        (Locale::PtBr, Msg::TipFullscreen) => "Dá a tela inteira ao editor",
        (Locale::En, Msg::TipPalette) => "Search every command",
        (Locale::PtBr, Msg::TipPalette) => "Busca todos os comandos",
        (Locale::En, Msg::TipHelp) => "Show the keys",
        (Locale::PtBr, Msg::TipHelp) => "Mostra as teclas",
        (Locale::En, Msg::TipCase) => "Match case",
        (Locale::PtBr, Msg::TipCase) => "Diferencia maiúsculas e minúsculas",
        (Locale::En, Msg::TipWord) => "Match whole words",
        (Locale::PtBr, Msg::TipWord) => "Só palavras inteiras",
        (Locale::En, Msg::TipRegex) => "Use a regular expression",
        (Locale::PtBr, Msg::TipRegex) => "Usa expressão regular",
        (Locale::En, Msg::TipFindPrev) => "Go to the previous match",
        (Locale::PtBr, Msg::TipFindPrev) => "Vai para a ocorrência anterior",
        (Locale::En, Msg::TipFindNext) => "Go to the next match",
        (Locale::PtBr, Msg::TipFindNext) => "Vai para a próxima ocorrência",
        (Locale::En, Msg::TipFindClose) => "Close the find bar",
        (Locale::En, Msg::TipChooseConnection) => "Choose the tab's connection",
        (Locale::PtBr, Msg::TipChooseConnection) => "Escolhe a conexão da aba",
        (Locale::PtBr, Msg::TipFindClose) => "Fecha a barra de busca",
        (Locale::En, Msg::TipReplace) => "Replace this match",
        (Locale::PtBr, Msg::TipReplace) => "Substitui esta ocorrência",
        (Locale::En, Msg::TipReplaceAll) => "Replace every match",
        (Locale::PtBr, Msg::TipReplaceAll) => "Substitui todas as ocorrências",
        (Locale::En, Msg::KeyCommit) => "Commit",
        (Locale::PtBr, Msg::KeyCommit) => "Commit",
        (Locale::En, Msg::KeyRollback) => "Rollback",
        (Locale::PtBr, Msg::KeyRollback) => "Rollback",
        (Locale::En, Msg::KeyToggleTxMode) => "Toggle autocommit/manual",
        (Locale::PtBr, Msg::KeyToggleTxMode) => "Alternar autocommit/manual",
        (Locale::En, Msg::KeymapNow) => "Keymap: {name}",
        (Locale::PtBr, Msg::KeymapNow) => "Teclado: {name}",
        (Locale::En, Msg::KeymapStandardName) => "standard",
        (Locale::PtBr, Msg::KeymapStandardName) => "padrão",
        (Locale::En, Msg::KeymapVimName) => "vim",
        (Locale::PtBr, Msg::KeymapVimName) => "vim",
        (Locale::En, Msg::VimNormal) => "NORMAL",
        (Locale::PtBr, Msg::VimNormal) => "NORMAL",
        (Locale::En, Msg::VimInsert) => "INSERT",
        (Locale::PtBr, Msg::VimInsert) => "INSERÇÃO",
        (Locale::En, Msg::VimVisual) => "VISUAL",
        (Locale::PtBr, Msg::VimVisual) => "VISUAL",
        (Locale::En, Msg::VimVisualLine) => "VISUAL LINE",
        (Locale::PtBr, Msg::VimVisualLine) => "VISUAL DE LINHA",
        (Locale::En, Msg::VimVisualBlock) => "VISUAL BLOCK",
        (Locale::PtBr, Msg::VimVisualBlock) => "VISUAL DE BLOCO",
        (Locale::En, Msg::VimCountTooLarge) => "Count too large",
        (Locale::PtBr, Msg::VimCountTooLarge) => "Contador grande demais",
        (Locale::En, Msg::VimPasteStale) => "Paste dropped: the text changed while the clipboard answered",
        (Locale::PtBr, Msg::VimPasteStale) => "Colagem descartada: o texto mudou enquanto o clipboard respondia",
        (Locale::En, Msg::VimSearchWrapped) => "Search hit the end, continuing from the start",
        (Locale::PtBr, Msg::VimSearchWrapped) => "Busca chegou ao fim, continuando do início",
        (Locale::En, Msg::VimPatternNotFound) => "Pattern not found: {pattern}",
        (Locale::PtBr, Msg::VimPatternNotFound) => "Padrão não encontrado: {pattern}",
        (Locale::En, Msg::VimInvalidPattern) => "Invalid pattern: {msg}",
        (Locale::PtBr, Msg::VimInvalidPattern) => "Padrão inválido: {msg}",
        (Locale::En, Msg::VimUnknownCommand) => "Unknown command: {cmd}",
        (Locale::PtBr, Msg::VimUnknownCommand) => "Comando desconhecido: {cmd}",
        (Locale::En, Msg::VimArgumentRequired) => "Argument required",
        (Locale::PtBr, Msg::VimArgumentRequired) => "Argumento obrigatório",
        (Locale::En, Msg::VimBadRange) => "Invalid range",
        (Locale::PtBr, Msg::VimBadRange) => "Intervalo inválido",
        (Locale::En, Msg::VimBadFlags) => "Invalid flags: {flags}",
        (Locale::PtBr, Msg::VimBadFlags) => "Flags inválidas: {flags}",
        (Locale::En, Msg::VimNoVisual) => "No previous visual selection",
        (Locale::PtBr, Msg::VimNoVisual) => "Nenhuma seleção visual anterior",
        (Locale::En, Msg::VimNoPreviousPattern) => "No previous search pattern",
        (Locale::PtBr, Msg::VimNoPreviousPattern) => "Nenhum padrão de busca anterior",
        (Locale::En, Msg::VimSubstituted) => "{n} substitutions on {lines} lines",
        (Locale::PtBr, Msg::VimSubstituted) => "{n} substituições em {lines} linhas",
        (Locale::En, Msg::VimNoSuchFile) => "File not found: {path}",
        (Locale::PtBr, Msg::VimNoSuchFile) => "Arquivo não encontrado: {path}",
        (Locale::En, Msg::DestructiveDeleteNoWhere) => "DELETE without WHERE",
        (Locale::PtBr, Msg::DestructiveDeleteNoWhere) => "DELETE sem WHERE",
        (Locale::En, Msg::DestructiveUpdateNoWhere) => "UPDATE without WHERE",
        (Locale::PtBr, Msg::DestructiveUpdateNoWhere) => "UPDATE sem WHERE",
        (Locale::En | Locale::PtBr, Msg::DestructiveDrop) => "DROP",
        (Locale::En | Locale::PtBr, Msg::DestructiveTruncate) => "TRUNCATE",
        (Locale::En, Msg::ProductionTitle) => "Production connection",
        (Locale::PtBr, Msg::ProductionTitle) => "Conexão de produção",
        (Locale::En, Msg::DestructiveMore) => "… and {n} more",
        (Locale::PtBr, Msg::DestructiveMore) => "… e mais {n}",
        (Locale::En, Msg::RunCancelledByUser) => "Run cancelled",
        (Locale::PtBr, Msg::RunCancelledByUser) => "Execução cancelada",
        (Locale::En, Msg::SshResolveFailed) => "cannot resolve the server's address: {msg}",
        (Locale::PtBr, Msg::SshResolveFailed) => "não foi possível resolver o endereço do servidor: {msg}",
        (Locale::En, Msg::SshConnectFailed) => "cannot reach the server: {msg}",
        (Locale::PtBr, Msg::SshConnectFailed) => "não alcança o servidor: {msg}",
        (Locale::En, Msg::SshProxyCommandExit) => "ProxyCommand exited with code {code}",
        (Locale::PtBr, Msg::SshProxyCommandExit) => "o ProxyCommand saiu com código {code}",
        (Locale::En, Msg::SshProxyCommandKilled) => "ProxyCommand ended without an exit code",
        (Locale::PtBr, Msg::SshProxyCommandKilled) => "o ProxyCommand terminou sem código de saída",
        (Locale::En, Msg::SshHostKeyChanged) => "THE HOST KEY HAS CHANGED! Someone could be eavesdropping on you right now (man-in-the-middle attack), or the host key was just replaced. The server sent {fingerprint}; {file}:{line} has {known}. If the change is expected, check the new key (ssh-keyscan) and fix line {file}:{line}.",
        (Locale::PtBr, Msg::SshHostKeyChanged) => "A CHAVE DO HOST MUDOU! Alguém pode estar interceptando a conexão agora (possível ataque man-in-the-middle), ou a chave do host acabou de ser trocada. O servidor enviou {fingerprint}; {file}:{line} tem {known}. Se a troca é esperada, confira a chave nova (ssh-keyscan) e corrija a linha {file}:{line}.",
        (Locale::En, Msg::SshHostKeyRevoked) => "the host key {fingerprint} is marked as revoked in known_hosts",
        (Locale::PtBr, Msg::SshHostKeyRevoked) => "a chave do host {fingerprint} está marcada como revogada no known_hosts",
        (Locale::En, Msg::SshHostKeyUnknown) => "the host key {fingerprint} is not known and StrictHostKeyChecking is yes",
        (Locale::PtBr, Msg::SshHostKeyUnknown) => "a chave do host {fingerprint} não é conhecida e StrictHostKeyChecking é yes",
        (Locale::En, Msg::SshHostKeyRejected) => "the host key was not trusted",
        (Locale::PtBr, Msg::SshHostKeyRejected) => "a chave do host não foi confiada",
        (Locale::En, Msg::SshAuthFailed) => "authentication failed (tried: {tried})",
        (Locale::PtBr, Msg::SshAuthFailed) => "autenticação falhou (tentou: {tried})",
        (Locale::En, Msg::SshAuthNothingTried) => "authentication failed: no method could be tried",
        (Locale::PtBr, Msg::SshAuthNothingTried) => "autenticação falhou: nenhum método pôde ser tentado",
        (Locale::En | Locale::PtBr, Msg::SshMethodAgent) => "agent",
        (Locale::En, Msg::SshMethodAgentKeys) => "agent ({n} keys)",
        (Locale::PtBr, Msg::SshMethodAgentKeys) => "agent ({n} chaves)",
        (Locale::En, Msg::SshMethodCertificate) => "{path} (certificate)",
        (Locale::PtBr, Msg::SshMethodCertificate) => "{path} (certificado)",
        (Locale::En | Locale::PtBr, Msg::SshMethodKbd) => "keyboard-interactive",
        (Locale::En, Msg::SshMethodPassword) => "password",
        (Locale::PtBr, Msg::SshMethodPassword) => "senha",
        (Locale::En, Msg::SshAgentFailed) => "the agent is unavailable: {msg}",
        (Locale::PtBr, Msg::SshAgentFailed) => "o agent está indisponível: {msg}",
        (Locale::En, Msg::SshForwardRefused) => "the bastion could not open {host}:{port}: {reason}",
        (Locale::PtBr, Msg::SshForwardRefused) => "o bastion não conseguiu abrir {host}:{port}: {reason}",
        (Locale::En, Msg::SshLocalSocket) => "local socket {path}: {msg}",
        (Locale::PtBr, Msg::SshLocalSocket) => "socket local {path}: {msg}",
        (Locale::En, Msg::SshUnsupported) => "not supported: {what}",
        (Locale::PtBr, Msg::SshUnsupported) => "não suportado: {what}",
        (Locale::En, Msg::SshLost) => "SSH tunnel dropped: {msg}",
        (Locale::PtBr, Msg::SshLost) => "Túnel SSH caiu: {msg}",
        (Locale::En, Msg::SshNotEstablished) => "the SSH tunnel is not open",
        (Locale::PtBr, Msg::SshNotEstablished) => "o túnel SSH não está aberto",
        (Locale::En, Msg::SshServerGaveUp) => "the server ended the login while waiting for your answer; try again",
        (Locale::PtBr, Msg::SshServerGaveUp) => "o servidor encerrou o login enquanto esperava sua resposta; tente de novo",
        (Locale::En, Msg::SshDeclined) => "login given up: a question was declined",
        (Locale::PtBr, Msg::SshDeclined) => "login abandonado: uma pergunta foi recusada",
        (Locale::En, Msg::SshAuthTooMany) => "the server closed the login after too many attempts; set IdentitiesOnly yes in ~/.ssh/config or choose the key in the SSH key field",
        (Locale::PtBr, Msg::SshAuthTooMany) => "o servidor encerrou o login depois de tentativas demais; use IdentitiesOnly yes no ~/.ssh/config ou escolha a chave no campo SSH chave",
        (Locale::En, Msg::SshAuthNonInteractive) => "non-interactive authentication: BatchMode yes or SSH secrets = none keeps it from asking for a password, passphrase or code",
        (Locale::PtBr, Msg::SshAuthNonInteractive) => "autenticação não interativa: BatchMode yes ou Segredos SSH = nenhum impedem perguntar senha, passphrase ou código",
        (Locale::En, Msg::SshTimedOut) => "timed out after {secs} s",
        (Locale::PtBr, Msg::SshTimedOut) => "tempo esgotado depois de {secs} s",
        (Locale::En, Msg::SshHostKeyNotSaved) => "the host key could not be saved to {file} ({msg}); it is trusted until databasetui exits",
        (Locale::PtBr, Msg::SshHostKeyNotSaved) => "não foi possível gravar a chave do host em {file} ({msg}); ela fica confiada até o databasetui fechar",
        (Locale::En, Msg::SshIdentityMissing) => "the identity file {path} does not exist",
        (Locale::PtBr, Msg::SshIdentityMissing) => "o arquivo de identidade {path} não existe",
        (Locale::En, Msg::SshKeyUnusable) => "cannot use {path}: {msg}",
        (Locale::PtBr, Msg::SshKeyUnusable) => "não foi possível usar {path}: {msg}",
        (Locale::En, Msg::SshJumpCycle) => "ProxyJump cycle: {path}",
        (Locale::PtBr, Msg::SshJumpCycle) => "ProxyJump em ciclo: {path}",
        (Locale::En, Msg::SshTooManyHops) => "more than {max} hops (ProxyJump)",
        (Locale::PtBr, Msg::SshTooManyHops) => "mais de {max} saltos (ProxyJump)",
        (Locale::En, Msg::SshClosedByServer) => "the server closed the connection: {msg}",
        (Locale::PtBr, Msg::SshClosedByServer) => "o servidor fechou a conexão: {msg}",
        (Locale::En, Msg::SshConnectionClosed) => "the connection closed ({msg})",
        (Locale::PtBr, Msg::SshConnectionClosed) => "a conexão fechou ({msg})",
        (Locale::En, Msg::SshKeepaliveTimeout) => "the server stopped answering keepalives",
        (Locale::PtBr, Msg::SshKeepaliveTimeout) => "o servidor parou de responder aos keepalives",
        (Locale::En, Msg::SshTunnelClosed) => "the SSH connection was closed",
        (Locale::PtBr, Msg::SshTunnelClosed) => "a conexão SSH foi fechada",
        (Locale::En, Msg::SshSocketNotDir) => "not a directory",
        (Locale::PtBr, Msg::SshSocketNotDir) => "não é um diretório",
        (Locale::En, Msg::SshSocketOwner) => "belongs to another user (uid {uid})",
        (Locale::PtBr, Msg::SshSocketOwner) => "pertence a outro usuário (uid {uid})",
        (Locale::En, Msg::SshSocketMode) => "has permissions {mode}; it must be 0700",
        (Locale::PtBr, Msg::SshSocketMode) => "tem permissões {mode}; precisa ser 0700",
        (Locale::En, Msg::SshSocketTooLong) => "the path has {len} bytes; a Unix socket path must stay under {max}",
        (Locale::PtBr, Msg::SshSocketTooLong) => "o caminho tem {len} bytes; o de um socket Unix precisa ficar abaixo de {max}",
        (Locale::En, Msg::SshConfigNotUtf8) => "not valid UTF-8",
        (Locale::PtBr, Msg::SshConfigNotUtf8) => "não é UTF-8 válido",
        (Locale::En, Msg::SshConfigReadFailed) => "cannot read the file: {msg}",
        (Locale::PtBr, Msg::SshConfigReadFailed) => "não foi possível ler o arquivo: {msg}",
        (Locale::En, Msg::SshConfigIncludeCycle) => "Include cycle: {path}",
        (Locale::PtBr, Msg::SshConfigIncludeCycle) => "Include em ciclo: {path}",
        (Locale::En, Msg::SshConfigIncludeDepth) => "Include nested more than {max} levels deep",
        (Locale::PtBr, Msg::SshConfigIncludeDepth) => "Include com mais de {max} níveis",
        (Locale::En, Msg::SshConfigMissingArgument) => "{keyword} without a value",
        (Locale::PtBr, Msg::SshConfigMissingArgument) => "{keyword} sem valor",
        (Locale::En, Msg::SshConfigBadValue) => "invalid value for {keyword}: {value}",
        (Locale::PtBr, Msg::SshConfigBadValue) => "valor inválido para {keyword}: {value}",
        (Locale::En, Msg::SshConfigBadQuotes) => "unterminated quote",
        (Locale::PtBr, Msg::SshConfigBadQuotes) => "aspas sem fechamento",
        (Locale::En, Msg::SshConfigBadMatch) => "invalid Match line",
        (Locale::PtBr, Msg::SshConfigBadMatch) => "linha Match inválida",
        (Locale::En, Msg::SshConfigMatchUnsupported) => "Match {criterion} is not supported; this block is skipped",
        (Locale::PtBr, Msg::SshConfigMatchUnsupported) => "Match {criterion} não é suportado; este bloco foi ignorado",
        (Locale::En, Msg::SshConfigUnsupported) => "{keyword} is not supported and is ignored",
        (Locale::PtBr, Msg::SshConfigUnsupported) => "{keyword} não é suportado e foi ignorado",
        (Locale::En, Msg::SshConfigRefused) => {
            "{keyword} is not supported yet; the connection is refused (set it to none to proceed)"
        }
        (Locale::PtBr, Msg::SshConfigRefused) => {
            "{keyword} ainda não é suportado; a conexão foi recusada (use none para prosseguir)"
        }
        (Locale::En, Msg::SshConfigUnknownToken) => "unknown token {token} in {value}",
        (Locale::PtBr, Msg::SshConfigUnknownToken) => "token desconhecido {token} em {value}",
        (Locale::En, Msg::SshConfigUnsetVariable) => "environment variable {name} is not set ({value})",
        (Locale::PtBr, Msg::SshConfigUnsetVariable) => "a variável de ambiente {name} não está definida ({value})",
        (Locale::En, Msg::SshConfigBadVariable) => "${ without its closing brace in {value}",
        (Locale::PtBr, Msg::SshConfigBadVariable) => "${ sem a chave de fechamento em {value}",
        (Locale::En, Msg::SshConfigTokenUnsupported) => "token {token} is not supported yet ({value})",
        (Locale::PtBr, Msg::SshConfigTokenUnsupported) => "o token {token} ainda não é suportado ({value})",
        (Locale::En, Msg::SnippetsInvalid) => "snippets.toml line {line}: {msg}",
        (Locale::PtBr, Msg::SnippetsInvalid) => "snippets.toml linha {line}: {msg}",
        (Locale::En, Msg::SnippetUnclosed) => "`${` without its closing `}`",
        (Locale::PtBr, Msg::SnippetUnclosed) => "`${` sem o `}` de fechamento",
        (Locale::En, Msg::SnippetBadPlaceholder) => "malformed placeholder",
        (Locale::PtBr, Msg::SnippetBadPlaceholder) => "placeholder malformado",
        (Locale::En, Msg::SnippetUnknownDialect) => "unknown dialect \"{value}\" (use postgres, mysql or sqlite)",
        (Locale::PtBr, Msg::SnippetUnknownDialect) => "dialeto desconhecido \"{value}\" (use postgres, mysql ou sqlite)",
        (Locale::En, Msg::SnippetDescSel) => "select all rows of a table",
        (Locale::PtBr, Msg::SnippetDescSel) => "selecionar todas as linhas de uma tabela",
        (Locale::En, Msg::SnippetDescSelw) => "select with a WHERE filter",
        (Locale::PtBr, Msg::SnippetDescSelw) => "selecionar com filtro WHERE",
        (Locale::En, Msg::SnippetDescSelc) => "count the rows of a table",
        (Locale::PtBr, Msg::SnippetDescSelc) => "contar as linhas de uma tabela",
        (Locale::En, Msg::SnippetDescCnt) => "count the rows that match a condition",
        (Locale::PtBr, Msg::SnippetDescCnt) => "contar as linhas que atendem a uma condição",
        (Locale::En, Msg::SnippetDescIns) => "insert a row",
        (Locale::PtBr, Msg::SnippetDescIns) => "inserir uma linha",
        (Locale::En, Msg::SnippetDescUpd) => "update rows",
        (Locale::PtBr, Msg::SnippetDescUpd) => "atualizar linhas",
        (Locale::En, Msg::SnippetDescDel) => "delete rows",
        (Locale::PtBr, Msg::SnippetDescDel) => "apagar linhas",
        (Locale::En, Msg::SnippetDescCte) => "common table expression (WITH)",
        (Locale::PtBr, Msg::SnippetDescCte) => "expressão de tabela comum (WITH)",
        (Locale::En, Msg::SnippetDescJoin) => "inner join",
        (Locale::PtBr, Msg::SnippetDescJoin) => "junção interna (JOIN)",
        (Locale::En, Msg::SnippetDescLjoin) => "left join",
        (Locale::PtBr, Msg::SnippetDescLjoin) => "junção à esquerda (LEFT JOIN)",
        (Locale::En, Msg::SnippetDescGrp) => "group rows and count them",
        (Locale::PtBr, Msg::SnippetDescGrp) => "agrupar linhas e contá-las",
        (Locale::En, Msg::SnippetDescOrd) => "order the results",
        (Locale::PtBr, Msg::SnippetDescOrd) => "ordenar o resultado",
        (Locale::En, Msg::SnippetDescCase) => "CASE expression",
        (Locale::PtBr, Msg::SnippetDescCase) => "expressão CASE",
        (Locale::En, Msg::CompletionLoading) => "loading…",
        (Locale::PtBr, Msg::CompletionLoading) => "carregando…",
        (Locale::En, Msg::CompletionNeedsLogin) => "metadata: Ctrl+Space to connect",
        (Locale::PtBr, Msg::CompletionNeedsLogin) => "metadados: Ctrl+Space para conectar",
        (Locale::En, Msg::CompletionMetaFailed) => "metadata: error",
        (Locale::PtBr, Msg::CompletionMetaFailed) => "metadados: erro",
        (Locale::En, Msg::CompletionNoSuggestions) => "no suggestions",
        (Locale::PtBr, Msg::CompletionNoSuggestions) => "nenhuma sugestão",
        (Locale::En, Msg::CompletionMetaNotice) => "metadata of {schema}: {msg}",
        (Locale::PtBr, Msg::CompletionMetaNotice) => "metadados de {schema}: {msg}",
        (Locale::En, Msg::CompletionConnNotice) => "metadata of {conn}: {msg}",
        (Locale::PtBr, Msg::CompletionConnNotice) => "metadados de {conn}: {msg}",
        (Locale::En, Msg::KeyReloadSnippets) => "Reload snippets",
        (Locale::PtBr, Msg::KeyReloadSnippets) => "Recarregar snippets",
        (Locale::En, Msg::KeyShowJavaScript) => "Show generated JavaScript",
        (Locale::PtBr, Msg::KeyShowJavaScript) => "Mostrar o JavaScript gerado",
        (Locale::En, Msg::JavaScriptMongoOnly) => "Only a SELECT on a MongoDB connection has JavaScript to show",
        (Locale::PtBr, Msg::JavaScriptMongoOnly) => "Só um SELECT numa conexão MongoDB tem JavaScript para mostrar",
        (Locale::En, Msg::AlreadyJavaScript) => "`{part}` is already JavaScript, not a SELECT",
        (Locale::PtBr, Msg::AlreadyJavaScript) => "`{part}` já é JavaScript, e não um SELECT",
        (Locale::En, Msg::SnippetsReloaded) => "snippets reloaded",
        (Locale::PtBr, Msg::SnippetsReloaded) => "snippets recarregados",
        (Locale::En, Msg::TabWithoutConnection) => "the tab has no connection",
        (Locale::PtBr, Msg::TabWithoutConnection) => "a aba não tem conexão",
        (Locale::En | Locale::PtBr, Msg::KeyExplain) => "Explain",
        (Locale::En | Locale::PtBr, Msg::KeyExplainAnalyze) => "Explain analyze",
        (Locale::En, Msg::KeyFormat) => "Format SQL",
        (Locale::PtBr, Msg::KeyFormat) => "Formatar SQL",
        (Locale::En, Msg::Formatted) => "formatted",
        (Locale::PtBr, Msg::Formatted) => "formatado",
        (Locale::En, Msg::FormattedTab) => "formatted: {name}",
        (Locale::PtBr, Msg::FormattedTab) => "formatado: {name}",
        (Locale::En, Msg::FormattedSkipped) => {
            "formatted; {n} unsupported statements were left as they were"
        }
        (Locale::PtBr, Msg::FormattedSkipped) => {
            "formatado; {n} statements não suportados ficaram como estavam"
        }
        (Locale::En, Msg::AlreadyFormatted) => "already formatted",
        (Locale::PtBr, Msg::AlreadyFormatted) => "já está formatado",
        (Locale::En, Msg::NothingToFormat) => "nothing to format: unsupported statements",
        (Locale::PtBr, Msg::NothingToFormat) => "nada a formatar: statements não suportados",
        (Locale::En, Msg::FormatStartsInsideToken) => {
            "the selection starts inside a string or comment: nothing was formatted"
        }
        (Locale::PtBr, Msg::FormatStartsInsideToken) => {
            "a seleção começa dentro de uma string ou comentário: nada foi formatado"
        }
        (Locale::En | Locale::PtBr, Msg::PlanTitle) => "Plan",
        (Locale::En, Msg::OutputPlan) => "plan",
        (Locale::PtBr, Msg::OutputPlan) => "plano",
        (Locale::En, Msg::AlreadyExplain) => "the statement is already an EXPLAIN; run it with {key}",
        (Locale::PtBr, Msg::AlreadyExplain) => "o statement já é um EXPLAIN; rode com {key}",
        (Locale::En | Locale::PtBr, Msg::AnalyzeTitle) => "EXPLAIN ANALYZE",
        (Locale::En, Msg::AnalyzeConfirm) => {
            "These statements will really run and be undone at the end:"
        }
        (Locale::PtBr, Msg::AnalyzeConfirm) => {
            "Estes statements vão rodar de verdade e ser desfeitos no fim:"
        }
        (Locale::En, Msg::AnalyzeNonTransactional) => {
            "Non-transactional tables (MyISAM, MEMORY) are not undone."
        }
        (Locale::PtBr, Msg::AnalyzeNonTransactional) => {
            "Tabelas não transacionais (MyISAM, MEMORY) não são desfeitas."
        }
        (Locale::En, Msg::PlanEstimated) => "estimated",
        (Locale::PtBr, Msg::PlanEstimated) => "estimado",
        (Locale::En, Msg::PlanAnalyzed) => "ANALYZE undone",
        (Locale::PtBr, Msg::PlanAnalyzed) => "ANALYZE desfeito",
        (Locale::En, Msg::PlanAnalyzedRead) => "ANALYZE",
        (Locale::PtBr, Msg::PlanAnalyzedRead) => "ANALYZE",
        (Locale::En | Locale::PtBr, Msg::PlanPlanningMs) => "plan {ms} ms",
        (Locale::En | Locale::PtBr, Msg::PlanExecMs) => "exec {ms} ms",
        (Locale::En, Msg::PlanColOperation) => "Operation",
        (Locale::PtBr, Msg::PlanColOperation) => "Operação",
        (Locale::En, Msg::PlanColObject) => "Object",
        (Locale::PtBr, Msg::PlanColObject) => "Objeto",
        (Locale::En, Msg::PlanColCost) => "Cost",
        (Locale::PtBr, Msg::PlanColCost) => "Custo",
        (Locale::En, Msg::PlanColRows) => "Rows",
        (Locale::PtBr, Msg::PlanColRows) => "Linhas",
        (Locale::En, Msg::PlanColRowsActual) => "Rows est/real",
        (Locale::PtBr, Msg::PlanColRowsActual) => "Linhas est/real",
        (Locale::En | Locale::PtBr, Msg::PlanColLoops) => "Loops",
        (Locale::En, Msg::PlanColTime) => "Time",
        (Locale::PtBr, Msg::PlanColTime) => "Tempo",
        (Locale::En | Locale::PtBr, Msg::PlanColShare) => "%",
        (Locale::En, Msg::PlanFooterRaw) => "{copy} copy",
        (Locale::PtBr, Msg::PlanFooterRaw) => "{copy} copiar",
        (Locale::En, Msg::PlanFooter) => "{raw} text  {details} details  {copy} copy",
        (Locale::PtBr, Msg::PlanFooter) => "{raw} texto  {details} detalhes  {copy} copiar",
        (Locale::En, Msg::PlanNoteNoAnalyze) => "the database does not measure the plan (no ANALYZE)",
        (Locale::PtBr, Msg::PlanNoteNoAnalyze) => "o banco não mede o plano (sem ANALYZE)",
        (Locale::En, Msg::PlanNoteNoTree) => "no tree for this statement: text only",
        (Locale::PtBr, Msg::PlanNoteNoTree) => "sem árvore para este statement: só o texto",
        (Locale::En, Msg::PlanNoteUnreadable) => "could not read this plan",
        (Locale::PtBr, Msg::PlanNoteUnreadable) => "não consegui ler este plano",
        (Locale::En, Msg::PlanEmpty) => "the database returned no plan",
        (Locale::PtBr, Msg::PlanEmpty) => "o banco não devolveu plano",
        (Locale::En, Msg::PlanNoNode) => "no plan node selected",
        (Locale::PtBr, Msg::PlanNoNode) => "nenhum nó do plano selecionado",
        (Locale::En, Msg::PlanNoProps) => "(no other attributes)",
        (Locale::PtBr, Msg::PlanNoProps) => "(sem outros atributos)",
        (Locale::En, Msg::CopiedPlan) => "plan text copied",
        (Locale::PtBr, Msg::CopiedPlan) => "texto do plano copiado",
        (Locale::En, Msg::KeyPlanToggle) => "Expand / collapse plan node",
        (Locale::PtBr, Msg::KeyPlanToggle) => "Expandir / recolher nó do plano",
        (Locale::En, Msg::KeyPlanCollapse) => "Collapse plan node / parent (raw: scroll left)",
        (Locale::PtBr, Msg::KeyPlanCollapse) => "Recolher nó / ir ao pai (bruto: rolar ←)",
        (Locale::En, Msg::KeyPlanExpand) => "Expand plan node (raw: scroll right)",
        (Locale::PtBr, Msg::KeyPlanExpand) => "Expandir nó do plano (bruto: rolar →)",
        (Locale::En, Msg::KeyPlanDetails) => "Plan node details",
        (Locale::PtBr, Msg::KeyPlanDetails) => "Detalhes do nó do plano",
        (Locale::En, Msg::KeyPlanRaw) => "Plan: tree / raw text",
        (Locale::PtBr, Msg::KeyPlanRaw) => "Plano: árvore / texto bruto",
        (Locale::En, Msg::KeyResultText) => "Result: grid or text",
        (Locale::PtBr, Msg::KeyResultText) => "Resultado: grade ou texto",
        (Locale::En, Msg::KeyPlanCopyRaw) => "Copy plan text",
        (Locale::PtBr, Msg::KeyPlanCopyRaw) => "Copiar texto do plano",
        (Locale::En, Msg::WelcomeHeading) => "Welcome to databasetui!",
        (Locale::PtBr, Msg::WelcomeHeading) => "Bem-vindo ao databasetui!",
        (Locale::En, Msg::WelcomeIntro) => "Let's make a few initial settings.",
        (Locale::PtBr, Msg::WelcomeIntro) => "Vamos fazer algumas configurações iniciais.",
        (Locale::En, Msg::WelcomeLater) => "You can change any of them later in config.toml.",
        (Locale::PtBr, Msg::WelcomeLater) => "Tudo pode ser mudado depois no config.toml.",
        (Locale::En, Msg::WelcomeLanguage) => "Language",
        (Locale::PtBr, Msg::WelcomeLanguage) => "Idioma",
        (Locale::En, Msg::WelcomeTheme) => "Theme",
        (Locale::PtBr, Msg::WelcomeTheme) => "Tema",
        (Locale::En, Msg::WelcomeThemeDark) => "Dark",
        (Locale::PtBr, Msg::WelcomeThemeDark) => "Escuro",
        (Locale::En, Msg::WelcomeThemeLight) => "Light",
        (Locale::PtBr, Msg::WelcomeThemeLight) => "Claro",
        (Locale::En, Msg::WelcomeThemeHint) => "match your terminal's background",
        (Locale::PtBr, Msg::WelcomeThemeHint) => "combine com o fundo do terminal",
        (Locale::En, Msg::WelcomeKeymap) => "Keyboard",
        (Locale::PtBr, Msg::WelcomeKeymap) => "Teclado",
        (Locale::En, Msg::WelcomeKeymapStandard) => "Standard",
        (Locale::PtBr, Msg::WelcomeKeymapStandard) => "Normal",
        (Locale::En, Msg::WelcomeIcons) => "Icons",
        (Locale::PtBr, Msg::WelcomeIcons) => "Ícones",
        (Locale::En, Msg::WelcomeIconsNone) => "None",
        (Locale::PtBr, Msg::WelcomeIconsNone) => "Nenhum",
        (Locale::En, Msg::WelcomeIconsHint) => {
            "Pick the style that shows right; squares mean no Nerd Font."
        }
        (Locale::PtBr, Msg::WelcomeIconsHint) => {
            "Escolha o que aparece certo; quadrados = sem Nerd Font."
        }
        (Locale::En, Msg::WelcomeStart) => "Start",
        (Locale::PtBr, Msg::WelcomeStart) => "Começar",
        (Locale::En, Msg::WelcomeKeys) => "↑↓ move · ←→ choose · Enter next / start",
        (Locale::PtBr, Msg::WelcomeKeys) => "↑↓ mover · ←→ escolher · Enter avançar / começar",
        (Locale::En, Msg::WelcomeSaveFailed) => {
            "Could not create {path}: {msg}. The welcome screen comes back next time."
        }
        (Locale::PtBr, Msg::WelcomeSaveFailed) => {
            "Não foi possível criar {path}: {msg}. A tela de boas-vindas volta no próximo início."
        }
        (Locale::En, Msg::SqlScript) => "`{part}` does not continue the SELECT: check the spelling or, if it is JavaScript, put `;` before it.",
        (Locale::PtBr, Msg::SqlScript) => "`{part}` não continua o SELECT: confira a escrita ou, se for JavaScript, ponha `;` antes.",
        (Locale::En, Msg::SqlUnexpected) => "`{part}` is not expected here; what goes here is {wanted}.",
        (Locale::PtBr, Msg::SqlUnexpected) => "`{part}` não é esperado aqui; o que vai aqui é {wanted}.",
        (Locale::En, Msg::SqlUnfinished) => "The SELECT is not finished: {wanted} is missing.",
        (Locale::PtBr, Msg::SqlUnfinished) => "O SELECT não terminou: falta {wanted}.",
        (Locale::En, Msg::SqlWantedValue) => "a column or a value",
        (Locale::PtBr, Msg::SqlWantedValue) => "uma coluna ou um valor",
        (Locale::En, Msg::SqlWantedComparison) => "a comparison, such as `= 1`",
        (Locale::PtBr, Msg::SqlWantedComparison) => "uma comparação, como `= 1`",
        (Locale::En, Msg::SqlWantedName) => "a name (between `\"` if it is not a plain word)",
        (Locale::PtBr, Msg::SqlWantedName) => "um nome (entre `\"` se não é uma palavra simples)",
        (Locale::En, Msg::SqlWantedCollection) => "a collection (between `\"` if it is not a plain word)",
        (Locale::PtBr, Msg::SqlWantedCollection) => "uma coleção (entre `\"` se não é uma palavra simples)",
        (Locale::En, Msg::SqlWantedText) => "a text between `'`",
        (Locale::PtBr, Msg::SqlWantedText) => "um texto entre `'`",
        (Locale::En, Msg::SqlWantedCount) => "a whole number",
        (Locale::PtBr, Msg::SqlWantedCount) => "um número inteiro",
        (Locale::En, Msg::SqlWantedEither) => "`{a}` or `{b}`",
        (Locale::PtBr, Msg::SqlWantedEither) => "`{a}` ou `{b}`",
        (Locale::En, Msg::SqlWantedClause) => "another clause, or `;` to end the SELECT",
        (Locale::PtBr, Msg::SqlWantedClause) => "outra cláusula, ou `;` para terminar o SELECT",
        (Locale::En, Msg::SqlClauseOrder) => "`{part}` is repeated or out of order: FROM, JOIN, WHERE, GROUP BY, HAVING, ORDER BY, LIMIT, OFFSET.",
        (Locale::PtBr, Msg::SqlClauseOrder) => "`{part}` está repetido ou fora de ordem: FROM, JOIN, WHERE, GROUP BY, HAVING, ORDER BY, LIMIT, OFFSET.",
        (Locale::En, Msg::SqlReservedName) => "`{part}` is a word of SQL: to use it as a name, write \"{part}\", with the quotes.",
        (Locale::PtBr, Msg::SqlReservedName) => "`{part}` é uma palavra do SQL: para usar como nome, escreva \"{part}\", com as aspas.",
        (Locale::En, Msg::SqlNameEmpty) => "A name cannot be empty.",
        (Locale::PtBr, Msg::SqlNameEmpty) => "Um nome não pode ser vazio.",
        (Locale::En, Msg::SqlNameDollar) => "`{part}` cannot be a name: `$` starts an operator. Use another name, or JavaScript.",
        (Locale::PtBr, Msg::SqlNameDollar) => "`{part}` não pode ser um nome: `$` começa um operador. Use outro nome, ou JavaScript.",
        (Locale::En, Msg::SqlNameDot) => "`{part}` cannot be a name, with a dot: a path is a.b, with no quotes, and a text goes between `'`.",
        (Locale::PtBr, Msg::SqlNameDot) => "`{part}` não pode ser um nome, com ponto: um caminho é a.b, sem aspas, e um texto vai entre `'`.",
        (Locale::En, Msg::SqlNameNul) => "`{part}` cannot be a name: it has the character NUL.",
        (Locale::PtBr, Msg::SqlNameNul) => "`{part}` não pode ser um nome: tem o caractere NUL.",
        (Locale::En, Msg::SqlOddCharacter) => "`{part}` has the character {code}, not of SQL: use plain blanks, and `'` around a text.",
        (Locale::PtBr, Msg::SqlOddCharacter) => "`{part}` tem o caractere {code}, que não é do SQL: use espaços comuns, e `'` em volta de um texto.",
        (Locale::En, Msg::SqlNameCharacter) => "`{part}` has `{char}`, which a name has only between quotes: put `\"` around it.",
        (Locale::PtBr, Msg::SqlNameCharacter) => "`{part}` tem `{char}`, que um nome só tem entre aspas: ponha `\"` em volta dele.",
        (Locale::En, Msg::SqlUnclosedText) => "`{part}` starts a text that does not end: close it with `'`.",
        (Locale::PtBr, Msg::SqlUnclosedText) => "`{part}` começa um texto que não termina: feche com `'`.",
        (Locale::En, Msg::SqlUnclosedName) => "`{part}` starts a name that does not end: close it with the same quote.",
        (Locale::PtBr, Msg::SqlUnclosedName) => "`{part}` começa um nome que não termina: feche com a mesma aspa.",
        (Locale::En, Msg::SqlUnclosedComment) => "The comment does not end: close it with `*/`.",
        (Locale::PtBr, Msg::SqlUnclosedComment) => "O comentário não termina: feche com `*/`.",
        (Locale::En, Msg::SqlParameter) => "`{part}` is a parameter, which a MongoDB tab does not fill in: write the value.",
        (Locale::PtBr, Msg::SqlParameter) => "`{part}` é um parâmetro, que uma aba do MongoDB não preenche: escreva o valor.",
        (Locale::En, Msg::SqlWith) => "`WITH` is not accepted: write one SELECT, or JavaScript (`db.c.aggregate([…])`).",
        (Locale::PtBr, Msg::SqlWith) => "`WITH` não é aceito: escreva um SELECT só, ou JavaScript (`db.c.aggregate([…])`).",
        (Locale::En, Msg::SqlSetOperation) => "`{part}` is not accepted: run each SELECT, or use JavaScript (`db.c.aggregate([…])`).",
        (Locale::PtBr, Msg::SqlSetOperation) => "`{part}` não é aceito: rode cada SELECT, ou use JavaScript (`db.c.aggregate([…])`).",
        (Locale::En, Msg::SqlSubquery) => "A SELECT inside another is not accepted: use a JOIN, or JavaScript (`db.c.aggregate([…])`).",
        (Locale::PtBr, Msg::SqlSubquery) => "Um SELECT dentro de outro não é aceito: use um JOIN, ou JavaScript (`db.c.aggregate([…])`).",
        (Locale::En, Msg::SqlWindow) => "A window function (`OVER`) is not accepted: use GROUP BY, or `$setWindowFields` in JavaScript.",
        (Locale::PtBr, Msg::SqlWindow) => "Uma função de janela (`OVER`) não é aceita: use GROUP BY, ou `$setWindowFields` em JavaScript.",
        (Locale::En, Msg::SqlNoFrom) => "A SELECT needs a FROM with a collection, and no blank line before it; for a value alone, use JavaScript.",
        (Locale::PtBr, Msg::SqlNoFrom) => "Um SELECT precisa de um FROM com uma coleção, sem linha em branco antes; para um valor só, use JavaScript.",
        (Locale::En, Msg::SqlCommaJoin) => "`,` between collections is not accepted: use `JOIN … ON a.x = b.y`.",
        (Locale::PtBr, Msg::SqlCommaJoin) => "`,` entre coleções não é aceita: use `JOIN … ON a.x = b.y`.",
        (Locale::En, Msg::SqlRightJoin) => "`RIGHT JOIN` is not accepted: swap the two collections and use `LEFT JOIN`.",
        (Locale::PtBr, Msg::SqlRightJoin) => "`RIGHT JOIN` não é aceito: troque a ordem das duas coleções e use `LEFT JOIN`.",
        (Locale::En, Msg::SqlOtherJoin) => "`{part}` is not accepted: use `JOIN` or `LEFT JOIN` with an `ON`, or JavaScript.",
        (Locale::PtBr, Msg::SqlOtherJoin) => "`{part}` não é aceito: use `JOIN` ou `LEFT JOIN` com um `ON`, ou JavaScript.",
        (Locale::En, Msg::SqlJoinByName) => "`{part}` is not accepted: say the fields that match, as in `ON a.x = b.x`.",
        (Locale::PtBr, Msg::SqlJoinByName) => "`{part}` não é aceito: diga os campos que combinam, como em `ON a.x = b.x`.",
        (Locale::En, Msg::SqlArrayIndex) => "`{part}`, a position in an array, is not accepted: use JavaScript (`$arrayElemAt`).",
        (Locale::PtBr, Msg::SqlArrayIndex) => "`{part}`, uma posição num array, não é aceita: use JavaScript (`$arrayElemAt`).",
        (Locale::En, Msg::SqlCastOperator) => "`::` is not accepted: use `CAST(value AS type)`.",
        (Locale::PtBr, Msg::SqlCastOperator) => "`::` não é aceito: use `CAST(valor AS tipo)`.",
        (Locale::En, Msg::SqlCastBoolean) => "`{part}` is not accepted in CAST, as any text would be true: use `CASE WHEN a = 'yes' THEN TRUE …`.",
        (Locale::PtBr, Msg::SqlCastBoolean) => "`{part}` não é aceito no CAST, pois todo texto seria verdadeiro: use `CASE WHEN a = 'sim' THEN TRUE …`.",
        (Locale::En, Msg::SqlCastSize) => "`{part}` is not accepted: use the type with no size, and `ROUND` or `SUBSTRING` for the size.",
        (Locale::PtBr, Msg::SqlCastSize) => "`{part}` não é aceito: use o tipo sem tamanho, e `ROUND` ou `SUBSTRING` para o tamanho.",
        (Locale::En, Msg::SqlCastType) => "`{part}` is not a type of CAST here: use {list}.",
        (Locale::PtBr, Msg::SqlCastType) => "`{part}` não é um tipo do CAST aqui: use {list}.",
        (Locale::En, Msg::SqlNullComparison) => "`{part}` is never true, as nothing equals NULL: use `IS NULL` or `IS NOT NULL`.",
        (Locale::PtBr, Msg::SqlNullComparison) => "`{part}` nunca é verdadeiro, pois nada é igual a NULL: use `IS NULL` ou `IS NOT NULL`.",
        (Locale::En, Msg::SqlNullLimit) => "`{part}` has a NULL limit, which compares with nothing: compare with the other one alone.",
        (Locale::PtBr, Msg::SqlNullLimit) => "`{part}` tem um limite NULL, que não se compara com nada: compare só com o outro.",
        (Locale::En, Msg::SqlNullInNotIn) => "`NULL` in the list makes NOT IN never true: take it out and add `AND … IS NOT NULL`.",
        (Locale::PtBr, Msg::SqlNullInNotIn) => "`NULL` na lista faz o NOT IN nunca ser verdadeiro: tire-o e acrescente `AND … IS NOT NULL`.",
        (Locale::En, Msg::SqlConditionAsValue) => "`{part}` is a condition, not a value: use `CASE WHEN … THEN TRUE ELSE FALSE END`.",
        (Locale::PtBr, Msg::SqlConditionAsValue) => "`{part}` é uma condição, não um valor: use `CASE WHEN … THEN TRUE ELSE FALSE END`.",
        (Locale::En, Msg::SqlConditionInSum) => "`{part}` is a condition, and SUM and AVG take numbers: use `CASE WHEN … THEN 1 ELSE 0 END`.",
        (Locale::PtBr, Msg::SqlConditionInSum) => "`{part}` é uma condição, e SUM e AVG aceitam números: use `CASE WHEN … THEN 1 ELSE 0 END`.",
        (Locale::En, Msg::SqlConditionInCount) => "`{part}` is a condition, and a COUNT counts the false ones too: use `CASE WHEN … THEN 1 END`.",
        (Locale::PtBr, Msg::SqlConditionInCount) => "`{part}` é uma condição, e um COUNT conta também as falsas: use `CASE WHEN … THEN 1 END`.",
        (Locale::En, Msg::SqlValueAsCondition) => "`{part}` alone is not a condition: compare it, as in `a = TRUE`.",
        (Locale::PtBr, Msg::SqlValueAsCondition) => "`{part}` sozinho não é uma condição: compare, como em `a = TRUE`.",
        (Locale::En, Msg::SqlIsTruth) => "`{part}` is not accepted: use `= TRUE` or `= FALSE`, with `OR … IS NULL` to keep the empty ones.",
        (Locale::PtBr, Msg::SqlIsTruth) => "`{part}` não é aceito: use `= TRUE` ou `= FALSE`, com `OR … IS NULL` para manter os vazios.",
        (Locale::En, Msg::SqlDistinctAll) => "`{part}` is not accepted in a SELECT DISTINCT: name the columns.",
        (Locale::PtBr, Msg::SqlDistinctAll) => "`{part}` não é aceito num SELECT DISTINCT: diga as colunas.",
        (Locale::En, Msg::SqlAllExcept) => "`{part}` is not accepted: name the columns, or use JavaScript (`$unset`).",
        (Locale::PtBr, Msg::SqlAllExcept) => "`{part}` não é aceito: diga as colunas, ou use JavaScript (`$unset`).",
        (Locale::En, Msg::SqlDistinctAggregate) => "`{part}` is not accepted: only COUNT takes a DISTINCT.",
        (Locale::PtBr, Msg::SqlDistinctAggregate) => "`{part}` não é aceito: só o COUNT aceita um DISTINCT.",
        (Locale::En, Msg::SqlLikePattern) => "`{part}` is not accepted after LIKE: the pattern is a text written there, as in `LIKE 'a%'`.",
        (Locale::PtBr, Msg::SqlLikePattern) => "`{part}` não é aceito depois do LIKE: o padrão é um texto escrito ali, como em `LIKE 'a%'`.",
        (Locale::En, Msg::SqlEscape) => "`ESCAPE` is not accepted: in the pattern, `\\%` and `\\_` are the characters themselves.",
        (Locale::PtBr, Msg::SqlEscape) => "`ESCAPE` não é aceito: no padrão, `\\%` e `\\_` são os próprios caracteres.",
        (Locale::En, Msg::SqlNumber) => "`{part}` is not a number of SQL: use digits, with a dot and an exponent if needed (`1.5e3`).",
        (Locale::PtBr, Msg::SqlNumber) => "`{part}` não é um número do SQL: use dígitos, com ponto e expoente se preciso (`1.5e3`).",
        (Locale::En, Msg::SqlNumberSize) => "`{part}` does not fit in 64 bits: use `CAST('…' AS DECIMAL)`.",
        (Locale::PtBr, Msg::SqlNumberSize) => "`{part}` não cabe em 64 bits: use `CAST('…' AS DECIMAL)`.",
        (Locale::En, Msg::SqlCountSize) => "`{part}` is too many rows: the most is {n}.",
        (Locale::PtBr, Msg::SqlCountSize) => "`{part}` são linhas demais: o máximo é {n}.",
        (Locale::En, Msg::SqlDate) => "`{part}` is not a date here: write `DATE '2026-01-31'` or `TIMESTAMP '2026-01-31 10:30:00'`.",
        (Locale::PtBr, Msg::SqlDate) => "`{part}` não é uma data aqui: escreva `DATE '2026-01-31'` ou `TIMESTAMP '2026-01-31 10:30:00'`.",
        (Locale::En, Msg::SqlDateYear) => "`{part}` is outside the years a SELECT reads: from 0000 to 9999.",
        (Locale::PtBr, Msg::SqlDateYear) => "`{part}` está fora dos anos que um SELECT lê: de 0000 a 9999.",
        (Locale::En, Msg::SqlDatePrecision) => "`{part}` is too precise: a date of MongoDB has at most milliseconds.",
        (Locale::PtBr, Msg::SqlDatePrecision) => "`{part}` é preciso demais: uma data do MongoDB tem no máximo milissegundos.",
        (Locale::En, Msg::SqlObjectId) => "`{part}` is not an ObjectId, which has 24 hexadecimal digits.",
        (Locale::PtBr, Msg::SqlObjectId) => "`{part}` não é um ObjectId, que tem 24 dígitos hexadecimais.",
        (Locale::En, Msg::SqlUuid) => "`{part}` is not a UUID, such as `'123e4567-e89b-12d3-a456-426614174000'`.",
        (Locale::PtBr, Msg::SqlUuid) => "`{part}` não é um UUID, como `'123e4567-e89b-12d3-a456-426614174000'`.",
        (Locale::En, Msg::SqlInterval) => "`{part}` is not accepted here: an interval goes after a date, as in `a - INTERVAL '7 days'`.",
        (Locale::PtBr, Msg::SqlInterval) => "`{part}` não é aceito aqui: um intervalo vai depois de uma data, como em `a - INTERVAL '7 days'`.",
        (Locale::En, Msg::SqlUnit) => "`{part}` is not accepted here: use {list}.",
        (Locale::PtBr, Msg::SqlUnit) => "`{part}` não é aceito aqui: use {list}.",
        (Locale::En, Msg::SqlNullsOrder) => "`{part}` is not accepted here: MongoDB puts NULL first when ascending, and last with DESC.",
        (Locale::PtBr, Msg::SqlNullsOrder) => "`{part}` não é aceito aqui: o MongoDB põe NULL antes no crescente, e depois com DESC.",
        (Locale::En, Msg::SqlFetch) => "`FETCH` is not accepted: use `LIMIT`.",
        (Locale::PtBr, Msg::SqlFetch) => "`FETCH` não é aceito: use `LIMIT`.",
        (Locale::En, Msg::SqlLock) => "`{part}` is not accepted: MongoDB does not lock what a SELECT reads. Take it out.",
        (Locale::PtBr, Msg::SqlLock) => "`{part}` não é aceito: o MongoDB não trava o que um SELECT lê. Tire essa parte.",
        (Locale::En, Msg::SqlHint) => "`{part}` is not accepted: take it out. If it is a name, put `\"` around it.",
        (Locale::PtBr, Msg::SqlHint) => "`{part}` não é aceito: tire essa parte. Se for um nome, ponha `\"` em volta.",
        (Locale::En, Msg::SqlOperator) => "`{part}` is not accepted; the operators are `=`, `<>`, `<`, `<=`, `>`, `>=`, `+`, `-`, `*`, `/`, `%`, `||`.",
        (Locale::PtBr, Msg::SqlOperator) => "`{part}` não é aceito; os operadores são `=`, `<>`, `<`, `<=`, `>`, `>=`, `+`, `-`, `*`, `/`, `%`, `||`.",
        (Locale::En, Msg::SqlOperatorUse) => "`{part}` is not accepted: use `{other}`.",
        (Locale::PtBr, Msg::SqlOperatorUse) => "`{part}` não é aceito: use `{other}`.",
        (Locale::En, Msg::SqlRegexp) => "`{part}` is not accepted: use `LIKE '%a%'`, or `$regex` in JavaScript.",
        (Locale::PtBr, Msg::SqlRegexp) => "`{part}` não é aceito: use `LIKE '%a%'`, ou `$regex` em JavaScript.",
        (Locale::En, Msg::SqlNeedless) => "`{part}` is not accepted, and changes nothing: take it out.",
        (Locale::PtBr, Msg::SqlNeedless) => "`{part}` não é aceito, e não muda nada: tire essa parte.",
        (Locale::En, Msg::SqlEmptyList) => "`{part}` has no values: an IN needs at least one.",
        (Locale::PtBr, Msg::SqlEmptyList) => "`{part}` não tem valores: um IN precisa de pelo menos um.",
        (Locale::En, Msg::SqlEscapedQuote) => "`{part}` ends at its `\\'`: for a `'` inside a text, write `''`.",
        (Locale::PtBr, Msg::SqlEscapedQuote) => "`{part}` termina no `\\'`: para um `'` dentro de um texto, escreva `''`.",
        (Locale::En, Msg::SqlCountDistinctMany) => "`{part}` is not accepted: COUNT takes one value. Use a GROUP BY of them, or JavaScript.",
        (Locale::PtBr, Msg::SqlCountDistinctMany) => "`{part}` não é aceito: o COUNT aceita um valor. Use um GROUP BY deles, ou JavaScript.",
        (Locale::En, Msg::SqlUnknownFunction) => "`{part}` is not a function of a SELECT on MongoDB. There are: {list}.",
        (Locale::PtBr, Msg::SqlUnknownFunction) => "`{part}` não é uma função de um SELECT no MongoDB. Há: {list}.",
        (Locale::En, Msg::SqlArguments) => "`{part}` does not take these arguments: write `{part}{usage}`.",
        (Locale::PtBr, Msg::SqlArguments) => "`{part}` não aceita esses argumentos: escreva `{part}{usage}`.",
        (Locale::En, Msg::SqlTooDeep) => "The expression has more than {n} levels, one inside another: make it simpler, or use JavaScript.",
        (Locale::PtBr, Msg::SqlTooDeep) => "A expressão tem mais de {n} níveis, um dentro do outro: simplifique, ou use JavaScript.",
        (Locale::En, Msg::SqlQualifier) => "`{part}` is not what this SELECT calls the collection: use `{name}`.",
        (Locale::PtBr, Msg::SqlQualifier) => "`{part}` não é como este SELECT chama a coleção: use `{name}`.",
        (Locale::En, Msg::SqlDuplicateColumn) => "`{part}` is the name of two columns: give one of them another name with `AS`.",
        (Locale::PtBr, Msg::SqlDuplicateColumn) => "`{part}` é o nome de duas colunas: dê outro nome a uma delas com `AS`.",
        (Locale::En, Msg::SqlSecondAll) => "`{part}` is not accepted: only one column may be a `*`. Name the others.",
        (Locale::PtBr, Msg::SqlSecondAll) => "`{part}` não é aceito: só uma coluna pode ser um `*`. Diga as outras.",
        (Locale::En, Msg::SqlNoOrder) => "`{part}` is not the position of a column of this SELECT: order by the name of a field.",
        (Locale::PtBr, Msg::SqlNoOrder) => "`{part}` não é a posição de uma coluna deste SELECT: ordene pelo nome de um campo.",
        (Locale::En, Msg::SqlDateAndNumber) => "`{part}` with a date would count milliseconds: use an interval, as in `INTERVAL '7 days'`.",
        (Locale::PtBr, Msg::SqlDateAndNumber) => "`{part}` com uma data contaria milissegundos: use um intervalo, como `INTERVAL '7 days'`.",
        (Locale::En, Msg::SqlSubstringStart) => "`{part}` is not accepted: the first character of a SUBSTRING is 1.",
        (Locale::PtBr, Msg::SqlSubstringStart) => "`{part}` não é aceito: o primeiro caractere de um SUBSTRING é 1.",
        (Locale::En, Msg::SqlNotGrouped) => "`{part}` is not in the GROUP BY: add it there, or use it in an aggregate, as in `MAX(…)`.",
        (Locale::PtBr, Msg::SqlNotGrouped) => "`{part}` não está no GROUP BY: ponha lá, ou use dentro de um agregado, como em `MAX(…)`.",
        (Locale::En, Msg::SqlQuotedInHaving) => "`{part}` is a name, not in the GROUP BY. For a text, use single quotes: `'…'`.",
        (Locale::PtBr, Msg::SqlQuotedInHaving) => "`{part}` é um nome, e não está no GROUP BY. Para um texto, use aspas simples: `'…'`.",
        (Locale::En, Msg::SqlColumnInHaving) => "`{part}` is a column, which a HAVING does not see: repeat its expression, or write `{field}` for a field.",
        (Locale::PtBr, Msg::SqlColumnInHaving) => "`{part}` é uma coluna, que um HAVING não vê: repita a expressão dela, ou escreva `{field}` se é um campo.",
        (Locale::En, Msg::SqlAggregateInWhere) => "`{part}` is not accepted in a WHERE, which comes before the groups: use a HAVING.",
        (Locale::PtBr, Msg::SqlAggregateInWhere) => "`{part}` não é aceito num WHERE, que vem antes dos grupos: use um HAVING.",
        (Locale::En, Msg::SqlAggregateInGroupBy) => "`{part}` is an aggregate, not accepted in a GROUP BY: group by a field or an expression.",
        (Locale::PtBr, Msg::SqlAggregateInGroupBy) => "`{part}` é um agregado, não aceito num GROUP BY: agrupe por um campo ou uma expressão.",
        (Locale::En, Msg::SqlNestedAggregate) => "`{part}` is inside another aggregate, which is not accepted: use JavaScript, with two `$group`.",
        (Locale::PtBr, Msg::SqlNestedAggregate) => "`{part}` está dentro de outro agregado, o que não é aceito: use JavaScript, com dois `$group`.",
        (Locale::En, Msg::SqlNotANumber) => "`{part}` is not a number, which is all SUM and AVG take: use `CASE WHEN … THEN 1 END` to count.",
        (Locale::PtBr, Msg::SqlNotANumber) => "`{part}` não é um número, o único que SUM e AVG aceitam: use `CASE WHEN … THEN 1 END` para contar.",
        (Locale::En, Msg::SqlAllWithGroup) => "`{part}` is not accepted with a GROUP BY, a HAVING or an aggregate: name the columns.",
        (Locale::PtBr, Msg::SqlAllWithGroup) => "`{part}` não é aceito com um GROUP BY, um HAVING ou um agregado: diga as colunas.",
        (Locale::En, Msg::SqlColumnOrField) => "`{part}` may be a field or a column here: write `{field}`, or repeat the expression of the column.",
        (Locale::PtBr, Msg::SqlColumnOrField) => "`{part}` pode ser um campo ou uma coluna: escreva `{field}`, ou repita a expressão da coluna.",
        (Locale::En, Msg::SqlNoGroup) => "`{part}` is not the position of a column of this SELECT: group by a field or an expression.",
        (Locale::PtBr, Msg::SqlNoGroup) => "`{part}` não é a posição de uma coluna deste SELECT: agrupe por um campo ou uma expressão.",
        (Locale::En, Msg::SqlDistinctOrder) => "`{part}` is not a column of this SELECT DISTINCT: add it there, or order by one that is.",
        (Locale::PtBr, Msg::SqlDistinctOrder) => "`{part}` não é uma coluna deste SELECT DISTINCT: ponha lá, ou ordene por uma que seja.",
        (Locale::En, Msg::SqlNotACollection) => "`{part}` is none of the collections ({list}). With a JOIN, a field is written as in `{field}`.",
        (Locale::PtBr, Msg::SqlNotACollection) => "`{part}` não é uma das coleções ({list}). Com um JOIN, um campo se escreve como em `{field}`.",
        (Locale::En, Msg::SqlLaterCollection) => "`{part}` is joined after this ON, which does not see it: use it in its own ON.",
        (Locale::PtBr, Msg::SqlLaterCollection) => "`{part}` só entra depois deste ON, que não vê essa coleção: use-a no ON dela.",
        (Locale::En, Msg::SqlCollectionAsField) => "`{part}` is a collection, not a field: write one of its fields, as in `{field}`.",
        (Locale::PtBr, Msg::SqlCollectionAsField) => "`{part}` é uma coleção, não um campo: escreva um campo dela, como em `{field}`.",
        (Locale::En, Msg::SqlNoQualifierInGroup) => "`{part}` has to say its collection and be in the GROUP BY or in an aggregate, as in `{field}`.",
        (Locale::PtBr, Msg::SqlNoQualifierInGroup) => "`{part}` precisa dizer a coleção e estar no GROUP BY ou num agregado, como em `{field}`.",
        (Locale::En, Msg::SqlColumnNotSeen) => "`{part}` is a column, which is not seen here: write its expression, `{expression}`.",
        (Locale::PtBr, Msg::SqlColumnNotSeen) => "`{part}` é uma coluna, que não é vista aqui: escreva a expressão dela, `{expression}`.",
        (Locale::En, Msg::SqlColumnNotShown) => "`{part}` is a column, which is not seen here: repeat its expression.",
        (Locale::PtBr, Msg::SqlColumnNotShown) => "`{part}` é uma coluna, que não é vista aqui: repita a expressão dela.",
        (Locale::En, Msg::SqlFieldOrColumnPart) => "`{part}` may be the field `{field}` or, in the column, `{expression}`: write one of them.",
        (Locale::PtBr, Msg::SqlFieldOrColumnPart) => "`{part}` pode ser o campo `{field}` ou, na coluna, `{expression}`: escreva um deles.",
        (Locale::En, Msg::SqlConstantInGroupBy) => "`{part}` is a column with a single value: take it out of the GROUP BY, or write the field, `{field}`.",
        (Locale::PtBr, Msg::SqlConstantInGroupBy) => "`{part}` é uma coluna de um valor só: tire do GROUP BY, ou escreva o campo, `{field}`.",
        (Locale::En, Msg::SqlColumnNotSeenOrField) => "`{part}` is a column, not seen here: write its expression, `{expression}`, or the field, `{field}`.",
        (Locale::PtBr, Msg::SqlColumnNotSeenOrField) => "`{part}` é uma coluna, não vista aqui: escreva a expressão dela, `{expression}`, ou o campo, `{field}`.",
        (Locale::En, Msg::SqlAggregateOrField) => "`{part}` is `{expression}`, not accepted here: use a HAVING, or write the field, `{field}`.",
        (Locale::PtBr, Msg::SqlAggregateOrField) => "`{part}` é `{expression}`, não aceito aqui: use um HAVING, ou escreva o campo, `{field}`.",
        (Locale::En, Msg::SqlNoQualifier) => "`{part}` does not say which collection it is of, and there is a JOIN: write `{field}`.",
        (Locale::PtBr, Msg::SqlNoQualifier) => "`{part}` não diz de qual coleção é, e há um JOIN: escreva `{field}`.",
        (Locale::En, Msg::SqlQuotedNoQualifier) => "`{part}` is a name. For a text, use single quotes: `'…'`; for a field, `{field}`.",
        (Locale::PtBr, Msg::SqlQuotedNoQualifier) => "`{part}` é um nome. Para um texto, use aspas simples: `'…'`; para um campo, `{field}`.",
        (Locale::En, Msg::SqlDuplicateAlias) => "`{part}` is what this SELECT calls two collections: give one of them another alias.",
        (Locale::PtBr, Msg::SqlDuplicateAlias) => "`{part}` é como este SELECT chama duas coleções: dê outro apelido a uma delas.",
        (Locale::En, Msg::SqlNoJoinEquality) => "`{part}` has no equality of a field of each collection, as `{on}`, joined to the rest by AND.",
        (Locale::PtBr, Msg::SqlNoJoinEquality) => "`{part}` não tem uma igualdade de um campo de cada coleção, como `{on}`, ligada por AND ao resto.",
        (Locale::En, Msg::SqlAggregateInOn) => "`{part}` is not accepted in an ON, which comes before the groups: use a HAVING.",
        (Locale::PtBr, Msg::SqlAggregateInOn) => "`{part}` não é aceito num ON, que vem antes dos grupos: use um HAVING.",
        (Locale::En, Msg::SqlTextForObjectId) => "`{field}` was compared with a text. If it is an ObjectId, write `ObjectId('…')`.",
        (Locale::PtBr, Msg::SqlTextForObjectId) => "`{field}` foi comparado com um texto. Se é um ObjectId, escreva `ObjectId('…')`.",
        (Locale::En, Msg::SqlTextForDate) => "`{field}` was compared with a text. If it is a date, write `DATE '…'` or `TIMESTAMP '…'`.",
        (Locale::PtBr, Msg::SqlTextForDate) => "`{field}` foi comparado com um texto. Se é uma data, escreva `DATE '…'` ou `TIMESTAMP '…'`.",
        (Locale::En, Msg::SqlAliasInWhere) => "`{alias}`, in a WHERE or an aggregate, is a field, not the column: repeat the expression there.",
        (Locale::PtBr, Msg::SqlAliasInWhere) => "`{alias}`, num WHERE ou num agregado, é um campo, não a coluna: repita a expressão ali.",
        (Locale::En, Msg::SqlQuotedName) => "`{name}`, between double quotes, is a field. For a text, write `{text}`.",
        (Locale::PtBr, Msg::SqlQuotedName) => "`{name}`, entre aspas duplas, é um campo. Para um texto, escreva `{text}`.",
        (Locale::En, Msg::SqlCatalog) => "`{name}` is read as a collection here. To list the collections, run `show collections`.",
        (Locale::PtBr, Msg::SqlCatalog) => "`{name}` é lido como uma coleção aqui. Para listar as coleções, rode `show collections`.",
        (Locale::En, Msg::SqlInsteadOfInsert) => "`{part}` is not run here, only SELECT: to add documents use `insertOne` or `insertMany`.",
        (Locale::PtBr, Msg::SqlInsteadOfInsert) => "`{part}` não roda aqui, só SELECT: para incluir documentos use `insertOne` ou `insertMany`.",
        (Locale::En, Msg::SqlInsteadOfUpdate) => "`{part}` is not run here, only SELECT: to change documents use `updateOne` or `updateMany`.",
        (Locale::PtBr, Msg::SqlInsteadOfUpdate) => "`{part}` não roda aqui, só SELECT: para mudar documentos use `updateOne` ou `updateMany`.",
        (Locale::En, Msg::SqlInsteadOfDelete) => "`{part}` is not run here, only SELECT: to remove documents use `deleteOne` or `deleteMany`.",
        (Locale::PtBr, Msg::SqlInsteadOfDelete) => "`{part}` não roda aqui, só SELECT: para apagar documentos use `deleteOne` ou `deleteMany`.",
        (Locale::En, Msg::SqlInsteadOfCreate) => "`{part}` is not run here, only SELECT: use `db.createCollection`, or just insert a document.",
        (Locale::PtBr, Msg::SqlInsteadOfCreate) => "`{part}` não roda aqui, só SELECT: use `db.createCollection`, ou só inclua um documento.",
        (Locale::En, Msg::SqlInsteadOfDrop) => "`{part}` is not run here, only SELECT: to remove a collection use its method `drop`.",
        (Locale::PtBr, Msg::SqlInsteadOfDrop) => "`{part}` não roda aqui, só SELECT: para apagar uma coleção use o método `drop` dela.",
        (Locale::En, Msg::SqlInsteadOfAlter) => "`{part}` is not run here: a collection has no fixed columns. Change its documents with `updateMany`.",
        (Locale::PtBr, Msg::SqlInsteadOfAlter) => "`{part}` não roda aqui: uma coleção não tem colunas fixas. Mude os documentos com `updateMany`.",
        (Locale::En, Msg::SqlInsteadOfTruncate) => "`{part}` is not run here, only SELECT: to empty a collection use `deleteMany({})`.",
        (Locale::PtBr, Msg::SqlInsteadOfTruncate) => "`{part}` não roda aqui, só SELECT: para esvaziar uma coleção use `deleteMany({})`.",
        (Locale::En, Msg::SqlInsteadOfExplain) => "`{part}` is not run here: explain the SELECT alone in the app, or use `explain` on an `aggregate`.",
        (Locale::PtBr, Msg::SqlInsteadOfExplain) => "`{part}` não roda aqui: peça o plano só do SELECT no app, ou use `explain` num `aggregate`.",
        (Locale::En, Msg::SqlInsteadOfOther) => "`{part}` is not run here: of SQL, only SELECT is.",
        (Locale::PtBr, Msg::SqlInsteadOfOther) => "`{part}` não roda aqui: de SQL, só SELECT.",
        (Locale::En, Msg::SqlInsteadOfDescribe) => "`{part}` is not run here: for the fields of a collection, see a document with `findOne`.",
        (Locale::PtBr, Msg::SqlInsteadOfDescribe) => "`{part}` não roda aqui: para os campos de uma coleção, veja um documento com `findOne`.",
        (Locale::En, Msg::SqlInsteadOfIndexes) => "`{part}` is not run here: for the indexes of a collection, use its method `getIndexes`.",
        (Locale::PtBr, Msg::SqlInsteadOfIndexes) => "`{part}` não roda aqui: para os índices de uma coleção, use o método `getIndexes` dela.",
        (Locale::En, Msg::SqlShellCommand) => "The commands of the shell are in lowercase: write `{command}`.",
        (Locale::PtBr, Msg::SqlShellCommand) => "Os comandos do shell são em minúsculas: escreva `{command}`.",
        (Locale::En, Msg::SqlAfterBlankLine) => "`{part}` is a part of a SELECT, which ends at a blank line or a `;`: take out the one before it.",
        (Locale::PtBr, Msg::SqlAfterBlankLine) => "`{part}` é uma parte de um SELECT, que termina numa linha em branco ou num `;`: tire o que vem antes.",
        (Locale::En, Msg::SqlParentheses) => "To use SQL, take out the parentheses around the SELECT.",
        (Locale::PtBr, Msg::SqlParentheses) => "Para usar SQL, tire os parênteses em volta do SELECT.",
        (Locale::En, Msg::SqlHashComment) => "A comment starts with `--` or `//`, and not with `#`.",
        (Locale::PtBr, Msg::SqlHashComment) => "Um comentário começa com `--` ou `//`, e não com `#`.",
        (Locale::En, Msg::SqlOnlyTexts) => "CONCAT, LENGTH and TRIM take only texts: for a number or a date, write `CAST(… AS TEXT)`.",
        (Locale::PtBr, Msg::SqlOnlyTexts) => "CONCAT, LENGTH e TRIM só aceitam textos: para um número ou uma data, escreva `CAST(… AS TEXT)`.",
        (Locale::En, Msg::SqlNotRun) => "The SELECT could not be run: {error}",
        (Locale::PtBr, Msg::SqlNotRun) => "O SELECT não pôde ser executado: {error}",
        (Locale::En, Msg::SqlDbReplaced) => "a script gave `db` another value.",
        (Locale::PtBr, Msg::SqlDbReplaced) => "um script deu outro valor a `db`.",
        (Locale::En, Msg::SqlSelectAlone) => "To use SQL, write the columns on the same line as SELECT.",
        (Locale::PtBr, Msg::SqlSelectAlone) => "Para usar SQL, escreva as colunas na mesma linha do SELECT.",
        (Locale::En, Msg::SqlSelectSpace) => "To use SQL, write a space after SELECT.",
        (Locale::PtBr, Msg::SqlSelectSpace) => "Para usar SQL, escreva um espaço depois do SELECT.",
        (Locale::En, Msg::ResultNotesMore) => "… {key} shows all",
        (Locale::PtBr, Msg::ResultNotesMore) => "… {key} mostra tudo",
    }
}

/// Like [`tr`], replacing each `{name}` placeholder with the matching argument.
pub fn trf(msg: Msg, args: &[(&str, &dyn Display)]) -> String {
    format_template(tr(msg), args)
}

/// Like [`trf`], in locale `l` (for widgets drawn in a given locale).
pub(crate) fn textf(l: Locale, msg: Msg, args: &[(&str, &dyn Display)]) -> String {
    format_template(text(l, msg), args)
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
    fn partial_result_title_matches_output_wording() {
        for l in [Locale::En, Locale::PtBr] {
            let args: [(&str, &dyn Display); 2] = [("n", &500), ("more", &"+")];
            let title = format_template(text(l, Msg::ResultTitle), &args);
            let output = format_template(text(l, Msg::OutputRowsMore), &[("n", &500)]);
            assert!(title.contains(&output), "{title:?} vs {output:?}");
        }
    }

    /// What the status bar says of MongoDB transactions fits a terminal of
    /// 80 columns, with the default keys.
    #[test]
    fn mongo_transaction_texts_fit_the_status_bar() {
        let keys = crate::app::keys::Bindings::defaults();
        let commit = keys.key_hint(crate::app::keys::Action::Commit);
        let rollback = keys.key_hint(crate::app::keys::Action::Rollback);
        // The longest method that may run outside a transaction.
        let args: [(&str, &dyn Display); 6] = [
            ("commit", &commit),
            ("rollback", &rollback),
            ("secs", &60),
            ("op", &"findOneAndReplace"),
            ("n", &999),
            ("key", &"Alt+5"),
        ];
        for l in [Locale::En, Locale::PtBr] {
            for msg in [
                Msg::MongoTxOpened,
                Msg::MongoStandaloneNoTx,
                Msg::MongoTxExpired,
                Msg::MongoTxCheckFailed,
                Msg::MongoTxCommitNotSent,
                Msg::AiWritesExpired,
            ] {
                let said = format_template(text(l, msg), &args);
                let width = crate::result::text_width(&said);
                assert!(width <= 76, "{width}: {said}");
            }
            let counts = [
                Msg::AiWritesCountSaved,
                Msg::AiWritesCountLost,
                Msg::AiWritesCountUnknown,
            ];
            let counts = counts.map(|msg| format_template(text(l, msg), &args));
            let args: [(&str, &dyn Display); 2] =
                [("counts", &counts.join(", ")), ("key", &"Alt+5")];
            let said = format_template(text(l, Msg::AiWritesStatus), &args);
            let width = crate::result::text_width(&said);
            assert!(width <= 76, "{width}: {said}");
        }
    }

    #[test]
    fn mode_tips_name_the_mode_as_its_label_does() {
        for l in [Locale::En, Locale::PtBr] {
            for (tip, label) in [
                (Msg::TipModeReadOnly, Msg::AiModeReadOnly),
                (Msg::TipModeFree, Msg::AiModeFree),
            ] {
                let tip = text(l, tip);
                let label = text(l, label);
                assert!(tip.contains(label), "{l:?}: {tip:?} lacks {label:?}");
            }
        }
    }

    #[test]
    fn trf_replaces_named_args() {
        assert_eq!(super::format_template("{n} rows", &[("n", &3)]), "3 rows");
    }
}
