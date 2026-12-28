//! What each engine can do, known before connecting.

/// What an engine can do, known before connecting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// The Databases tree has a database level above schemas (PostgreSQL).
    pub database_level: bool,
    /// The connection is a local file, without host, port, user, TLS or SSH (SQLite).
    pub file_based: bool,
    /// The server's default port; `None` for file-based engines.
    pub default_port: Option<u16>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_of_every_kind() {
        use crate::db::types::DriverKind::*;
        assert_eq!(
            Sqlite.caps(),
            Caps {
                database_level: false,
                file_based: true,
                default_port: None
            }
        );
        assert_eq!(
            Postgres.caps(),
            Caps {
                database_level: true,
                file_based: false,
                default_port: Some(5432)
            }
        );
        for k in [Mysql, Mariadb] {
            assert_eq!(
                k.caps(),
                Caps {
                    database_level: false,
                    file_based: false,
                    default_port: Some(3306)
                }
            );
        }
        assert_eq!(
            Mongodb.caps(),
            Caps {
                database_level: false,
                file_based: false,
                default_port: Some(27017)
            }
        );
    }
}
