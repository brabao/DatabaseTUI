//! Resolution of the application's config, data and workspace directories.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context};

/// Environment variable that overrides every directory (`<dir>/config`, `<dir>/data`).
pub const HOME_ENV: &str = "DATABASETUI_HOME";

/// The directories the application reads from and writes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// Holds `config.toml` and `connections.toml`.
    pub config_dir: PathBuf,
    /// Holds persistent state such as `history.sqlite`.
    pub data_dir: PathBuf,
    /// Default folder for the user's `.sql` files (`<data_dir>/workspace`).
    pub workspace_dir: PathBuf,
}

impl AppPaths {
    /// Resolves the directories and creates them.
    ///
    /// Honours `DATABASETUI_HOME`; otherwise uses the platform's standard
    /// config and data locations for `databasetui`.
    pub fn resolve() -> anyhow::Result<AppPaths> {
        if let Some(home) = std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
            return Self::under(Path::new(&home));
        }
        let dirs = directories::ProjectDirs::from("", "", "databasetui")
            .ok_or_else(|| anyhow!("could not determine the user's home directory"))?;
        Self::from_dirs(
            dirs.config_dir().to_path_buf(),
            dirs.data_dir().to_path_buf(),
        )
    }

    /// Builds the layout under `root` (`root/config`, `root/data`) and creates it.
    pub fn under(root: &Path) -> anyhow::Result<AppPaths> {
        Self::from_dirs(root.join("config"), root.join("data"))
    }

    fn from_dirs(config_dir: PathBuf, data_dir: PathBuf) -> anyhow::Result<AppPaths> {
        let workspace_dir = data_dir.join("workspace");
        for dir in [&config_dir, &data_dir, &workspace_dir] {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("creating directory {}", dir.display()))?;
        }
        Ok(AppPaths {
            config_dir,
            data_dir,
            workspace_dir,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn under_creates_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let p = AppPaths::under(tmp.path()).unwrap();
        assert_eq!(p.config_dir, tmp.path().join("config"));
        assert_eq!(p.data_dir, tmp.path().join("data"));
        assert_eq!(p.workspace_dir, tmp.path().join("data").join("workspace"));
        assert!(p.config_dir.is_dir() && p.workspace_dir.is_dir());
    }
}
