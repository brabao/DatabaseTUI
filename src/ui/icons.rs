//! Every icon the UI draws, in the three sets the `icons` setting chooses:
//! emoji for the trees and tabs (with plain Unicode buttons), Nerd Font
//! glyphs for both, or nothing but the plain Unicode buttons. The rest of
//! the UI asks [`glyph`] and never writes an icon literal of its own, so
//! one symbol means the same thing in every panel.

use serde::Deserialize;

use crate::db::types::DriverKind;

/// Which glyphs the UI uses (`icons` in `config.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IconSet {
    /// Emoji in the trees, the tabs and the editor's header; plain Unicode
    /// buttons (the default).
    #[default]
    Emoji,
    /// Nerd Font glyphs everywhere (needs a Nerd Font in the terminal).
    Nerd,
    /// No icons in the trees, tabs or header; plain Unicode buttons.
    None,
}

/// An icon of the UI: a button's or a tree row's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// Run the statement.
    Run,
    /// Stop what runs.
    Stop,
    /// Explain the statement.
    Explain,
    /// Explain Analyze the statement.
    ExplainAnalyze,
    /// Format the SQL.
    Format,
    /// Commit the transaction.
    Commit,
    /// Roll the transaction back.
    Rollback,
    /// Find in the editor.
    Find,
    /// Close a tab or a bar.
    Close,
    /// Open a new tab.
    NewTab,
    /// A file (Files tree, editor tab).
    File,
    /// A closed folder or schema.
    FolderClosed,
    /// An open folder or schema.
    FolderOpen,
    /// Create a file.
    NewFile,
    /// Create a folder.
    NewFolder,
    /// Rename.
    Rename,
    /// Delete.
    Delete,
    /// Filter a tree.
    Filter,
    /// Create a connection.
    NewConnection,
    /// Open a console on the selected connection.
    ConsoleHere,
    /// Choose the tab's connection (the AI with no connection).
    ChooseConnection,
    /// Edit a connection.
    EditConnection,
    /// Delete a connection.
    DeleteConnection,
    /// Reload.
    Reload,
    /// A database of the Databases tree.
    Database,
    /// Copy.
    Copy,
    /// Copy as a format.
    CopyAs,
    /// Search the grid or the log.
    Search,
    /// The previous match.
    PrevMatch,
    /// The next match.
    NextMatch,
    /// View a value (a cell, a plan node, an entry's SQL).
    ViewValue,
    /// Select every cell.
    SelectAll,
    /// Export the result.
    Export,
    /// The previous result tab.
    PrevResult,
    /// The next result tab.
    NextResult,
    /// The plan as raw text.
    PlanRaw,
    /// A plan node's details.
    Details,
    /// Expand or collapse.
    Expand,
    /// Output's filter, showing everything.
    OutputFilter,
    /// Output's filter, narrowed.
    OutputFilterOn,
    /// Go to the error.
    GoToError,
    /// Open in a console.
    OpenInConsole,
    /// Send to the agent.
    Send,
    /// Start a new conversation.
    NewConversation,
    /// The agent's Read-only mode.
    ModeReadOnly,
    /// The agent's Free mode.
    ModeFree,
    /// The API key.
    ApiKey,
    /// The AI model.
    Model,
    /// Show or hide Files.
    PanelFiles,
    /// Show or hide Databases.
    PanelDatabases,
    /// Show or hide Result.
    PanelResult,
    /// Show or hide Output.
    PanelOutput,
    /// Show or hide the AI tab.
    PanelAi,
    /// Fullscreen.
    Fullscreen,
    /// The command palette.
    Palette,
    /// Help.
    Help,
    /// Find: match case.
    Case,
    /// Find: whole words.
    Word,
    /// Find: regular expression.
    Regex,
    /// A result that ended well (the status bar's summary).
    Succeeded,
    /// A result that failed (the status bar's summary).
    Failed,
    /// A connection's database engine.
    Engine(DriverKind),
    /// A connection linked to a Docker container (a tree badge).
    Docker,
    /// A connection typed by hand (the form's origin choice).
    Manual,
}

impl Icon {
    /// The icons buttons use (every one but the tree and tab icons).
    pub const BUTTONS: &'static [Icon] = &[
        Icon::Run,
        Icon::Stop,
        Icon::Explain,
        Icon::ExplainAnalyze,
        Icon::Format,
        Icon::Commit,
        Icon::Rollback,
        Icon::Find,
        Icon::Close,
        Icon::NewTab,
        Icon::NewFile,
        Icon::NewFolder,
        Icon::Rename,
        Icon::Delete,
        Icon::Filter,
        Icon::NewConnection,
        Icon::ConsoleHere,
        Icon::ChooseConnection,
        Icon::EditConnection,
        Icon::DeleteConnection,
        Icon::Reload,
        Icon::Copy,
        Icon::CopyAs,
        Icon::Search,
        Icon::PrevMatch,
        Icon::NextMatch,
        Icon::ViewValue,
        Icon::SelectAll,
        Icon::Export,
        Icon::PrevResult,
        Icon::NextResult,
        Icon::PlanRaw,
        Icon::Details,
        Icon::Expand,
        Icon::OutputFilter,
        Icon::OutputFilterOn,
        Icon::GoToError,
        Icon::OpenInConsole,
        Icon::Send,
        Icon::NewConversation,
        Icon::ModeReadOnly,
        Icon::ModeFree,
        Icon::ApiKey,
        Icon::Model,
        Icon::PanelFiles,
        Icon::PanelDatabases,
        Icon::PanelResult,
        Icon::PanelOutput,
        Icon::PanelAi,
        Icon::Fullscreen,
        Icon::Palette,
        Icon::Help,
        Icon::Case,
        Icon::Word,
        Icon::Regex,
    ];
}

/// The plain Unicode glyph of a button (the `emoji` and `none` sets).
fn unicode(icon: Icon) -> Option<&'static str> {
    Some(match icon {
        Icon::Run => "▶",
        Icon::Stop => "■",
        Icon::Explain => "◇",
        Icon::ExplainAnalyze => "◆",
        Icon::Format => "≡",
        Icon::Commit => "✓",
        Icon::Rollback => "↺",
        Icon::Find | Icon::Filter | Icon::Search => "⌕",
        Icon::Close => "×",
        Icon::NewTab | Icon::NewFile | Icon::NewConnection => "+",
        Icon::ChooseConnection => "⊕",
        Icon::ConsoleHere => "❯",
        Icon::NewFolder => "+/",
        Icon::Rename | Icon::EditConnection => "✎",
        Icon::Delete | Icon::DeleteConnection => "✗",
        Icon::Reload => "↻",
        Icon::Copy => "⧉",
        Icon::CopyAs => "⎘",
        Icon::PrevMatch => "↑",
        Icon::NextMatch => "↓",
        Icon::ViewValue | Icon::Details => "⊡",
        Icon::SelectAll => "⬚",
        Icon::Export => "⤓",
        Icon::PrevResult => "◂",
        Icon::NextResult => "▸",
        Icon::PlanRaw => "¶",
        Icon::Expand => "⇕",
        Icon::OutputFilter => "▽",
        Icon::OutputFilterOn => "▼",
        Icon::GoToError => "↯",
        Icon::OpenInConsole => "↗",
        Icon::Send => "➤",
        Icon::NewConversation => "✚",
        Icon::ModeReadOnly | Icon::ModeFree => "◐",
        Icon::ApiKey => "⚿",
        Icon::Model => "❖",
        Icon::PanelFiles => "▤",
        Icon::PanelDatabases => "⛁",
        Icon::PanelResult => "▦",
        Icon::PanelOutput => "▭",
        Icon::PanelAi => "✦",
        Icon::Fullscreen => "⤢",
        Icon::Palette => "≡",
        Icon::Help => "?",
        Icon::Case => "Aa",
        Icon::Word => "W",
        Icon::Regex => ".*",
        Icon::Succeeded => "✓",
        Icon::Failed => "✗",
        Icon::Manual => "✎",
        Icon::File
        | Icon::FolderClosed
        | Icon::FolderOpen
        | Icon::Database
        | Icon::Engine(_)
        | Icon::Docker => return None,
    })
}

/// The emoji of a tree or tab icon (the `emoji` set).
fn emoji(icon: Icon) -> Option<&'static str> {
    Some(match icon {
        Icon::File => "📄",
        Icon::FolderClosed => "📁",
        Icon::FolderOpen => "📂",
        Icon::Database => "🛢\u{fe0f}",
        Icon::Engine(DriverKind::Postgres) => "🐘",
        Icon::Engine(DriverKind::Mysql) => "🐬",
        Icon::Engine(DriverKind::Mariadb) => "🦭",
        Icon::Engine(DriverKind::Sqlite) => "🪶",
        Icon::Engine(DriverKind::Mongodb) => "🍃",
        Icon::Docker => "🐳",
        _ => return None,
    })
}

/// The Nerd Font glyph of every icon (the `nerd` set).
fn nerd(icon: Icon) -> &'static str {
    match icon {
        Icon::Run => "\u{f040a}",
        Icon::Stop => "\u{f04db}",
        Icon::Explain => "\u{f0645}",
        Icon::ExplainAnalyze => "\u{f066c}",
        Icon::Format => "\u{f0262}",
        Icon::Commit => "\u{f012c}",
        Icon::Rollback => "\u{f054c}",
        Icon::Find | Icon::Filter | Icon::Search => "\u{f0349}",
        Icon::Close => "\u{f0156}",
        Icon::NewTab => "\u{f0415}",
        Icon::File => "\u{f022e}",
        Icon::FolderClosed => "\u{f07b}",
        Icon::FolderOpen => "\u{f07c}",
        Icon::NewFile => "\u{f0eed}",
        Icon::NewFolder => "\u{f0b9d}",
        Icon::Rename => "\u{f0cb6}",
        Icon::Delete => "\u{f0a7a}",
        Icon::NewConnection => "\u{f1633}",
        // md-console.
        Icon::ConsoleHere => "\u{f018d}",
        Icon::ChooseConnection => "\u{f04e1}",
        Icon::EditConnection => "\u{f162b}",
        Icon::DeleteConnection => "\u{f1635}",
        Icon::Reload => "\u{f0450}",
        Icon::Database => "\u{f01bc}",
        Icon::Copy => "\u{f018f}",
        Icon::CopyAs => "\u{f0a38}",
        Icon::PrevMatch => "\u{f005d}",
        Icon::NextMatch => "\u{f0045}",
        Icon::ViewValue | Icon::Details => "\u{f06d0}",
        Icon::SelectAll => "\u{f0486}",
        Icon::Export => "\u{f0120}",
        Icon::PrevResult => "\u{f0141}",
        Icon::NextResult => "\u{f0142}",
        Icon::PlanRaw => "\u{f09ed}",
        Icon::Expand => "\u{f054f}",
        Icon::OutputFilter => "\u{f0233}",
        Icon::OutputFilterOn => "\u{f0232}",
        Icon::GoToError => "\u{f05d6}",
        Icon::OpenInConsole => "\u{f03cc}",
        Icon::Send => "\u{f048a}",
        Icon::NewConversation => "\u{f1412}",
        Icon::ModeReadOnly => "\u{f0341}",
        Icon::ModeFree => "\u{f0fc7}",
        Icon::ApiKey => "\u{f0dd6}",
        Icon::Model => "\u{f06a9}",
        Icon::PanelFiles => "\u{f0256}",
        Icon::PanelDatabases => "\u{f1632}",
        Icon::PanelResult => "\u{f04eb}",
        Icon::PanelOutput => "\u{f018d}",
        Icon::PanelAi => "\u{f0674}",
        Icon::Fullscreen => "\u{f0293}",
        Icon::Palette => "\u{f035c}",
        Icon::Help => "\u{f0625}",
        Icon::Case => "\u{f0b34}",
        Icon::Word => "\u{f0c2d}",
        Icon::Regex => "\u{f0451}",
        Icon::Succeeded => "\u{f012c}",
        Icon::Failed => "\u{f0159}",
        Icon::Engine(DriverKind::Postgres) => "\u{e76e}",
        Icon::Engine(DriverKind::Mysql) => "\u{e704}",
        Icon::Engine(DriverKind::Mariadb) => "\u{e828}",
        Icon::Engine(DriverKind::Sqlite) => "\u{e7c4}",
        Icon::Engine(DriverKind::Mongodb) => "\u{e7a4}",
        Icon::Docker => "\u{f0868}",
        Icon::Manual => "\u{f03eb}",
    }
}

/// The glyph of `icon` in `set`; `None` when the set draws no icon there
/// (the trees and tabs of the `none` set).
pub fn glyph(set: IconSet, icon: Icon) -> Option<&'static str> {
    match set {
        IconSet::Nerd => Some(nerd(icon)),
        IconSet::Emoji => unicode(icon).or_else(|| emoji(icon)),
        IconSet::None => unicode(icon),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    const TREE: [Icon; 5] = [
        Icon::File,
        Icon::FolderClosed,
        Icon::FolderOpen,
        Icon::Database,
        Icon::Engine(DriverKind::Postgres),
    ];

    #[test]
    fn every_button_icon_has_a_glyph_in_every_set() {
        for set in [IconSet::Emoji, IconSet::Nerd, IconSet::None] {
            for icon in Icon::BUTTONS {
                assert!(glyph(set, *icon).is_some(), "{set:?} {icon:?}");
            }
        }
    }

    #[test]
    fn none_has_no_tree_or_tab_icons() {
        for icon in TREE {
            assert_eq!(glyph(IconSet::None, icon), None, "{icon:?}");
        }
    }

    #[test]
    fn emoji_and_none_share_the_unicode_buttons() {
        for icon in Icon::BUTTONS {
            assert_eq!(glyph(IconSet::Emoji, *icon), glyph(IconSet::None, *icon));
        }
        assert_eq!(glyph(IconSet::Emoji, Icon::Copy), Some("⧉"));
        assert_eq!(glyph(IconSet::Nerd, Icon::Copy), Some("\u{f018f}"));
        assert_eq!(
            glyph(IconSet::Emoji, Icon::Engine(DriverKind::Postgres)),
            Some("🐘")
        );
        assert_eq!(glyph(IconSet::Emoji, Icon::Database), Some("🛢\u{fe0f}"));
    }

    #[test]
    fn docker_and_manual_glyphs() {
        assert_eq!(glyph(IconSet::Emoji, Icon::Docker), Some("🐳"));
        assert_eq!(glyph(IconSet::Nerd, Icon::Docker), Some("\u{f0868}"));
        assert_eq!(glyph(IconSet::None, Icon::Docker), None);
        assert_eq!(glyph(IconSet::Emoji, Icon::Manual), Some("✎"));
        assert_eq!(glyph(IconSet::None, Icon::Manual), Some("✎"));
        assert_eq!(glyph(IconSet::Nerd, Icon::Manual), Some("\u{f03eb}"));
        assert_eq!(glyph(IconSet::Emoji, Icon::Docker).unwrap().width(), 2);
        assert_eq!(glyph(IconSet::Nerd, Icon::Docker).unwrap().width(), 1);
        assert!(!Icon::BUTTONS.contains(&Icon::Docker));
    }

    #[test]
    fn result_marks_follow_the_set() {
        for set in [IconSet::Emoji, IconSet::None] {
            assert_eq!(glyph(set, Icon::Succeeded), Some("✓"));
            assert_eq!(glyph(set, Icon::Stop), Some("■"));
            assert_eq!(glyph(set, Icon::Failed), Some("✗"));
        }
        assert_eq!(glyph(IconSet::Nerd, Icon::Succeeded), Some("\u{f012c}"));
        assert_eq!(glyph(IconSet::Nerd, Icon::Failed), Some("\u{f0159}"));
    }

    #[test]
    fn glyph_widths_are_known() {
        // Unicode and Nerd glyphs take 1 column (`+/`, `Aa` and `.*` take
        // 2); emoji take 2.
        let two = [Icon::NewFolder, Icon::Case, Icon::Regex];
        for icon in Icon::BUTTONS {
            let w = glyph(IconSet::Emoji, *icon).unwrap().width();
            assert!(w == 1 || (two.contains(icon) && w == 2), "{icon:?} {w}");
            assert_eq!(glyph(IconSet::Nerd, *icon).unwrap().width(), 1, "{icon:?}");
        }
        for icon in TREE.into_iter().chain([
            Icon::Engine(DriverKind::Sqlite),
            Icon::Engine(DriverKind::Mysql),
            Icon::Engine(DriverKind::Mariadb),
            Icon::Engine(DriverKind::Mongodb),
        ]) {
            assert_eq!(glyph(IconSet::Emoji, icon).unwrap().width(), 2, "{icon:?}");
            assert_eq!(glyph(IconSet::Nerd, icon).unwrap().width(), 1, "{icon:?}");
        }
    }
}
