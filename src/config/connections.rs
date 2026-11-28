//! Saved connection definitions. Passwords are never stored here.

use std::path::PathBuf;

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
}
