//! Key bindings: one [`Action`] enum, the default table
//! [`DEFAULT_BINDINGS`] and the effective table [`Bindings`].
//!
//! [`Bindings::build`] starts from the defaults and applies the user's
//! `[keys]` section (validated here: unknown names, unreadable keys,
//! conflicts), and is the single source of truth for dispatch
//! ([`Bindings::action_for`]), the help modal, the palette, the status-bar
//! hint and the messages that name a key. To add a shortcut: add an
//! [`Action`] variant (and to [`Action::ALL`], [`Action::title`] and
//! [`Action::config_name`]), add a [`DefaultBinding`] to
//! [`DEFAULT_BINDINGS`], and handle the action in `App::dispatch`. An
//! action reached only from the command palette goes in
//! [`Action::PALETTE_ONLY`] instead of the table.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::layout::{BottomTab, Focus};
use super::nav::{NavKeys, NavStep};
use crate::config::keys::{KeySettings, KeySpec};
use crate::config::settings::Keymap;
use crate::i18n::{tr, trf, Msg};
use crate::lang::Language;

pub use crate::editor::vim::LeaderKeys;

/// Everything a shortcut can ask the app to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// Run the statement under the cursor (or the selection).
    Run,
    /// Explain the statement under the cursor (or the selection).
    Explain,
    /// Explain and analyze the statement under the cursor (or the
    /// selection): it runs, and is undone afterwards.
    ExplainAnalyze,
    /// Format the SQL of the active tab (the selection's lines, or the
    /// whole file). Global like [`Action::Run`]: it acts on the active tab.
    Format,
    /// Cancel the running statement.
    Cancel,
    /// Commit the active tab's transaction.
    Commit,
    /// Roll back the active tab's transaction.
    Rollback,
    /// Open the connection picker.
    ChooseConnection,
    /// Open a new console tab.
    NewConsole,
    /// Close the active tab.
    CloseTab,
    /// Activate the next tab.
    NextTab,
    /// Activate the previous tab.
    PrevTab,
    /// Save the active file.
    Save,
    /// Quit the application.
    Quit,
    /// Open the help.
    Help,
    /// Show, focus or hide the Files panel.
    ToggleFiles,
    /// Show, focus or hide the Databases panel.
    ToggleDatabases,
    /// Show, focus or hide the Result panel.
    ToggleResult,
    /// Show, focus or hide the Output panel.
    ToggleOutput,
    /// Toggle the editor fullscreen.
    Fullscreen,
    /// Move focus to the next panel.
    FocusNext,
    /// Move focus to the previous panel.
    FocusPrev,
    /// Move focus to the panel on the left.
    FocusLeft,
    /// Move focus to the panel on the right.
    FocusRight,
    /// Move focus to the panel above.
    FocusUp,
    /// Move focus to the panel below.
    FocusDown,
    /// Move the left column's divider to the left.
    ResizeLeft,
    /// Move the left column's divider to the right.
    ResizeRight,
    /// Move the nearest horizontal divider up.
    ResizeUp,
    /// Move the nearest horizontal divider down.
    ResizeDown,
    /// Restore the default panel sizes (palette only).
    ResetLayout,
    /// Give focus back to the editor.
    BackToEditor,
    /// Output: switch the history filter.
    OutputFilter,
    /// Output: search the loaded history.
    OutputSearch,
    /// Output: put the editor cursor on the selected entry's error (an
    /// entry that is not an error opens its SQL in a new console instead).
    OutputGoToError,
    /// Output: open the selected SQL in a new console.
    OutputReopen,
    /// Output: view the whole SQL of the selected entry.
    OutputViewSql,
    /// Output: copy the SQL of the selected entry.
    OutputCopySql,
    /// Result: view the whole value of the selected cell.
    ViewCell,
    /// Result: show the previous result tab.
    PrevResultTab,
    /// Result: show the next result tab.
    NextResultTab,
    /// Result: copy the selected cell or range.
    CopySelection,
    /// Result: copy the selection after choosing the format.
    CopyAs,
    /// Result: export the result to a file.
    ExportResult,
    /// Result: select every loaded cell.
    ResultSelectAll,
    /// Result: select the whole columns of the selection.
    ResultSelectColumn,
    /// Result: search the loaded cells.
    ResultSearch,
    /// Result: go to the next match of the search.
    ResultNextMatch,
    /// Result: go to the previous match of the search.
    ResultPrevMatch,
    /// Result: switch between the grid and the result as text.
    ResultText,
    /// Plan: expand or collapse the selected node.
    PlanToggle,
    /// Plan: collapse the selected node, or go to its parent.
    PlanCollapse,
    /// Plan: expand the selected node.
    PlanExpand,
    /// Plan: show every attribute of the selected node.
    PlanDetails,
    /// Plan: switch between the tree and the raw text.
    PlanRaw,
    /// Plan: copy the raw text of the plan.
    PlanCopyRaw,
    /// Files: open the selected file, or expand/collapse the folder.
    FilesOpen,
    /// Files: create a file next to the selection.
    FilesNewFile,
    /// Files: create a folder next to the selection.
    FilesNewFolder,
    /// Files: rename the selected entry.
    FilesRename,
    /// Files: delete the selected entry.
    FilesDelete,
    /// Files, Databases: filter the tree.
    TreeFilter,
    /// Databases: expand or collapse the selected node.
    DbToggle,
    /// Databases: add a connection.
    DbNewConnection,
    /// Databases: edit the selected connection.
    DbEditConnection,
    /// Databases: delete the selected connection.
    DbDeleteConnection,
    /// Databases: open a console on the selected row's connection (and
    /// database).
    DbNewConsole,
    /// Reload metadata: in the Databases panel, the selected connection's
    /// or database's (`R`); elsewhere (the palette), the active tab's,
    /// without touching the tree.
    DbReload,
    /// Open the command palette.
    CommandPalette,
    /// Open the editor's find bar.
    Find,
    /// Open the editor's find and replace bar.
    Replace,
    /// Switch the editor between the standard and the vim keymap (palette
    /// only).
    ToggleKeymap,
    /// Show or hide the clickable buttons (palette only).
    ToggleButtons,
    /// Switch the active tab between autocommit and manual transactions
    /// (palette only).
    ToggleTxMode,
    /// Read `snippets.toml` again (palette only).
    ReloadSnippets,
    /// MongoDB tab: open in a new console the JavaScript that the `SELECT` under the cursor (or
    /// the selection) becomes, without running it (palette only).
    ShowJavaScript,
    /// Show, focus or hide the AI tab.
    ToggleAi,
    /// AI: send the question typed in the input line.
    AiSend,
    /// AI: drop the active tab's conversation and start a new one.
    AiNewConversation,
    /// AI: switch the agent between Read-only and Free mode.
    AiToggleMode,
    /// AI: set the provider's API key (palette only).
    AiSetKey,
    /// Choose the AI provider and model from a list.
    AiChooseModel,
    /// AI: expand or collapse the selected call.
    AiExpandCall,
    /// AI: copy the selected call's SQL.
    AiCopySql,
    /// AI: open the selected call's SQL in a new console.
    AiOpenInConsole,
}

impl Action {
    /// Every action, in the order the help lists them.
    pub const ALL: &'static [Action] = &[
        Action::Run,
        Action::Explain,
        Action::ExplainAnalyze,
        Action::Format,
        Action::Cancel,
        Action::Commit,
        Action::Rollback,
        Action::ChooseConnection,
        Action::NewConsole,
        Action::CloseTab,
        Action::NextTab,
        Action::PrevTab,
        Action::Save,
        Action::Quit,
        Action::Help,
        Action::ToggleFiles,
        Action::ToggleDatabases,
        Action::ToggleResult,
        Action::ToggleOutput,
        Action::Fullscreen,
        Action::FocusNext,
        Action::FocusPrev,
        Action::FocusLeft,
        Action::FocusRight,
        Action::FocusUp,
        Action::FocusDown,
        Action::ResizeLeft,
        Action::ResizeRight,
        Action::ResizeUp,
        Action::ResizeDown,
        Action::ResetLayout,
        Action::BackToEditor,
        Action::OutputFilter,
        Action::OutputSearch,
        Action::OutputGoToError,
        Action::OutputReopen,
        Action::OutputViewSql,
        Action::OutputCopySql,
        Action::ViewCell,
        Action::PrevResultTab,
        Action::NextResultTab,
        Action::CopySelection,
        Action::CopyAs,
        Action::ExportResult,
        Action::ResultSelectAll,
        Action::ResultSelectColumn,
        Action::ResultSearch,
        Action::ResultNextMatch,
        Action::ResultPrevMatch,
        Action::ResultText,
        Action::PlanToggle,
        Action::PlanCollapse,
        Action::PlanExpand,
        Action::PlanDetails,
        Action::PlanRaw,
        Action::PlanCopyRaw,
        Action::FilesOpen,
        Action::FilesNewFile,
        Action::FilesNewFolder,
        Action::FilesRename,
        Action::FilesDelete,
        Action::TreeFilter,
        Action::DbToggle,
        Action::DbNewConnection,
        Action::DbEditConnection,
        Action::DbDeleteConnection,
        Action::DbNewConsole,
        Action::DbReload,
        Action::CommandPalette,
        Action::Find,
        Action::Replace,
        Action::ToggleKeymap,
        Action::ToggleButtons,
        Action::ToggleTxMode,
        Action::ReloadSnippets,
        Action::ShowJavaScript,
        Action::ToggleAi,
        Action::AiSend,
        Action::AiNewConversation,
        Action::AiToggleMode,
        Action::AiSetKey,
        Action::AiChooseModel,
        Action::AiExpandCall,
        Action::AiCopySql,
        Action::AiOpenInConsole,
    ];

    /// Actions with no shortcut, reached from the command palette only.
    pub const PALETTE_ONLY: &'static [Action] = &[
        Action::ResetLayout,
        Action::ToggleKeymap,
        Action::ToggleButtons,
        Action::ToggleTxMode,
        Action::ReloadSnippets,
        Action::ShowJavaScript,
        Action::AiSetKey,
        Action::AiChooseModel,
    ];

    /// Whether the palette lists the action on a tab whose language is `lang`.
    pub fn is_for(self, lang: Language) -> bool {
        match self {
            Action::ShowJavaScript => lang == Language::MongoShell,
            _ => true,
        }
    }

    /// Description in the help and the shortcuts reference
    /// (`docs/*/reference/shortcuts.md`), where related actions share one
    /// row: the focus cycle (`Tab / Shift+Tab`) and the focus moves
    /// (`Alt+←→↑↓`). Any other action uses its [`Action::title`].
    pub fn help_title(self) -> Msg {
        match self {
            Action::FocusNext | Action::FocusPrev => Msg::KeyFocusCycle,
            Action::FocusLeft | Action::FocusRight | Action::FocusUp | Action::FocusDown => {
                Msg::KeyFocusMove
            }
            other => other.title(),
        }
    }

    /// The translated description of the action, distinct for every action
    /// (the palette lists them all).
    pub fn title(self) -> Msg {
        match self {
            Action::Run => Msg::KeyRun,
            Action::Explain => Msg::KeyExplain,
            Action::ExplainAnalyze => Msg::KeyExplainAnalyze,
            Action::Format => Msg::KeyFormat,
            Action::Cancel => Msg::KeyCancel,
            Action::Commit => Msg::KeyCommit,
            Action::Rollback => Msg::KeyRollback,
            Action::ChooseConnection => Msg::KeyConnection,
            Action::NewConsole => Msg::KeyNewConsole,
            Action::CloseTab => Msg::KeyCloseTab,
            Action::NextTab => Msg::KeyNextTab,
            Action::PrevTab => Msg::KeyPrevTab,
            Action::Save => Msg::KeySave,
            Action::Quit => Msg::KeyQuit,
            Action::Help => Msg::KeyHelp,
            Action::ToggleFiles => Msg::KeyToggleFiles,
            Action::ToggleDatabases => Msg::KeyToggleDatabases,
            Action::ToggleResult => Msg::KeyToggleResult,
            Action::ToggleOutput => Msg::KeyToggleOutput,
            Action::Fullscreen => Msg::KeyFullscreen,
            Action::FocusNext => Msg::KeyFocusNext,
            Action::FocusPrev => Msg::KeyFocusPrev,
            Action::FocusLeft => Msg::KeyFocusLeft,
            Action::FocusRight => Msg::KeyFocusRight,
            Action::FocusUp => Msg::KeyFocusUp,
            Action::FocusDown => Msg::KeyFocusDown,
            Action::ResizeLeft => Msg::KeyResizeLeft,
            Action::ResizeRight => Msg::KeyResizeRight,
            Action::ResizeUp => Msg::KeyResizeUp,
            Action::ResizeDown => Msg::KeyResizeDown,
            Action::ResetLayout => Msg::KeyResetLayout,
            Action::BackToEditor => Msg::KeyBackToEditor,
            Action::OutputFilter => Msg::KeyOutputFilter,
            Action::OutputSearch => Msg::KeyOutputSearch,
            Action::OutputGoToError => Msg::KeyGoToError,
            Action::OutputReopen => Msg::KeyReopenSql,
            Action::OutputViewSql => Msg::KeyViewSql,
            Action::OutputCopySql => Msg::KeyCopySql,
            Action::ViewCell => Msg::KeyViewCell,
            Action::PrevResultTab => Msg::KeyPrevResult,
            Action::NextResultTab => Msg::KeyNextResult,
            Action::CopySelection => Msg::KeyCopy,
            Action::CopyAs => Msg::KeyCopyAs,
            Action::ExportResult => Msg::KeyExport,
            Action::ResultSelectAll => Msg::KeySelectAll,
            Action::ResultSelectColumn => Msg::KeySelectColumn,
            Action::ResultSearch => Msg::KeyResultSearch,
            Action::ResultNextMatch => Msg::KeyNextMatch,
            Action::ResultPrevMatch => Msg::KeyPrevMatch,
            Action::ResultText => Msg::KeyResultText,
            Action::PlanToggle => Msg::KeyPlanToggle,
            Action::PlanCollapse => Msg::KeyPlanCollapse,
            Action::PlanExpand => Msg::KeyPlanExpand,
            Action::PlanDetails => Msg::KeyPlanDetails,
            Action::PlanRaw => Msg::KeyPlanRaw,
            Action::PlanCopyRaw => Msg::KeyPlanCopyRaw,
            Action::FilesOpen => Msg::KeyOpenExpand,
            Action::FilesNewFile => Msg::KeyNewFile,
            Action::FilesNewFolder => Msg::KeyNewFolder,
            Action::FilesRename => Msg::KeyRename,
            Action::FilesDelete => Msg::KeyDelete,
            Action::TreeFilter => Msg::KeyTreeFilter,
            Action::DbToggle => Msg::KeyExpand,
            Action::DbNewConnection => Msg::KeyNewConnection,
            Action::DbEditConnection => Msg::KeyEditConnection,
            Action::DbDeleteConnection => Msg::KeyDeleteConnection,
            Action::DbNewConsole => Msg::KeyNewConsoleHere,
            Action::DbReload => Msg::KeyReloadConnection,
            Action::CommandPalette => Msg::KeyCommandPalette,
            Action::Find => Msg::KeyFind,
            Action::Replace => Msg::KeyReplace,
            Action::ToggleKeymap => Msg::KeyToggleKeymap,
            Action::ToggleButtons => Msg::KeyToggleButtons,
            Action::ToggleTxMode => Msg::KeyToggleTxMode,
            Action::ReloadSnippets => Msg::KeyReloadSnippets,
            Action::ShowJavaScript => Msg::KeyShowJavaScript,
            Action::ToggleAi => Msg::KeyToggleAi,
            Action::AiSend => Msg::KeyAiSend,
            Action::AiNewConversation => Msg::KeyAiNewConversation,
            Action::AiToggleMode => Msg::KeyAiToggleMode,
            Action::AiSetKey => Msg::KeyAiSetKey,
            Action::AiChooseModel => Msg::KeyAiChooseModel,
            Action::AiExpandCall => Msg::KeyAiExpandCall,
            Action::AiCopySql => Msg::KeyAiCopySql,
            Action::AiOpenInConsole => Msg::KeyAiOpenInConsole,
        }
    }

    /// The action's name in `config.toml` (`[keys]` and the panel tables),
    /// unique within each table it belongs to ([`Action::config_tables`]).
    pub fn config_name(self) -> &'static str {
        match self {
            Action::Run => "run",
            Action::Explain => "explain",
            Action::ExplainAnalyze => "explain_analyze",
            Action::Format => "format",
            Action::Cancel => "cancel",
            Action::Commit => "commit",
            Action::Rollback => "rollback",
            Action::ChooseConnection => "choose_connection",
            Action::NewConsole => "new_console",
            Action::CloseTab => "close_tab",
            Action::NextTab => "next_tab",
            Action::PrevTab => "prev_tab",
            Action::Save => "save",
            Action::Quit => "quit",
            Action::Help => "help",
            Action::ToggleFiles => "toggle_files",
            Action::ToggleDatabases => "toggle_databases",
            Action::ToggleResult => "toggle_result",
            Action::ToggleOutput => "toggle_output",
            Action::Fullscreen => "fullscreen",
            Action::FocusNext => "focus_next",
            Action::FocusPrev => "focus_prev",
            Action::FocusLeft => "focus_left",
            Action::FocusRight => "focus_right",
            Action::FocusUp => "focus_up",
            Action::FocusDown => "focus_down",
            Action::ResizeLeft => "resize_left",
            Action::ResizeRight => "resize_right",
            Action::ResizeUp => "resize_up",
            Action::ResizeDown => "resize_down",
            Action::ResetLayout => "reset_layout",
            Action::BackToEditor => "back_to_editor",
            Action::OutputFilter => "filter",
            Action::OutputSearch => "search",
            Action::OutputGoToError => "go_to_error",
            Action::OutputReopen => "reopen",
            Action::OutputViewSql => "view_sql",
            Action::OutputCopySql => "copy_sql",
            Action::ViewCell => "view_cell",
            Action::PrevResultTab => "prev_tab",
            Action::NextResultTab => "next_tab",
            Action::CopySelection => "copy",
            Action::CopyAs => "copy_as",
            Action::ExportResult => "export",
            Action::ResultSelectAll => "select_all",
            Action::ResultSelectColumn => "select_column",
            Action::ResultSearch => "search",
            Action::ResultNextMatch => "next_match",
            Action::ResultPrevMatch => "prev_match",
            Action::ResultText => "text",
            Action::PlanToggle => "toggle",
            Action::PlanCollapse => "collapse",
            Action::PlanExpand => "expand",
            Action::PlanDetails => "details",
            Action::PlanRaw => "raw",
            Action::PlanCopyRaw => "copy_raw",
            Action::FilesOpen => "open",
            Action::FilesNewFile => "new_file",
            Action::FilesNewFolder => "new_folder",
            Action::FilesRename => "rename",
            Action::FilesDelete => "delete",
            Action::TreeFilter => "filter",
            Action::DbToggle => "toggle",
            Action::DbNewConnection => "new_connection",
            Action::DbEditConnection => "edit_connection",
            Action::DbDeleteConnection => "delete_connection",
            Action::DbNewConsole => "new_console",
            Action::DbReload => "reload",
            Action::CommandPalette => "command_palette",
            Action::Find => "find",
            Action::Replace => "replace",
            Action::ToggleKeymap => "toggle_keymap",
            Action::ToggleButtons => "toggle_buttons",
            Action::ToggleTxMode => "toggle_tx_mode",
            Action::ReloadSnippets => "reload_snippets",
            Action::ShowJavaScript => "show_javascript",
            Action::ToggleAi => "toggle_ai",
            Action::AiSend => "send",
            Action::AiNewConversation => "new_conversation",
            Action::AiToggleMode => "toggle_mode",
            Action::AiSetKey => "set_ai_key",
            Action::AiChooseModel => "choose_ai_model",
            Action::AiExpandCall => "expand_call",
            Action::AiCopySql => "copy_sql",
            Action::AiOpenInConsole => "open_in_console",
        }
    }

    /// The `config.toml` tables the action can be remapped in: those of
    /// its default bindings' scopes (in [`KeyTable::ALL`] order), or
    /// `[keys]` for a palette-only action.
    pub fn config_tables(self) -> Vec<KeyTable> {
        let tables: Vec<KeyTable> = KeyTable::ALL
            .iter()
            .copied()
            .filter(|t| {
                DEFAULT_BINDINGS
                    .iter()
                    .any(|b| b.action == self && KeyTable::of_scope(b.scope) == *t)
            })
            .collect();
        if tables.is_empty() {
            vec![KeyTable::Keys]
        } else {
            tables
        }
    }

    /// The action named `name` in `table`, if any.
    pub fn from_config(table: KeyTable, name: &str) -> Option<Action> {
        Action::ALL
            .iter()
            .copied()
            .find(|a| a.config_name() == name && a.config_tables().contains(&table))
    }
}

/// A key plus the modifiers it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    /// The key.
    pub code: KeyCode,
    /// Required `CONTROL`/`ALT` bits. On a character, `SHIFT` is required
    /// only together with one of them (`Alt+Shift+F`); on any other key it
    /// must match exactly (see [`Chord::matches`]).
    pub mods: KeyModifiers,
}

/// Why a key in `[keys]` cannot be read (see [`Chord::parse`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChordError {
    /// Nothing, or a modifier with no key after it (`Ctrl+`).
    Empty,
    /// A modifier this app does not know (`Hyper+X`).
    UnknownModifier(String),
    /// The same modifier twice (`Ctrl+Ctrl+A`).
    RepeatedModifier(String),
    /// A key name this app does not know (`F13`).
    UnknownKey(String),
    /// `Shift+` with a character that is not a letter (`Shift+1`): the
    /// character itself is what arrives.
    ShiftOnSymbol,
}

impl ChordError {
    /// The reason, in the current locale.
    pub fn message(&self) -> String {
        match self {
            ChordError::Empty => tr(Msg::KeyWhyEmpty).to_string(),
            ChordError::UnknownModifier(m) => trf(Msg::KeyWhyUnknownModifier, &[("name", m)]),
            ChordError::RepeatedModifier(m) => trf(Msg::KeyWhyRepeatedModifier, &[("name", m)]),
            ChordError::UnknownKey(k) => trf(Msg::KeyWhyUnknownKey, &[("name", k)]),
            ChordError::ShiftOnSymbol => tr(Msg::KeyWhyShiftSymbol).to_string(),
        }
    }
}

/// Named keys accepted by [`Chord::parse`] (lowercase), besides `F1`–`F12`
/// and single characters.
const KEY_NAMES: &[(&str, KeyCode)] = &[
    ("enter", KeyCode::Enter),
    ("esc", KeyCode::Esc),
    ("escape", KeyCode::Esc),
    ("tab", KeyCode::Tab),
    ("backspace", KeyCode::Backspace),
    ("delete", KeyCode::Delete),
    ("del", KeyCode::Delete),
    ("insert", KeyCode::Insert),
    ("ins", KeyCode::Insert),
    ("home", KeyCode::Home),
    ("end", KeyCode::End),
    ("pgup", KeyCode::PageUp),
    ("pageup", KeyCode::PageUp),
    ("pgdn", KeyCode::PageDown),
    ("pagedown", KeyCode::PageDown),
    ("up", KeyCode::Up),
    ("down", KeyCode::Down),
    ("left", KeyCode::Left),
    ("right", KeyCode::Right),
    ("↑", KeyCode::Up),
    ("↓", KeyCode::Down),
    ("←", KeyCode::Left),
    ("→", KeyCode::Right),
    ("space", KeyCode::Char(' ')),
];

impl Chord {
    /// A chord of `code` with `mods`.
    pub const fn new(code: KeyCode, mods: KeyModifiers) -> Chord {
        Chord { code, mods }
    }

    /// Reads a key as the help shows it: `Ctrl+`, `Alt+` and `Shift+` in
    /// any case and order, then one character, `F1`–`F12` or a key name
    /// (`Enter`, `Esc`, `Tab`, `Backspace`, `Delete`, `Insert`, `Home`,
    /// `End`, `PgUp`/`PageUp`, `PgDn`/`PageDown`, `Up`/`Down`/`Left`/
    /// `Right` or `↑↓←→`, `Space`), names in any case. `Shift+Tab` is
    /// `BackTab`; `Shift+a` is `A`, and with `Ctrl`/`Alt` the letter keeps
    /// the `SHIFT` bit (`Alt+Shift+F`). A character keeps the case it is
    /// written in, except that with `Ctrl`/`Alt` a letter is kept uppercase
    /// (`ctrl+e` is `Ctrl+E`; the case does not matter when matching).
    /// `parse(c.label()) == c` for every default chord.
    pub fn parse(s: &str) -> Result<Chord, ChordError> {
        let mut rest = s;
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        // A modifier is a word followed by `+`; whatever follows the last
        // one is the key (so `Ctrl++` is `Ctrl` and `+`).
        while let Some(i) = rest.find('+').filter(|i| *i > 0) {
            let word = &rest[..i];
            let flag = match word.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => &mut ctrl,
                "alt" => &mut alt,
                "shift" => &mut shift,
                _ => break,
            };
            if *flag {
                return Err(ChordError::RepeatedModifier(word.to_string()));
            }
            *flag = true;
            rest = &rest[i + 1..];
        }
        let code = Chord::parse_key(rest)?;
        let mut mods = KeyModifiers::NONE;
        if ctrl {
            mods |= CTRL;
        }
        if alt {
            mods |= ALT;
        }
        Ok(match code {
            KeyCode::Char(c) if shift => {
                let up = c.to_uppercase().next().unwrap_or(c);
                if up == c && c.to_lowercase().next() == Some(c) {
                    return Err(ChordError::ShiftOnSymbol);
                }
                // `Shift+a` is `A`; with Ctrl/Alt the bit stays, so `Alt+f`
                // does not trigger `Alt+Shift+F`.
                if mods.is_empty() {
                    Chord::new(KeyCode::Char(up), mods)
                } else {
                    Chord::new(KeyCode::Char(up), mods | SHIFT)
                }
            }
            KeyCode::Tab if shift => Chord::new(KeyCode::BackTab, mods),
            code if shift => Chord::new(code, mods | SHIFT),
            // With Ctrl/Alt the case does not count: the letter is kept
            // uppercase, as the defaults and the labels write it.
            KeyCode::Char(c) if !mods.is_empty() => {
                Chord::new(KeyCode::Char(c.to_ascii_uppercase()), mods)
            }
            code => Chord::new(code, mods),
        })
    }

    /// The key part of [`Chord::parse`].
    fn parse_key(s: &str) -> Result<KeyCode, ChordError> {
        let mut chars = s.chars();
        match (chars.next(), chars.next()) {
            (None, _) => return Err(ChordError::Empty),
            (Some(c), None) if !matches!(c, '↑' | '↓' | '←' | '→') => {
                return Ok(KeyCode::Char(c))
            }
            _ => {}
        }
        let lower = s.to_lowercase();
        if let Some((_, code)) = KEY_NAMES.iter().find(|(n, _)| *n == lower) {
            return Ok(*code);
        }
        if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
            if (1..=12).contains(&n) && !lower.starts_with("f0") {
                return Ok(KeyCode::F(n));
            }
        }
        // `Hyper+X`: the word before the `+` was not a modifier.
        match s.find('+').filter(|i| *i > 0) {
            Some(i) => Err(ChordError::UnknownModifier(s[..i].to_string())),
            None => Err(ChordError::UnknownKey(s.to_string())),
        }
    }

    /// Whether `k` triggers this chord: the key code matches and the
    /// `CONTROL` and `ALT` bits equal the chord's. Letters ignore case only
    /// when the chord has `CONTROL` or `ALT` (`Ctrl+T` and `Ctrl+Shift+T`
    /// both match); a plain-letter chord needs the exact character (`f` does
    /// not match `F`). On a character, `SHIFT` is ignored for chords without
    /// it (`?` arrives with it); a chord that has `SHIFT` and
    /// `CONTROL`/`ALT` (`Alt+Shift+F`) needs the uppercase character or the
    /// `SHIFT` bit on the event, so `Alt+f` does not match it. On any other
    /// key `SHIFT` must match too (`Alt+Shift+←` is not `Alt+←`), except on
    /// `BackTab`, whose `SHIFT` is implied (some terminals send the bit,
    /// others do not).
    pub fn matches(&self, k: &KeyEvent) -> bool {
        let mask = CTRL | ALT;
        match (self.code, k.code) {
            // `Alt+Shift+F` is not `Alt+f`: a chord with `SHIFT` needs the
            // uppercase character or the `SHIFT` bit on the event.
            (KeyCode::Char(a), KeyCode::Char(b)) => {
                let code_ok = if self.mods.intersects(mask) && self.mods.contains(SHIFT) {
                    a == b || (k.modifiers.contains(SHIFT) && a.eq_ignore_ascii_case(&b))
                } else if self.mods.intersects(mask) {
                    a.eq_ignore_ascii_case(&b)
                } else {
                    a == b
                };
                code_ok && (k.modifiers & mask) == (self.mods & mask)
            }
            (KeyCode::BackTab, KeyCode::BackTab) => (k.modifiers & mask) == (self.mods & mask),
            (a, b) => a == b && (k.modifiers & (mask | SHIFT)) == (self.mods & (mask | SHIFT)),
        }
    }

    /// The events this chord and another one both match stand for the
    /// same key: the code (a letter's case folded with `Ctrl`/`Alt`) and
    /// the modifiers that count for it.
    fn key_id(&self) -> (KeyCode, KeyModifiers) {
        let mask = CTRL | ALT;
        match self.code {
            KeyCode::Char(c) if self.mods.intersects(mask) => {
                (KeyCode::Char(c.to_ascii_uppercase()), self.mods & mask)
            }
            KeyCode::Char(c) => (KeyCode::Char(c), KeyModifiers::NONE),
            KeyCode::BackTab => (KeyCode::BackTab, self.mods & mask),
            code => (code, self.mods & (mask | SHIFT)),
        }
    }

    /// Whether some key press triggers both chords (`Ctrl+f` and
    /// `Ctrl+Shift+F` do; `Alt+←` and `Alt+Shift+←` do not).
    pub fn same_key(&self, other: &Chord) -> bool {
        self.key_id() == other.key_id()
    }

    /// Whether the chord is a typing or editing key (design §6.6.3): a
    /// character without `Ctrl`/`Alt`, or `Tab`, `Shift+Tab`, `Enter`,
    /// `Backspace`, `Delete`, `Esc`, an arrow, `Home`/`End` or
    /// `PgUp`/`PgDn` with no modifier but `Shift`. In `[keys]` such a key
    /// works only outside the editor.
    pub fn is_text_key(&self) -> bool {
        if self.mods.intersects(CTRL | ALT) {
            return false;
        }
        matches!(
            self.code,
            KeyCode::Char(_)
                | KeyCode::Tab
                | KeyCode::BackTab
                | KeyCode::Enter
                | KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::Esc
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::PageUp
                | KeyCode::PageDown
        )
    }

    /// The chord as shown to the user, e.g. `Ctrl+Enter`, `Ctrl+E` (a
    /// letter with `Ctrl`/`Alt` always uppercase) or `Alt+←`; read back by
    /// [`Chord::parse`].
    pub fn label(&self) -> String {
        let mut out = String::new();
        if self.mods.contains(KeyModifiers::CONTROL) {
            out.push_str("Ctrl+");
        }
        if self.mods.contains(KeyModifiers::ALT) {
            out.push_str("Alt+");
        }
        if self.mods.contains(KeyModifiers::SHIFT) && self.code != KeyCode::BackTab {
            out.push_str("Shift+");
        }
        match self.code {
            KeyCode::Char(' ') => out.push_str("Space"),
            KeyCode::Char(c) if self.mods.intersects(CTRL | ALT) => {
                out.push(c.to_ascii_uppercase())
            }
            KeyCode::Char(c) => out.push(c),
            KeyCode::F(n) => out.push_str(&format!("F{n}")),
            KeyCode::Enter => out.push_str("Enter"),
            KeyCode::Esc => out.push_str("Esc"),
            KeyCode::Tab => out.push_str("Tab"),
            KeyCode::BackTab => out.push_str("Shift+Tab"),
            KeyCode::PageDown => out.push_str("PgDn"),
            KeyCode::PageUp => out.push_str("PgUp"),
            KeyCode::Left => out.push('←'),
            KeyCode::Right => out.push('→'),
            KeyCode::Up => out.push('↑'),
            KeyCode::Down => out.push('↓'),
            other => out.push_str(&format!("{other:?}")),
        }
        out
    }
}

/// The panels that own bindings of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelScope {
    /// The Files panel.
    Files,
    /// The Databases panel.
    Databases,
    /// The Result grid.
    Result,
    /// A Result tab that shows a plan (instead of the grid).
    Plan,
    /// The Output history.
    Output,
    /// The AI tab.
    Ai,
}

/// Where a binding is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Always.
    Global,
    /// Whenever the editor does not have focus.
    OutsideEditor,
    /// Only with this panel focused (Result, Output and AI: the bottom dock
    /// focused and showing it).
    Panel(PanelScope),
}

/// The keymaps a binding is active in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keymaps {
    /// Standard and vim.
    Both,
    /// Only the standard keymap (with vim the key belongs to the engine or
    /// the navigation layer).
    StandardOnly,
}

/// One row of the default binding table ([`DEFAULT_BINDINGS`]).
#[derive(Debug, Clone, Copy)]
pub struct DefaultBinding {
    /// What the chords do.
    pub action: Action,
    /// Alternative chords for the action.
    pub chords: &'static [Chord],
    /// Where they are active.
    pub scope: Scope,
    /// Which keymaps they are active in.
    pub keymaps: Keymaps,
}

impl DefaultBinding {
    fn to_binding(self) -> Binding {
        Binding {
            action: self.action,
            chords: self.chords.to_vec(),
            scope: self.scope,
            keymaps: self.keymaps,
            user: false,
        }
    }
}

/// One row of the effective binding table ([`Bindings`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// What the chords do.
    pub action: Action,
    /// Alternative chords for the action.
    pub chords: Vec<Chord>,
    /// Where they are active.
    pub scope: Scope,
    /// Which keymaps they are active in.
    pub keymaps: Keymaps,
    /// Whether the row comes from `[keys]` (not from the defaults).
    pub user: bool,
}

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;
const ALT: KeyModifiers = KeyModifiers::ALT;
const SHIFT: KeyModifiers = KeyModifiers::SHIFT;

const fn key(code: KeyCode) -> Chord {
    Chord::new(code, NONE)
}
const fn ctrl(code: KeyCode) -> Chord {
    Chord::new(code, CTRL)
}
const fn alt(code: KeyCode) -> Chord {
    Chord::new(code, ALT)
}
const fn alt_shift(code: KeyCode) -> Chord {
    Chord::new(code, ALT.union(KeyModifiers::SHIFT))
}
const fn bind(action: Action, chords: &'static [Chord], scope: Scope) -> DefaultBinding {
    DefaultBinding {
        action,
        chords,
        scope,
        keymaps: Keymaps::Both,
    }
}
const fn standard_only(b: DefaultBinding) -> DefaultBinding {
    DefaultBinding {
        keymaps: Keymaps::StandardOnly,
        ..b
    }
}
const FILES: Scope = Scope::Panel(PanelScope::Files);
const DATABASES: Scope = Scope::Panel(PanelScope::Databases);
const RESULT: Scope = Scope::Panel(PanelScope::Result);
const PLAN: Scope = Scope::Panel(PanelScope::Plan);
const AI: Scope = Scope::Panel(PanelScope::Ai);

/// The vim keymap's keys in the help and the shortcuts reference
/// (`docs/*/reference/shortcuts.md`): `(keys, description)`. Keys separated
/// by `" / "` are separate tokens there. Shown only with the vim keymap on
/// (the reference always lists them).
pub const VIM_HELP: &[(&str, Msg)] = &[
    ("i a I A o O", Msg::VimHelpInsert),
    ("v / V / Ctrl+v", Msg::VimHelpVisual),
    ("u / Ctrl+r", Msg::VimHelpUndo),
    (".", Msg::VimHelpRepeat),
    ("gv", Msg::VimHelpReselect),
    ("/ ? n N * #", Msg::VimHelpSearch),
    ("<Space>r", Msg::VimHelpRun),
    ("<Space>e", Msg::VimHelpExplain),
    ("<Space>E", Msg::VimHelpExplainAnalyze),
    ("<Space>f", Msg::VimHelpFormat),
    ("={motion} / == / =", Msg::VimHelpFormatLines),
    (":w", Msg::VimHelpWrite),
    (":q", Msg::VimHelpQuit),
    (":q!", Msg::VimHelpQuitForce),
    (":wq", Msg::VimHelpWriteQuit),
    (":e {file}", Msg::VimHelpEdit),
    (":{N}", Msg::VimHelpGoto),
    (":s/a/b/g", Msg::VimHelpSubstitute),
    (":noh", Msg::VimHelpNoHl),
];

/// The result grid's visual keys with the vim keymap, in the help (under
/// the Result panel, with vim on) and the shortcuts reference
/// (`docs/*/reference/shortcuts.md`): `(keys, description)`. Keys
/// separated by `" / "` are separate tokens there. In visual mode the
/// navigation keys extend the selection and `y` copies it and leaves.
pub const GRID_VIM_HELP: &[(&str, Msg)] = &[
    ("v / V / Ctrl+v", Msg::GridHelpVisual),
    ("o", Msg::GridHelpOtherCorner),
    ("Esc", Msg::GridHelpLeaveVisual),
];

/// The completion list's keys in the help and the shortcuts reference
/// (`docs/*/reference/shortcuts.md`): `(keys, description)`. Keys separated
/// by `" / "` are separate tokens there. They work in both keymaps (in vim,
/// in insert mode).
pub const COMPLETION_HELP: &[(&str, Msg)] = &[
    ("Ctrl+Space / Ctrl+@", Msg::CompletionHelpOpen),
    ("Enter / Ctrl+Y", Msg::CompletionHelpAccept),
    ("Tab", Msg::CompletionHelpReplace),
    ("↑ / ↓ / Ctrl+N / Ctrl+P", Msg::CompletionHelpMove),
    ("Esc / Ctrl+E", Msg::CompletionHelpClose),
    ("prefix+Tab", Msg::CompletionHelpSnippetExpand),
    ("Tab / Shift+Tab", Msg::CompletionHelpSnippetFields),
];

/// Every default binding, in the order the help lists them. No two of them
/// conflict (see [`Bindings::build`]).
pub const DEFAULT_BINDINGS: &[DefaultBinding] = &[
    bind(
        Action::Run,
        &[key(KeyCode::F(5)), ctrl(KeyCode::Enter)],
        Scope::Global,
    ),
    bind(Action::Explain, &[ctrl(KeyCode::Char('E'))], Scope::Global),
    bind(
        Action::ExplainAnalyze,
        &[alt(KeyCode::Char('E'))],
        Scope::Global,
    ),
    // `Alt+Shift+F` exists because many Linux desktops (KDE, Xfce, Cinnamon)
    // lock the screen on `Ctrl+Alt+L`. Terminals send `Ctrl+Alt+L` as `Esc`
    // followed by `Ctrl+L`, which crossterm reads as `Ctrl+Alt+L`.
    bind(
        Action::Format,
        &[
            Chord::new(KeyCode::Char('L'), CTRL.union(ALT)),
            Chord::new(KeyCode::Char('F'), ALT.union(SHIFT)),
        ],
        Scope::Global,
    ),
    bind(Action::Cancel, &[key(KeyCode::F(9))], Scope::Global),
    bind(Action::Commit, &[key(KeyCode::F(7))], Scope::Global),
    bind(Action::Rollback, &[key(KeyCode::F(8))], Scope::Global),
    bind(
        Action::ChooseConnection,
        &[key(KeyCode::F(6))],
        Scope::Global,
    ),
    bind(
        Action::NewConsole,
        &[ctrl(KeyCode::Char('T'))],
        Scope::Global,
    ),
    bind(Action::CloseTab, &[ctrl(KeyCode::Char('W'))], Scope::Global),
    bind(Action::NextTab, &[ctrl(KeyCode::PageDown)], Scope::Global),
    bind(Action::PrevTab, &[ctrl(KeyCode::PageUp)], Scope::Global),
    bind(Action::Save, &[ctrl(KeyCode::Char('S'))], Scope::Global),
    bind(Action::Quit, &[ctrl(KeyCode::Char('Q'))], Scope::Global),
    bind(
        Action::CommandPalette,
        &[ctrl(KeyCode::Char('P'))],
        Scope::Global,
    ),
    bind(Action::Find, &[ctrl(KeyCode::Char('F'))], Scope::Global),
    // Many terminals send Ctrl+Backspace as Ctrl+H too (byte 0x08).
    bind(Action::Replace, &[ctrl(KeyCode::Char('H'))], Scope::Global),
    bind(Action::Help, &[key(KeyCode::F(12))], Scope::Global),
    bind(
        Action::Help,
        &[key(KeyCode::Char('?'))],
        Scope::OutsideEditor,
    ),
    bind(
        Action::ToggleFiles,
        &[key(KeyCode::F(1)), alt(KeyCode::Char('1'))],
        Scope::Global,
    ),
    bind(
        Action::ToggleDatabases,
        &[key(KeyCode::F(2)), alt(KeyCode::Char('2'))],
        Scope::Global,
    ),
    bind(
        Action::ToggleResult,
        &[key(KeyCode::F(3)), alt(KeyCode::Char('3'))],
        Scope::Global,
    ),
    bind(
        Action::ToggleOutput,
        &[key(KeyCode::F(4)), alt(KeyCode::Char('4'))],
        Scope::Global,
    ),
    bind(Action::ToggleAi, &[alt(KeyCode::Char('5'))], Scope::Global),
    bind(
        Action::Fullscreen,
        &[key(KeyCode::F(11)), alt(KeyCode::Char('M'))],
        Scope::Global,
    ),
    bind(
        Action::FocusNext,
        &[key(KeyCode::Tab)],
        Scope::OutsideEditor,
    ),
    bind(
        Action::FocusPrev,
        &[key(KeyCode::BackTab)],
        Scope::OutsideEditor,
    ),
    bind(Action::FocusLeft, &[alt(KeyCode::Left)], Scope::Global),
    bind(Action::FocusRight, &[alt(KeyCode::Right)], Scope::Global),
    bind(Action::FocusUp, &[alt(KeyCode::Up)], Scope::Global),
    bind(Action::FocusDown, &[alt(KeyCode::Down)], Scope::Global),
    bind(
        Action::ResizeLeft,
        &[alt_shift(KeyCode::Left)],
        Scope::Global,
    ),
    bind(
        Action::ResizeRight,
        &[alt_shift(KeyCode::Right)],
        Scope::Global,
    ),
    bind(Action::ResizeUp, &[alt_shift(KeyCode::Up)], Scope::Global),
    bind(
        Action::ResizeDown,
        &[alt_shift(KeyCode::Down)],
        Scope::Global,
    ),
    // With vim, `Esc` in a panel cancels what is pending and keeps the
    // focus there.
    standard_only(bind(
        Action::BackToEditor,
        &[key(KeyCode::Esc)],
        Scope::OutsideEditor,
    )),
    bind(Action::FilesOpen, &[key(KeyCode::Enter)], FILES),
    bind(Action::FilesNewFile, &[key(KeyCode::Char('a'))], FILES),
    bind(Action::FilesNewFolder, &[key(KeyCode::Char('A'))], FILES),
    bind(Action::FilesRename, &[key(KeyCode::Char('r'))], FILES),
    bind(Action::FilesDelete, &[key(KeyCode::Char('d'))], FILES),
    bind(Action::TreeFilter, &[key(KeyCode::Char('/'))], FILES),
    bind(Action::TreeFilter, &[key(KeyCode::Char('/'))], DATABASES),
    bind(Action::DbToggle, &[key(KeyCode::Enter)], DATABASES),
    bind(
        Action::DbNewConnection,
        &[key(KeyCode::Char('a'))],
        DATABASES,
    ),
    bind(
        Action::DbEditConnection,
        &[key(KeyCode::Char('e'))],
        DATABASES,
    ),
    bind(
        Action::DbDeleteConnection,
        &[key(KeyCode::Char('d'))],
        DATABASES,
    ),
    bind(Action::DbNewConsole, &[key(KeyCode::Char('n'))], DATABASES),
    bind(Action::DbReload, &[key(KeyCode::Char('R'))], DATABASES),
    bind(
        Action::PrevResultTab,
        &[key(KeyCode::Char('['))],
        Scope::Panel(PanelScope::Result),
    ),
    bind(
        Action::NextResultTab,
        &[key(KeyCode::Char(']'))],
        Scope::Panel(PanelScope::Result),
    ),
    bind(
        Action::CopySelection,
        &[key(KeyCode::Char('y')), ctrl(KeyCode::Char('C'))],
        Scope::Panel(PanelScope::Result),
    ),
    bind(
        Action::CopyAs,
        &[key(KeyCode::Char('Y'))],
        Scope::Panel(PanelScope::Result),
    ),
    bind(
        Action::ExportResult,
        &[key(KeyCode::Char('e'))],
        Scope::Panel(PanelScope::Result),
    ),
    bind(
        Action::OutputGoToError,
        &[key(KeyCode::Enter)],
        Scope::Panel(PanelScope::Output),
    ),
    bind(
        Action::OutputReopen,
        &[key(KeyCode::Char('o'))],
        Scope::Panel(PanelScope::Output),
    ),
    bind(
        Action::OutputFilter,
        &[key(KeyCode::Char('f'))],
        Scope::Panel(PanelScope::Output),
    ),
    bind(
        Action::OutputSearch,
        &[key(KeyCode::Char('/'))],
        Scope::Panel(PanelScope::Output),
    ),
    bind(
        Action::OutputViewSql,
        &[key(KeyCode::Char('v'))],
        Scope::Panel(PanelScope::Output),
    ),
    bind(
        Action::OutputCopySql,
        &[key(KeyCode::Char('y'))],
        Scope::Panel(PanelScope::Output),
    ),
    bind(
        Action::ViewCell,
        &[key(KeyCode::Enter)],
        Scope::Panel(PanelScope::Result),
    ),
    bind(Action::ResultSelectAll, &[ctrl(KeyCode::Char('A'))], RESULT),
    bind(
        Action::ResultSelectColumn,
        &[ctrl(KeyCode::Char(' '))],
        RESULT,
    ),
    bind(Action::ResultSearch, &[key(KeyCode::Char('/'))], RESULT),
    bind(Action::ResultNextMatch, &[key(KeyCode::Char('n'))], RESULT),
    bind(Action::ResultPrevMatch, &[key(KeyCode::Char('N'))], RESULT),
    bind(Action::ResultText, &[key(KeyCode::Char('t'))], RESULT),
    // A plan tab has no grid: its own keys, plus the tab switches.
    bind(Action::PrevResultTab, &[key(KeyCode::Char('['))], PLAN),
    bind(Action::NextResultTab, &[key(KeyCode::Char(']'))], PLAN),
    bind(Action::PlanToggle, &[key(KeyCode::Enter)], PLAN),
    bind(
        Action::PlanCollapse,
        &[key(KeyCode::Left), key(KeyCode::Char('h'))],
        PLAN,
    ),
    bind(
        Action::PlanExpand,
        &[key(KeyCode::Right), key(KeyCode::Char('l'))],
        PLAN,
    ),
    bind(Action::PlanDetails, &[key(KeyCode::Char('v'))], PLAN),
    bind(Action::PlanRaw, &[key(KeyCode::Char('r'))], PLAN),
    bind(Action::PlanCopyRaw, &[key(KeyCode::Char('y'))], PLAN),
    // The AI tab's input line takes the typing keys first; `Space`, `y`
    // and `o` act only on a selected call (`↑` with the input empty).
    bind(Action::AiSend, &[key(KeyCode::Enter)], AI),
    bind(Action::AiNewConversation, &[ctrl(KeyCode::Char('N'))], AI),
    bind(Action::AiToggleMode, &[ctrl(KeyCode::Char('L'))], AI),
    bind(Action::AiExpandCall, &[key(KeyCode::Char(' '))], AI),
    bind(Action::AiCopySql, &[key(KeyCode::Char('y'))], AI),
    bind(Action::AiOpenInConsole, &[key(KeyCode::Char('o'))], AI),
];

/// What decides which scopes are active for a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyContext {
    /// The focused panel.
    pub focus: Focus,
    /// The tab shown in the bottom dock, if any.
    pub bottom: Option<BottomTab>,
    /// Whether the vim keymap is on.
    pub vim: bool,
    /// Whether the result tab shown holds a plan (its keys replace the
    /// grid's).
    pub plan: bool,
}

impl Scope {
    fn active(self, cx: KeyContext) -> bool {
        match self {
            Scope::Global => true,
            Scope::OutsideEditor => cx.focus != Focus::Editor,
            Scope::Panel(PanelScope::Files) => cx.focus == Focus::Files,
            Scope::Panel(PanelScope::Databases) => cx.focus == Focus::Databases,
            Scope::Panel(PanelScope::Result) => {
                cx.focus == Focus::Bottom && cx.bottom == Some(BottomTab::Result) && !cx.plan
            }
            Scope::Panel(PanelScope::Plan) => {
                cx.focus == Focus::Bottom && cx.bottom == Some(BottomTab::Result) && cx.plan
            }
            Scope::Panel(PanelScope::Output) => {
                cx.focus == Focus::Bottom && cx.bottom == Some(BottomTab::Output)
            }
            Scope::Panel(PanelScope::Ai) => {
                cx.focus == Focus::Bottom && cx.bottom == Some(BottomTab::Ai)
            }
        }
    }
}

impl Keymaps {
    fn active(self, cx: KeyContext) -> bool {
        match self {
            Keymaps::Both => true,
            Keymaps::StandardOnly => !cx.vim,
        }
    }
}

impl Scope {
    /// Whether both scopes can be active at once (plan decision 4):
    /// `Global` overlaps everything, `OutsideEditor` every scope but the
    /// editor (itself and the panels), and a panel only itself (`Result`
    /// and `Plan` are never active together).
    pub fn overlaps(self, other: Scope) -> bool {
        match (self, other) {
            (Scope::Global, _) | (_, Scope::Global) => true,
            (Scope::OutsideEditor, _) | (_, Scope::OutsideEditor) => true,
            (Scope::Panel(a), Scope::Panel(b)) => a == b,
        }
    }
}

/// A table of the `[keys]` section of `config.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyTable {
    /// `[keys]`: the global and outside-the-editor actions.
    Keys,
    /// `[keys.files]`.
    Files,
    /// `[keys.databases]`.
    Databases,
    /// `[keys.result]`.
    Result,
    /// `[keys.plan]`.
    Plan,
    /// `[keys.output]`.
    Output,
    /// `[keys.ai]`.
    Ai,
    /// `[keys.vim]`: the leader and the keys after it.
    Vim,
}

impl KeyTable {
    /// Every table, in the order warnings and the remapping-keys page
    /// (`docs/*/customization/remapping-keys.md`) list them.
    pub const ALL: &'static [KeyTable] = &[
        KeyTable::Keys,
        KeyTable::Files,
        KeyTable::Databases,
        KeyTable::Result,
        KeyTable::Plan,
        KeyTable::Output,
        KeyTable::Ai,
        KeyTable::Vim,
    ];

    /// The table's full name, as in `[keys.files]` (`keys` for `[keys]`).
    pub fn name(self) -> &'static str {
        match self {
            KeyTable::Keys => "keys",
            KeyTable::Files => "keys.files",
            KeyTable::Databases => "keys.databases",
            KeyTable::Result => "keys.result",
            KeyTable::Plan => "keys.plan",
            KeyTable::Output => "keys.output",
            KeyTable::Ai => "keys.ai",
            KeyTable::Vim => "keys.vim",
        }
    }

    /// The table a binding of `scope` is remapped in.
    pub fn of_scope(scope: Scope) -> KeyTable {
        match scope {
            Scope::Global | Scope::OutsideEditor => KeyTable::Keys,
            Scope::Panel(PanelScope::Files) => KeyTable::Files,
            Scope::Panel(PanelScope::Databases) => KeyTable::Databases,
            Scope::Panel(PanelScope::Result) => KeyTable::Result,
            Scope::Panel(PanelScope::Plan) => KeyTable::Plan,
            Scope::Panel(PanelScope::Output) => KeyTable::Output,
            Scope::Panel(PanelScope::Ai) => KeyTable::Ai,
        }
    }

    /// The table called `name` (its full name), if any.
    pub fn from_name(name: &str) -> Option<KeyTable> {
        KeyTable::ALL.iter().copied().find(|t| t.name() == name)
    }

    /// The scope of a user key in this table (plan decision 3): in
    /// `[keys]`, a typing key works outside the editor only, any other
    /// key everywhere; in a panel table, in that panel. `None` for
    /// `[keys.vim]`.
    fn scope_for(self, c: &Chord) -> Option<Scope> {
        Some(match self {
            KeyTable::Keys if c.is_text_key() => Scope::OutsideEditor,
            KeyTable::Keys => Scope::Global,
            KeyTable::Files => Scope::Panel(PanelScope::Files),
            KeyTable::Databases => Scope::Panel(PanelScope::Databases),
            KeyTable::Result => Scope::Panel(PanelScope::Result),
            KeyTable::Plan => Scope::Panel(PanelScope::Plan),
            KeyTable::Output => Scope::Panel(PanelScope::Output),
            KeyTable::Ai => Scope::Panel(PanelScope::Ai),
            KeyTable::Vim => return None,
        })
    }
}

/// The names of `[keys.vim]`, in the order conflicts are looked for.
pub const VIM_KEY_NAMES: &[&str] = &["leader", "run", "explain", "explain_analyze", "format"];

/// The `Ctrl` letters the vim keymap uses: a global user key on one of
/// them hides that vim command (design §6.6.3).
const VIM_CTRL_LETTERS: &str = "DUROVIAXNPEYWHTBF";

/// A valid `[keys]` entry of a known action.
#[derive(Debug, Clone)]
struct UserEntry {
    table: KeyTable,
    action: Action,
    chords: Vec<Chord>,
}

impl UserEntry {
    /// The rows the entry adds: one per chord (a `[keys]` entry may mix
    /// global and outside-the-editor keys).
    fn rows(&self) -> impl Iterator<Item = Binding> + '_ {
        self.chords.iter().filter_map(|c| {
            let scope = self.table.scope_for(c)?;
            // With vim, `Esc` in a panel cancels what is pending there.
            let keymaps =
                if self.action == Action::BackToEditor && *c == Chord::new(KeyCode::Esc, NONE) {
                    Keymaps::StandardOnly
                } else {
                    Keymaps::Both
                };
            Some(Binding {
                action: self.action,
                chords: vec![*c],
                scope,
                keymaps,
                user: true,
            })
        })
    }
}

/// The full name (`keys.files.rename`) of the action a row binds.
fn row_name(b: &Binding) -> String {
    format!(
        "{}.{}",
        KeyTable::of_scope(b.scope).name(),
        b.action.config_name()
    )
}

/// The keys of `spec`, every one readable and none repeated; otherwise the
/// offending text and why.
fn parse_spec(spec: &KeySpec) -> Result<Vec<Chord>, (String, String)> {
    let texts: Vec<&str> = match spec {
        KeySpec::One(s) => vec![s.as_str()],
        KeySpec::Many(v) => v.iter().map(String::as_str).collect(),
        KeySpec::Invalid(raw) => return Err((raw.clone(), tr(Msg::KeyWhyNotAKey).to_string())),
    };
    let mut chords: Vec<Chord> = Vec::new();
    for t in texts {
        let c = Chord::parse(t).map_err(|e| (t.to_string(), e.message()))?;
        if chords.iter().any(|x| x.same_key(&c)) {
            return Err((t.to_string(), tr(Msg::KeyWhyRepeated).to_string()));
        }
        chords.push(c);
    }
    Ok(chords)
}

/// The effective binding table: the defaults with the user's `[keys]`
/// applied, and the vim leader keys. Built once at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bindings {
    entries: Vec<Binding>,
    vim: LeaderKeys,
}

impl Default for Bindings {
    fn default() -> Self {
        Bindings::defaults()
    }
}

impl Bindings {
    /// The default table ([`DEFAULT_BINDINGS`] and the default leader).
    pub fn defaults() -> Bindings {
        Bindings {
            entries: DEFAULT_BINDINGS.iter().map(|b| b.to_binding()).collect(),
            vim: LeaderKeys::default(),
        }
    }

    /// Builds the table from the defaults and `keys` (design §6.6.3). Every
    /// problem gives a warning (already in the current locale) and the
    /// entry is ignored as a whole, the action keeping its default keys:
    /// an unknown table or action, a key that cannot be read or is
    /// repeated, and a conflict (the same key on two actions whose scopes
    /// can be active at once; plan decision 4), resolved by `resolve`:
    /// conflicts with another action's default key first (the user's entry
    /// goes), then between two user entries (the later one in table order,
    /// [`KeyTable::ALL`] then [`Action::ALL`], goes). The warnings describe
    /// the final table. Informative warnings, the key still winning: with
    /// `keymap` vim, a user's global `Ctrl` key the vim keymap also uses;
    /// with the standard keymap, a global key on one of the editor's
    /// editing keys (`Ctrl+Z/Y/X/C/V/A`, `Ctrl+Space`); and a key the
    /// panels' navigation reads (see `is_nav_key`) that works in a panel.
    pub fn build(keys: &KeySettings, keymap: Keymap) -> (Bindings, Vec<String>) {
        let mut warnings = Vec::new();
        for t in &keys.not_tables {
            warnings.push(trf(Msg::KeysNotATable, &[("table", t)]));
        }
        for t in keys.tables.keys() {
            if KeyTable::from_name(t).is_none() {
                warnings.push(trf(Msg::KeysUnknownTable, &[("table", t)]));
            }
        }
        for table in KeyTable::ALL.iter().filter(|t| **t != KeyTable::Vim) {
            let Some(entries) = keys.tables.get(table.name()) else {
                continue;
            };
            for name in entries.keys() {
                let sub = format!("{}.{name}", KeyTable::Keys.name());
                if *table == KeyTable::Keys && KeyTable::from_name(&sub).is_some() {
                    warnings.push(trf(Msg::KeysNotATable, &[("table", &sub)]));
                } else if Action::from_config(*table, name).is_none() {
                    warnings.push(trf(
                        Msg::KeysUnknownAction,
                        &[("name", name), ("table", &table.name())],
                    ));
                }
            }
        }
        // Table-major order (the remapping-keys page's): it decides between
        // two user entries.
        let mut users = Vec::new();
        for table in KeyTable::ALL.iter().copied() {
            for a in Action::ALL
                .iter()
                .filter(|a| a.config_tables().contains(&table))
            {
                let Some(spec) = keys
                    .tables
                    .get(table.name())
                    .and_then(|e| e.get(a.config_name()))
                else {
                    continue;
                };
                match parse_spec(spec) {
                    Ok(chords) => users.push(UserEntry {
                        table,
                        action: *a,
                        chords,
                    }),
                    Err((key, why)) => warnings.push(trf(
                        Msg::KeysBadKey,
                        &[
                            ("key", &key),
                            ("table", &table.name()),
                            ("name", &a.config_name()),
                            ("why", &why),
                        ],
                    )),
                }
            }
        }
        let (active, dropped) = resolve(users.len(), |on| clashes(&users, on));
        for (i, clash) in dropped {
            let u = &users[i];
            warnings.push(clash.warning(u.table.name(), u.action.config_name()));
        }
        let entries = candidate(&users, &active)
            .into_iter()
            .map(|(b, _)| b)
            .collect();
        for u in users
            .iter()
            .zip(&active)
            .filter(|(_, on)| **on)
            .map(|(u, _)| u)
        {
            for c in &u.chords {
                if let Some(m) = shadow(u, c, keymap) {
                    warnings.push(trf(
                        m,
                        &[
                            ("key", &c.label()),
                            ("table", &u.table.name()),
                            ("name", &u.action.config_name()),
                        ],
                    ));
                }
            }
        }
        let vim = build_leader(keys.tables.get(KeyTable::Vim.name()), &mut warnings);
        (Bindings { entries, vim }, warnings)
    }

    /// The rows of the table, defaults and user entries.
    pub fn entries(&self) -> &[Binding] {
        &self.entries
    }

    /// The vim leader and the keys after it.
    pub fn leader(&self) -> LeaderKeys {
        self.vim
    }

    /// The action bound to `k` in the context `cx`, if any.
    pub fn action_for(&self, k: &KeyEvent, cx: KeyContext) -> Option<Action> {
        self.entries
            .iter()
            .filter(|b| b.scope.active(cx) && b.keymaps.active(cx))
            .find(|b| b.chords.iter().any(|c| c.matches(k)))
            .map(|b| b.action)
    }

    /// Whether `k` is one of the keys of action `a`, in any scope (the
    /// Help modal closes on the Help keys wherever they work).
    pub fn is_bound(&self, a: Action, k: &KeyEvent) -> bool {
        self.entries
            .iter()
            .filter(|b| b.action == a)
            .any(|b| b.chords.iter().any(|c| c.matches(k)))
    }

    /// The distinct chord labels of `a` joined by `" / "`, or `None` when
    /// unbound.
    pub fn keys_label(&self, a: Action) -> Option<String> {
        let labels = self.labels(a);
        (!labels.is_empty()).then(|| labels.join(" / "))
    }

    /// The distinct chord labels of `a`, in table order.
    fn labels(&self, a: Action) -> Vec<String> {
        let mut labels: Vec<String> = Vec::new();
        // An action bound in several panels (`/`) lists its key once.
        for l in self
            .entries
            .iter()
            .filter(|b| b.action == a)
            .flat_map(|b| b.chords.iter().map(Chord::label))
        {
            if !labels.contains(&l) {
                labels.push(l);
            }
        }
        labels
    }

    /// The key a message names for `a` (`Press {key} to run`): its first
    /// one that works in the editor too (a global key), else its first one;
    /// with none, the command palette's (where every action is); with
    /// neither, nothing.
    pub fn key_hint(&self, a: Action) -> String {
        self.key_of(a)
            .or_else(|| self.key_of(Action::CommandPalette))
            .unwrap_or_default()
    }

    /// The label of `a`'s first global key, else of its first key.
    pub fn key_of(&self, a: Action) -> Option<String> {
        let rows = || self.entries.iter().filter(|b| b.action == a);
        rows()
            .filter(|b| b.scope == Scope::Global)
            .chain(rows())
            .find_map(|b| b.chords.first())
            .map(Chord::label)
    }

    /// The status-bar hint while the active tab connects, put before
    /// [`Bindings::status_hint`]: says so, through which SSH host (`via`)
    /// while its tunnel is being set up, with the key that gives up (`F9`;
    /// `Esc` keeps its editing meaning).
    pub fn connecting_hint(&self, via: Option<&str>) -> String {
        let key = self.key_hint(Action::Cancel);
        match via {
            Some(alias) => trf(Msg::ConnectingViaHint, &[("alias", &alias), ("key", &key)]),
            None => trf(Msg::ConnectingHint, &[("key", &key)]),
        }
    }

    /// The status-bar hint's parts, each a key and its action's name:
    /// Help and Quit (first, so they survive truncation; only `with_help`,
    /// as the `?` icon and the palette offer them otherwise), Run, Choose
    /// connection and New console. An action without a key is left out.
    pub fn status_hint_parts(&self, with_help: bool) -> Vec<(String, &'static str)> {
        HINT_ACTIONS
            .iter()
            .filter(|a| with_help || !matches!(a, Action::Help | Action::Quit))
            .filter_map(|a| self.keys_label(*a).map(|k| (k, tr(a.title()))))
            .collect()
    }

    /// [`Bindings::status_hint_parts`] as one line, three spaces apart.
    pub fn status_hint(&self, with_help: bool) -> String {
        self.status_hint_parts(with_help)
            .iter()
            .map(|(k, name)| format!("{k} {name}"))
            .collect::<Vec<_>>()
            .join("   ")
    }

    /// [`VIM_HELP`] with the effective leader keys in its leader rows (the
    /// space shows as `<Space>`).
    pub fn vim_help(&self) -> Vec<(String, Msg)> {
        let l = self.vim;
        let leader = if l.leader == ' ' {
            "<Space>".to_string()
        } else {
            l.leader.to_string()
        };
        VIM_HELP
            .iter()
            .map(|(keys, m)| {
                let after = match m {
                    Msg::VimHelpRun => Some(l.run),
                    Msg::VimHelpExplain => Some(l.explain),
                    Msg::VimHelpExplainAnalyze => Some(l.explain_analyze),
                    Msg::VimHelpFormat => Some(l.format),
                    _ => None,
                };
                let keys = after.map_or_else(|| keys.to_string(), |c| format!("{leader}{c}"));
                (keys, *m)
            })
            .collect()
    }
}

/// Whether `c` is one of the action's own default keys (writing it again
/// is no news).
fn is_own_default(action: Action, c: &Chord) -> bool {
    DEFAULT_BINDINGS
        .iter()
        .filter(|b| b.action == action)
        .any(|b| b.chords.iter().any(|d| d.same_key(c)))
}

/// The editing keys of the standard editor a global key can hide: undo,
/// redo, cut, copy, paste, select all and the completion list.
const EDITOR_KEYS: &[Chord] = &[
    ctrl(KeyCode::Char('Z')),
    ctrl(KeyCode::Char('Y')),
    ctrl(KeyCode::Char('X')),
    ctrl(KeyCode::Char('C')),
    ctrl(KeyCode::Char('V')),
    ctrl(KeyCode::Char('A')),
    ctrl(KeyCode::Char(' ')),
    ctrl(KeyCode::Char('@')),
];

/// Whether `c` is one of the panels' navigation keys, as
/// [`NavKeys::translate`] reads them: the arrows, `PgUp`/`PgDn` and
/// `Home`/`End`, alone or with `Shift`, and `Ctrl+Home`/`Ctrl+End`; with
/// `vim` also its vim column (`h j k l`, the counts `1`–`9`, `0`, `g`,
/// `G`, `^`, `$`, `Ctrl+d`/`Ctrl+u`).
fn is_nav_key(c: &Chord, vim: bool) -> bool {
    // `translate` reads an arrow or a page key whatever its Ctrl/Alt bits
    // (the action table sees those chords first); only `Ctrl+Home`/`End`
    // are moves of their own.
    let named_ctrl_ok = matches!(c.code, KeyCode::Home | KeyCode::End);
    if !matches!(c.code, KeyCode::Char(_))
        && (c.mods.contains(ALT) || (c.mods.contains(CTRL) && !named_ctrl_ok))
    {
        return false;
    }
    // A letter with Ctrl arrives lowercase (`Ctrl+d`).
    let code = match c.code {
        KeyCode::Char(ch) if c.mods.intersects(CTRL | ALT) && !c.mods.contains(SHIFT) => {
            KeyCode::Char(ch.to_ascii_lowercase())
        }
        code => code,
    };
    matches!(
        NavKeys::default().translate(&KeyEvent::new(code, c.mods), vim),
        NavStep::Nav(_) | NavStep::Pending
    )
}

/// The informative warning the user key `c` of `u` gives, if any (the key
/// still wins; an action's own default keys never warn):
/// - with vim, a global `Ctrl` letter vim uses ([`Msg::KeysVimShadow`]);
/// - with the standard keymap, a global key on one of [`EDITOR_KEYS`]
///   ([`Msg::KeysEditorShadow`]);
/// - a key the panels' navigation reads ([`is_nav_key`]) that works in a
///   panel: any key of a panel table or of `[keys]` ([`Msg::KeysNavShadow`]).
fn shadow(u: &UserEntry, c: &Chord, keymap: Keymap) -> Option<Msg> {
    if is_own_default(u.action, c) {
        return None;
    }
    let vim = keymap == Keymap::Vim;
    let global = u.table.scope_for(c) == Some(Scope::Global);
    let vim_ctrl = matches!(c.code, KeyCode::Char(ch)
        if (c.mods & (CTRL | ALT)) == CTRL && VIM_CTRL_LETTERS.contains(ch.to_ascii_uppercase()));
    if vim && global && vim_ctrl {
        Some(Msg::KeysVimShadow)
    } else if !vim && global && EDITOR_KEYS.iter().any(|e| e.same_key(c)) {
        Some(Msg::KeysEditorShadow)
    } else if is_nav_key(c, vim) {
        Some(Msg::KeysNavShadow)
    } else {
        None
    }
}

/// The table with the user entries still `active` in place of their
/// action's defaults (in the defaults' position, so the help keeps its
/// order), each row with the index of the user entry it came from.
fn candidate(users: &[UserEntry], active: &[bool]) -> Vec<(Binding, Option<usize>)> {
    let mut out = Vec::new();
    let mut placed = vec![false; users.len()];
    for d in DEFAULT_BINDINGS {
        let table = KeyTable::of_scope(d.scope);
        let owner = users
            .iter()
            .enumerate()
            .position(|(i, u)| active[i] && u.action == d.action && u.table == table);
        match owner {
            Some(i) => {
                if !placed[i] {
                    placed[i] = true;
                    out.extend(users[i].rows().map(|r| (r, Some(i))));
                }
            }
            None => out.push((d.to_binding(), None)),
        }
    }
    // Palette-only actions have no default row to take the place of.
    for (i, u) in users.iter().enumerate() {
        if active[i] && !placed[i] {
            out.extend(u.rows().map(|r| (r, Some(i))));
        }
    }
    out
}

/// A key a user entry cannot have, and who has it.
#[derive(Debug, Clone)]
struct Clash {
    /// The entry's key that clashes (its label).
    key: String,
    /// The user entry that has the key, or `None` for a default key.
    other: Option<usize>,
    /// The full name (`keys.find`) of the action that has the key.
    other_name: String,
}

impl Clash {
    /// The warning for the entry `{table}.{name}` dropped for this clash:
    /// against a default key it suggests remapping the other action too.
    fn warning(&self, table: &str, name: &str) -> String {
        let m = match self.other {
            None => Msg::KeysConflict,
            Some(_) => Msg::KeysConflictUser,
        };
        trf(
            m,
            &[
                ("key", &self.key),
                ("other", &self.other_name),
                ("table", &table),
                ("name", &name),
            ],
        )
    }
}

/// Each user entry's first clash with a default key and its first clash
/// with another user entry, for a set of active entries (meaningful for
/// the active ones only).
type Clashes = Vec<(Option<Clash>, Option<Clash>)>;

/// The clashes of the active `users` in the table they make (keys in
/// table order).
fn clashes(users: &[UserEntry], active: &[bool]) -> Clashes {
    let rows = candidate(users, active);
    let mut out: Clashes = vec![(None, None); users.len()];
    for (r, owner) in &rows {
        let Some(i) = *owner else {
            continue;
        };
        for (o, other) in rows.iter().filter(|(_, o)| *o != Some(i)) {
            if !r.scope.overlaps(o.scope) {
                continue;
            }
            for c in r
                .chords
                .iter()
                .filter(|c| o.chords.iter().any(|x| x.same_key(c)))
            {
                let slot = match other {
                    None => &mut out[i].0,
                    Some(_) => &mut out[i].1,
                };
                if slot.is_none() {
                    *slot = Some(Clash {
                        key: c.label(),
                        other: *other,
                        other_name: row_name(o),
                    });
                }
            }
        }
    }
    out
}

/// Decides which of `n` user entries (in table order) stay, given their
/// [`Clashes`] for a set of active entries (design §6.6.3):
/// 1. while an active entry clashes with a default key, the first such
///    entry goes (its action's defaults come back, and may clash in turn);
///    when none does, of the first two active entries that clash with each
///    other the later goes; repeat until nothing clashes;
/// 2. a dropped entry that fits in the result (it was dropped because of
///    an entry that went later) comes back, in order, until none fits.
///
/// Returns which entries stay and, for each dropped one in order, its clash
/// in the final table (so no warning is stale).
fn resolve(n: usize, clashes: impl Fn(&[bool]) -> Clashes) -> (Vec<bool>, Vec<(usize, Clash)>) {
    let mut active = vec![true; n];
    loop {
        let c = clashes(&active);
        let on: Vec<usize> = (0..n).filter(|i| active[*i]).collect();
        let drop = on.iter().copied().find(|i| c[*i].0.is_some()).or_else(|| {
            on.iter().find_map(|i| {
                let other = c[*i].1.as_ref()?.other?;
                Some(other.max(*i))
            })
        });
        match drop {
            Some(i) => active[i] = false,
            None => break,
        }
    }
    // Bringing an entry back removes defaults and adds keys that clash with
    // nothing, so the table stays clean and this ends.
    while let Some(with) = (0..n).filter(|i| !active[*i]).find_map(|i| {
        let mut with = active.clone();
        with[i] = true;
        let c = clashes(&with);
        (c[i].0.is_none() && c[i].1.is_none()).then_some(with)
    }) {
        active = with;
    }
    let dropped = (0..n)
        .filter(|i| !active[*i])
        .filter_map(|i| {
            let mut with = active.clone();
            with[i] = true;
            let (d, u) = clashes(&with).swap_remove(i);
            d.or(u).map(|c| (i, c))
        })
        .collect();
    (active, dropped)
}

/// The single plain character of a `[keys.vim]` entry; otherwise the text
/// and why. `why_mods` explains a key with modifiers or that is not a
/// character.
fn leader_char(spec: &KeySpec, why_mods: Msg) -> Result<char, (String, String)> {
    let chords = parse_spec(spec)?;
    let text = match spec {
        KeySpec::One(s) => s.clone(),
        KeySpec::Many(v) => v.join(", "),
        KeySpec::Invalid(raw) => raw.clone(),
    };
    let [c] = chords[..] else {
        return Err((text, tr(Msg::KeyWhyOneKey).to_string()));
    };
    match c.code {
        KeyCode::Char(ch) if !c.mods.intersects(CTRL | ALT) => Ok(ch),
        _ => Err((text, tr(why_mods).to_string())),
    }
}

/// The leader keys from `[keys.vim]` (design §6.6.3 item 4): the leader is
/// a plain character, and the keys after it plain characters distinct from
/// each other. Conflicts among the keys after the leader resolve like the
/// other tables' ([`resolve`]: a user key against a default drops the
/// user's; between two user keys, the later one goes).
fn build_leader(
    entries: Option<&std::collections::BTreeMap<String, KeySpec>>,
    warnings: &mut Vec<String>,
) -> LeaderKeys {
    let mut keys = LeaderKeys::default();
    let Some(entries) = entries else {
        return keys;
    };
    let table = KeyTable::Vim.name();
    let bad = |warnings: &mut Vec<String>, name: &str, (key, why): (String, String)| {
        warnings.push(trf(
            Msg::KeysBadKey,
            &[
                ("key", &key),
                ("table", &table),
                ("name", &name),
                ("why", &why),
            ],
        ));
    };
    for name in entries.keys() {
        if !VIM_KEY_NAMES.contains(&name.as_str()) {
            warnings.push(trf(
                Msg::KeysUnknownAction,
                &[("name", name), ("table", &table)],
            ));
        }
    }
    if let Some(spec) = entries.get("leader") {
        match leader_char(spec, Msg::KeyWhyLeaderPlain) {
            Ok(c) => keys.leader = c,
            Err(e) => bad(warnings, "leader", e),
        }
    }
    let names = &VIM_KEY_NAMES[1..];
    let defaults = [keys.run, keys.explain, keys.explain_analyze, keys.format];
    let user: Vec<Option<char>> = names
        .iter()
        .map(|n| {
            let spec = entries.get(*n)?;
            leader_char(spec, Msg::KeyWhyLeaderChar)
                .map_err(|e| bad(warnings, n, e))
                .ok()
        })
        .collect();
    // The user's keys, as entries for `resolve` (index into `names`).
    let given: Vec<(usize, char)> = user
        .iter()
        .enumerate()
        .filter_map(|(i, c)| Some((i, (*c)?)))
        .collect();
    let label = |c: char| Chord::new(KeyCode::Char(c), NONE).label();
    let effective = |on: &[bool]| -> Vec<(char, Option<usize>)> {
        let mut eff: Vec<(char, Option<usize>)> = defaults.iter().map(|c| (*c, None)).collect();
        for (e, (i, c)) in given.iter().enumerate().filter(|(e, _)| on[*e]) {
            eff[*i] = (*c, Some(e));
        }
        eff
    };
    let clashes = |on: &[bool]| -> Clashes {
        let eff = effective(on);
        given
            .iter()
            .map(|(i, c)| {
                let mut found = (None, None);
                for (j, (oc, owner)) in eff.iter().enumerate() {
                    if j == *i || oc != c {
                        continue;
                    }
                    let clash = Clash {
                        key: label(*c),
                        other: *owner,
                        other_name: format!("{table}.{}", names[j]),
                    };
                    match owner {
                        None => found.0 = found.0.or(Some(clash)),
                        Some(_) => found.1 = found.1.or(Some(clash)),
                    }
                }
                found
            })
            .collect()
    };
    let (active, dropped) = resolve(given.len(), clashes);
    for (e, clash) in dropped {
        warnings.push(clash.warning(table, names[given[e].0]));
    }
    let eff = effective(&active);
    keys.run = eff[0].0;
    keys.explain = eff[1].0;
    keys.explain_analyze = eff[2].0;
    keys.format = eff[3].0;
    keys
}

/// Actions shown in the status-bar hint, in order. Help and Quit come first
/// so they survive truncation on narrow terminals.
const HINT_ACTIONS: &[Action] = &[
    Action::Help,
    Action::Quit,
    Action::Run,
    Action::ChooseConnection,
    Action::NewConsole,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{init, text, Locale};

    fn action_for(k: &KeyEvent, cx: KeyContext) -> Option<Action> {
        Bindings::defaults().action_for(k, cx)
    }

    fn keys_label(a: Action) -> Option<String> {
        Bindings::defaults().keys_label(a)
    }

    fn status_hint() -> String {
        Bindings::defaults().status_hint(true)
    }

    fn connecting_hint(via: Option<&str>) -> String {
        Bindings::defaults().connecting_hint(via)
    }

    fn ev(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    fn cx(focus: Focus, bottom: Option<BottomTab>) -> KeyContext {
        KeyContext {
            focus,
            bottom,
            vim: false,
            plan: false,
        }
    }

    /// Exhaustive on purpose: adding a variant breaks compilation here until
    /// it is also added to [`Action::ALL`].
    fn check_listed(a: Action) {
        match a {
            Action::Run
            | Action::Explain
            | Action::ExplainAnalyze
            | Action::Format
            | Action::Cancel
            | Action::Commit
            | Action::Rollback
            | Action::ChooseConnection
            | Action::NewConsole
            | Action::CloseTab
            | Action::NextTab
            | Action::PrevTab
            | Action::Save
            | Action::Quit
            | Action::Help
            | Action::ToggleFiles
            | Action::ToggleDatabases
            | Action::ToggleResult
            | Action::ToggleOutput
            | Action::Fullscreen
            | Action::FocusNext
            | Action::FocusPrev
            | Action::FocusLeft
            | Action::FocusRight
            | Action::FocusUp
            | Action::FocusDown
            | Action::ResizeLeft
            | Action::ResizeRight
            | Action::ResizeUp
            | Action::ResizeDown
            | Action::ResetLayout
            | Action::BackToEditor
            | Action::OutputFilter
            | Action::OutputSearch
            | Action::OutputGoToError
            | Action::OutputReopen
            | Action::OutputViewSql
            | Action::OutputCopySql
            | Action::ViewCell
            | Action::PrevResultTab
            | Action::NextResultTab
            | Action::CopySelection
            | Action::CopyAs
            | Action::ExportResult
            | Action::ResultSelectAll
            | Action::ResultSelectColumn
            | Action::ResultSearch
            | Action::ResultNextMatch
            | Action::ResultPrevMatch
            | Action::ResultText
            | Action::PlanToggle
            | Action::PlanCollapse
            | Action::PlanExpand
            | Action::PlanDetails
            | Action::PlanRaw
            | Action::PlanCopyRaw
            | Action::FilesOpen
            | Action::FilesNewFile
            | Action::FilesNewFolder
            | Action::FilesRename
            | Action::FilesDelete
            | Action::TreeFilter
            | Action::DbToggle
            | Action::DbNewConnection
            | Action::DbEditConnection
            | Action::DbDeleteConnection
            | Action::DbNewConsole
            | Action::DbReload
            | Action::CommandPalette
            | Action::Find
            | Action::Replace
            | Action::ToggleKeymap
            | Action::ToggleButtons
            | Action::ToggleTxMode
            | Action::ReloadSnippets
            | Action::ShowJavaScript
            | Action::ToggleAi
            | Action::AiSend
            | Action::AiNewConversation
            | Action::AiToggleMode
            | Action::AiSetKey
            | Action::AiChooseModel
            | Action::AiExpandCall
            | Action::AiCopySql
            | Action::AiOpenInConsole => assert!(Action::ALL.contains(&a), "{a:?}"),
        }
    }

    #[test]
    fn palette_titles_are_distinct_in_every_locale() {
        for locale in [Locale::En, Locale::PtBr] {
            for (i, a) in Action::ALL.iter().enumerate() {
                for b in &Action::ALL[i + 1..] {
                    let (ta, tb) = (text(locale, a.title()), text(locale, b.title()));
                    assert_ne!(ta, tb, "{a:?} / {b:?} in {locale:?}");
                }
            }
        }
    }

    #[test]
    fn every_action_is_listed_titled_and_bound_once() {
        init(Locale::PtBr);
        for (i, a) in Action::ALL.iter().enumerate() {
            check_listed(*a);
            assert!(!Action::ALL[i + 1..].contains(a), "{a:?} repeated");
            assert!(!tr(a.title()).is_empty());
            if Action::PALETTE_ONLY.contains(a) {
                assert!(keys_label(*a).is_none(), "{a:?} is palette-only");
            } else {
                assert!(keys_label(*a).is_some(), "{a:?} has no binding");
            }
        }
        for (i, x) in DEFAULT_BINDINGS.iter().enumerate() {
            for y in &DEFAULT_BINDINGS[i + 1..] {
                if !x.scope.overlaps(y.scope) {
                    continue;
                }
                for c in x.chords {
                    assert!(!y.chords.iter().any(|d| d.same_key(c)), "{c:?} bound twice");
                }
            }
        }
    }

    #[test]
    fn palette_only_actions_are_listed() {
        for a in Action::PALETTE_ONLY {
            assert!(Action::ALL.contains(a), "{a:?}");
        }
        assert!(Action::PALETTE_ONLY.contains(&Action::ToggleKeymap));
        assert!(Action::PALETTE_ONLY.contains(&Action::ToggleButtons));
        assert!(Action::PALETTE_ONLY.contains(&Action::ToggleTxMode));
    }

    #[test]
    fn action_for_m1_keys() {
        use Action::*;
        let n = KeyModifiers::NONE;
        let ctrl = KeyModifiers::CONTROL;
        let alt = KeyModifiers::ALT;
        let shift = KeyModifiers::SHIFT;
        let ed = cx(Focus::Editor, None);
        let files = cx(Focus::Files, None);
        let out = cx(Focus::Bottom, Some(BottomTab::Output));
        let res = cx(Focus::Bottom, Some(BottomTab::Result));
        let cases = [
            (KeyCode::F(5), n, ed, Some(Run)),
            (KeyCode::Enter, ctrl, ed, Some(Run)),
            (KeyCode::F(7), n, ed, Some(Commit)),
            (KeyCode::F(8), n, files, Some(Rollback)),
            (KeyCode::F(7), n, res, Some(Commit)),
            (KeyCode::Char('t'), ctrl, ed, Some(NewConsole)),
            (KeyCode::Char('T'), ctrl | shift, ed, Some(NewConsole)),
            (KeyCode::Char('?'), shift, files, Some(Help)),
            (KeyCode::Char('?'), shift, ed, None),
            (KeyCode::F(12), n, ed, Some(Help)),
            (KeyCode::Tab, n, ed, None),
            (KeyCode::Tab, n, files, Some(FocusNext)),
            (KeyCode::BackTab, shift, files, Some(FocusPrev)),
            (KeyCode::Char('1'), alt, ed, Some(ToggleFiles)),
            (KeyCode::Char('M'), alt, ed, Some(Fullscreen)),
            (KeyCode::Left, alt, ed, Some(FocusLeft)),
            (KeyCode::Left, n, ed, None),
            (KeyCode::PageDown, ctrl, ed, Some(NextTab)),
            (KeyCode::Esc, n, files, Some(BackToEditor)),
            (KeyCode::Esc, n, ed, None),
            (KeyCode::Char('f'), n, out, Some(OutputFilter)),
            (KeyCode::Char('/'), n, out, Some(OutputSearch)),
            (KeyCode::Char('/'), n, files, Some(TreeFilter)),
            (
                KeyCode::Char('/'),
                n,
                cx(Focus::Databases, None),
                Some(TreeFilter),
            ),
            (KeyCode::Char('f'), ctrl, out, Some(Find)),
            (KeyCode::Char('f'), ctrl, ed, Some(Find)),
            (KeyCode::Char('F'), ctrl | shift, files, Some(Find)),
            (KeyCode::Char('h'), ctrl, ed, Some(Replace)),
            (KeyCode::Char('h'), ctrl, res, Some(Replace)),
            (KeyCode::Char('h'), n, ed, None),
            (KeyCode::Char('f'), alt, ed, None),
            (KeyCode::Char('f'), n, files, None),
            (KeyCode::Char('f'), n, res, None),
            (KeyCode::Enter, n, out, Some(OutputGoToError)),
            (KeyCode::Char('o'), n, out, Some(OutputReopen)),
            (KeyCode::Char('o'), n, res, None),
            (KeyCode::Enter, n, res, Some(ViewCell)),
            (KeyCode::Char('v'), n, out, Some(OutputViewSql)),
            (KeyCode::Char('y'), n, out, Some(OutputCopySql)),
            (KeyCode::Char('v'), n, res, None),
            (KeyCode::Enter, n, ed, None),
            (KeyCode::Char('['), n, res, Some(PrevResultTab)),
            (KeyCode::Char(']'), n, res, Some(NextResultTab)),
            (KeyCode::Char('y'), n, res, Some(CopySelection)),
            (KeyCode::Char('c'), ctrl, res, Some(CopySelection)),
            (KeyCode::Char('Y'), shift, res, Some(CopyAs)),
            (KeyCode::Char('e'), n, res, Some(ExportResult)),
            (KeyCode::Char('e'), n, ed, None),
            (KeyCode::Char('e'), n, out, None),
            (KeyCode::Char('y'), n, ed, None),
            (KeyCode::Char('c'), ctrl, ed, None),
            (KeyCode::Char('['), n, out, None),
            (KeyCode::Char(']'), n, ed, None),
            // CONTROL and ALT must match exactly; on a key that is not a
            // character, SHIFT too (plan decision 5).
            (KeyCode::F(5), ctrl, ed, None),
            (KeyCode::F(5), shift, ed, None),
            (KeyCode::Char('e'), ctrl, ed, Some(Explain)),
            (KeyCode::Char('E'), ctrl | shift, res, Some(Explain)),
            (KeyCode::Char('e'), ctrl, out, Some(Explain)),
            (KeyCode::Char('e'), alt, ed, Some(ExplainAnalyze)),
            (KeyCode::Char('E'), alt | shift, files, Some(ExplainAnalyze)),
            (KeyCode::Char('e'), ctrl | alt, ed, None),
            (KeyCode::Char('l'), ctrl | alt, ed, Some(Format)),
            (KeyCode::Char('L'), ctrl | alt | shift, ed, Some(Format)),
            (KeyCode::Char('F'), alt | shift, ed, Some(Format)),
            (KeyCode::Char('F'), alt, ed, Some(Format)),
            // Plain `Alt+f` is not the format key.
            (KeyCode::Char('f'), alt, ed, None),
            (KeyCode::Char('l'), ctrl, ed, None),
        ];
        for (code, mods, c, want) in cases {
            assert_eq!(action_for(&ev(code, mods), c), want, "{code:?} {mods:?}");
        }
    }

    #[test]
    fn letter_case_matters_only_without_ctrl_or_alt() {
        let f = Chord::new(KeyCode::Char('f'), KeyModifiers::NONE);
        let shift_f = ev(KeyCode::Char('F'), KeyModifiers::SHIFT);
        assert!(!f.matches(&shift_f));
        assert!(f.matches(&ev(KeyCode::Char('f'), KeyModifiers::SHIFT)));
        let big_y = Chord::new(KeyCode::Char('Y'), KeyModifiers::NONE);
        assert!(big_y.matches(&ev(KeyCode::Char('Y'), KeyModifiers::SHIFT)));
        assert!(!big_y.matches(&ev(KeyCode::Char('y'), KeyModifiers::NONE)));
        let ct = Chord::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        assert!(ct.matches(&ev(
            KeyCode::Char('T'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )));
        let am = Chord::new(KeyCode::Char('m'), KeyModifiers::ALT);
        assert!(am.matches(&ev(KeyCode::Char('M'), KeyModifiers::ALT)));
    }

    #[test]
    fn labels() {
        assert_eq!(keys_label(Action::Run), Some("F5 / Ctrl+Enter".into()));
        assert_eq!(keys_label(Action::Explain), Some("Ctrl+E".into()));
        assert_eq!(keys_label(Action::ExplainAnalyze), Some("Alt+E".into()));
        assert_eq!(
            keys_label(Action::Format),
            Some("Ctrl+Alt+L / Alt+Shift+F".into())
        );
        assert_eq!(keys_label(Action::FocusLeft), Some("Alt+←".into()));
        assert_eq!(keys_label(Action::Help), Some("F12 / ?".into()));
        let l = |c, m| Chord::new(c, m).label();
        assert_eq!(l(KeyCode::PageDown, KeyModifiers::CONTROL), "Ctrl+PgDn");
        assert_eq!(l(KeyCode::BackTab, KeyModifiers::NONE), "Shift+Tab");
        assert_eq!(l(KeyCode::Esc, KeyModifiers::NONE), "Esc");
        assert_eq!(l(KeyCode::Char('1'), KeyModifiers::ALT), "Alt+1");
        // A letter with Ctrl/Alt shows uppercase, and reads back the same.
        let ce = Chord::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
        assert_eq!(ce.label(), "Ctrl+E");
        assert!(Chord::parse(&ce.label()).unwrap().same_key(&ce));
        assert_eq!(keys_label(Action::Fullscreen), Some("F11 / Alt+M".into()));
        assert_eq!(l(KeyCode::Char('a'), KeyModifiers::NONE), "a");
    }

    #[test]
    fn action_for_panel_keys() {
        use Action::*;
        let n = KeyModifiers::NONE;
        let shift = KeyModifiers::SHIFT;
        let ctrl = KeyModifiers::CONTROL;
        let ed = cx(Focus::Editor, None);
        let files = cx(Focus::Files, None);
        let dbs = cx(Focus::Databases, None);
        let res = cx(Focus::Bottom, Some(BottomTab::Result));
        let out = cx(Focus::Bottom, Some(BottomTab::Output));
        let cases = [
            (KeyCode::Char('a'), n, files, Some(FilesNewFile)),
            (KeyCode::Char('a'), n, dbs, Some(DbNewConnection)),
            (KeyCode::Char('a'), n, ed, None),
            (KeyCode::Char('a'), n, res, None),
            (KeyCode::Char('A'), shift, files, Some(FilesNewFolder)),
            (KeyCode::Char('A'), shift, dbs, None),
            (KeyCode::Char('r'), n, files, Some(FilesRename)),
            (KeyCode::Char('d'), n, files, Some(FilesDelete)),
            (KeyCode::Enter, n, files, Some(FilesOpen)),
            (KeyCode::Char('e'), n, dbs, Some(DbEditConnection)),
            (KeyCode::Char('d'), n, dbs, Some(DbDeleteConnection)),
            (KeyCode::Char('R'), shift, dbs, Some(DbReload)),
            (KeyCode::Char('n'), n, dbs, Some(DbNewConsole)),
            (KeyCode::Char('n'), n, files, None),
            (KeyCode::Char('r'), n, dbs, None),
            (KeyCode::Enter, n, dbs, Some(DbToggle)),
            (KeyCode::Char('a'), ctrl, res, Some(ResultSelectAll)),
            (KeyCode::Char(' '), ctrl, res, Some(ResultSelectColumn)),
            (KeyCode::Char('/'), n, res, Some(ResultSearch)),
            (KeyCode::Char('n'), n, res, Some(ResultNextMatch)),
            (KeyCode::Char('N'), shift, res, Some(ResultPrevMatch)),
            (KeyCode::Char('a'), ctrl, out, None),
            (KeyCode::Char('a'), ctrl, files, None),
            (KeyCode::Char('d'), ctrl, files, None),
            (KeyCode::Esc, n, files, Some(BackToEditor)),
        ];
        for (code, mods, c, want) in cases {
            assert_eq!(action_for(&ev(code, mods), c), want, "{code:?} {c:?}");
        }
        let vim = |c: KeyContext| KeyContext { vim: true, ..c };
        assert_eq!(action_for(&ev(KeyCode::Esc, n), vim(files)), None);
        assert_eq!(action_for(&ev(KeyCode::Esc, n), vim(res)), None);
        assert_eq!(
            action_for(&ev(KeyCode::Char('a'), n), vim(files)),
            Some(FilesNewFile)
        );
        assert_eq!(action_for(&ev(KeyCode::F(5), n), vim(ed)), Some(Run));
        // Both keymaps, in any mode: the completion list takes `Ctrl+E`
        // first while open.
        assert_eq!(
            action_for(&ev(KeyCode::Char('e'), ctrl), vim(ed)),
            Some(Explain)
        );
    }

    #[test]
    fn text_key_belongs_to_the_result_grid() {
        init(Locale::PtBr);
        let n = KeyModifiers::NONE;
        let t = ev(KeyCode::Char('t'), n);
        let res = cx(Focus::Bottom, Some(BottomTab::Result));
        assert_eq!(action_for(&t, res), Some(Action::ResultText));
        assert_eq!(
            action_for(&t, KeyContext { vim: true, ..res }),
            Some(Action::ResultText)
        );
        // A plan has its own keys; elsewhere `t` is typed or unbound.
        for c in [
            KeyContext { plan: true, ..res },
            cx(Focus::Editor, None),
            cx(Focus::Files, None),
            cx(Focus::Databases, None),
            cx(Focus::Bottom, Some(BottomTab::Output)),
        ] {
            assert_eq!(action_for(&t, c), None, "{c:?}");
        }
        // `[keys.result] text` conflicts with the panel's other keys only.
        let (_, w) = build("[keys.result]\ntext = \"y\"", Keymap::Standard);
        assert_eq!(
            w,
            vec![conflict("y", "keys.result.copy", "keys.result", "text")]
        );
        let (b, w) = build("[keys.result]\ntext = \"f\"", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('f'), n), res),
            Some(Action::ResultText)
        );
        assert_eq!(b.action_for(&t, res), None);
    }

    #[test]
    fn connecting_hint_names_f9() {
        init(Locale::PtBr);
        assert_eq!(
            connecting_hint(None),
            crate::i18n::trf(Msg::ConnectingHint, &[("key", &"F9")])
        );
        assert_eq!(
            connecting_hint(Some("bastion")),
            crate::i18n::trf(
                Msg::ConnectingViaHint,
                &[("alias", &"bastion"), ("key", &"F9")]
            )
        );
    }

    #[test]
    fn hint_contains_run_and_quit() {
        let h = status_hint();
        assert!(h.contains(&format!("F5 / Ctrl+Enter {}", tr(Msg::KeyRun))));
        assert!(h.contains(tr(Msg::KeyQuit)));
        assert_eq!(HINT_ACTIONS.len(), h.split("   ").count());
    }

    #[test]
    fn hint_drops_help_and_quit_with_buttons_on() {
        let b = Bindings::defaults();
        let h = b.status_hint(false);
        assert!(!h.contains(tr(Msg::KeyHelp)), "{h}");
        assert!(!h.contains(tr(Msg::KeyQuit)), "{h}");
        assert!(
            h.starts_with(&format!("F5 / Ctrl+Enter {}", tr(Msg::KeyRun))),
            "{h}"
        );
        // Each part is a key and its name; the string joins them.
        let parts = b.status_hint_parts(false);
        assert_eq!(parts.len(), HINT_ACTIONS.len() - 2);
        assert_eq!(parts[0], ("F5 / Ctrl+Enter".to_string(), tr(Msg::KeyRun)));
    }

    #[test]
    fn hint_starts_with_help_and_quit_within_80_columns() {
        use unicode_width::UnicodeWidthStr;
        let h = status_hint();
        let head = format!("F12 / ? {}   Ctrl+Q {}", tr(Msg::KeyHelp), tr(Msg::KeyQuit));
        assert!(h.starts_with(&head), "{h}");
        // Help and Quit must stay visible on an 80-column status bar even
        // when a message takes the right half.
        assert!(head.width() < 40, "{head}");
    }

    fn keys(toml: &str) -> KeySettings {
        let table: toml::Table = toml.parse().unwrap();
        table
            .get("keys")
            .map(KeySettings::from_value)
            .unwrap_or_default()
    }

    fn build(toml: &str, keymap: Keymap) -> (Bindings, Vec<String>) {
        Bindings::build(&keys(toml), keymap)
    }

    fn conflict(key: &str, other: &str, table: &str, name: &str) -> String {
        trf(
            Msg::KeysConflict,
            &[
                ("key", &key),
                ("other", &other),
                ("table", &table),
                ("name", &name),
            ],
        )
    }

    fn conflict_user(key: &str, other: &str, table: &str, name: &str) -> String {
        trf(
            Msg::KeysConflictUser,
            &[
                ("key", &key),
                ("other", &other),
                ("table", &table),
                ("name", &name),
            ],
        )
    }

    fn shadow(m: Msg, key: &str, table: &str, name: &str) -> String {
        trf(m, &[("key", &key), ("table", &table), ("name", &name)])
    }

    fn chord(code: KeyCode, mods: KeyModifiers) -> Chord {
        Chord::new(code, mods)
    }

    #[test]
    fn chord_parse() {
        let n = KeyModifiers::NONE;
        let c = KeyModifiers::CONTROL;
        let a = KeyModifiers::ALT;
        let s = KeyModifiers::SHIFT;
        let ok = [
            ("ctrl+alt+l", chord(KeyCode::Char('L'), c | a)),
            ("ctrl+e", chord(KeyCode::Char('E'), c)),
            ("alt+m", chord(KeyCode::Char('M'), a)),
            ("Ctrl+Alt+L", chord(KeyCode::Char('L'), c | a)),
            ("ALT+shift+f", chord(KeyCode::Char('F'), a | s)),
            ("Shift+Tab", chord(KeyCode::BackTab, n)),
            ("shift+tab", chord(KeyCode::BackTab, n)),
            ("Shift+a", chord(KeyCode::Char('A'), n)),
            ("Space", chord(KeyCode::Char(' '), n)),
            ("Ctrl+Space", chord(KeyCode::Char(' '), c)),
            ("a", chord(KeyCode::Char('a'), n)),
            ("?", chord(KeyCode::Char('?'), n)),
            ("+", chord(KeyCode::Char('+'), n)),
            ("Ctrl++", chord(KeyCode::Char('+'), c)),
            ("\\", chord(KeyCode::Char('\\'), n)),
            ("F1", chord(KeyCode::F(1), n)),
            ("f12", chord(KeyCode::F(12), n)),
            ("Shift+F5", chord(KeyCode::F(5), s)),
            ("Enter", chord(KeyCode::Enter, n)),
            ("ctrl+enter", chord(KeyCode::Enter, c)),
            ("Esc", chord(KeyCode::Esc, n)),
            ("Tab", chord(KeyCode::Tab, n)),
            ("Backspace", chord(KeyCode::Backspace, n)),
            ("Delete", chord(KeyCode::Delete, n)),
            ("Insert", chord(KeyCode::Insert, n)),
            ("Home", chord(KeyCode::Home, n)),
            ("END", chord(KeyCode::End, n)),
            ("PgUp", chord(KeyCode::PageUp, n)),
            ("PageUp", chord(KeyCode::PageUp, n)),
            ("Ctrl+PgDn", chord(KeyCode::PageDown, c)),
            ("pagedown", chord(KeyCode::PageDown, n)),
            ("Up", chord(KeyCode::Up, n)),
            ("Alt+Down", chord(KeyCode::Down, a)),
            ("Alt+←", chord(KeyCode::Left, a)),
            ("Alt+Shift+→", chord(KeyCode::Right, a | s)),
            ("↑", chord(KeyCode::Up, n)),
            ("↓", chord(KeyCode::Down, n)),
        ];
        for (text, want) in ok {
            assert_eq!(Chord::parse(text), Ok(want), "{text}");
        }
        let bad = [
            ("Ctrl+", ChordError::Empty),
            ("", ChordError::Empty),
            ("Hyper+X", ChordError::UnknownModifier("Hyper".into())),
            ("F13", ChordError::UnknownKey("F13".into())),
            ("F0", ChordError::UnknownKey("F0".into())),
            ("Enterr", ChordError::UnknownKey("Enterr".into())),
            ("Ctrl+Ctrl+A", ChordError::RepeatedModifier("Ctrl".into())),
            ("Shift+1", ChordError::ShiftOnSymbol),
        ];
        for (text, want) in bad {
            assert_eq!(Chord::parse(text), Err(want), "{text}");
        }
        for b in DEFAULT_BINDINGS {
            for c in b.chords {
                assert_eq!(Chord::parse(&c.label()), Ok(*c), "{}", c.label());
            }
        }
        // `parse("ctrl+alt+l")` is the default format key.
        let format = Chord::parse("ctrl+alt+l").unwrap();
        assert!(format.matches(&ev(KeyCode::Char('l'), c | a)));
        assert!(format.same_key(&DEFAULT_BINDINGS[3].chords[0]));
    }

    #[test]
    fn defaults_have_no_conflict() {
        for keymap in [Keymap::Standard, Keymap::Vim] {
            let (b, warnings) = Bindings::build(&KeySettings::default(), keymap);
            assert!(warnings.is_empty(), "{warnings:?}");
            assert_eq!(b, Bindings::defaults());
            assert_eq!(b.leader(), LeaderKeys::default());
        }
    }

    #[test]
    fn config_names_are_unique_per_table() {
        for t in KeyTable::ALL {
            let names: Vec<&str> = Action::ALL
                .iter()
                .filter(|a| a.config_tables().contains(t))
                .map(|a| a.config_name())
                .collect();
            for (i, n) in names.iter().enumerate() {
                assert!(!names[i + 1..].contains(n), "{n} twice in {t:?}");
            }
        }
        for a in Action::ALL {
            for t in a.config_tables() {
                assert_eq!(Action::from_config(t, a.config_name()), Some(*a));
            }
        }
        assert_eq!(
            Action::TreeFilter.config_tables(),
            vec![KeyTable::Files, KeyTable::Databases]
        );
        assert_eq!(Action::ToggleKeymap.config_tables(), vec![KeyTable::Keys]);
    }

    #[test]
    fn override_replaces_defaults() {
        let ed = cx(Focus::Editor, None);
        let n = KeyModifiers::NONE;
        let c = KeyModifiers::CONTROL;
        let (b, w) = build("[keys]\nrun = \"Ctrl+R\"", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(b.action_for(&ev(KeyCode::F(5), n), ed), None);
        assert_eq!(b.action_for(&ev(KeyCode::Enter, c), ed), None);
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('r'), c), ed),
            Some(Action::Run)
        );
        assert_eq!(b.keys_label(Action::Run), Some("Ctrl+R".into()));
        assert_eq!(b.key_hint(Action::Run), "Ctrl+R");

        let (b, w) = build("[keys]\nrun = [\"F5\", \"Ctrl+R\"]", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(b.action_for(&ev(KeyCode::F(5), n), ed), Some(Action::Run));
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('R'), c), ed),
            Some(Action::Run)
        );

        let (b, w) = build("[keys]\nrun = []", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(b.keys_label(Action::Run), None);
        assert_eq!(b.action_for(&ev(KeyCode::F(5), n), ed), None);
        // Messages fall back to the palette's key.
        assert_eq!(b.key_hint(Action::Run), "Ctrl+P");
        assert!(!b.status_hint(true).contains(tr(Msg::KeyRun)));

        // A palette-only action can get a key.
        let (b, w) = build("[keys]\ntoggle_keymap = \"Ctrl+Alt+K\"", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('k'), c | KeyModifiers::ALT), ed),
            Some(Action::ToggleKeymap)
        );
    }

    #[test]
    fn unknown_action_and_table_warn() {
        let (b, w) = build(
            "[keys]\nfoo = \"F1\"\n[keys.nope]\nx = \"a\"\n[keys.files]\nrun = \"x\"",
            Keymap::Standard,
        );
        assert_eq!(b, Bindings::defaults());
        assert_eq!(
            w,
            vec![
                trf(Msg::KeysUnknownTable, &[("table", &"keys.nope")]),
                trf(
                    Msg::KeysUnknownAction,
                    &[("name", &"foo"), ("table", &"keys")]
                ),
                trf(
                    Msg::KeysUnknownAction,
                    &[("name", &"run"), ("table", &"keys.files")]
                ),
            ]
        );
        let (b, w) = build("[keys]\nfiles = \"x\"", Keymap::Standard);
        assert_eq!(b, Bindings::defaults());
        assert_eq!(
            w,
            vec![trf(Msg::KeysNotATable, &[("table", &"keys.files")])]
        );
        let not_table = KeySettings::from_value(&toml::Value::Integer(3));
        let (b, w) = Bindings::build(&not_table, Keymap::Standard);
        assert_eq!(b, Bindings::defaults());
        assert_eq!(w, vec![trf(Msg::KeysNotATable, &[("table", &"keys")])]);
    }

    #[test]
    fn bad_chord_keeps_defaults() {
        let (b, w) = build("[keys]\nrun = [\"Ctrl+R\", \"Hyper+X\"]", Keymap::Standard);
        assert_eq!(b, Bindings::defaults());
        assert_eq!(b.keys_label(Action::Run), Some("F5 / Ctrl+Enter".into()));
        let why = ChordError::UnknownModifier("Hyper".into()).message();
        assert_eq!(
            w,
            vec![trf(
                Msg::KeysBadKey,
                &[
                    ("key", &"Hyper+X"),
                    ("table", &"keys"),
                    ("name", &"run"),
                    ("why", &why)
                ]
            )]
        );
        // Not a key at all, and the same key twice.
        let (b, w) = build(
            "[keys]\nrun = 5\nsave = [\"Ctrl+G\", \"ctrl+g\"]",
            Keymap::Standard,
        );
        assert_eq!(b, Bindings::defaults());
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].contains("keys.run") && w[0].contains(tr(Msg::KeyWhyNotAKey)));
        assert!(w[1].contains("keys.save") && w[1].contains(tr(Msg::KeyWhyRepeated)));
    }

    #[test]
    fn conflict_with_default_keeps_defaults() {
        let ed = cx(Focus::Editor, None);
        let c = KeyModifiers::CONTROL;
        let (b, w) = build("[keys]\nformat = \"Ctrl+F\"", Keymap::Standard);
        assert_eq!(w, vec![conflict("Ctrl+F", "keys.find", "keys", "format")]);
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('f'), c), ed),
            Some(Action::Find)
        );
        assert_eq!(
            b.keys_label(Action::Format),
            Some("Ctrl+Alt+L / Alt+Shift+F".into())
        );
        assert_eq!(b, Bindings::defaults());

        let (b, w) = build(
            "[keys]\nformat = \"Ctrl+F\"\nfind = \"Ctrl+G\"",
            Keymap::Standard,
        );
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('f'), c), ed),
            Some(Action::Format)
        );
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('g'), c), ed),
            Some(Action::Find)
        );
        // A global user key against a panel's default key is a conflict.
        let (b, w) = build("[keys]\nrun = \"Ctrl+A\"", Keymap::Standard);
        assert_eq!(
            w,
            vec![conflict("Ctrl+A", "keys.result.select_all", "keys", "run")]
        );
        assert_eq!(b, Bindings::defaults());
    }

    #[test]
    fn conflict_between_user_entries() {
        let ed = cx(Focus::Editor, None);
        let c = KeyModifiers::CONTROL;
        let (b, w) = build(
            "[keys]\nquit = \"Ctrl+G\"\nsave = \"Ctrl+G\"",
            Keymap::Standard,
        );
        // `save` comes first in the action order: `quit` goes back to its
        // default.
        assert_eq!(
            w,
            vec![conflict_user("Ctrl+G", "keys.save", "keys", "quit")]
        );
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('g'), c), ed),
            Some(Action::Save)
        );
        assert_eq!(b.keys_label(Action::Quit), Some("Ctrl+Q".into()));
        assert_eq!(b.keys_label(Action::Save), Some("Ctrl+G".into()));

        // Dropping an entry gives its default back, which may conflict in
        // turn: `quit` loses Ctrl+G to `save` and gets Ctrl+Q back, which
        // `close_tab` had taken, so `close_tab` goes back to Ctrl+W.
        let (b, w) = build(
            "[keys]\nclose_tab = \"Ctrl+Q\"\nsave = \"Ctrl+G\"\nquit = \"Ctrl+G\"",
            Keymap::Standard,
        );
        assert_eq!(
            w,
            vec![
                conflict("Ctrl+Q", "keys.quit", "keys", "close_tab"),
                conflict_user("Ctrl+G", "keys.save", "keys", "quit"),
            ]
        );
        assert_eq!(b.keys_label(Action::Save), Some("Ctrl+G".into()));
        assert_eq!(b.keys_label(Action::Quit), Some("Ctrl+Q".into()));
        assert_eq!(b.keys_label(Action::CloseTab), Some("Ctrl+W".into()));
    }

    #[test]
    fn text_key_in_global_is_outside_editor() {
        let n = KeyModifiers::NONE;
        let r = ev(KeyCode::Char('r'), n);
        let (b, w) = build(
            "[keys]\nrun = \"r\"\n[keys.files]\nrename = \"m\"\n[keys.plan]\nraw = \"t\"",
            Keymap::Standard,
        );
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(b.action_for(&r, cx(Focus::Editor, None)), None);
        assert_eq!(
            b.action_for(
                &r,
                KeyContext {
                    vim: true,
                    ..cx(Focus::Editor, None)
                }
            ),
            None
        );
        assert_eq!(b.action_for(&r, cx(Focus::Files, None)), Some(Action::Run));
        assert_eq!(
            b.action_for(&r, cx(Focus::Bottom, Some(BottomTab::Output))),
            Some(Action::Run)
        );
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('m'), n), cx(Focus::Files, None)),
            Some(Action::FilesRename)
        );
        // Alone, `r` conflicts with the Files panel's rename.
        let (b, w) = build("[keys]\nrun = \"r\"", Keymap::Standard);
        assert_eq!(w, vec![conflict("r", "keys.files.rename", "keys", "run")]);
        assert_eq!(b, Bindings::defaults());
        // Typing and editing keys work outside the editor; F keys and
        // chords with Ctrl/Alt everywhere.
        for (text, outside) in [
            ("r", true),
            ("Shift+Tab", true),
            ("Enter", true),
            ("Shift+Left", true),
            ("PgDn", true),
            ("Ctrl+R", false),
            ("Alt+Left", false),
            ("F10", false),
            ("Insert", false),
        ] {
            let c = Chord::parse(text).unwrap();
            let want = if outside {
                Scope::OutsideEditor
            } else {
                Scope::Global
            };
            assert_eq!(KeyTable::Keys.scope_for(&c), Some(want), "{text}");
        }
        // `Esc` keeps working with the standard keymap only.
        let (b, w) = build(
            "[keys]\nback_to_editor = [\"Esc\", \"F10\"]",
            Keymap::Standard,
        );
        assert!(w.is_empty(), "{w:?}");
        let vim_files = KeyContext {
            vim: true,
            ..cx(Focus::Files, None)
        };
        assert_eq!(b.action_for(&ev(KeyCode::Esc, n), vim_files), None);
        assert_eq!(
            b.action_for(&ev(KeyCode::Esc, n), cx(Focus::Files, None)),
            Some(Action::BackToEditor)
        );
        assert_eq!(
            b.action_for(&ev(KeyCode::F(10), n), vim_files),
            Some(Action::BackToEditor)
        );
    }

    #[test]
    fn panel_tables() {
        let n = KeyModifiers::NONE;
        let res = cx(Focus::Bottom, Some(BottomTab::Result));
        let (b, w) = build("[keys.result]\ncopy = \"c\"", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('c'), n), res),
            Some(Action::CopySelection)
        );
        assert_eq!(b.action_for(&ev(KeyCode::Char('y'), n), res), None);
        // The Output panel keeps its own `y`.
        assert_eq!(
            b.action_for(
                &ev(KeyCode::Char('y'), n),
                cx(Focus::Bottom, Some(BottomTab::Output))
            ),
            Some(Action::OutputCopySql)
        );

        let (b, w) = build("[keys.files]\nfilter = \"f\"", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('f'), n), cx(Focus::Files, None)),
            Some(Action::TreeFilter)
        );
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('/'), n), cx(Focus::Files, None)),
            None
        );
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('/'), n), cx(Focus::Databases, None)),
            Some(Action::TreeFilter)
        );

        // The same key in two panels is no conflict.
        let (b, w) = build(
            "[keys.result]\nsearch = \"s\"\n[keys.output]\nsearch = \"s\"",
            Keymap::Standard,
        );
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('s'), n), res),
            Some(Action::ResultSearch)
        );
        // Within one panel it is.
        let (_, w) = build("[keys.result]\nsearch = \"y\"", Keymap::Standard);
        assert_eq!(
            w,
            vec![conflict("y", "keys.result.copy", "keys.result", "search")]
        );
    }

    #[test]
    fn shift_is_exact_for_non_chars() {
        let alt = KeyModifiers::ALT;
        let shift = KeyModifiers::SHIFT;
        let n = KeyModifiers::NONE;
        let ed = cx(Focus::Editor, None);
        let alt_left = chord(KeyCode::Left, alt);
        assert!(alt_left.matches(&ev(KeyCode::Left, alt)));
        assert!(!alt_left.matches(&ev(KeyCode::Left, alt | shift)));
        assert!(chord(KeyCode::Left, alt | shift).matches(&ev(KeyCode::Left, alt | shift)));
        assert!(!alt_left.same_key(&chord(KeyCode::Left, alt | shift)));
        // `Alt+Shift+←` resizes; it is not the focus move.
        assert_eq!(
            action_for(&ev(KeyCode::Left, alt | shift), ed),
            Some(Action::ResizeLeft)
        );
        assert_eq!(action_for(&ev(KeyCode::Left, shift), ed), None);
        assert_eq!(
            action_for(&ev(KeyCode::Left, alt), ed),
            Some(Action::FocusLeft)
        );
        assert_eq!(action_for(&ev(KeyCode::F(5), shift), ed), None);
        // `BackTab` with and without the SHIFT bit (kitty sends it).
        let files = cx(Focus::Files, None);
        assert_eq!(
            action_for(&ev(KeyCode::BackTab, shift), files),
            Some(Action::FocusPrev)
        );
        assert_eq!(
            action_for(&ev(KeyCode::BackTab, n), files),
            Some(Action::FocusPrev)
        );
        // Characters keep today's rule: `?` arrives with SHIFT.
        assert_eq!(
            action_for(&ev(KeyCode::Char('?'), shift), files),
            Some(Action::Help)
        );
    }

    #[test]
    fn vim_shadow_warns() {
        let ed = KeyContext {
            vim: true,
            ..cx(Focus::Editor, None)
        };
        let shadow = trf(
            Msg::KeysVimShadow,
            &[("key", &"Ctrl+R"), ("table", &"keys"), ("name", &"find")],
        );
        let (b, w) = build("[keys]\nfind = \"Ctrl+R\"", Keymap::Vim);
        assert_eq!(w, vec![shadow]);
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('r'), KeyModifiers::CONTROL), ed),
            Some(Action::Find)
        );
        let (_, w) = build("[keys]\nfind = \"Ctrl+R\"", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        // A default key written again is no news; Alt chords never shadow.
        let (_, w) = build("[keys]\nfind = \"Ctrl+F\"\nsave = \"Alt+D\"", Keymap::Vim);
        assert!(w.is_empty(), "{w:?}");
    }

    #[test]
    fn leader_keys() {
        let (b, w) = build("[keys.vim]\nleader = \",\"\nrun = \"x\"", Keymap::Vim);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            b.leader(),
            LeaderKeys {
                leader: ',',
                run: 'x',
                ..LeaderKeys::default()
            }
        );
        let help = b.vim_help();
        assert!(help.contains(&(",x".to_string(), Msg::VimHelpRun)));
        assert!(help.contains(&(",e".to_string(), Msg::VimHelpExplain)));
        assert!(Bindings::defaults()
            .vim_help()
            .contains(&("<Space>r".to_string(), Msg::VimHelpRun)));

        let (b, w) = build("[keys.vim]\nleader = \"Space\"", Keymap::Vim);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(b.leader(), LeaderKeys::default());

        let (b, w) = build("[keys.vim]\nleader = \"Ctrl+A\"\nfoo = \"x\"", Keymap::Vim);
        assert_eq!(b.leader(), LeaderKeys::default());
        assert_eq!(
            w,
            vec![
                trf(
                    Msg::KeysUnknownAction,
                    &[("name", &"foo"), ("table", &"keys.vim")]
                ),
                trf(
                    Msg::KeysBadKey,
                    &[
                        ("key", &"Ctrl+A"),
                        ("table", &"keys.vim"),
                        ("name", &"leader"),
                        ("why", &tr(Msg::KeyWhyLeaderPlain))
                    ]
                ),
            ]
        );

        // `explain` loses `e` to `run` (the later goes), then `run` loses
        // it to `explain`'s default; `explain`, dropped only because of
        // `run`, comes back. Only `run` warns.
        let (b, w) = build("[keys.vim]\nrun = \"e\"\nexplain = \"e\"", Keymap::Vim);
        assert_eq!(b.leader(), LeaderKeys::default());
        assert_eq!(
            w,
            vec![conflict_user("e", "keys.vim.explain", "keys.vim", "run")]
        );
        // Against a default key; the space shows as `Space`.
        let (b, w) = build(
            "[keys.vim]\nleader = \",\"\nrun = \"Space\"\nexplain = \"Space\"",
            Keymap::Vim,
        );
        assert_eq!(b.leader().run, ' ');
        assert_eq!(b.leader().explain, 'e');
        assert_eq!(
            w,
            vec![conflict_user(
                "Space",
                "keys.vim.run",
                "keys.vim",
                "explain"
            )]
        );
        let (b, w) = build("[keys.vim]\nformat = \"r\"", Keymap::Vim);
        assert_eq!(b.leader(), LeaderKeys::default());
        assert_eq!(w, vec![conflict("r", "keys.vim.run", "keys.vim", "format")]);
        // A key after the leader with a modifier, or two of them.
        let (b, w) = build(
            "[keys.vim]\nformat = \"Alt+f\"\nrun = [\"a\", \"b\"]",
            Keymap::Vim,
        );
        assert_eq!(b.leader(), LeaderKeys::default());
        assert_eq!(w.len(), 2, "{w:?}");
    }

    #[test]
    fn user_conflicts_are_table_major() {
        // `[keys]` comes before `[keys.files]` (the remapping-keys page's
        // order), though `new_file` comes before `find` in the action order.
        let (b, w) = build(
            "[keys]\nfind = \"m\"\n[keys.files]\nnew_file = \"m\"",
            Keymap::Standard,
        );
        assert_eq!(
            w,
            vec![conflict_user("m", "keys.find", "keys.files", "new_file")]
        );
        let m = ev(KeyCode::Char('m'), KeyModifiers::NONE);
        assert_eq!(b.action_for(&m, cx(Focus::Files, None)), Some(Action::Find));
        assert_eq!(b.keys_label(Action::FilesNewFile), Some("a".into()));
    }

    #[test]
    fn defaults_first_and_dropped_entries_come_back() {
        let ed = cx(Focus::Editor, None);
        let c = KeyModifiers::CONTROL;
        // `format`'s Ctrl+F is `find`'s default: `format` goes first, so
        // `quit` never loses Ctrl+G to it.
        let (b, w) = build(
            "[keys]\nformat = [\"Ctrl+G\", \"Ctrl+F\"]\nquit = \"Ctrl+G\"",
            Keymap::Standard,
        );
        assert_eq!(w, vec![conflict("Ctrl+F", "keys.find", "keys", "format")]);
        assert_eq!(
            b.action_for(&ev(KeyCode::Char('g'), c), ed),
            Some(Action::Quit)
        );
        assert_eq!(
            b.keys_label(Action::Format),
            Some("Ctrl+Alt+L / Alt+Shift+F".into())
        );
        // An entry dropped for another user entry comes back once that one
        // goes: `quit` loses Ctrl+G to `save` (the later goes); with its
        // default Ctrl+Q back, `save` loses Ctrl+Q to it and goes; then
        // `quit` fits again and keeps Ctrl+G. The warning tells the end.
        let (b, w) = build(
            "[keys]\nsave = [\"Ctrl+G\", \"Ctrl+Q\"]\nquit = \"Ctrl+G\"",
            Keymap::Standard,
        );
        assert_eq!(
            w,
            vec![conflict_user("Ctrl+G", "keys.quit", "keys", "save")]
        );
        assert_eq!(b.keys_label(Action::Quit), Some("Ctrl+G".into()));
        assert_eq!(b.keys_label(Action::Save), Some("Ctrl+S".into()));
    }

    #[test]
    fn nav_shadow_warns() {
        let nav = |key: &str, table: &str, name: &str| shadow(Msg::KeysNavShadow, key, table, name);
        let (b, w) = build("[keys]\nfocus_up = \"Up\"", Keymap::Standard);
        assert_eq!(w, vec![nav("↑", "keys", "focus_up")]);
        // The user key wins.
        assert_eq!(
            b.action_for(&ev(KeyCode::Up, KeyModifiers::NONE), cx(Focus::Files, None)),
            Some(Action::FocusUp)
        );
        let (_, w) = build("[keys.result]\ncopy = \"j\"", Keymap::Vim);
        assert_eq!(w, vec![nav("j", "keys.result", "copy")]);
        // `j` is no navigation key with the standard keymap.
        let (_, w) = build("[keys.result]\ncopy = \"j\"", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        let (_, w) = build(
            "[keys.output]\nfilter = [\"Ctrl+End\", \"Shift+PgDn\"]\n[keys.files]\nopen = \"Home\"",
            Keymap::Standard,
        );
        assert_eq!(
            w,
            vec![
                nav("Home", "keys.files", "open"),
                nav("Ctrl+End", "keys.output", "filter"),
                nav("Shift+PgDn", "keys.output", "filter"),
            ]
        );
        // The plan's own default arrows and letters are no news.
        let (_, w) = build("[keys.plan]\ncollapse = [\"Left\", \"h\"]", Keymap::Vim);
        assert!(w.is_empty(), "{w:?}");
        for (text, vim, want) in [
            ("Shift+Left", false, true),
            ("Ctrl+Home", false, true),
            ("Ctrl+Left", false, false),
            ("Alt+Up", false, false),
            ("Enter", false, false),
            ("g", true, true),
            ("G", true, true),
            ("5", true, true),
            ("0", true, true),
            ("^", true, true),
            ("$", true, true),
            ("Ctrl+D", true, true),
            ("Ctrl+u", true, true),
            ("Ctrl+Shift+D", true, false),
            ("x", true, false),
            ("Esc", true, false),
            ("g", false, false),
        ] {
            let c = Chord::parse(text).unwrap();
            assert_eq!(is_nav_key(&c, vim), want, "{text} vim={vim}");
        }
    }

    #[test]
    fn editor_shadow_warns() {
        let ed = shadow(Msg::KeysEditorShadow, "Ctrl+Z", "keys", "save");
        let (b, w) = build("[keys]\nsave = \"Ctrl+Z\"", Keymap::Standard);
        assert_eq!(w, vec![ed]);
        assert_eq!(
            b.action_for(
                &ev(KeyCode::Char('z'), KeyModifiers::CONTROL),
                cx(Focus::Editor, None)
            ),
            Some(Action::Save)
        );
        // `Ctrl+@`, the completion list's other key (`Ctrl+Space` is the
        // Result panel's select_column, a conflict of its own).
        let (_, w) = build("[keys]\nsave = \"Ctrl+@\"", Keymap::Standard);
        assert_eq!(
            w,
            vec![shadow(Msg::KeysEditorShadow, "Ctrl+@", "keys", "save")]
        );
        // With vim, the vim warning says it instead.
        let (_, w) = build("[keys]\nsave = \"Ctrl+Z\"", Keymap::Vim);
        assert!(w.is_empty(), "{w:?}");
        let (_, w) = build("[keys]\nsave = \"Ctrl+V\"", Keymap::Vim);
        assert_eq!(
            w,
            vec![shadow(Msg::KeysVimShadow, "Ctrl+V", "keys", "save")]
        );
    }

    #[test]
    fn key_hint_prefers_a_global_key() {
        let (b, w) = build("[keys]\nrun = [\"x\", \"Ctrl+R\"]", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(b.keys_label(Action::Run), Some("x / Ctrl+R".into()));
        assert_eq!(b.key_hint(Action::Run), "Ctrl+R");
        assert_eq!(Bindings::defaults().key_hint(Action::Help), "F12");
        let (b, _) = build("[keys]\nhelp = [\"?\"]", Keymap::Standard);
        assert_eq!(b.key_hint(Action::Help), "?");
    }

    #[test]
    fn connecting_hint_falls_back_to_the_palette() {
        init(Locale::En);
        let (b, w) = build("[keys]\ncancel = []", Keymap::Standard);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(
            b.connecting_hint(None),
            trf(Msg::ConnectingHint, &[("key", &"Ctrl+P")])
        );
    }
}
