//! Driver-neutral value, schema and result types.

use std::borrow::Cow;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// Supported database engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverKind {
    /// SQLite.
    Sqlite,
    /// PostgreSQL.
    Postgres,
    /// MySQL.
    Mysql,
    /// MariaDB.
    Mariadb,
}

/// How a session ends transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxMode {
    /// Autocommit: each statement outside an explicit transaction commits
    /// on its own.
    Auto,
    /// Manual: the first statement opens a transaction that stays open
    /// until an explicit Commit or Rollback.
    Manual,
}

/// A single cell value in a result set.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// SQL NULL.
    Null,
    /// Boolean.
    Bool(bool),
    /// 64-bit integer.
    Int(i64),
    /// Double-precision float.
    Float(f64),
    /// Exact decimal, kept as text.
    Decimal(String),
    /// Text.
    Text(String),
    /// Binary data.
    Bytes(Vec<u8>),
    /// Date, as text.
    Date(String),
    /// Time, as text.
    Time(String),
    /// Timestamp, as text.
    Timestamp(String),
    /// JSON document, as text.
    Json(String),
    /// UUID, as text.
    Uuid(String),
    /// Anything else, rendered as text.
    Other(String),
}

/// Maximum number of bytes of a blob shown by [`Value::display`].
const BYTES_PREVIEW: usize = 32;

impl Value {
    /// Renders the value for display in a grid cell.
    pub fn display(&self) -> Cow<'_, str> {
        match self {
            Value::Null => Cow::Borrowed("NULL"),
            Value::Bool(b) => Cow::Owned(b.to_string()),
            Value::Int(i) => Cow::Owned(i.to_string()),
            Value::Float(f) => Cow::Owned(f.to_string()),
            Value::Decimal(s)
            | Value::Text(s)
            | Value::Date(s)
            | Value::Time(s)
            | Value::Timestamp(s)
            | Value::Json(s)
            | Value::Uuid(s)
            | Value::Other(s) => Cow::Borrowed(s),
            Value::Bytes(b) => {
                let mut out = String::from("0x");
                for byte in b.iter().take(BYTES_PREVIEW) {
                    // Writing to a String cannot fail.
                    let _ = write!(out, "{byte:02x}");
                }
                if b.len() > BYTES_PREVIEW {
                    out.push('…');
                }
                Cow::Owned(out)
            }
        }
    }

    /// Like [`Value::display`], but `Bytes` come out whole (`0x` + hex of
    /// every byte), for export and copy.
    pub fn full_text(&self) -> Cow<'_, str> {
        match self {
            Value::Bytes(b) => {
                let mut out = String::with_capacity(2 + b.len() * 2);
                out.push_str("0x");
                for byte in b {
                    // Writing to a String cannot fail.
                    let _ = write!(out, "{byte:02x}");
                }
                Cow::Owned(out)
            }
            other => other.display(),
        }
    }
}

/// A result column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// Column name or alias.
    pub name: String,
    /// Declared or inferred type name.
    pub type_name: String,
}

/// Coarse classification of an executed statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementKind {
    /// Query returning rows.
    Select,
    /// INSERT.
    Insert,
    /// UPDATE.
    Update,
    /// DELETE.
    Delete,
    /// Schema change (CREATE, ALTER, DROP, ...).
    Ddl,
    /// BEGIN, COMMIT, ROLLBACK, SAVEPOINT, ...
    Transaction,
    /// Anything else.
    Other,
}

/// Outcome of an executed statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecSummary {
    /// Statement classification.
    pub kind: StatementKind,
    /// Rows changed, for statements that modify data.
    pub rows_affected: Option<u64>,
}

/// A message streamed from a session while a statement runs.
#[derive(Debug, Clone, PartialEq)]
pub enum SinkMsg {
    /// Result columns; sent exactly once, before any rows.
    Columns(Vec<Column>),
    /// A batch of rows.
    Rows(Vec<Vec<Value>>),
}

/// Channel used by sessions to stream results; a full channel applies backpressure.
pub type RowSink = tokio::sync::mpsc::Sender<SinkMsg>;

/// A schema (SQLite: always `main`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaInfo {
    /// Schema name.
    pub name: String,
}

/// Kind of a table-like object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableType {
    /// Base table.
    Table,
    /// View.
    View,
}

/// A table or view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableInfo {
    /// Owning schema.
    pub schema: String,
    /// Object name.
    pub name: String,
    /// Table or view.
    pub kind: TableType,
}

/// A table column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnInfo {
    /// Column name.
    pub name: String,
    /// Declared type.
    pub type_name: String,
    /// Whether NULL is allowed.
    pub nullable: bool,
    /// Whether the column is part of the primary key.
    pub primary_key: bool,
}

/// An index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexInfo {
    /// Index name.
    pub name: String,
    /// Indexed columns, in order.
    pub columns: Vec<String>,
    /// Whether the index enforces uniqueness.
    pub unique: bool,
}

/// A foreign key constraint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignKey {
    /// Constraint name, when the engine reports one.
    pub name: Option<String>,
    /// Referencing schema.
    pub from_schema: String,
    /// Referencing table.
    pub from_table: String,
    /// Referencing columns.
    pub from_columns: Vec<String>,
    /// Referenced schema.
    pub to_schema: String,
    /// Referenced table.
    pub to_table: String,
    /// Referenced columns.
    pub to_columns: Vec<String>,
}

/// Full description of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDetail {
    /// The table itself.
    pub table: TableInfo,
    /// Its columns.
    pub columns: Vec<ColumnInfo>,
    /// Its indexes.
    pub indexes: Vec<IndexInfo>,
    /// Its outgoing foreign keys.
    pub foreign_keys: Vec<ForeignKey>,
}

/// Server product and version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerVersion {
    /// Product name, e.g. `SQLite`.
    pub product: String,
    /// Version string.
    pub version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_null_and_bytes() {
        assert_eq!(Value::Null.display(), "NULL");
        assert_eq!(Value::Bytes(vec![0xde, 0xad]).display(), "0xdead");
        let long = Value::Bytes(vec![0xab; 33]).display().into_owned();
        assert_eq!(long, format!("0x{}…", "ab".repeat(32)));
        assert_eq!(Value::Int(7).display(), "7");
    }

    #[test]
    fn full_text_keeps_all_bytes() {
        let v = Value::Bytes(vec![0xab; 40]);
        assert_eq!(v.full_text(), format!("0x{}", "ab".repeat(40)));
        assert_eq!(Value::Text("x".into()).full_text(), "x");
        assert_eq!(Value::Null.full_text(), "NULL");
    }
}
