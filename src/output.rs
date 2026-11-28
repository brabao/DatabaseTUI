//! Persisted execution history and the state behind the Output panel.
//!
//! The history lives in its own SQLite file (mode 0600, since it holds SQL
//! text) and is capped; the panel keeps a bounded in-memory copy.

use std::collections::VecDeque;
use std::path::Path;

use anyhow::Result;
use chrono::{DateTime, Local, TimeZone, Utc};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection, Row, SqliteConnection};

use crate::db::types::StatementKind;
use crate::i18n::{tr, trf, Msg};

/// Maximum number of history entries kept on disk and in memory.
pub const HISTORY_CAP: usize = 5_000;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS history (\
    id INTEGER PRIMARY KEY AUTOINCREMENT, \
    at_ms INTEGER NOT NULL, \
    connection_id TEXT NOT NULL, \
    connection_name TEXT NOT NULL, \
    sql TEXT NOT NULL, \
    kind TEXT NOT NULL, \
    status TEXT NOT NULL, \
    rows INTEGER, \
    duration_ms INTEGER NOT NULL, \
    error TEXT, \
    partial INTEGER NOT NULL DEFAULT 0)";

/// How an execution ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    /// Completed successfully.
    Ok,
    /// Failed with an error.
    Error,
    /// Cancelled by the user.
    Cancelled,
}

impl RunStatus {
    fn as_str(self) -> &'static str {
        match self {
            RunStatus::Ok => "ok",
            RunStatus::Error => "error",
            RunStatus::Cancelled => "cancelled",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "error" => RunStatus::Error,
            "cancelled" => RunStatus::Cancelled,
            _ => RunStatus::Ok,
        }
    }
}

fn kind_str(k: StatementKind) -> &'static str {
    match k {
        StatementKind::Select => "select",
        StatementKind::Insert => "insert",
        StatementKind::Update => "update",
        StatementKind::Delete => "delete",
        StatementKind::Ddl => "ddl",
        StatementKind::Transaction => "transaction",
        StatementKind::Other => "other",
    }
}

fn parse_kind(s: &str) -> StatementKind {
    match s {
        "select" => StatementKind::Select,
        "insert" => StatementKind::Insert,
        "update" => StatementKind::Update,
        "delete" => StatementKind::Delete,
        "ddl" => StatementKind::Ddl,
        "transaction" => StatementKind::Transaction,
        _ => StatementKind::Other,
    }
}

/// An execution to record.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEntry {
    /// When the execution started.
    pub at: DateTime<Local>,
    /// Stable id of the connection used.
    pub connection_id: String,
    /// Display name of the connection used.
    pub connection_name: String,
    /// The SQL text as executed.
    pub sql: String,
    /// Statement classification.
    pub kind: StatementKind,
    /// How it ended.
    pub status: RunStatus,
    /// Rows returned or affected, when known.
    pub rows: Option<u64>,
    /// For a query: `rows` counts the rows loaded so far and more exist.
    pub partial: bool,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,
    /// Error message when `status` is [`RunStatus::Error`].
    pub error: Option<String>,
}

/// A stored history entry.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    /// Monotonic id assigned by the store.
    pub id: i64,
    /// When the execution started.
    pub at: DateTime<Local>,
    /// Stable id of the connection used.
    pub connection_id: String,
    /// Display name of the connection used.
    pub connection_name: String,
    /// The SQL text as executed.
    pub sql: String,
    /// Statement classification.
    pub kind: StatementKind,
    /// How it ended.
    pub status: RunStatus,
    /// Rows returned or affected, when known.
    pub rows: Option<u64>,
    /// For a query: `rows` counts the rows loaded so far and more exist.
    pub partial: bool,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,
    /// Error message when `status` is [`RunStatus::Error`].
    pub error: Option<String>,
}

/// One-line, localized summary of what an execution did.
pub fn summary_text(e: &HistoryEntry) -> String {
    match e.status {
        RunStatus::Cancelled => tr(Msg::OutputCancelled).to_string(),
        RunStatus::Error => {
            let first = e
                .error
                .as_deref()
                .and_then(|m| m.lines().next())
                .unwrap_or("");
            trf(Msg::OutputError, &[("msg", &first)])
        }
        RunStatus::Ok => {
            let n = e.rows.unwrap_or(0);
            match e.kind {
                StatementKind::Select if e.partial => trf(Msg::OutputRowsMore, &[("n", &n)]),
                StatementKind::Select => trf(Msg::OutputRows, &[("n", &n)]),
                StatementKind::Insert => trf(Msg::OutputInserted, &[("n", &n)]),
                StatementKind::Update => trf(Msg::OutputUpdated, &[("n", &n)]),
                StatementKind::Delete => trf(Msg::OutputDeleted, &[("n", &n)]),
                _ => tr(Msg::OutputOk).to_string(),
            }
        }
    }
}

/// Creates `path` owner-only (0600) if missing and tightens an existing file.
fn prepare_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map(|_| ())
    }
}

/// Capped, persisted execution history backed by its own SQLite file.
pub struct HistoryStore {
    conn: SqliteConnection,
    cap: usize,
}

impl std::fmt::Debug for HistoryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistoryStore")
            .field("cap", &self.cap)
            .finish_non_exhaustive()
    }
}

impl HistoryStore {
    /// Opens (creating with mode 0600 if needed) the history at `path`,
    /// keeping at most `cap` entries.
    pub async fn open(path: &Path, cap: usize) -> Result<Self> {
        prepare_file(path)?;
        let mut conn = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false)
            .busy_timeout(std::time::Duration::from_secs(2))
            .connect()
            .await?;
        sqlx::query(SCHEMA).execute(&mut conn).await?;
        // Files created before the `partial` column existed.
        let has_partial =
            sqlx::query("SELECT 1 FROM pragma_table_info('history') WHERE name = 'partial'")
                .fetch_optional(&mut conn)
                .await?
                .is_some();
        if !has_partial {
            sqlx::query("ALTER TABLE history ADD COLUMN partial INTEGER NOT NULL DEFAULT 0")
                .execute(&mut conn)
                .await?;
        }
        Ok(HistoryStore { conn, cap })
    }

    /// Appends an entry and prunes the oldest ones beyond the cap.
    pub async fn append(&mut self, e: NewEntry) -> Result<HistoryEntry> {
        let res = sqlx::query(
            "INSERT INTO history \
             (at_ms, connection_id, connection_name, sql, kind, status, rows, duration_ms, error, \
             partial) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(e.at.timestamp_millis())
        .bind(&e.connection_id)
        .bind(&e.connection_name)
        .bind(&e.sql)
        .bind(kind_str(e.kind))
        .bind(e.status.as_str())
        .bind(e.rows.map(|r| i64::try_from(r).unwrap_or(i64::MAX)))
        .bind(i64::try_from(e.duration_ms).unwrap_or(i64::MAX))
        .bind(&e.error)
        .bind(e.partial)
        .execute(&mut self.conn)
        .await?;
        let id = res.last_insert_rowid();
        let keep = i64::try_from(self.cap).unwrap_or(i64::MAX);
        sqlx::query("DELETE FROM history WHERE id <= ?")
            .bind(id.saturating_sub(keep))
            .execute(&mut self.conn)
            .await?;
        Ok(HistoryEntry {
            id,
            at: e.at,
            connection_id: e.connection_id,
            connection_name: e.connection_name,
            sql: e.sql,
            kind: e.kind,
            status: e.status,
            rows: e.rows,
            partial: e.partial,
            duration_ms: e.duration_ms,
            error: e.error,
        })
    }

    /// Returns up to `limit` entries, newest first.
    pub async fn recent(&mut self, limit: usize) -> Result<Vec<HistoryEntry>> {
        let rows = sqlx::query(
            "SELECT id, at_ms, connection_id, connection_name, sql, kind, status, rows, \
             duration_ms, error, partial FROM history ORDER BY id DESC LIMIT ?",
        )
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&mut self.conn)
        .await?;
        rows.iter()
            .map(|r| {
                let at_ms: i64 = r.try_get("at_ms")?;
                let at = Utc
                    .timestamp_millis_opt(at_ms)
                    .single()
                    .unwrap_or_default()
                    .with_timezone(&Local);
                let kind: String = r.try_get("kind")?;
                let status: String = r.try_get("status")?;
                let rows: Option<i64> = r.try_get("rows")?;
                let dur: i64 = r.try_get("duration_ms")?;
                Ok(HistoryEntry {
                    id: r.try_get("id")?,
                    at,
                    connection_id: r.try_get("connection_id")?,
                    connection_name: r.try_get("connection_name")?,
                    sql: r.try_get("sql")?,
                    kind: parse_kind(&kind),
                    status: RunStatus::parse(&status),
                    rows: rows.map(|v| u64::try_from(v).unwrap_or(0)),
                    partial: r.try_get::<bool, _>("partial")?,
                    duration_ms: u64::try_from(dur).unwrap_or(0),
                    error: r.try_get("error")?,
                })
            })
            .collect()
    }

    /// Closes the connection, flushing the file.
    pub async fn close(self) -> Result<()> {
        self.conn.close().await?;
        Ok(())
    }
}

/// Which entries the Output panel shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputFilter {
    /// Every connection.
    All,
    /// Only entries of this connection id.
    Connection(String),
}

/// In-memory state of the Output panel.
#[derive(Debug, Clone)]
pub struct OutputPanelState {
    /// Entries, newest first, bounded by the cap.
    pub entries: VecDeque<HistoryEntry>,
    /// Active filter.
    pub filter: OutputFilter,
    /// Index of the selected row within [`visible`](Self::visible).
    pub selected: usize,
    cap: usize,
}

impl Default for OutputPanelState {
    fn default() -> Self {
        Self::new(HISTORY_CAP)
    }
}

impl OutputPanelState {
    /// Creates an empty state keeping at most `cap` entries.
    pub fn new(cap: usize) -> Self {
        OutputPanelState {
            entries: VecDeque::new(),
            filter: OutputFilter::All,
            selected: 0,
            cap,
        }
    }

    /// Replaces the entries with `entries` (newest first), as loaded at startup.
    pub fn load(&mut self, entries: Vec<HistoryEntry>) {
        self.entries = entries.into_iter().take(self.cap).collect();
        self.selected = 0;
    }

    fn matches(&self, e: &HistoryEntry) -> bool {
        match &self.filter {
            OutputFilter::All => true,
            OutputFilter::Connection(id) => &e.connection_id == id,
        }
    }

    /// Adds a new newest entry, dropping the oldest beyond the cap.
    pub fn push_front(&mut self, e: HistoryEntry) {
        let visible = self.matches(&e);
        self.entries.push_front(e);
        self.entries.truncate(self.cap);
        if visible && self.selected > 0 {
            // Keep the same row selected as the list shifts down.
            self.selected += 1;
        }
        self.clamp();
    }

    /// Entries passing the filter, newest first.
    pub fn visible(&self) -> Vec<&HistoryEntry> {
        self.entries.iter().filter(|e| self.matches(e)).collect()
    }

    /// Switches between all connections and `current_conn`.
    pub fn toggle_filter(&mut self, current_conn: Option<&str>) {
        self.filter = match (&self.filter, current_conn) {
            (OutputFilter::All, Some(c)) => OutputFilter::Connection(c.to_string()),
            _ => OutputFilter::All,
        };
        self.selected = 0;
    }

    pub(crate) fn clamp(&mut self) {
        let n = self.visible().len();
        self.selected = self.selected.min(n.saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{init, tr, trf, Locale, Msg};
    use std::os::unix::fs::PermissionsExt;

    fn new_entry(conn: &str, sql: &str) -> NewEntry {
        NewEntry {
            at: chrono::Local::now(),
            connection_id: conn.into(),
            connection_name: format!("name-{conn}"),
            sql: sql.into(),
            kind: StatementKind::Select,
            status: RunStatus::Ok,
            rows: Some(1),
            partial: false,
            duration_ms: 5,
            error: None,
        }
    }

    fn hist(conn: &str, sql: &str) -> HistoryEntry {
        let n = new_entry(conn, sql);
        HistoryEntry {
            id: 1,
            at: n.at,
            connection_id: n.connection_id,
            connection_name: n.connection_name,
            sql: n.sql,
            kind: n.kind,
            status: n.status,
            rows: n.rows,
            partial: n.partial,
            duration_ms: n.duration_ms,
            error: n.error,
        }
    }

    #[tokio::test]
    async fn file_created_with_0600() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history.sqlite");
        let _s = HistoryStore::open(&p, 10).await.unwrap();
        assert_eq!(p.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[tokio::test]
    async fn wide_permissions_are_tightened() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history.sqlite");
        std::fs::write(&p, "").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _s = HistoryStore::open(&p, 10).await.unwrap();
        assert_eq!(p.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[tokio::test]
    async fn cap_prunes_oldest() {
        let d = tempfile::tempdir().unwrap();
        let mut s = HistoryStore::open(&d.path().join("h.sqlite"), 3)
            .await
            .unwrap();
        for i in 0..5 {
            s.append(new_entry("c1", &format!("select {i}")))
                .await
                .unwrap();
        }
        let r = s.recent(10).await.unwrap();
        let sqls: Vec<&str> = r.iter().map(|e| e.sql.as_str()).collect();
        assert_eq!(sqls, ["select 4", "select 3", "select 2"]);
    }

    #[tokio::test]
    async fn persists_across_reopen() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("h.sqlite");
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let mut n = new_entry("c1", "select 'x'; -- \"q\"");
        n.status = RunStatus::Error;
        n.error = Some("boom\nmore".into());
        n.kind = StatementKind::Ddl;
        n.rows = None;
        let saved = s.append(n).await.unwrap();
        drop(s);
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let r = s.recent(10).await.unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].sql, saved.sql);
        assert_eq!(r[0].status, RunStatus::Error);
        assert_eq!(r[0].kind, StatementKind::Ddl);
        assert_eq!(r[0].rows, None);
        assert_eq!(r[0].error.as_deref(), Some("boom\nmore"));
        assert_eq!(r[0].at.timestamp_millis(), saved.at.timestamp_millis());
    }

    #[tokio::test]
    async fn partial_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("h.sqlite");
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let mut n = new_entry("c1", "select * from big");
        n.rows = Some(500);
        n.partial = true;
        assert!(s.append(n).await.unwrap().partial);
        s.append(new_entry("c1", "select 1")).await.unwrap();
        drop(s);
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let r = s.recent(10).await.unwrap();
        assert!(!r[0].partial);
        assert!(r[1].partial);
        assert_eq!(r[1].rows, Some(500));
    }

    #[tokio::test]
    async fn old_files_gain_the_partial_column() {
        use sqlx::sqlite::SqliteConnectOptions;
        use sqlx::{ConnectOptions, Connection};
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("h.sqlite");
        // The schema before `partial` existed, with one row.
        let mut c = SqliteConnectOptions::new()
            .filename(&p)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE history (id INTEGER PRIMARY KEY AUTOINCREMENT, at_ms INTEGER NOT NULL, \
             connection_id TEXT NOT NULL, connection_name TEXT NOT NULL, sql TEXT NOT NULL, \
             kind TEXT NOT NULL, status TEXT NOT NULL, rows INTEGER, \
             duration_ms INTEGER NOT NULL, error TEXT)",
        )
        .execute(&mut c)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO history (at_ms, connection_id, connection_name, sql, kind, status, \
             rows, duration_ms) VALUES (0, 'c', 'c', 'select 0', 'select', 'ok', 1, 1)",
        )
        .execute(&mut c)
        .await
        .unwrap();
        c.close().await.unwrap();
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let mut n = new_entry("c", "select 1");
        n.partial = true;
        s.append(n).await.unwrap();
        let r = s.recent(10).await.unwrap();
        assert_eq!(r.len(), 2);
        assert!(r[0].partial && !r[1].partial);
        drop(s);
        // Reopening an already migrated file is a no-op.
        assert!(HistoryStore::open(&p, 10).await.is_ok());
    }

    #[test]
    fn summary_texts() {
        init(Locale::PtBr);
        let mut e = hist("c", "x");
        e.rows = Some(3);
        let cases = [
            (StatementKind::Select, trf(Msg::OutputRows, &[("n", &3)])),
            (
                StatementKind::Insert,
                trf(Msg::OutputInserted, &[("n", &3)]),
            ),
            (StatementKind::Update, trf(Msg::OutputUpdated, &[("n", &3)])),
            (StatementKind::Delete, trf(Msg::OutputDeleted, &[("n", &3)])),
            (StatementKind::Ddl, tr(Msg::OutputOk).to_string()),
            (StatementKind::Other, tr(Msg::OutputOk).to_string()),
        ];
        for (k, want) in cases {
            e.kind = k;
            assert_eq!(summary_text(&e), want);
        }
        e.kind = StatementKind::Select;
        e.partial = true;
        assert_eq!(summary_text(&e), trf(Msg::OutputRowsMore, &[("n", &3)]));
        e.status = RunStatus::Error;
        e.error = Some("first line\nsecond line".into());
        assert_eq!(
            summary_text(&e),
            trf(Msg::OutputError, &[("msg", &"first line")])
        );
        e.status = RunStatus::Cancelled;
        assert_eq!(summary_text(&e), tr(Msg::OutputCancelled));
    }

    #[test]
    fn filter_by_connection() {
        let mut st = OutputPanelState::new(10);
        st.push_front(hist("c1", "a"));
        st.push_front(hist("c2", "b"));
        st.push_front(hist("c1", "c"));
        assert_eq!(st.visible().len(), 3);
        st.toggle_filter(Some("c1"));
        assert_eq!(st.filter, OutputFilter::Connection("c1".into()));
        let v: Vec<&str> = st.visible().iter().map(|e| e.sql.as_str()).collect();
        assert_eq!(v, ["c", "a"]);
        st.toggle_filter(Some("c1"));
        assert_eq!(st.filter, OutputFilter::All);
    }

    #[test]
    fn memory_is_bounded() {
        let mut st = OutputPanelState::new(2);
        for i in 0..4 {
            st.push_front(hist("c", &i.to_string()));
        }
        assert_eq!(st.entries.len(), 2);
        assert_eq!(st.entries[0].sql, "3");
    }
}
