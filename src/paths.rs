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
        let paths = Self::locate()?;
        paths.create()?;
        Ok(paths)
    }

    /// Resolves the directories like [`AppPaths::resolve`] but touches the
    /// disk nowhere (`--help` prints these).
    pub fn locate() -> anyhow::Result<AppPaths> {
        if let Some(home) = std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
            let root = Path::new(&home);
            return Ok(Self::from_dirs(root.join("config"), root.join("data")));
        }
        let dirs = directories::ProjectDirs::from("", "", "databasetui")
            .ok_or_else(|| anyhow!("could not determine the user's home directory"))?;
        Ok(Self::from_dirs(
            dirs.config_dir().to_path_buf(),
            dirs.data_dir().to_path_buf(),
        ))
    }

    /// Builds the layout under `root` (`root/config`, `root/data`) and creates it.
    pub fn under(root: &Path) -> anyhow::Result<AppPaths> {
        let paths = Self::from_dirs(root.join("config"), root.join("data"));
        paths.create()?;
        Ok(paths)
    }

    fn from_dirs(config_dir: PathBuf, data_dir: PathBuf) -> AppPaths {
        let workspace_dir = data_dir.join("workspace");
        AppPaths {
            config_dir,
            data_dir,
            workspace_dir,
        }
    }

    fn create(&self) -> anyhow::Result<()> {
        for dir in [&self.config_dir, &self.data_dir, &self.workspace_dir] {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("creating directory {}", dir.display()))?;
        }
        Ok(())
    }
}

/// Resolves a path typed by the user (e.g. a SQLite file in the connection
/// form): a leading `~` means the home directory, and a relative path is made
/// absolute against the current directory, so the saved path does not depend
/// on where the application is started next time.
pub fn resolve_user_path(input: &str) -> PathBuf {
    let base = directories::BaseDirs::new();
    let cwd = std::env::current_dir().ok();
    resolve_user_path_with(
        input,
        base.as_ref().map(directories::BaseDirs::home_dir),
        cwd.as_deref(),
    )
}

fn resolve_user_path_with(input: &str, home: Option<&Path>, cwd: Option<&Path>) -> PathBuf {
    let expanded = match (input.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home.to_path_buf(),
        (Some(rest), Some(home)) if rest.starts_with(std::path::is_separator) => {
            home.join(rest.trim_start_matches(std::path::is_separator))
        }
        _ => PathBuf::from(input),
    };
    match cwd {
        Some(cwd) if expanded.is_relative() => cwd.join(expanded),
        _ => expanded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_path_expands_tilde() {
        let home = Path::new("/home/u");
        let cwd = Path::new("/work");
        let r = |s: &str| resolve_user_path_with(s, Some(home), Some(cwd));
        assert_eq!(r("~"), PathBuf::from("/home/u"));
        assert_eq!(r("~/db/x.sqlite"), PathBuf::from("/home/u/db/x.sqlite"));
        // Only a leading `~` (alone or before a separator) means home.
        assert_eq!(r("~bob/x.db"), PathBuf::from("/work/~bob/x.db"));
        assert_eq!(r("/a/~/b.db"), PathBuf::from("/a/~/b.db"));
        // Without a known home the text stays as typed (made absolute).
        assert_eq!(
            resolve_user_path_with("~/x.db", None, Some(cwd)),
            PathBuf::from("/work/~/x.db")
        );
    }

    #[test]
    fn user_path_makes_relative_paths_absolute() {
        let cwd = Path::new("/work");
        let r = |s: &str| resolve_user_path_with(s, None, Some(cwd));
        assert_eq!(r("x.db"), PathBuf::from("/work/x.db"));
        assert_eq!(r("./data/x.db"), PathBuf::from("/work/./data/x.db"));
        assert_eq!(r("/abs/x.db"), PathBuf::from("/abs/x.db"));
        // Without a current directory a relative path is kept.
        assert_eq!(
            resolve_user_path_with("x.db", None, None),
            PathBuf::from("x.db")
        );
    }

    #[test]
    fn user_path_uses_the_real_current_dir() {
        let p = resolve_user_path("x.db");
        assert!(p.is_absolute(), "{}", p.display());
        assert_eq!(p, std::env::current_dir().unwrap().join("x.db"));
    }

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
