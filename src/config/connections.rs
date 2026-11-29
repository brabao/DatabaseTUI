//! Saved connection definitions. Passwords are never stored here.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::db::types::DriverKind;

/// One saved connection, as stored in a `[[connection]]` TOML table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionConfig {
    /// Stable unique identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Database engine.
    pub kind: DriverKind,
    /// Marks the connection as production (extra safeguards in the UI).
    #[serde(default)]
    pub production: bool,
    /// Engine-specific parameters, flattened into the same TOML table.
    #[serde(flatten)]
    pub params: ConnectionParams,
}

/// Engine-specific connection parameters.
///
/// Untagged so that the TOML table stays flat: the engine is selected by the
/// sibling `kind` field of [`ConnectionConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConnectionParams {
    /// A local SQLite database file.
    Sqlite {
        /// Path to the database file.
        path: PathBuf,
    },
    /// A network server (PostgreSQL, MySQL, MariaDB).
    Network {
        /// Server host name or address.
        host: String,
        /// Server port.
        port: u16,
        /// User name.
        user: String,
        /// Default database, if any.
        database: Option<String>,
    },
}

/// On-disk shape of `connections.toml`.
#[derive(Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default, rename = "connection")]
    connections: Vec<ConnectionConfig>,
}

/// The saved connections, backed by a TOML file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionStore {
    path: PathBuf,
    /// Saved connections, in file order.
    pub connections: Vec<ConnectionConfig>,
}

impl ConnectionStore {
    /// Loads the store from `path`; a missing file yields an empty store.
    pub fn load(path: impl Into<PathBuf>) -> anyhow::Result<Self> {
        let path = path.into();
        let connections = match std::fs::read_to_string(&path) {
            Ok(text) => {
                let file: StoreFile = toml::from_str(&text)
                    .with_context(|| format!("invalid connections file {}", path.display()))?;
                file.connections
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("cannot read connections file {}", path.display()))
            }
        };
        Ok(ConnectionStore { path, connections })
    }

    /// An empty store backed by `path`, without reading it (used when the
    /// file exists but cannot be loaded).
    pub fn empty(path: impl Into<PathBuf>) -> Self {
        ConnectionStore {
            path: path.into(),
            connections: Vec::new(),
        }
    }

    /// Path of the backing file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Writes the store atomically (temp file + rename), creating the parent
    /// directory and restricting the file to the owner on unix.
    pub fn save(&self) -> anyhow::Result<()> {
        let text = toml::to_string(&StoreFile {
            connections: self.connections.clone(),
        })
        .context("cannot serialize connections")?;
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

    /// Inserts `conn`, or replaces the connection with the same id.
    pub fn upsert(&mut self, conn: ConnectionConfig) {
        match self.connections.iter_mut().find(|c| c.id == conn.id) {
            Some(slot) => *slot = conn,
            None => self.connections.push(conn),
        }
    }

    /// Removes the connection with this id, if present.
    pub fn remove(&mut self, id: &str) {
        self.connections.retain(|c| c.id != id);
    }

    /// Looks a connection up by id.
    pub fn get(&self, id: &str) -> Option<&ConnectionConfig> {
        self.connections.iter().find(|c| c.id == id)
    }
}

pub(crate) fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The temp file may have pre-existed with looser permissions.
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(text.as_bytes())?;
    f.sync_all()
}

/// Generates a connection id from the current time and a process-wide counter.
pub fn new_connection_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{millis:x}-{n:x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize, Deserialize)]
    struct File {
        connection: Vec<ConnectionConfig>,
    }

    #[test]
    fn toml_is_flat_and_round_trips() {
        let text = r#"
[[connection]]
id = "a"
name = "Local"
kind = "sqlite"
production = false
path = "/tmp/x.db"

[[connection]]
id = "b"
name = "Prod"
kind = "postgres"
production = true
host = "db.example.com"
port = 5432
user = "me"
"#;
        let file: File = toml::from_str(text).unwrap();
        assert_eq!(
            file.connection[0].params,
            ConnectionParams::Sqlite {
                path: "/tmp/x.db".into()
            }
        );
        assert!(matches!(
            file.connection[1].params,
            ConnectionParams::Network { port: 5432, .. }
        ));
        let again: File = toml::from_str(&toml::to_string(&file).unwrap()).unwrap();
        assert_eq!(again.connection, file.connection);
    }

    fn sqlite_conn(id: &str) -> ConnectionConfig {
        ConnectionConfig {
            id: id.into(),
            name: "Local".into(),
            kind: DriverKind::Sqlite,
            production: true,
            params: ConnectionParams::Sqlite {
                path: "/tmp/x.db".into(),
            },
        }
    }

    #[test]
    fn store_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("sub/connections.toml");
        let mut store = ConnectionStore::load(&path).unwrap();
        store.upsert(sqlite_conn("a"));
        store.save().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("password"));
        let loaded = ConnectionStore::load(&path).unwrap();
        assert_eq!(loaded.connections, store.connections);
        assert!(loaded.get("a").unwrap().production);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn store_upsert_replaces_and_remove_deletes() {
        let d = tempfile::tempdir().unwrap();
        let mut store = ConnectionStore::load(d.path().join("c.toml")).unwrap();
        store.upsert(sqlite_conn("a"));
        let mut renamed = sqlite_conn("a");
        renamed.name = "Other".into();
        store.upsert(renamed);
        assert_eq!(store.connections.len(), 1);
        assert_eq!(store.get("a").unwrap().name, "Other");
        store.remove("a");
        assert!(store.get("a").is_none());
    }

    #[test]
    fn store_missing_file_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let store = ConnectionStore::load(d.path().join("nope.toml")).unwrap();
        assert!(store.connections.is_empty());
    }

    #[test]
    fn store_malformed_error_names_file() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("bad.toml");
        std::fs::write(&path, "[[connection]\nid =").unwrap();
        let err = ConnectionStore::load(&path).unwrap_err();
        assert!(format!("{err:#}").contains("bad.toml"));
    }

    #[test]
    fn connection_ids_are_unique() {
        let a = new_connection_id();
        let b = new_connection_id();
        assert_ne!(a, b);
    }

    #[test]
    fn unicode_path_with_spaces_round_trips() {
        let mut c = sqlite_conn("u");
        c.params = ConnectionParams::Sqlite {
            path: "/tmp/dados é/ação x.db".into(),
        };
        let file = File {
            connection: vec![c.clone()],
        };
        let again: File = toml::from_str(&toml::to_string(&file).unwrap()).unwrap();
        assert_eq!(again.connection, vec![c]);
    }
}
