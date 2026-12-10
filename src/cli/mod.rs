//! The command line: the TUI, `--help`, `--version` and the CLI mode
//! (`connections`, `schemas`, `tables`, `describe`, `query`) and the MCP
//! server's command line (`mcp`).

mod args;
pub mod exec;
mod help;
pub mod render;

pub use args::{
    parse, Cli, Command, CommandName, ConnArgs, McpArgs, OutFormat, SqlSource, TargetSpec,
    DEFAULT_LIMIT, DEFAULT_MAX_ROWS, DEFAULT_TIMEOUT_SECS,
};
pub use help::command_help;

use crate::paths::AppPaths;

/// The `--version` line.
pub fn version_text() -> String {
    format!("databasetui {}", env!("CARGO_PKG_VERSION"))
}

/// The `--help` text: usage, the folders this platform uses and the docs
/// link. `paths` is `None` when the folders cannot be determined.
pub fn help_text(paths: Option<&AppPaths>) -> String {
    let mut out = format!(
        "{}\n{}\n\nUsage: databasetui [OPTIONS]\n       databasetui <COMMAND> [ARGS]\n\nOptions:\n  -h, --help     Print this help\n  -V, --version  Print the version\n\n{}",
        version_text(),
        env!("CARGO_PKG_DESCRIPTION"),
        help::COMMANDS,
    );
    if let Some(p) = paths {
        out.push_str(&format!(
            "\nFiles (set DATABASETUI_HOME to move all of them):\n  config.toml, connections.toml, snippets.toml  {}\n  history, session, workspace                   {}\n",
            p.config_dir.display(),
            p.data_dir.display(),
        ));
    }
    out.push_str(&format!(
        "\nDocumentation: {}\n",
        env!("CARGO_PKG_REPOSITORY")
    ));
    out
}
