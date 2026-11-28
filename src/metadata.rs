//! Client-side cache of database metadata, keyed by connection id.
//!
//! Independent of the Databases tree so that autocomplete can reuse it.

use std::collections::HashMap;

use crate::db::types::{ForeignKey, SchemaInfo, TableDetail, TableInfo};
use crate::db::worker::MetadataResponse;

#[derive(Debug, Default)]
struct ConnMeta {
    databases: Option<Vec<String>>,
    schemas: Option<Vec<SchemaInfo>>,
    tables: HashMap<String, Vec<TableInfo>>,
    details: HashMap<(String, String), TableDetail>,
    foreign_keys: HashMap<String, Vec<ForeignKey>>,
}

/// Metadata answers received so far, per connection.
#[derive(Debug, Default)]
pub struct MetadataCache {
    conns: HashMap<String, ConnMeta>,
}

impl MetadataCache {
    /// Stores a metadata answer for `conn_id`, replacing older data it covers.
    pub fn apply(&mut self, conn_id: &str, resp: MetadataResponse) {
        let meta = self.conns.entry(conn_id.to_string()).or_default();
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
        }
    }

    /// Cached database names, if loaded.
    pub fn databases(&self, conn_id: &str) -> Option<&[String]> {
        self.conns.get(conn_id)?.databases.as_deref()
    }

    /// Cached schemas, if loaded.
    pub fn schemas(&self, conn_id: &str) -> Option<&[SchemaInfo]> {
        self.conns.get(conn_id)?.schemas.as_deref()
    }

    /// Cached tables and views of a schema, if loaded.
    pub fn tables(&self, conn_id: &str, schema: &str) -> Option<&[TableInfo]> {
        self.conns
            .get(conn_id)?
            .tables
            .get(schema)
            .map(Vec::as_slice)
    }

    /// Cached foreign keys of a schema, if loaded.
    pub fn foreign_keys(&self, conn_id: &str, schema: &str) -> Option<&[ForeignKey]> {
        self.conns
            .get(conn_id)?
            .foreign_keys
            .get(schema)
            .map(Vec::as_slice)
    }

    /// Cached description of a table, if loaded.
    pub fn table(&self, conn_id: &str, schema: &str, table: &str) -> Option<&TableDetail> {
        self.conns
            .get(conn_id)?
            .details
            .get(&(schema.to_string(), table.to_string()))
    }

    /// Drops everything cached for `conn_id`.
    pub fn clear(&mut self, conn_id: &str) {
        self.conns.remove(conn_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::{SchemaInfo, TableInfo, TableType};
    use crate::db::worker::MetadataResponse;

    #[test]
    fn cache_apply_and_clear() {
        let mut c = MetadataCache::default();
        assert!(c.schemas("x").is_none());
        c.apply(
            "x",
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        let t = TableInfo {
            schema: "main".into(),
            name: "t".into(),
            kind: TableType::Table,
        };
        c.apply(
            "x",
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![t.clone()],
            },
        );
        assert_eq!(c.schemas("x").unwrap()[0].name, "main");
        assert_eq!(c.tables("x", "main").unwrap(), &[t]);
        assert!(c.tables("x", "other").is_none());
        assert!(c.foreign_keys("x", "main").is_none());
        c.apply(
            "x",
            MetadataResponse::ForeignKeys {
                schema: "main".into(),
                fks: Vec::new(),
            },
        );
        assert_eq!(c.foreign_keys("x", "main").unwrap().len(), 0);
        c.clear("x");
        assert!(c.schemas("x").is_none());
    }
}
