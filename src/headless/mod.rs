//! The CLI mode's core, without any UI: errors, access rules, connection
//! targets and passwords, and running statements. The `databasetui`
//! commands (`crate::cli`) are its first front end; the MCP server will be
//! the second.

pub mod access;
pub mod error;
pub mod password;
pub mod run;
mod script;
pub mod target;

pub use error::{CliError, ErrorCode};

use std::io::Write;
use std::path::Path;

use crate::config::settings::MongoSettings;

/// Reads `[mongodb]` from `config_dir/config.toml` for a front end without a settings UI,
/// writing each warning to `err` as `databasetui: warning: ...`.
pub fn mongo_settings(config_dir: &Path, err: &mut dyn Write) -> MongoSettings {
    let (settings, warnings) = MongoSettings::load(&config_dir.join("config.toml"));
    for warning in warnings {
        // A best-effort warning: a stderr that cannot be written to stops nothing.
        let _ = writeln!(err, "databasetui: warning: {warning}");
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mongo_settings_prints_warnings_with_the_cli_prefix() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[mongodb]\nsample_size = 0\n",
        )
        .unwrap();
        let mut err = Vec::new();
        let m = mongo_settings(dir.path(), &mut err);
        assert_eq!(m, MongoSettings::default());
        let text = String::from_utf8(err).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.starts_with("databasetui: warning: "), "{text}");
        assert!(text.contains("sample_size"), "{text}");
    }
}
