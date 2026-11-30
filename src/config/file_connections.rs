//! Which connection each workspace file used last, keyed by the file's path
//! relative to the workspace root (`/` separated).

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use super::connections::write_private;

/// The connection remembered for one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBinding {
    /// Id of the saved connection.
    pub connection: String,
    /// Database to use on that connection (`None`: the connection's own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
}

/// On-disk shape of `file-connections.toml`.
#[derive(Default, Serialize, Deserialize)]
struct IndexFile {
    #[serde(default)]
    files: BTreeMap<String, FileBinding>,
}

/// The per-file connection index, backed by a TOML file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileConnections {
    path: PathBuf,
    files: BTreeMap<String, FileBinding>,
}

/// Whether `key` is `prefix` itself or lies below it.
fn under(key: &str, prefix: &str) -> bool {
    key == prefix
        || key
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

impl FileConnections {
    /// Loads the index from `path`; a missing file yields an empty index.
    pub fn load(path: impl Into<PathBuf>) -> anyhow::Result<Self> {
        let path = path.into();
        let files = match std::fs::read_to_string(&path) {
            Ok(text) => {
                let file: IndexFile = toml::from_str(&text)
                    .with_context(|| format!("invalid file {}", path.display()))?;
                file.files
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => {
                return Err(e).with_context(|| format!("cannot read file {}", path.display()))
            }
        };
        Ok(FileConnections { path, files })
    }

    /// An empty index backed by `path`, without reading it.
    pub fn empty(path: impl Into<PathBuf>) -> Self {
        FileConnections {
            path: path.into(),
            files: BTreeMap::new(),
        }
    }

    /// The binding of the file with this workspace-relative key.
    pub fn get(&self, rel: &str) -> Option<&FileBinding> {
        self.files.get(rel)
    }

    /// Remembers `b` for `rel`.
    pub fn set(&mut self, rel: String, b: FileBinding) {
        self.files.insert(rel, b);
    }

    /// Forgets `rel` and everything below it (a deleted folder).
    pub fn remove_prefix(&mut self, rel: &str) {
        self.files.retain(|k, _| !under(k, rel));
    }

    /// Moves the bindings of `from` and everything below it to `to`.
    pub fn rename_prefix(&mut self, from: &str, to: &str) {
        let moved: Vec<String> = self
            .files
            .keys()
            .filter(|k| under(k, from))
            .cloned()
            .collect();
        for k in moved {
            if let Some(b) = self.files.remove(&k) {
                self.files.insert(format!("{to}{}", &k[from.len()..]), b);
            }
        }
    }

    /// Writes the index atomically (temp file + rename), owner-only on unix.
    pub fn save(&self) -> anyhow::Result<()> {
        let text = toml::to_string(&IndexFile {
            files: self.files.clone(),
        })
        .context("cannot serialize file connections")?;
        if let Some(dir) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        write_private(&tmp, &text).with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path)
            .with_context(|| format!("cannot replace {}", self.path.display()))?;
        Ok(())
    }
}

/// The key of `path` inside the workspace `root`: the relative path with `/`
/// separators, or `None` when `path` is outside `root` (or is the root).
pub fn workspace_key(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| match c {
            Component::Normal(s) => s.to_str().map(str::to_string),
            _ => None,
        })
        .collect::<Option<_>>()?;
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(id: &str) -> FileBinding {
        FileBinding {
            connection: id.into(),
            database: None,
        }
    }

    #[test]
    fn roundtrip_rename_remove() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("file-connections.toml");
        let mut fc = FileConnections::empty(&p);
        fc.set("d/a.sql".into(), b("c1"));
        fc.set("d/b.sql".into(), b("c2"));
        fc.set("c.sql".into(), b("c1"));
        fc.save().unwrap();
        assert_eq!(FileConnections::load(&p).unwrap(), fc);
        assert!(std::fs::read_to_string(&p)
            .unwrap()
            .contains("[files.\"d/a.sql\"]"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        fc.set("dx/z.sql".into(), b("c1"));
        fc.rename_prefix("d", "e");
        assert_eq!(fc.get("e/a.sql"), Some(&b("c1")));
        assert_eq!(fc.get("e/b.sql"), Some(&b("c2")));
        assert!(fc.get("d/a.sql").is_none());
        assert!(
            fc.get("dx/z.sql").is_some(),
            "siblings sharing a prefix stay"
        );
        fc.remove_prefix("e");
        fc.remove_prefix("dx");
        assert!(fc.get("e/a.sql").is_none());
        assert_eq!(fc.get("c.sql"), Some(&b("c1")));
        assert!(fc.get("dx/z.sql").is_none());
    }

    #[test]
    fn invalid_file_is_error_and_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("file-connections.toml");
        std::fs::write(&p, "files = [oops").unwrap();
        assert!(FileConnections::load(&p).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "files = [oops");
    }

    #[test]
    fn key_is_relative_with_slashes() {
        let root = Path::new("/w");
        assert_eq!(
            workspace_key(root, Path::new("/w/d/a.sql")).as_deref(),
            Some("d/a.sql")
        );
        assert_eq!(workspace_key(root, Path::new("/other/a.sql")), None);
        assert_eq!(workspace_key(root, root), None);
    }
}
