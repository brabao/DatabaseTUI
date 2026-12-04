//! Key bindings: one [`Action`] enum and one [`BINDINGS`] table.
//!
//! The table is the single source of truth for dispatch ([`action_for`]),
//! the help modal and the status-bar hint. To add a shortcut: add an
//! [`Action`] variant (and to [`Action::ALL`] and [`Action::title`]), add a
//! [`Binding`] to [`BINDINGS`], and handle the action in `App::dispatch`.
//! An action reached only from the command palette goes in
//! [`Action::PALETTE_ONLY`] instead of the table.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::layout::{BottomTab, Focus};
use crate::i18n::Msg;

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
    /// Result: search the loaded cells.
    ResultSearch,
    /// Result: go to the next match of the search.
    ResultNextMatch,
    /// Result: go to the previous match of the search.
    ResultPrevMatch,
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
    /// Switch the active tab between autocommit and manual transactions
    /// (palette only).
    ToggleTxMode,
    /// Read `snippets.toml` again (palette only).
    ReloadSnippets,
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
        Action::ResultSearch,
        Action::ResultNextMatch,
        Action::ResultPrevMatch,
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
        Action::DbReload,
        Action::CommandPalette,
        Action::Find,
        Action::Replace,
        Action::ToggleKeymap,
        Action::ToggleTxMode,
        Action::ReloadSnippets,
    ];

    /// Actions with no shortcut, reached from the command palette only.
    pub const PALETTE_ONLY: &'static [Action] = &[
        Action::ToggleKeymap,
        Action::ToggleTxMode,
        Action::ReloadSnippets,
    ];

    /// Description in the help and the README, where related actions share
    /// one row: the focus cycle (`Tab / Shift+Tab`) and the focus moves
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
            Action::ResultSearch => Msg::KeyResultSearch,
            Action::ResultNextMatch => Msg::KeyNextMatch,
            Action::ResultPrevMatch => Msg::KeyPrevMatch,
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
            Action::DbReload => Msg::KeyReloadConnection,
            Action::CommandPalette => Msg::KeyCommandPalette,
            Action::Find => Msg::KeyFind,
            Action::Replace => Msg::KeyReplace,
            Action::ToggleKeymap => Msg::KeyToggleKeymap,
            Action::ToggleTxMode => Msg::KeyToggleTxMode,
            Action::ReloadSnippets => Msg::KeyReloadSnippets,
        }
    }
}

/// A key plus the modifiers it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    /// The key.
    pub code: KeyCode,
    /// Required `CONTROL`/`ALT` bits. `SHIFT` is required only together
    /// with one of them (`Alt+Shift+F`), see [`Chord::matches`].
    pub mods: KeyModifiers,
}

impl Chord {
    /// A chord of `code` with `mods`.
    pub const fn new(code: KeyCode, mods: KeyModifiers) -> Chord {
        Chord { code, mods }
    }

    /// Whether `k` triggers this chord: the key code matches and the
    /// `CONTROL` and `ALT` bits equal the chord's. Letters ignore case only
    /// when the chord has `CONTROL` or `ALT` (`Ctrl+T` and `Ctrl+Shift+T`
    /// both match); a plain-letter chord needs the exact character (`f` does
    /// not match `F`). `SHIFT` is ignored for chords without it (`?` arrives
    /// with it, and `Shift+Tab` is `BackTab`); a chord that has `SHIFT` and
    /// `CONTROL`/`ALT` (`Alt+Shift+F`) needs the uppercase character or the
    /// `SHIFT` bit on the event, so `Alt+f` does not match it.
    pub fn matches(&self, k: &KeyEvent) -> bool {
        let mask = KeyModifiers::CONTROL | KeyModifiers::ALT;
        let code_ok = match (self.code, k.code) {
            // `Alt+Shift+F` is not `Alt+f`: a chord with `SHIFT` needs the
            // uppercase character or the `SHIFT` bit on the event.
            (KeyCode::Char(a), KeyCode::Char(b))
                if self.mods.intersects(mask) && self.mods.contains(SHIFT) =>
            {
                a == b || (k.modifiers.contains(SHIFT) && a.eq_ignore_ascii_case(&b))
            }
            (KeyCode::Char(a), KeyCode::Char(b)) if self.mods.intersects(mask) => {
                a.eq_ignore_ascii_case(&b)
            }
            (a, b) => a == b,
        };
        code_ok && (k.modifiers & mask) == (self.mods & mask)
    }

    /// The chord as shown to the user, e.g. `Ctrl+Enter` or `Alt+←`.
    pub fn label(&self) -> String {
        let mut out = String::new();
        if self.mods.contains(KeyModifiers::CONTROL) {
            out.push_str("Ctrl+");
        }
        if self.mods.contains(KeyModifiers::ALT) {
            out.push_str("Alt+");
        }
        if self.mods.contains(KeyModifiers::SHIFT) {
            out.push_str("Shift+");
        }
        match self.code {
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
}

/// Where a binding is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Always.
    Global,
    /// Whenever the editor does not have focus.
    OutsideEditor,
    /// Only with this panel focused (Result and Output: the bottom dock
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

/// One row of the binding table.
#[derive(Debug, Clone, Copy)]
pub struct Binding {
    /// What the chords do.
    pub action: Action,
    /// Alternative chords for the action.
    pub chords: &'static [Chord],
    /// Where they are active.
    pub scope: Scope,
    /// Which keymaps they are active in.
    pub keymaps: Keymaps,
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
const fn bind(action: Action, chords: &'static [Chord], scope: Scope) -> Binding {
    Binding {
        action,
        chords,
        scope,
        keymaps: Keymaps::Both,
    }
}
const fn standard_only(b: Binding) -> Binding {
    Binding {
        keymaps: Keymaps::StandardOnly,
        ..b
    }
}
const FILES: Scope = Scope::Panel(PanelScope::Files);
const DATABASES: Scope = Scope::Panel(PanelScope::Databases);
const RESULT: Scope = Scope::Panel(PanelScope::Result);
const PLAN: Scope = Scope::Panel(PanelScope::Plan);

/// The vim keymap's keys in the help and the README: `(keys, description)`.
/// Keys separated by `" / "` are separate README tokens. Shown only with
/// the vim keymap on (the README always lists them).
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

/// The completion list's keys in the help and the README:
/// `(keys, description)`. Keys separated by `" / "` are separate README
/// tokens. They work in both keymaps (in vim, in insert mode).
pub const COMPLETION_HELP: &[(&str, Msg)] = &[
    ("Ctrl+Space / Ctrl+@", Msg::CompletionHelpOpen),
    ("Enter / Ctrl+Y", Msg::CompletionHelpAccept),
    ("Tab", Msg::CompletionHelpReplace),
    ("↑ / ↓ / Ctrl+N / Ctrl+P", Msg::CompletionHelpMove),
    ("Esc / Ctrl+E", Msg::CompletionHelpClose),
    ("prefix+Tab", Msg::CompletionHelpSnippetExpand),
    ("Tab / Shift+Tab", Msg::CompletionHelpSnippetFields),
];

/// Every binding, in the order the help lists them. The first match wins.
pub const BINDINGS: &[Binding] = &[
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
    bind(
        Action::Fullscreen,
        &[key(KeyCode::F(11)), alt(KeyCode::Char('m'))],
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
    bind(Action::ResultSearch, &[key(KeyCode::Char('/'))], RESULT),
    bind(Action::ResultNextMatch, &[key(KeyCode::Char('n'))], RESULT),
    bind(Action::ResultPrevMatch, &[key(KeyCode::Char('N'))], RESULT),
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

/// The action bound to `k` in the context `cx`, if any.
pub fn action_for(k: &KeyEvent, cx: KeyContext) -> Option<Action> {
    BINDINGS
        .iter()
        .filter(|b| b.scope.active(cx) && b.keymaps.active(cx))
        .find(|b| b.chords.iter().any(|c| c.matches(k)))
        .map(|b| b.action)
}

/// The distinct chord labels of `a` joined by `" / "`, or `None` when unbound.
pub fn keys_label(a: Action) -> Option<String> {
    let mut labels: Vec<String> = Vec::new();
    // An action bound in several panels (`/`) lists its key once.
    for l in BINDINGS
        .iter()
        .filter(|b| b.action == a)
        .flat_map(|b| b.chords.iter().map(Chord::label))
    {
        if !labels.contains(&l) {
            labels.push(l);
        }
    }
    (!labels.is_empty()).then(|| labels.join(" / "))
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

/// The status-bar hint while the active tab connects, put before
/// [`status_hint`]: says so, through which SSH host (`via`) while its
/// tunnel is being set up, with the key that gives up (`F9`; `Esc` keeps
/// its editing meaning).
pub fn connecting_hint(via: Option<&str>) -> String {
    let key = keys_label(Action::Cancel).unwrap_or_default();
    match via {
        Some(alias) => {
            crate::i18n::trf(Msg::ConnectingViaHint, &[("alias", &alias), ("key", &key)])
        }
        None => crate::i18n::trf(Msg::ConnectingHint, &[("key", &key)]),
    }
}

/// Builds the status-bar hint: Help, Quit, Run, Choose connection and New
/// console, with their keys (Help and Quit first, so they survive
/// truncation).
pub fn status_hint() -> String {
    HINT_ACTIONS
        .iter()
        .filter_map(|a| keys_label(*a).map(|k| format!("{k} {}", crate::i18n::tr(a.title()))))
        .collect::<Vec<_>>()
        .join("  ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{init, text, tr, Locale};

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
            | Action::ResultSearch
            | Action::ResultNextMatch
            | Action::ResultPrevMatch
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
            | Action::DbReload
            | Action::CommandPalette
            | Action::Find
            | Action::Replace
            | Action::ToggleKeymap
            | Action::ToggleTxMode
            | Action::ReloadSnippets => assert!(Action::ALL.contains(&a), "{a:?}"),
        }
    }

    fn overlap(a: Scope, b: Scope) -> bool {
        match (a, b) {
            (Scope::Global, _) | (_, Scope::Global) => true,
            (Scope::OutsideEditor, _) | (_, Scope::OutsideEditor) => true,
            (Scope::Panel(x), Scope::Panel(y)) => x == y,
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
        for (i, x) in BINDINGS.iter().enumerate() {
            for y in &BINDINGS[i + 1..] {
                if !overlap(x.scope, y.scope) {
                    continue;
                }
                for c in x.chords {
                    assert!(!y.chords.contains(c), "{c:?} bound twice");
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
            // CONTROL and ALT must match exactly; SHIFT is ignored.
            (KeyCode::F(5), ctrl, ed, None),
            (KeyCode::F(5), shift, ed, Some(Run)),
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
            (KeyCode::Char('r'), n, dbs, None),
            (KeyCode::Enter, n, dbs, Some(DbToggle)),
            (KeyCode::Char('a'), ctrl, res, Some(ResultSelectAll)),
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
        assert_eq!(HINT_ACTIONS.len(), h.split("  ").count());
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
