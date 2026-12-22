//! Persisted execution history and the state behind the Output panel.
//!
//! The history lives in its own SQLite file (mode 0600, since it holds SQL
//! text) and is capped; the panel keeps a bounded in-memory copy.

use std::collections::VecDeque;
use std::path::Path;

use anyhow::Result;
use crossterm::event::KeyEvent;
use jiff::Timestamp;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection, Row, SqliteConnection};

use crate::app::nav::{half, Nav, NavInput};
use crate::db::types::StatementKind;
use crate::fuzzy::fold;
use crate::i18n::{text, tr, trf, Locale, Msg};
use crate::ui::input_line::{InputOutcome, LineInput};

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
    partial INTEGER NOT NULL DEFAULT 0, \
    tab_key TEXT, \
    stmt_offset INTEGER, \
    error_pos INTEGER, \
    database TEXT, \
    source TEXT NOT NULL DEFAULT 'user')";

/// Columns selected when reading entries back (a macro, so that `concat!`
/// keeps the queries static strings).
macro_rules! entry_columns {
    () => {
        "id, at_ms, connection_id, connection_name, sql, kind, status, rows, duration_ms, \
         error, partial, tab_key, stmt_offset, error_pos, database, source"
    };
}

/// How an execution ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    /// Completed successfully.
    Ok,
    /// Failed with an error.
    Error,
    /// Cancelled by the user.
    Cancelled,
    /// A notice (a connection warning), not an execution.
    Warning,
}

impl RunStatus {
    fn as_str(self) -> &'static str {
        match self {
            RunStatus::Ok => "ok",
            RunStatus::Error => "error",
            RunStatus::Cancelled => "cancelled",
            RunStatus::Warning => "warning",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "error" => RunStatus::Error,
            "cancelled" => RunStatus::Cancelled,
            "warning" => RunStatus::Warning,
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
        StatementKind::Explain => "explain",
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
        "explain" => StatementKind::Explain,
        // Unknown kinds (from a newer binary) read as `other`.
        _ => StatementKind::Other,
    }
}

/// Who ran a statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunSource {
    /// The user, from the editor.
    #[default]
    User,
    /// The AI agent.
    Agent,
    /// The `databasetui query` command line.
    Cli,
    /// The `databasetui mcp` server.
    Mcp,
}

impl RunSource {
    /// The value stored in the history file.
    fn as_str(self) -> &'static str {
        match self {
            RunSource::User => "user",
            RunSource::Agent => "agent",
            RunSource::Cli => "cli",
            RunSource::Mcp => "mcp",
        }
    }

    /// Reads a stored value; unknown values (from a newer binary) read as
    /// [`RunSource::User`].
    fn parse(s: &str) -> Self {
        match s {
            "agent" => RunSource::Agent,
            "cli" => RunSource::Cli,
            "mcp" => RunSource::Mcp,
            _ => RunSource::User,
        }
    }
}

/// An execution to record.
#[derive(Debug, Clone, PartialEq)]
pub struct NewEntry {
    /// When the execution started.
    pub at: Timestamp,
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
    /// Stable key of the editor tab that ran it (`None` for entries written
    /// before tab keys existed).
    pub tab_key: Option<String>,
    /// Byte offset of the statement in its tab's buffer when it ran
    /// (`None` for entries written before offsets were recorded).
    pub stmt_offset: Option<usize>,
    /// Byte offset of the error in the statement, when the database gave
    /// one.
    pub error_pos: Option<usize>,
    /// Database the statement ran in, when known.
    pub database: Option<String>,
    /// Who ran it.
    pub source: RunSource,
}

/// A stored history entry.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    /// Monotonic id assigned by the store.
    pub id: i64,
    /// When the execution started.
    pub at: Timestamp,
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
    /// Stable key of the editor tab that ran it (`None` for entries written
    /// before tab keys existed).
    pub tab_key: Option<String>,
    /// Byte offset of the statement in its tab's buffer when it ran
    /// (`None` for entries written before offsets were recorded).
    pub stmt_offset: Option<usize>,
    /// Byte offset of the error in the statement, when the database gave
    /// one.
    pub error_pos: Option<usize>,
    /// Database the statement ran in, when known.
    pub database: Option<String>,
    /// Who ran it.
    pub source: RunSource,
}

impl HistoryEntry {
    /// The stored form of `e`, under `id`.
    pub fn from_new(id: i64, e: NewEntry) -> Self {
        HistoryEntry {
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
            tab_key: e.tab_key,
            stmt_offset: e.stmt_offset,
            error_pos: e.error_pos,
            database: e.database,
            source: e.source,
        }
    }

    /// Applies the final outcome `u` (the duration stays as recorded).
    pub fn apply(&mut self, u: &EntryUpdate) {
        self.kind = u.kind.unwrap_or(self.kind);
        self.status = u.status;
        self.rows = u.rows;
        self.partial = u.partial;
        self.error = u.error.clone();
    }
}

/// The final outcome of an entry recorded before its execution ended (a
/// paged query recorded at its first page). The duration is not part of it:
/// it stays the time to the first page.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryUpdate {
    /// What the statement turned out to be, when only its end says so (a MongoDB script is
    /// recorded as a query, and may have written); `None` keeps the kind recorded.
    pub kind: Option<StatementKind>,
    /// How it ended.
    pub status: RunStatus,
    /// Rows returned or affected, when known.
    pub rows: Option<u64>,
    /// `rows` counts the rows loaded so far and more exist.
    pub partial: bool,
    /// Error message when `status` is [`RunStatus::Error`].
    pub error: Option<String>,
}

/// Reads one `history` row selected with `entry_columns!()`.
fn entry_from_row(r: &sqlx::sqlite::SqliteRow) -> Result<HistoryEntry> {
    let at_ms: i64 = r.try_get("at_ms")?;
    let at = Timestamp::from_millisecond(at_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    let kind: String = r.try_get("kind")?;
    let status: String = r.try_get("status")?;
    let rows: Option<i64> = r.try_get("rows")?;
    let dur: i64 = r.try_get("duration_ms")?;
    let offset = |name: &str| -> Result<Option<usize>> {
        let v: Option<i64> = r.try_get(name)?;
        Ok(v.and_then(|v| usize::try_from(v).ok()))
    };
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
        tab_key: r.try_get("tab_key")?,
        stmt_offset: offset("stmt_offset")?,
        error_pos: offset("error_pos")?,
        database: r.try_get("database")?,
        source: RunSource::parse(&r.try_get::<String, _>("source")?),
    })
}

/// `v` as stored in an `INTEGER` column (saturating).
fn to_i64(v: usize) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// Whether the `history` table has column `name`.
async fn has_column(conn: &mut SqliteConnection, name: &str) -> Result<bool> {
    Ok(
        sqlx::query("SELECT 1 FROM pragma_table_info('history') WHERE name = ?")
            .bind(name)
            .fetch_optional(conn)
            .await?
            .is_some(),
    )
}

/// What a statement of `kind` that ended well did, in a few words: `rows`
/// returned (`partial`: more exist) or written, when known.
pub fn outcome_text(kind: StatementKind, rows: Option<u64>, partial: bool) -> String {
    let n = rows.unwrap_or(0);
    match kind {
        StatementKind::Select if partial => trf(Msg::OutputRowsMore, &[("n", &n)]),
        StatementKind::Select => trf(Msg::OutputRows, &[("n", &n)]),
        StatementKind::Explain => tr(Msg::OutputPlan).to_string(),
        // A write whose count is not known did not write 0 rows.
        _ if rows.is_none() => tr(Msg::OutputOk).to_string(),
        StatementKind::Insert => trf(Msg::OutputInserted, &[("n", &n)]),
        StatementKind::Update => trf(Msg::OutputUpdated, &[("n", &n)]),
        StatementKind::Delete => trf(Msg::OutputDeleted, &[("n", &n)]),
        _ => tr(Msg::OutputOk).to_string(),
    }
}

/// One-line, localized summary of what an execution did.
pub fn summary_text(e: &HistoryEntry) -> String {
    let outcome = outcome_of(e);
    if says_may_have_stayed(e) {
        // First: a row of the Output panel may have no room for the rest.
        return format!("{}{outcome}", tr(Msg::OutputPartial));
    }
    outcome
}

/// [`summary_text`] without its marker.
fn outcome_of(e: &HistoryEntry) -> String {
    match e.status {
        RunStatus::Cancelled if says_may_have_stayed(e) => format!(
            "{}{}",
            tr(Msg::OutputCancelled),
            tr(Msg::HistoryMayHaveStayed)
        ),
        RunStatus::Cancelled => tr(Msg::OutputCancelled).to_string(),
        // A notice has no outcome: its text is the entry.
        RunStatus::Warning => String::new(),
        RunStatus::Error => {
            let first = e
                .error
                .as_deref()
                .and_then(|m| m.lines().next())
                .unwrap_or("");
            trf(Msg::OutputError, &[("msg", &without_js_prefix(first))])
        }
        RunStatus::Ok => outcome_text(e.kind, e.rows, e.partial),
    }
}

/// The text of an error without the `Error: ` JavaScript starts it with, for the places that
/// put a prefix of the app's own before it.
pub(crate) fn without_js_prefix(message: &str) -> &str {
    message.strip_prefix("Error: ").unwrap_or(message)
}

/// The error text the history keeps of a run whose writes stayed, or may have: `message`, its
/// first line (the one the Output panel shows) saying so.
pub(crate) fn may_have_stayed(message: &str) -> String {
    let end = message.find('\n').unwrap_or(message.len());
    let mut noted = message.to_owned();
    noted.insert_str(end, tr(Msg::HistoryMayHaveStayed));
    noted
}

/// Whether the first line of the stored error says that something the run wrote may have
/// stayed, in whichever language the run that stored it spoke.
fn says_may_have_stayed(e: &HistoryEntry) -> bool {
    let first = e.error.as_deref().and_then(|m| m.lines().next());
    first.is_some_and(|line| {
        [Locale::En, Locale::PtBr]
            .into_iter()
            .any(|l| line.ends_with(text(l, Msg::HistoryMayHaveStayed)))
    })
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
        // Files created before these columns existed; old rows keep the
        // column default.
        for (name, add) in [
            (
                "partial",
                "ALTER TABLE history ADD COLUMN partial INTEGER NOT NULL DEFAULT 0",
            ),
            ("tab_key", "ALTER TABLE history ADD COLUMN tab_key TEXT"),
            (
                "stmt_offset",
                "ALTER TABLE history ADD COLUMN stmt_offset INTEGER",
            ),
            (
                "error_pos",
                "ALTER TABLE history ADD COLUMN error_pos INTEGER",
            ),
            ("database", "ALTER TABLE history ADD COLUMN database TEXT"),
            (
                "source",
                "ALTER TABLE history ADD COLUMN source TEXT NOT NULL DEFAULT 'user'",
            ),
        ] {
            if !has_column(&mut conn, name).await? {
                sqlx::query(add).execute(&mut conn).await?;
            }
        }
        Ok(HistoryStore { conn, cap })
    }

    /// Appends an entry and prunes the oldest ones beyond the cap.
    pub async fn append(&mut self, e: NewEntry) -> Result<HistoryEntry> {
        let res = sqlx::query(
            "INSERT INTO history \
             (at_ms, connection_id, connection_name, sql, kind, status, rows, duration_ms, error, \
             partial, tab_key, stmt_offset, error_pos, database, source) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(e.at.as_millisecond())
        .bind(&e.connection_id)
        .bind(&e.connection_name)
        .bind(&e.sql)
        .bind(kind_str(e.kind))
        .bind(e.status.as_str())
        .bind(e.rows.map(|r| i64::try_from(r).unwrap_or(i64::MAX)))
        .bind(i64::try_from(e.duration_ms).unwrap_or(i64::MAX))
        .bind(&e.error)
        .bind(e.partial)
        .bind(&e.tab_key)
        .bind(e.stmt_offset.map(to_i64))
        .bind(e.error_pos.map(to_i64))
        .bind(&e.database)
        .bind(e.source.as_str())
        .execute(&mut self.conn)
        .await?;
        let id = res.last_insert_rowid();
        let keep = i64::try_from(self.cap).unwrap_or(i64::MAX);
        sqlx::query("DELETE FROM history WHERE id <= ?")
            .bind(id.saturating_sub(keep))
            .execute(&mut self.conn)
            .await?;
        Ok(HistoryEntry::from_new(id, e))
    }

    /// Records the final outcome of entry `id` (its duration is kept) and
    /// returns the updated entry. Fails when the entry no longer exists.
    pub async fn update(&mut self, id: i64, u: &EntryUpdate) -> Result<HistoryEntry> {
        sqlx::query(
            "UPDATE history SET kind = COALESCE(?, kind), status = ?, rows = ?, partial = ?, \
             error = ? WHERE id = ?",
        )
        .bind(u.kind.map(kind_str))
        .bind(u.status.as_str())
        .bind(u.rows.map(|r| i64::try_from(r).unwrap_or(i64::MAX)))
        .bind(u.partial)
        .bind(&u.error)
        .bind(id)
        .execute(&mut self.conn)
        .await?;
        let row = sqlx::query(concat!(
            "SELECT ",
            entry_columns!(),
            " FROM history WHERE id = ?"
        ))
        .bind(id)
        .fetch_optional(&mut self.conn)
        .await?
        .ok_or_else(|| anyhow::anyhow!("history entry {id} no longer exists"))?;
        entry_from_row(&row)
    }

    /// Returns up to `limit` entries, newest first.
    pub async fn recent(&mut self, limit: usize) -> Result<Vec<HistoryEntry>> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            entry_columns!(),
            " FROM history ORDER BY id DESC LIMIT ?"
        ))
        .bind(i64::try_from(limit).unwrap_or(i64::MAX))
        .fetch_all(&mut self.conn)
        .await?;
        rows.iter().map(entry_from_row).collect()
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
    /// Only entries run from the editor tab with this stable key.
    Tab(String),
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
    /// The inline `/` search over the loaded history, if any.
    pub search: Option<LineInput>,
    /// Index of the selected row within [`visible`](Self::visible).
    pub selected: usize,
    cap: usize,
    /// First row shown by the last frame (kept so a click does not make
    /// the list jump).
    pub(crate) top: std::cell::Cell<usize>,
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
            search: None,
            selected: 0,
            cap,
            top: std::cell::Cell::new(0),
        }
    }

    /// Replaces the entries with `entries` (newest first), as loaded at startup.
    pub fn load(&mut self, entries: Vec<HistoryEntry>) {
        self.entries = entries.into_iter().take(self.cap).collect();
        self.selected = 0;
    }

    /// The folded search text, when a non-empty search is active.
    fn folded_search(&self) -> Option<String> {
        self.search
            .as_ref()
            .filter(|s| !s.text.is_empty())
            .map(|s| fold(&s.text))
    }

    fn matches(&self, e: &HistoryEntry, needle: Option<&str>) -> bool {
        let filter = match &self.filter {
            OutputFilter::All => true,
            OutputFilter::Tab(key) => e.tab_key.as_deref() == Some(key.as_str()),
            OutputFilter::Connection(id) => &e.connection_id == id,
        };
        filter
            && needle.is_none_or(|n| {
                fold(&e.sql).contains(n)
                    || fold(&e.connection_name).contains(n)
                    || e.error.as_deref().is_some_and(|m| fold(m).contains(n))
            })
    }

    /// Adds a new newest entry, dropping the oldest beyond the cap.
    pub fn push_front(&mut self, e: HistoryEntry) {
        let visible = self.matches(&e, self.folded_search().as_deref());
        self.entries.push_front(e);
        self.entries.truncate(self.cap);
        if visible && self.selected > 0 {
            // Keep the same row selected as the list shifts down.
            self.selected += 1;
        }
        self.clamp();
    }

    /// Replaces the entry with the same id (an update of its outcome),
    /// keeping its position and the selection. Ignored when it is no longer
    /// in memory.
    pub fn replace(&mut self, e: HistoryEntry) {
        if let Some(slot) = self.entries.iter_mut().find(|x| x.id == e.id) {
            *slot = e;
        }
    }

    /// Entries passing the filter and the search, newest first.
    pub fn visible(&self) -> Vec<&HistoryEntry> {
        let needle = self.folded_search();
        self.entries
            .iter()
            .filter(|e| self.matches(e, needle.as_deref()))
            .collect()
    }

    /// Cycles the filter: all, the tab `tab`, its connection `conn`, all.
    /// A missing tab or connection skips its step.
    pub fn cycle_filter(&mut self, tab: Option<&str>, conn: Option<&str>) {
        let to_conn = || conn.map(|c| OutputFilter::Connection(c.to_string()));
        self.filter = match &self.filter {
            OutputFilter::All => tab
                .map(|t| OutputFilter::Tab(t.to_string()))
                .or_else(to_conn)
                .unwrap_or(OutputFilter::All),
            OutputFilter::Tab(_) => to_conn().unwrap_or(OutputFilter::All),
            OutputFilter::Connection(_) => OutputFilter::All,
        };
        self.selected = 0;
    }

    /// Starts editing the search (keeping any text already typed).
    pub fn begin_search(&mut self) {
        self.search.get_or_insert_with(LineInput::default).editing = true;
        self.clamp();
    }

    /// Whether the search input is being edited.
    pub fn searching(&self) -> bool {
        self.search.as_ref().is_some_and(|s| s.editing)
    }

    /// Feeds `k` to the search input while it is being edited (see
    /// [`LineInput::key`]): `Enter` keeps the search (an empty one is
    /// dropped), `Esc` drops it. `false` when the key is left to the caller.
    pub fn search_key(&mut self, k: &KeyEvent) -> bool {
        let Some(s) = self.search.as_mut() else {
            return false;
        };
        match s.key(k) {
            InputOutcome::NotHandled => return false,
            InputOutcome::Edited => {}
            InputOutcome::Submitted if s.text.is_empty() => self.search = None,
            InputOutcome::Submitted => {}
            InputOutcome::Cancelled => self.search = None,
        }
        self.selected = 0;
        self.clamp();
        true
    }

    /// Stops editing the search, keeping its text (focus left the panel);
    /// an empty search is dropped.
    pub fn stop_search(&mut self) {
        if let Some(s) = self.search.as_mut() {
            s.editing = false;
            if s.text.is_empty() {
                self.search = None;
            }
        }
    }

    /// Applies a navigation move to the selection; `page` is the number of
    /// visible rows. `Left`/`Right` do nothing.
    pub fn nav(&mut self, n: NavInput, page: usize) {
        let last = self.visible().len().saturating_sub(1);
        let count = n.count.max(1);
        let sel = self.selected.min(last);
        let down = |k: usize| sel.saturating_add(k.saturating_mul(count)).min(last);
        let up = |k: usize| sel.saturating_sub(k.saturating_mul(count));
        self.selected = match n.nav {
            Nav::Up => up(1),
            Nav::Down => down(1),
            Nav::PageUp => up(page.max(1)),
            Nav::PageDown => down(page.max(1)),
            Nav::HalfPageUp => up(half(page)),
            Nav::HalfPageDown => down(half(page)),
            Nav::Home | Nav::Top | Nav::FirstRow => 0,
            Nav::End | Nav::Bottom | Nav::LastRow => last,
            Nav::Row(r) => r.saturating_sub(1).min(last),
            Nav::Left | Nav::Right => sel,
        };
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
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn explain_kind_round_trips() {
        assert_eq!(kind_str(StatementKind::Explain), "explain");
        assert_eq!(parse_kind("explain"), StatementKind::Explain);
        // Every kind reads back as itself; an unknown one is `other`.
        for k in [
            StatementKind::Select,
            StatementKind::Insert,
            StatementKind::Update,
            StatementKind::Delete,
            StatementKind::Ddl,
            StatementKind::Transaction,
            StatementKind::Explain,
            StatementKind::Other,
        ] {
            assert_eq!(parse_kind(kind_str(k)), k);
        }
        assert_eq!(parse_kind("plan"), StatementKind::Other);
    }

    fn new_entry(conn: &str, sql: &str) -> NewEntry {
        NewEntry {
            at: Timestamp::now(),
            connection_id: conn.into(),
            connection_name: format!("name-{conn}"),
            sql: sql.into(),
            kind: StatementKind::Select,
            status: RunStatus::Ok,
            rows: Some(1),
            partial: false,
            duration_ms: 5,
            error: None,
            tab_key: None,
            stmt_offset: None,
            error_pos: None,
            database: None,
            source: RunSource::User,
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
            tab_key: n.tab_key,
            stmt_offset: n.stmt_offset,
            error_pos: n.error_pos,
            database: n.database,
            source: n.source,
        }
    }

    #[tokio::test]
    async fn history_keeps_the_source() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history.sqlite");
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let mut n = new_entry("c", "select 1");
        n.source = RunSource::Agent;
        assert_eq!(s.append(n).await.unwrap().source, RunSource::Agent);
        s.append(new_entry("c", "select 2")).await.unwrap();
        drop(s);
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let r = s.recent(10).await.unwrap();
        assert_eq!(
            (r[0].source, r[1].source),
            (RunSource::User, RunSource::Agent)
        );
    }

    #[test]
    fn cli_source_round_trips() {
        assert_eq!(RunSource::Cli.as_str(), "cli");
        assert_eq!(RunSource::parse("cli"), RunSource::Cli);
        assert_eq!(RunSource::parse("agent"), RunSource::Agent);
    }

    #[test]
    fn mcp_source_round_trips() {
        assert_eq!(RunSource::Mcp.as_str(), "mcp");
        assert_eq!(RunSource::parse("mcp"), RunSource::Mcp);
    }

    #[tokio::test]
    async fn old_history_files_read_as_user() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history.sqlite");
        // The schema before `source` existed, with one row.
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
             duration_ms INTEGER NOT NULL, error TEXT, partial INTEGER NOT NULL DEFAULT 0, \
             tab_key TEXT, stmt_offset INTEGER, error_pos INTEGER, database TEXT)",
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
        let r = s.recent(10).await.unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].source, RunSource::User);
        assert_eq!(RunSource::parse("from-the-future"), RunSource::User);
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
        assert_eq!(r[0].at.as_millisecond(), saved.at.as_millisecond());
    }

    #[tokio::test]
    async fn warning_status_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("h.sqlite");
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let mut n = new_entry("c1", "ssh host: be careful");
        n.status = RunStatus::Warning;
        n.kind = StatementKind::Other;
        n.rows = None;
        n.duration_ms = 0;
        assert_eq!(s.append(n).await.unwrap().status, RunStatus::Warning);
        drop(s);
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let r = s.recent(10).await.unwrap();
        assert_eq!(r[0].status, RunStatus::Warning);
        assert_eq!(RunStatus::parse("bogus"), RunStatus::Ok);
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

    #[tokio::test]
    async fn migrates_old_schema() {
        use sqlx::sqlite::SqliteConnectOptions;
        use sqlx::{ConnectOptions, Connection};
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history.sqlite");
        // The M1 schema (with `partial`, without `tab_key`), with one row.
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
             duration_ms INTEGER NOT NULL, error TEXT, partial INTEGER NOT NULL DEFAULT 0)",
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
        let r = s.recent(10).await.unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].sql, "select 0");
        assert_eq!(r[0].tab_key, None);
        let mut n = new_entry("c", "select 1");
        n.tab_key = Some("t1".into());
        assert_eq!(s.append(n).await.unwrap().tab_key.as_deref(), Some("t1"));
        let r = s.recent(10).await.unwrap();
        assert_eq!(r[0].tab_key.as_deref(), Some("t1"));
        assert_eq!(r[1].tab_key, None);
        drop(s);
        // Reopening an already migrated file is a no-op.
        assert!(HistoryStore::open(&p, 10).await.is_ok());
    }

    #[tokio::test]
    async fn history_columns_migrate() {
        use sqlx::sqlite::SqliteConnectOptions;
        use sqlx::{ConnectOptions, Connection};
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history.sqlite");
        // The M3 schema (with `partial` and `tab_key`), with one row.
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
             duration_ms INTEGER NOT NULL, error TEXT, partial INTEGER NOT NULL DEFAULT 0, \
             tab_key TEXT)",
        )
        .execute(&mut c)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO history (at_ms, connection_id, connection_name, sql, kind, status, \
             rows, duration_ms, error, tab_key) \
             VALUES (0, 'c', 'c', 'selec 0', 'other', 'error', NULL, 1, 'boom', 't0')",
        )
        .execute(&mut c)
        .await
        .unwrap();
        c.close().await.unwrap();
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let r = s.recent(10).await.unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].sql, "selec 0");
        assert_eq!(r[0].tab_key.as_deref(), Some("t0"));
        assert_eq!(
            (r[0].stmt_offset, r[0].error_pos, r[0].database.as_deref()),
            (None, None, None)
        );
        let mut n = new_entry("c", "selec 1");
        n.status = RunStatus::Error;
        n.stmt_offset = Some(12);
        n.error_pos = Some(0);
        n.database = Some("app".into());
        let saved = s.append(n).await.unwrap();
        assert_eq!(saved.stmt_offset, Some(12));
        drop(s);
        // Reopening an already migrated file is a no-op, and the new
        // columns round-trip.
        let mut s = HistoryStore::open(&p, 10).await.unwrap();
        let r = s.recent(10).await.unwrap();
        assert_eq!(
            (r[0].stmt_offset, r[0].error_pos, r[0].database.as_deref()),
            (Some(12), Some(0), Some("app"))
        );
        assert_eq!(r[1].stmt_offset, None);
        // An update keeps them.
        let u = EntryUpdate {
            kind: None,
            status: RunStatus::Error,
            rows: None,
            partial: false,
            error: Some("x".into()),
        };
        let updated = s.update(r[0].id, &u).await.unwrap();
        assert_eq!(updated.stmt_offset, Some(12));
        assert_eq!(updated.database.as_deref(), Some("app"));
        // The kind too, unless the update brings one.
        assert_eq!(updated.kind, StatementKind::Select);
        let u = EntryUpdate {
            kind: Some(StatementKind::Insert),
            status: RunStatus::Ok,
            rows: Some(1),
            partial: false,
            error: None,
        };
        let updated = s.update(r[0].id, &u).await.unwrap();
        assert_eq!(updated.kind, StatementKind::Insert);
        let mut unsaved = r[0].clone();
        unsaved.apply(&u);
        assert_eq!(unsaved, updated);
    }

    #[tokio::test]
    async fn update_changes_outcome_but_not_duration() {
        let d = tempfile::tempdir().unwrap();
        let mut s = HistoryStore::open(&d.path().join("h.sqlite"), 10)
            .await
            .unwrap();
        let mut n = new_entry("c", "select x from n");
        n.rows = Some(500);
        n.partial = true;
        n.duration_ms = 12;
        let saved = s.append(n).await.unwrap();
        let u = EntryUpdate {
            kind: None,
            status: RunStatus::Ok,
            rows: Some(500),
            partial: false,
            error: None,
        };
        let updated = s.update(saved.id, &u).await.unwrap();
        assert_eq!(updated.id, saved.id);
        assert!(!updated.partial);
        let r = s.recent(1).await.unwrap();
        assert_eq!(r[0].id, saved.id);
        assert_eq!(r[0].rows, Some(500));
        assert!(!r[0].partial);
        assert_eq!(r[0].duration_ms, 12);
        assert_eq!(r[0], updated);

        let u = EntryUpdate {
            kind: None,
            status: RunStatus::Error,
            rows: None,
            partial: false,
            error: Some("boom".into()),
        };
        s.update(saved.id, &u).await.unwrap();
        let r = s.recent(1).await.unwrap();
        assert_eq!(r[0].status, RunStatus::Error);
        assert_eq!(r[0].error.as_deref(), Some("boom"));
        assert_eq!(r[0].rows, None);
        assert_eq!(r[0].duration_ms, 12);
        assert!(s.update(saved.id + 1, &u).await.is_err());
    }

    #[test]
    fn replace_keeps_position() {
        let mut st = OutputPanelState::new(10);
        for (id, sql) in [(1, "a"), (2, "b"), (3, "c")] {
            let mut e = hist("c", sql);
            e.id = id;
            st.push_front(e);
        }
        st.selected = 1;
        let mut e = st.entries[1].clone();
        assert_eq!(e.id, 2);
        e.rows = Some(42);
        e.partial = false;
        st.replace(e.clone());
        assert_eq!(st.entries.len(), 3);
        assert_eq!(st.entries[1], e);
        assert_eq!(st.selected, 1);
        let ids: Vec<i64> = st.entries.iter().map(|e| e.id).collect();
        assert_eq!(ids, [3, 2, 1]);
        // An entry no longer in memory is ignored.
        let mut gone = hist("c", "z");
        gone.id = 99;
        st.replace(gone);
        assert_eq!(st.entries.len(), 3);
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
            (StatementKind::Explain, tr(Msg::OutputPlan).to_string()),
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
        e.error = Some("Interrupted.".into());
        assert_eq!(summary_text(&e), tr(Msg::OutputCancelled));
        // The note the command line or the MCP server stored, in whichever language, is
        // shown in the reader's.
        for stored in [Locale::En, Locale::PtBr] {
            let note = crate::i18n::text(stored, Msg::HistoryMayHaveStayed);
            e.error = Some(format!("Interrupted.{note}\nmore"));
            assert_eq!(
                summary_text(&e),
                format!(
                    "{}{}{}",
                    tr(Msg::OutputPartial),
                    tr(Msg::OutputCancelled),
                    tr(Msg::HistoryMayHaveStayed)
                )
            );
            let mut failed = e.clone();
            failed.status = RunStatus::Error;
            let first = format!("Interrupted.{note}");
            let error = trf(Msg::OutputError, &[("msg", &first)]);
            assert_eq!(
                summary_text(&failed),
                format!("{}{error}", tr(Msg::OutputPartial))
            );
        }
    }

    fn hist_tab(tab: &str, conn: &str, sql: &str) -> HistoryEntry {
        let mut e = hist(conn, sql);
        e.tab_key = Some(tab.into());
        e
    }

    fn sqls(st: &OutputPanelState) -> Vec<&str> {
        st.visible().iter().map(|e| e.sql.as_str()).collect()
    }

    #[test]
    fn filter_cycles_tab_connection_all() {
        let mut st = OutputPanelState::new(10);
        st.push_front(hist_tab("t1", "c1", "a"));
        st.push_front(hist_tab("t2", "c1", "b"));
        st.push_front(hist_tab("t3", "c2", "c"));
        st.cycle_filter(Some("t1"), Some("c1"));
        assert_eq!(st.filter, OutputFilter::Tab("t1".into()));
        assert_eq!(sqls(&st), ["a"]);
        st.cycle_filter(Some("t1"), Some("c1"));
        assert_eq!(st.filter, OutputFilter::Connection("c1".into()));
        assert_eq!(sqls(&st), ["b", "a"]);
        st.cycle_filter(Some("t1"), Some("c1"));
        assert_eq!(st.filter, OutputFilter::All);
        assert_eq!(st.visible().len(), 3);
        // A tab without a connection skips the connection step.
        st.cycle_filter(Some("t1"), None);
        assert_eq!(st.filter, OutputFilter::Tab("t1".into()));
        st.cycle_filter(Some("t1"), None);
        assert_eq!(st.filter, OutputFilter::All);
    }

    #[test]
    fn search_matches_sql_connection_error_ignoring_accents() {
        let mut st = OutputPanelState::new(10);
        st.push_front(hist("c1", "select 'ação'"));
        let mut failed = hist("c2", "select 2");
        failed.error = Some("relation \"Usuários\" missing".into());
        st.push_front(failed);
        st.begin_search();
        for c in "ACAO".chars() {
            assert!(st.search_key(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)));
        }
        assert_eq!(sqls(&st), ["select 'ação'"]);
        for (text, want) in [("name-c2", "select 2"), ("usuarios", "select 2")] {
            st.search = Some(LineInput {
                text: text.into(),
                editing: false,
            });
            assert_eq!(sqls(&st), [want], "{text}");
        }
        st.search = Some(LineInput {
            text: "zzz".into(),
            editing: false,
        });
        assert!(st.visible().is_empty());
    }

    #[test]
    fn nav_moves_selection() {
        let mut st = OutputPanelState::new(10);
        for i in 0..6 {
            st.push_front(hist("c", &i.to_string()));
        }
        let go = |st: &mut OutputPanelState, nav: Nav| st.nav(NavInput::once(nav), 2);
        go(&mut st, Nav::Down);
        assert_eq!(st.selected, 1);
        go(&mut st, Nav::PageDown);
        assert_eq!(st.selected, 3);
        go(&mut st, Nav::Right);
        assert_eq!(st.selected, 3);
        go(&mut st, Nav::Bottom);
        assert_eq!(st.selected, 5);
        go(&mut st, Nav::Down);
        assert_eq!(st.selected, 5);
        go(&mut st, Nav::Top);
        assert_eq!(st.selected, 0);
        go(&mut st, Nav::Up);
        assert_eq!(st.selected, 0);
        go(&mut st, Nav::End);
        assert_eq!(st.selected, 5);
        go(&mut st, Nav::Row(2));
        assert_eq!(st.selected, 1);
        st.nav(
            NavInput {
                nav: Nav::Down,
                count: 3,
                extend: false,
            },
            2,
        );
        assert_eq!(st.selected, 4);
        go(&mut st, Nav::HalfPageUp);
        assert_eq!(st.selected, 3);
        // An empty list stays at 0.
        let mut empty = OutputPanelState::new(10);
        go(&mut empty, Nav::Bottom);
        assert_eq!(empty.selected, 0);
    }

    #[test]
    fn empty_filtered_list_message() {
        use crate::ui::output_panel::OutputPanel;
        use crate::ui::theme::Theme;
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        use ratatui::widgets::Widget;
        init(Locale::PtBr);
        let draw = |st: &OutputPanelState| {
            let area = Rect::new(0, 0, 80, 5);
            let mut buf = Buffer::empty(area);
            OutputPanel {
                state: st,
                focused: true,
                theme: &Theme::default(),
                hits: None,
                show_state: false,
            }
            .render(area, &mut buf);
            buf.content().iter().map(|c| c.symbol()).collect::<String>()
        };
        let mut st = OutputPanelState::new(10);
        assert!(draw(&st).contains(tr(Msg::OutputEmpty)));
        st.push_front(hist("c1", "select 1"));
        st.search = Some(LineInput {
            text: "zzz".into(),
            editing: false,
        });
        let screen = draw(&st);
        assert!(screen.contains(tr(Msg::OutputNoMatch)), "{screen}");
        assert!(!screen.contains(tr(Msg::OutputEmpty)));
        st.search = None;
        st.filter = OutputFilter::Tab("other".into());
        assert!(draw(&st).contains(tr(Msg::OutputNoMatch)));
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
