//! Driver-neutral value, schema and result types.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::caps::Caps;
use super::mongo::barrier::OpClass;
pub use super::mongo::writes::WriteCounts;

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
    /// MongoDB.
    Mongodb,
}

impl DriverKind {
    /// What this engine can do, known before connecting.
    pub fn caps(self) -> Caps {
        match self {
            DriverKind::Sqlite => Caps {
                database_level: false,
                file_based: true,
                default_port: None,
            },
            DriverKind::Postgres => Caps {
                database_level: true,
                file_based: false,
                default_port: Some(5432),
            },
            DriverKind::Mysql | DriverKind::Mariadb => Caps {
                database_level: false,
                file_based: false,
                default_port: Some(3306),
            },
            DriverKind::Mongodb => Caps {
                database_level: false,
                file_based: false,
                default_port: Some(27017),
            },
        }
    }

    /// The product a connection of this kind expects to reach.
    pub fn product(self) -> Product {
        match self {
            DriverKind::Sqlite => Product::Sqlite,
            DriverKind::Postgres => Product::Postgres,
            DriverKind::Mysql => Product::Mysql,
            DriverKind::Mariadb => Product::Mariadb,
            DriverKind::Mongodb => Product::Mongodb,
        }
    }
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

/// Transaction state of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TxState {
    /// No transaction is open.
    #[default]
    Idle,
    /// A transaction is open.
    Open,
    /// The open transaction failed and only accepts a rollback (PostgreSQL, MongoDB). A commit
    /// rolls it back; on MongoDB it is also an error, which says why.
    Failed,
    /// The state cannot be known (e.g. after a procedure that may commit, or a commit that got
    /// no answer).
    Unknown,
}

/// What a session learned from the server after a statement whose effect
/// on the session state the app cannot predict (see
/// `Session::sync_state`). `None` means "not reported".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncedState {
    /// Transaction state, when the server reports it.
    pub tx: Option<TxState>,
    /// Transaction mode (the server's autocommit flag), when reported.
    pub mode: Option<TxMode>,
    /// Current database, when reported.
    pub database: Option<String>,
}

/// A single cell value in a result set.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// The field is absent from this row's document (document databases);
    /// distinct from `Null`. No SQL driver produces it.
    Missing,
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
            Value::Missing => Cow::Borrowed(""),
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
    /// A plan asked for with [`crate::db::Session::explain`]. Only the
    /// worker produces it, never [`crate::sql::classify`]; it returns no
    /// rows.
    Explain,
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
    /// Result sets after the first that the statement returned and the
    /// session read and dropped (a MySQL `CALL`); 0 everywhere else.
    pub extra_results: usize,
}

/// A message streamed from a session while a statement runs.
#[derive(Debug, Clone, PartialEq)]
pub enum SinkMsg {
    /// Result columns; sent exactly once, before any rows.
    Columns(Vec<Column>),
    /// A batch of rows.
    Rows(Vec<Vec<Value>>),
    /// Columns that appear after rows were sent (document databases); they
    /// go after the existing ones, and rows sent before have no value for
    /// them.
    MoreColumns(Vec<Column>),
    /// Text the statement printed (MongoDB `print`, a write's reply); sent
    /// before `Columns`, but for the line of a statement that failed after it
    /// had written, which is the last message. SQL sessions never send it.
    Log(String),
    /// The statement waits for a person to say whether an operation may run
    /// (MongoDB on a production connection, or in the AI agent's session).
    /// Dropping it is a no.
    Confirm(OpQuestion),
    /// The statement is about to fail and what it wrote stays, or may: the
    /// strongest kind of its writes (MongoDB). Sent before the lines of the
    /// log that say so, and not for one that is cancelled, whose error is
    /// [`DbError::CancelledAfterWrites`](super::DbError::CancelledAfterWrites).
    Wrote(StatementKind),
}

/// What happened to the transaction of a session while a statement ran, of
/// those that no other event tells apart (the AI agent on MongoDB, whose
/// scripts may end a transaction and open another): the session reports each
/// one as it happens, in order. How the last transaction was left is in the
/// [`TxState`] that follows the statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxStep {
    /// A transaction was opened.
    Opened,
    /// The commit of the open one is about to be sent, because an operation
    /// runs outside it. Its outcome is the next step; without one, the commit
    /// was dropped halfway and nobody knows it.
    Committing {
        /// The method of that operation, e.g. `createIndex`.
        before: String,
    },
    /// That commit worked: what the transaction held is saved.
    Committed,
    /// The server refused that commit: nothing the transaction held is saved.
    Refused,
    /// That commit got no definite answer: it may have been applied.
    Unanswered,
    /// The server had ended the transaction by itself: nothing it held is
    /// saved. Comes before [`TxStep::Refused`] when a commit finds it out.
    Expired,
}

/// A question of a running statement, which waits for the answer. The first
/// answer is the only one, and dropping every clone without one is a no.
#[derive(Debug, Clone)]
pub struct OpQuestion {
    /// Tells this question from any other of the process.
    pub id: u64,
    /// The operation, e.g. `db.c.drop`.
    pub op: String,
    /// What the operation does.
    pub class: OpClass,
    /// The call as it will be sent: `shop.c.deleteMany({})`. Nothing in it is
    /// cut, but the documents to insert are counted, with the start of the
    /// first one, and the items of a `bulkWrite` that nobody is asked about
    /// are only counted. When all of it is too long, a first line says that
    /// this is only a part.
    pub detail: String,
    /// Whether the operation runs outside the session's transaction, where
    /// no rollback undoes it. Only found out in the AI agent's session,
    /// whose questions may be about nothing else; `false` in any other.
    pub leaves_tx: bool,
    /// Whether a transaction with earlier work is open, which running the
    /// operation commits first. Only with [`OpQuestion::leaves_tx`].
    pub saves_earlier: bool,
    /// Whether the operation runs outside because its collection is capped,
    /// where a new document may remove the oldest ones. Only with
    /// [`OpQuestion::leaves_tx`].
    pub capped: bool,
    /// Where the answer goes; `None` once given.
    answer: Arc<Mutex<Option<oneshot::Sender<bool>>>>,
}

impl OpQuestion {
    /// A question that says nothing of the transaction, and where its answer
    /// arrives: an error there (every clone was dropped) is a no.
    pub fn new(
        op: String,
        class: OpClass,
        detail: String,
    ) -> (OpQuestion, oneshot::Receiver<bool>) {
        static LAST_ID: AtomicU64 = AtomicU64::new(0);
        let (tx, rx) = oneshot::channel();
        let question = OpQuestion {
            id: LAST_ID.fetch_add(1, Ordering::Relaxed) + 1,
            op,
            class,
            detail,
            leaves_tx: false,
            saves_earlier: false,
            capped: false,
            answer: Arc::new(Mutex::new(Some(tx))),
        };
        (question, rx)
    }

    /// Answers the question; ignored when it already has an answer or nobody
    /// waits for it any more.
    pub fn answer(&self, allow: bool) {
        let tx = self
            .answer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(tx) = tx {
            let _ = tx.send(allow);
        }
    }
}

/// The same question, not one that reads the same.
impl PartialEq for OpQuestion {
    fn eq(&self, other: &OpQuestion) -> bool {
        Arc::ptr_eq(&self.answer, &other.answer)
    }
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
    /// The partitioned table this one is a partition of (PostgreSQL only).
    pub partition_of: Option<String>,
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
    /// Whether the column is generated (computed from other columns).
    pub generated: bool,
}

/// The columns of one table or view, as a whole-schema lookup returns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableColumns {
    /// Table or view name.
    pub table: String,
    /// Its columns, in order.
    pub columns: Vec<ColumnInfo>,
}

/// An index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexInfo {
    /// Index name.
    pub name: String,
    /// Indexed columns, in order.
    pub columns: Vec<String>,
    /// Whether the index enforces uniqueness.
    pub unique: bool,
    /// Documents expire this many seconds after the indexed date (MongoDB TTL index).
    pub ttl_seconds: Option<i64>,
    /// The index covers only the documents or rows a filter selects.
    pub partial: bool,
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

/// The database product a session talks to (the real server, which may
/// differ from the configured [`DriverKind`]: MySQL and MariaDB are told
/// apart by the version string).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Product {
    /// SQLite.
    Sqlite,
    /// PostgreSQL.
    Postgres,
    /// MySQL.
    Mysql,
    /// MariaDB.
    Mariadb,
    /// MongoDB.
    Mongodb,
}

impl Product {
    /// Display name of the product, e.g. `PostgreSQL`.
    pub fn name(self) -> &'static str {
        match self {
            Product::Sqlite => "SQLite",
            Product::Postgres => "PostgreSQL",
            Product::Mysql => "MySQL",
            Product::Mariadb => "MariaDB",
            Product::Mongodb => "MongoDB",
        }
    }

    /// The oldest supported version as `(major, minor, patch)`; `None`
    /// for SQLite, which has no minimum.
    pub fn minimum(self) -> Option<(u32, u32, u32)> {
        match self {
            Product::Sqlite => None,
            Product::Postgres => Some((13, 0, 0)),
            Product::Mysql => Some((8, 0, 0)),
            Product::Mariadb => Some((10, 6, 0)),
            Product::Mongodb => Some((6, 0, 0)),
        }
    }
}

/// Server product and version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerVersion {
    /// The product.
    pub product: Product,
    /// Version string as the server reports it.
    pub version: String,
    /// `(major, minor, patch)` read from the start of `version`, when it
    /// starts with a number.
    pub numeric: Option<(u32, u32, u32)>,
}

impl ServerVersion {
    /// A version of `product`, with [`ServerVersion::numeric`] parsed from
    /// `version`.
    pub fn new(product: Product, version: String) -> ServerVersion {
        let numeric = parse_version(&version);
        ServerVersion {
            product,
            version,
            numeric,
        }
    }

    /// Whether the server is not the product a connection of kind `chosen`
    /// expects: a connection marked MySQL that reached MariaDB, or the
    /// other way round. The session follows the server; the app warns
    /// with `Msg::KindMismatch` (`chosen` and `server` are
    /// [`Product::name`]s).
    pub fn differs_from(&self, chosen: DriverKind) -> bool {
        self.product != chosen.product()
    }

    /// Whether the server is older than the oldest supported version
    /// (PostgreSQL 13, MySQL 8.0, MariaDB 10.6; SQLite never is). An
    /// unreadable version is not reported as too old.
    pub fn below_minimum(&self) -> bool {
        match (self.product.minimum(), self.numeric) {
            (Some(min), Some(v)) => v < min,
            _ => false,
        }
    }
}

/// Reads `major[.minor[.patch]]` from the start of `s` (missing parts are
/// 0; anything after the numbers is ignored): `12.9` is `(12, 9, 0)`,
/// `10.6.12-MariaDB-...` is `(10, 6, 12)`. `None` without a leading number.
fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut parts = [0u32; 3];
    let mut rest = s;
    for (i, part) in parts.iter_mut().enumerate() {
        if i > 0 {
            match rest.strip_prefix('.') {
                Some(r) if r.starts_with(|c: char| c.is_ascii_digit()) => rest = r,
                _ => break,
            }
        }
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if end == 0 {
            return None;
        }
        *part = rest[..end].parse().ok()?;
        rest = &rest[end..];
    }
    Some((parts[0], parts[1], parts[2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_takes_one_answer_and_no_answer_is_a_no() {
        let ask = || OpQuestion::new("db.c.drop".into(), OpClass::Destructive, "x".into());
        let (q, mut answer) = ask();
        q.clone().answer(false);
        q.answer(true);
        assert_eq!(answer.try_recv(), Ok(false));
        let (q, mut answer) = ask();
        let other = q.clone();
        drop(q);
        assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        // The same question, not one that reads the same.
        assert!(other == other.clone() && other != ask().0 && other.id != ask().0.id);
        drop(other);
        assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    }

    #[test]
    fn missing_displays_empty() {
        assert_eq!(Value::Missing.display(), "");
        assert_eq!(Value::Missing.full_text(), "");
    }

    #[test]
    fn display_null_and_bytes() {
        assert_eq!(Value::Null.display(), "NULL");
        assert_eq!(Value::Bytes(vec![0xde, 0xad]).display(), "0xdead");
        let long = Value::Bytes(vec![0xab; 33]).display().into_owned();
        assert_eq!(long, format!("0x{}…", "ab".repeat(32)));
        assert_eq!(Value::Int(7).display(), "7");
    }

    #[test]
    fn kind_mismatch() {
        let maria = ServerVersion::new(Product::Mariadb, "11.4.2-MariaDB".into());
        assert!(maria.differs_from(DriverKind::Mysql));
        assert!(!maria.differs_from(DriverKind::Mariadb));
        let pg = ServerVersion::new(Product::Postgres, "18.1".into());
        assert!(!pg.differs_from(DriverKind::Postgres));
    }

    #[test]
    fn mongodb_product() {
        assert_eq!(DriverKind::Mongodb.product(), Product::Mongodb);
        assert_eq!(Product::Mongodb.name(), "MongoDB");
        assert_eq!(Product::Mongodb.minimum(), Some((6, 0, 0)));
        assert_eq!(
            serde_json::to_string(&DriverKind::Mongodb).unwrap(),
            "\"mongodb\""
        );
    }

    #[test]
    fn full_text_keeps_all_bytes() {
        let v = Value::Bytes(vec![0xab; 40]);
        assert_eq!(v.full_text(), format!("0x{}", "ab".repeat(40)));
        assert_eq!(Value::Text("x".into()).full_text(), "x");
        assert_eq!(Value::Null.full_text(), "NULL");
    }
}
