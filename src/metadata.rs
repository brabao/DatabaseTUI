//! Client-side cache of database metadata, keyed by connection and
//! database ([`MetaKey`]).
//!
//! Independent of the Databases tree so that autocomplete can reuse it.

use std::collections::HashMap;

use crate::config::connections::{ConnectionConfig, ConnectionParams};
use crate::db::types::{DriverKind, ForeignKey, SchemaInfo, TableDetail, TableInfo};
use crate::db::worker::MetadataResponse;

/// What a metadata worker (and its cached answers) is about: a connection
/// and, for engines with a database level (PostgreSQL), one database of
/// it. Engines without that level always use `database: None`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MetaKey {
    /// Connection id.
    pub conn: String,
    /// The database the worker is connected to (`None`: the connection
    /// itself, for engines without a database level).
    pub database: Option<String>,
}

impl MetaKey {
    /// The key of `conn` and `database`.
    pub fn new(conn: &str, database: Option<&str>) -> Self {
        MetaKey {
            conn: conn.to_owned(),
            database: database.map(str::to_owned),
        }
    }

    /// The key whose worker answers connection-level requests of `cfg`:
    /// its default database for engines with a database level (the list
    /// of databases is asked there), the connection otherwise.
    pub fn home(cfg: &ConnectionConfig) -> Self {
        MetaKey {
            conn: cfg.id.clone(),
            database: default_database(cfg),
        }
    }
}

/// Whether the Databases tree shows a database level under `cfg`. Known
/// from the engine, before any connection is made.
pub fn has_database_level(cfg: &ConnectionConfig) -> bool {
    cfg.kind == DriverKind::Postgres
}

/// The database a connection with a database level opens when none is
/// chosen: its configured database or, like libpq (and the PostgreSQL
/// driver), the user name. `None` for engines without a database level.
pub fn default_database(cfg: &ConnectionConfig) -> Option<String> {
    if !has_database_level(cfg) {
        return None;
    }
    match &cfg.params {
        ConnectionParams::Network { user, database, .. } => {
            Some(database.clone().unwrap_or_else(|| user.clone()))
        }
        ConnectionParams::Sqlite { .. } => None,
    }
}

#[derive(Debug, Default)]
struct ConnMeta {
    databases: Option<Vec<String>>,
    schemas: Option<Vec<SchemaInfo>>,
    tables: HashMap<String, Vec<TableInfo>>,
    details: HashMap<(String, String), TableDetail>,
    foreign_keys: HashMap<String, Vec<ForeignKey>>,
}

/// Metadata answers received so far, per connection and database.
#[derive(Debug, Default)]
pub struct MetadataCache {
    entries: HashMap<MetaKey, ConnMeta>,
}

impl MetadataCache {
    /// Stores a metadata answer from the worker of `key`, replacing older
    /// data it covers. The list of databases belongs to the connection
    /// (see [`databases`](Self::databases)), whichever database's worker
    /// answered it.
    pub fn apply(&mut self, key: &MetaKey, resp: MetadataResponse) {
        let owner = match resp {
            MetadataResponse::Databases(_) => MetaKey::new(&key.conn, None),
            _ => key.clone(),
        };
        let meta = self.entries.entry(owner).or_default();
        match resp {
            MetadataResponse::Databases(dbs) => meta.databases = Some(dbs),
            MetadataResponse::Schemas(schemas) => meta.schemas = Some(schemas),
            MetadataResponse::Tables { schema, tables } => {
                meta.tables.insert(schema, tables);
            }
            MetadataResponse::Table(detail) => {
                let key = (detail.table.schema.clone(), detail.table.name.clone());
                meta.details.insert(key, detail);
            }
            MetadataResponse::ForeignKeys { schema, fks } => {
                meta.foreign_keys.insert(schema, fks);
            }
            // The autocomplete answers have no slot in the cache yet.
            MetadataResponse::SearchPath(_) | MetadataResponse::Columns { .. } => {}
        }
    }

    /// Cached database names of connection `conn_id`, if loaded.
    pub fn databases(&self, conn_id: &str) -> Option<&[String]> {
        self.entries
            .get(&MetaKey::new(conn_id, None))?
            .databases
            .as_deref()
    }

    /// Cached schemas, if loaded.
    pub fn schemas(&self, key: &MetaKey) -> Option<&[SchemaInfo]> {
        self.entries.get(key)?.schemas.as_deref()
    }

    /// Cached tables and views of a schema, if loaded.
    pub fn tables(&self, key: &MetaKey, schema: &str) -> Option<&[TableInfo]> {
        self.entries.get(key)?.tables.get(schema).map(Vec::as_slice)
    }

    /// Cached foreign keys of a schema, if loaded.
    pub fn foreign_keys(&self, key: &MetaKey, schema: &str) -> Option<&[ForeignKey]> {
        self.entries
            .get(key)?
            .foreign_keys
            .get(schema)
            .map(Vec::as_slice)
    }

    /// Cached description of a table, if loaded.
    pub fn table(&self, key: &MetaKey, schema: &str, table: &str) -> Option<&TableDetail> {
        self.entries
            .get(key)?
            .details
            .get(&(schema.to_string(), table.to_string()))
    }

    /// Drops everything cached for `key` (for a database, the
    /// connection's list of databases stays).
    pub fn clear(&mut self, key: &MetaKey) {
        self.entries.remove(key);
    }

    /// Drops everything cached for connection `conn_id`, every database
    /// included.
    pub fn clear_conn(&mut self, conn_id: &str) {
        self.entries.retain(|k, _| k.conn != conn_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::{SchemaInfo, TableInfo, TableType};
    use crate::db::worker::MetadataResponse;

    #[test]
    fn cache_apply_and_clear() {
        let x = MetaKey::new("x", None);
        let mut c = MetadataCache::default();
        assert!(c.schemas(&x).is_none());
        c.apply(
            &x,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        let t = TableInfo {
            schema: "main".into(),
            name: "t".into(),
            kind: TableType::Table,
            partition_of: None,
        };
        c.apply(
            &x,
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![t.clone()],
            },
        );
        assert_eq!(c.schemas(&x).unwrap()[0].name, "main");
        assert_eq!(c.tables(&x, "main").unwrap(), &[t]);
        assert!(c.tables(&x, "other").is_none());
        assert!(c.foreign_keys(&x, "main").is_none());
        c.apply(
            &x,
            MetadataResponse::ForeignKeys {
                schema: "main".into(),
                fks: Vec::new(),
            },
        );
        assert_eq!(c.foreign_keys(&x, "main").unwrap().len(), 0);
        c.clear(&x);
        assert!(c.schemas(&x).is_none());
    }

    #[test]
    fn cache_keyed_by_database() {
        let a = MetaKey::new("c", Some("a"));
        let b = MetaKey::new("c", Some("b"));
        let other = MetaKey::new("d", None);
        let tables = |name: &str| MetadataResponse::Tables {
            schema: "public".into(),
            tables: vec![TableInfo {
                schema: "public".into(),
                name: name.into(),
                kind: TableType::Table,
                partition_of: None,
            }],
        };
        let mut c = MetadataCache::default();
        c.apply(&a, tables("in_a"));
        c.apply(&b, tables("in_b"));
        c.apply(&other, tables("in_d"));
        assert_eq!(c.tables(&a, "public").unwrap()[0].name, "in_a");
        assert_eq!(c.tables(&b, "public").unwrap()[0].name, "in_b");
        // The list of databases belongs to the connection, whichever
        // database's worker answered it.
        c.apply(
            &a,
            MetadataResponse::Databases(vec!["a".into(), "b".into()]),
        );
        assert_eq!(c.databases("c").unwrap(), ["a", "b"]);
        // Clearing one database keeps the other and the database list.
        c.clear(&a);
        assert!(c.tables(&a, "public").is_none());
        assert!(c.tables(&b, "public").is_some());
        assert!(c.databases("c").is_some());
        c.apply(&a, tables("in_a"));
        c.clear_conn("c");
        assert!(c.tables(&a, "public").is_none());
        assert!(c.tables(&b, "public").is_none());
        assert!(c.databases("c").is_none());
        assert!(c.tables(&other, "public").is_some());
    }
}
