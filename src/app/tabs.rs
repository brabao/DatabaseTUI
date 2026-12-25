//! Editor tabs: consoles and workspace files, each with its own session.

use std::collections::VecDeque;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jiff::Timestamp;

use crate::config::settings::EditorDefaults;
use crate::db::mongo::barrier::OpClass;
use crate::db::types::{StatementKind, TxMode, TxState};
use crate::db::worker::{RunKind, SessionCommand, SessionHandle, SessionId, PAGE_SIZE};
use crate::editor::completion::CompletionState;
use crate::editor::editorconfig::EditorSettings;
use crate::editor::tokens::TokenCache;
use crate::editor::vim::{Vim, VisualSpan};
use crate::editor::{Buffer, EditorViewState, FindState, Pos, RunMark, SnippetSession};
use crate::lang::{classify, Language};
use crate::mongo::StatementStarts;
use crate::output::{NewEntry, RunSource, RunStatus};
use crate::result::ResultTabs;
use crate::workspace::LoadedFile;

/// One statement of a run, as needed to build its history entry.
#[derive(Debug, Clone)]
pub struct PendingStatement {
    /// Statement text.
    pub sql: String,
    /// Byte offset of the statement in the tab's buffer when the run was
    /// sent (in the buffer's own text, whose line breaks are `\n`).
    pub offset: usize,
    /// Wall-clock start, set when the worker reports `Started`.
    pub at: Option<Timestamp>,
    /// Monotonic start, set together with `at`.
    pub started: Option<Instant>,
    /// How long it waited for answers to its questions, not counted as its
    /// own time.
    pub waited: Duration,
    /// When the question it waits on now was asked.
    pub asked: Option<Instant>,
    /// The database the session was in when it started, once it did.
    pub database: Option<String>,
    /// Whether its history entry was already produced (each statement is
    /// recorded exactly once).
    pub recorded: bool,
    /// Key of its history entry when it was recorded at its first page and
    /// still awaits its final outcome (an update under this key).
    pub entry_key: Option<u64>,
    /// The statement as written, when its parameters were filled in: the
    /// editor holds that text, so an error's position maps back to it.
    pub origin: Option<crate::sql::params::Origin>,
}

impl PendingStatement {
    /// How long it has waited for answers, the one it waits for now
    /// included.
    fn waiting(&self) -> Duration {
        self.waited + self.asked.map_or(Duration::ZERO, |t| t.elapsed())
    }
}

/// How a statement ended, for its history entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// Statement classification.
    pub kind: StatementKind,
    /// How it ended.
    pub status: RunStatus,
    /// Rows returned or affected, when known.
    pub rows: Option<u64>,
    /// `rows` counts loaded rows of a query that has more.
    pub partial: bool,
    /// Execution time.
    pub elapsed: Duration,
    /// Error message for [`RunStatus::Error`].
    pub error: Option<String>,
}

/// A run sent to a tab's worker whose outcome is not fully reported yet.
#[derive(Debug, Clone)]
pub struct PendingRun {
    /// Run id echoed by the worker.
    pub run_id: u64,
    /// Stable key of the editor tab that started the run.
    pub tab_key: String,
    /// Connection id the run uses.
    pub connection_id: String,
    /// Connection display name at the time of the run.
    pub connection_name: String,
    /// Language used to classify failed statements.
    pub lang: Language,
    /// The run's statements, in order.
    pub statements: Vec<PendingStatement>,
    /// Index of the statement that started last.
    pub current: Option<usize>,
    /// Rows the worker delivered for the current statement.
    pub rows_seen: u64,
    /// Whether the current statement's result set ended (a
    /// `Rows { complete: true }` arrived).
    pub rows_complete: bool,
    /// What the current statement, about to fail, wrote and stays, or may:
    /// the strongest kind ([`SessionEvent::Wrote`](crate::db::worker::SessionEvent::Wrote)).
    pub wrote: Option<StatementKind>,
    /// The session said which transaction the last statement leaves, before
    /// its end ([`SessionEvent::TxSavedBy`](crate::db::worker::SessionEvent::TxSavedBy)):
    /// what is left of the run only reads.
    pub tx_told: bool,
    /// The user cancelled the run (`F9`): the worker ends it after the
    /// statement it reports next, even one that is not the last.
    pub cancel_requested: bool,
    /// [`Buffer::version`] of the tab's buffer when the run was sent: while
    /// it is unchanged, the statements' offsets still hold.
    pub buffer_version: u64,
    /// Database the run goes to, when known: the one recorded with a statement
    /// that did not start, or whose session names none.
    pub database: Option<String>,
    /// What the run does with its statements.
    pub kind: RunKind,
}

impl PendingRun {
    /// Creates a pending run for `statements`, each with its byte offset
    /// in the tab's buffer. [`PendingRun::buffer_version`] and
    /// [`PendingRun::database`] start unset (0 and `None`), and
    /// [`PendingRun::kind`] as [`RunKind::Query`].
    pub fn new(
        run_id: u64,
        tab_key: String,
        connection_id: String,
        connection_name: String,
        lang: Language,
        statements: &[(String, usize)],
    ) -> Self {
        PendingRun {
            run_id,
            tab_key,
            connection_id,
            connection_name,
            lang,
            statements: statements
                .iter()
                .map(|(sql, offset)| PendingStatement {
                    sql: sql.clone(),
                    offset: *offset,
                    at: None,
                    started: None,
                    waited: Duration::ZERO,
                    asked: None,
                    database: None,
                    recorded: false,
                    entry_key: None,
                    origin: None,
                })
                .collect(),
            current: None,
            rows_seen: 0,
            rows_complete: false,
            wrote: None,
            tx_told: false,
            cancel_requested: false,
            buffer_version: 0,
            database: None,
            kind: RunKind::Query,
        }
    }

    /// The history entry of statement `index`, unless it was already
    /// recorded; marks it recorded.
    pub fn record(&mut self, index: usize, o: Outcome) -> Option<NewEntry> {
        let st = self.statements.get_mut(index)?;
        if std::mem::replace(&mut st.recorded, true) {
            return None;
        }
        Some(NewEntry {
            at: st.at.unwrap_or_else(Timestamp::now),
            connection_id: self.connection_id.clone(),
            connection_name: self.connection_name.clone(),
            sql: st.sql.clone(),
            kind: o.kind,
            status: o.status,
            rows: o.rows,
            partial: o.partial,
            duration_ms: u64::try_from(o.elapsed.as_millis()).unwrap_or(u64::MAX),
            error: o.error,
            tab_key: Some(self.tab_key.clone()),
            stmt_offset: Some(st.offset),
            error_pos: None,
            database: st.database.clone().or_else(|| self.database.clone()),
            source: RunSource::User,
        })
    }

    /// Takes the key of statement `index`'s entry recorded at its first
    /// page, if it still awaits its final outcome.
    pub fn take_entry_key(&mut self, index: usize) -> Option<u64> {
        self.statements.get_mut(index)?.entry_key.take()
    }

    /// Time since statement `index` started (zero if it has not), without
    /// what it waited for answers.
    pub fn elapsed(&self, index: usize) -> Duration {
        self.statements.get(index).map_or(Duration::ZERO, |s| {
            s.started
                .map_or(Duration::ZERO, |t| t.elapsed())
                .saturating_sub(s.waiting())
        })
    }

    /// Time since the run's first statement started (zero if it has not),
    /// without what its statements waited for answers.
    pub fn running_time(&self) -> Duration {
        let started = self.statements.first().and_then(|s| s.started);
        let waited = self.statements.iter().map(PendingStatement::waiting);
        started
            .map_or(Duration::ZERO, |t| t.elapsed())
            .saturating_sub(waited.sum())
    }

    /// The current statement asked something, and waits.
    pub fn asks(&mut self) {
        self.goes_on();
        if let Some(s) = self.current.and_then(|i| self.statements.get_mut(i)) {
            s.asked = Some(Instant::now());
        }
    }

    /// The question of the current statement was answered, or is gone.
    pub fn goes_on(&mut self) {
        if let Some(s) = self.current.and_then(|i| self.statements.get_mut(i)) {
            s.waited = s.waiting();
            s.asked = None;
        }
    }

    /// Classification of statement `index`: [`StatementKind::Explain`]
    /// in an EXPLAIN run.
    pub fn kind(&self, index: usize) -> StatementKind {
        if let RunKind::Explain { .. } = self.kind {
            return StatementKind::Explain;
        }
        self.statements
            .get(index)
            .map_or(StatementKind::Other, |s| classify(&s.sql, self.lang))
    }

    /// The session said which transaction the statement that started last
    /// leaves. Only the last of the run says something of the rest of it.
    pub fn tells_tx(&mut self) {
        self.tx_told = self.current.is_some_and(|i| i + 1 == self.statements.len());
    }

    /// Whether the statement that started last has not said how it ended.
    fn in_flight(&self) -> bool {
        let st = self.current.and_then(|i| self.statements.get(i));
        st.is_some_and(|st| !st.recorded || st.entry_key.is_some())
    }

    /// Entry for the statement in flight when its session was lost (or
    /// its worker died): it failed with `error`, unless it never started
    /// or was recorded.
    pub fn lost(&mut self, error: &str) -> Option<NewEntry> {
        let i = self.current?;
        self.statements.get(i)?.started?;
        let o = Outcome {
            kind: self.kind(i),
            status: RunStatus::Error,
            rows: None,
            partial: false,
            elapsed: self.elapsed(i),
            error: Some(error.to_string()),
        };
        self.record(i, o)
    }

    /// Entry for the statement in flight when its session is closed: it is
    /// recorded as cancelled unless it never started or was recorded.
    pub fn interrupted(&mut self) -> Option<NewEntry> {
        let i = self.current?;
        self.statements.get(i)?.started?;
        let o = Outcome {
            kind: self.kind(i),
            status: RunStatus::Cancelled,
            rows: None,
            partial: false,
            elapsed: self.elapsed(i),
            error: None,
        };
        self.record(i, o)
    }
}

/// Generates a tab key from the current time and a process-wide counter
/// (the scheme of `new_connection_id`, prefixed with `t`).
pub fn new_tab_key() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("t{millis:x}-{n:x}")
}

/// A snippet being filled in on a tab, with what its expansion replaced.
#[derive(Debug)]
pub struct ActiveSnippet {
    /// The session.
    pub session: SnippetSession,
    /// The chars before and after the cursor the expansion replaced: with
    /// the vim keymap, part of the edit `.` repeats once the snippet is
    /// filled in (see
    /// [`Vim::record_edit`](crate::editor::vim::Vim::record_edit)).
    pub replaced: (usize, usize),
}

/// An operation a tab's running script waits to be told about: whether it
/// may run ([`SessionEvent::ConfirmOp`](crate::db::worker::SessionEvent::ConfirmOp)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabQuestion {
    /// The run that asks.
    pub run_id: u64,
    /// Which question it is: the answer names it, so that a late one never
    /// counts for the question after it.
    pub question: u64,
    /// The operation, e.g. `db.c.drop`.
    pub op: String,
    /// What the operation does.
    pub class: OpClass,
    /// The call as it will be sent.
    pub detail: String,
    /// Its collection is capped
    /// ([`OpQuestion::capped`](crate::db::types::OpQuestion::capped)).
    pub capped: bool,
    /// It runs outside the transaction
    /// ([`OpQuestion::leaves_tx`](crate::db::types::OpQuestion::leaves_tx)).
    pub leaves_tx: bool,
    /// It saves what the transaction holds
    /// ([`OpQuestion::saves_earlier`](crate::db::types::OpQuestion::saves_earlier)).
    pub saves_earlier: bool,
}

/// An editor tab.
#[derive(Debug)]
pub struct EditorTab {
    /// Stable id within this process.
    pub id: u64,
    /// Stable key across sessions, recorded with the tab's history entries.
    pub key: String,
    /// `console-N` or the file name.
    pub title: String,
    /// Workspace file backing the tab, if any.
    pub path: Option<PathBuf>,
    /// Whether the file used CRLF line endings (restored on save).
    pub crlf: bool,
    /// Text being edited.
    pub buffer: Buffer,
    /// Buffer version of the last draft sent to the persistence task
    /// (`None`: the next autosave writes a draft if the tab is dirty).
    pub draft_version: Option<u64>,
    /// Whether a draft of this tab may exist on disk (one was sent or
    /// recovered and not removed since). Kept apart from `draft_version`,
    /// which a write failure resets, so saving or closing the tab still
    /// deletes a draft written earlier.
    pub draft_on_disk: bool,
    /// Scroll position of the editor view.
    pub view: EditorViewState,
    /// The buffer's tokens, shared by the highlighting, the statement
    /// under the cursor and the completion; see [`EditorTab::sync_tokens`].
    pub tokens: TokenCache,
    /// The statement starts the MongoDB completion last found in the
    /// buffer, reused across edits (see [`StatementStarts`]).
    pub mongo_starts: StatementStarts,
    /// The find/replace bar, while open.
    pub find: Option<FindState>,
    /// The completion list, while open.
    pub completion: Option<CompletionState>,
    /// When the completion list opens by itself: a name char or `.` was
    /// typed and no other key came since (see `[completion]
    /// auto_open_delay_ms`).
    pub completion_due: Option<Instant>,
    /// The list's auto-open waits for metadata: it found nothing yet while
    /// a schema loads, at this buffer version and cursor (chars). The list
    /// opens when the metadata arrives, if the buffer and cursor are still
    /// there; any key, or closing the list, drops it.
    pub completion_await: Option<(u64, usize)>,
    /// The snippet being filled in. One per tab: its session is always
    /// ended ([`SnippetSession::end`]) before it is replaced or dropped.
    pub snippet: Option<ActiveSnippet>,
    /// The tab's vim state (its mode), used with the vim keymap.
    pub vim: Vim,
    /// Indentation and save-time rules of the tab (from `.editorconfig`).
    pub settings: EditorSettings,
    /// Saved connection chosen for the tab.
    pub connection_id: Option<String>,
    /// Database of the connection the tab uses (`None`: the connection's
    /// default). Follows the session (`DatabaseChanged`, a MySQL `USE`).
    pub database: Option<String>,
    /// Transaction state of the tab's session, as last reported.
    pub tx: TxState,
    /// Transaction mode of the tab's session, as last reported; without a
    /// session, the mode the next one starts in (the connection's initial
    /// mode, unless [`EditorTab::chosen_mode`] says otherwise).
    pub tx_mode: TxMode,
    /// The mode the user chose (palette) for the next session on this
    /// connection id, before one exists. Ignored on another connection.
    pub chosen_mode: Option<(String, TxMode)>,
    /// Whether sessions on the tab's connection have the manual mode, as the
    /// last one said once connected
    /// ([`SessionEvent::Connected`](crate::db::worker::SessionEvent::Connected)):
    ///
    /// - `Some(true)`: it has. Every SQL session says so.
    /// - `Some(false)`: it has not, as on a standalone MongoDB server. Kept
    ///   when the session is lost: the next one will not have it either.
    /// - `None`: nobody knows, which is never a no. With a session, the
    ///   server did not say, or it is still connecting; without one
    ///   (`session` is `None`), none connected yet.
    pub manual_tx: Option<bool>,
    /// How long the server keeps a transaction of the tab's session open, when
    /// it ends one by itself and said so.
    pub tx_limit: Option<Duration>,
    /// The user asked a MongoDB session for the manual mode before it was
    /// known whether the server has it: the answer is still to be said.
    pub manual_asked: bool,
    /// The question on screen took from the status bar that the server has
    /// no transactions, when it had been given so many messages: said again
    /// once it is answered, unless another one came.
    pub no_tx_unsaid: Option<u64>,
    /// The statements of the last run sent, when the user confirmed them
    /// (as destructive on a production connection, or as writes an EXPLAIN
    /// ANALYZE runs): the run redone after a password prompt does not ask
    /// again for exactly these.
    pub confirmed_run: Option<Vec<String>>,
    /// The parameter values of the last run sent, so a run sent again
    /// (after a password) does not ask for them again (for the same
    /// statements).
    pub run_params: Option<crate::sql::params::BoundParams>,
    /// The part of the statement (text and byte offset) the last run sent
    /// ran, when one was chosen in the
    /// [`Modal::RunPart`](crate::ui::modal::Modal::RunPart): a run that
    /// waited for a password runs it again.
    pub run_part: Option<(String, usize)>,
    /// The database the session reported it is in (`Connected`,
    /// `DatabaseChanged`), which `database` may leave unnamed (`None`).
    pub session_database: Option<String>,
    /// The databases of the `UseDatabase` sent and not answered yet, in order:
    /// the tab takes each one when the session confirms it (`TxDone`). The last
    /// one is where the user wants to be ([`EditorTab::use_pending`]).
    pub uses_pending: VecDeque<String>,
    /// A DDL statement ran inside the open manual transaction: the
    /// completion metadata is refreshed once it commits (a rollback
    /// clears the mark).
    pub ddl_pending: bool,
    /// The run (current or superseded) whose pending result the session is
    /// reading to its end without cancelling it (`Draining`), until that
    /// statement ends, a later run starts or a transaction command answers
    /// (a run only sent waits behind the drain).
    pub draining: Option<u64>,
    /// The tab's worker, spawned on first execution.
    pub session: Option<SessionHandle>,
    /// Whether the session is still connecting (spawned, neither
    /// `Connected` nor `ConnectFailed` yet).
    pub connecting: bool,
    /// Whether the tab's last session was lost, or could not connect, and
    /// none connected since: completion samples no documents for the tab.
    pub session_down: bool,
    /// While connecting: the SSH host (the connection's `ssh.host`) whose
    /// tunnel is being set up (plan decision 8); `None` once the database
    /// itself is being connected to, or without a tunnel.
    pub connecting_via: Option<String>,
    /// While connecting: the SSH hop being logged in to (the last
    /// [`ConnectStage::Ssh`](crate::ssh::ConnectStage::Ssh) reported).
    pub connecting_hop: Option<crate::ssh::HopLabel>,
    /// Result tabs of the last (or current) run.
    pub results: ResultTabs,
    /// Id of the run whose events update `results`.
    pub running: Option<u64>,
    /// Id of the last run sent (0: none yet), kept once it ends: a run with
    /// a lower one was replaced, or had ended.
    pub last_run: u64,
    /// History bookkeeping of the current run.
    pub pending: Option<PendingRun>,
    /// Superseded runs whose final events may still arrive (kept for the
    /// history only; their rows never reach `results`).
    pub stale: Vec<PendingRun>,
    /// Whether a `FetchMore` was sent and its rows have not arrived yet.
    pub fetching: bool,
    /// What the current run waits for a yes or a no about. Gone once it is
    /// answered, the run ends, is stopped or replaced, or the session ends.
    pub question: Option<TabQuestion>,
    /// The statements of the last run sent from the editor, marked in the
    /// gutter with how each went ([`EditorTab::gutter_marks`]).
    pub run_marks: Option<RunMarks>,
}

/// The statements of one run, by the line each starts on, and how each
/// went. They show only while the buffer is as it was when the run was
/// sent: any change to its text hides them all.
#[derive(Debug)]
pub struct RunMarks {
    /// The run they belong to: only its events change them.
    pub run_id: u64,
    /// The [`Buffer::version`] the run was sent from.
    version: u64,
    /// One per statement of the run, in order: the line it starts on and
    /// how it went (`None` until it starts).
    statements: Vec<(usize, Option<RunMark>)>,
}

/// Superseded runs kept per tab while waiting for their final events.
const MAX_STALE: usize = 8;

impl EditorTab {
    fn new(
        id: u64,
        title: String,
        path: Option<PathBuf>,
        text: &str,
        crlf: bool,
        settings: EditorSettings,
    ) -> Self {
        let mut tab = EditorTab::build(id, title, path, text, crlf);
        tab.set_settings(settings);
        tab
    }

    /// The database chosen last, while the session has yet to answer.
    pub fn use_pending(&self) -> Option<&String> {
        self.uses_pending.back()
    }

    /// Makes `settings` the tab's and applies the indentation ones to its buffer.
    pub fn set_settings(&mut self, settings: EditorSettings) {
        self.buffer.set_indent_tabs(settings.indent_tabs);
        self.buffer.set_indent_size(settings.indent_size);
        self.buffer.set_tab_width(settings.tab_width);
        self.settings = settings;
    }

    fn build(id: u64, title: String, path: Option<PathBuf>, text: &str, crlf: bool) -> Self {
        EditorTab {
            id,
            key: new_tab_key(),
            title,
            path,
            crlf,
            buffer: Buffer::from_text(text),
            draft_version: None,
            draft_on_disk: false,
            view: EditorViewState::default(),
            tokens: TokenCache::new(),
            mongo_starts: StatementStarts::default(),
            find: None,
            completion: None,
            completion_due: None,
            completion_await: None,
            snippet: None,
            vim: Vim::default(),
            settings: EditorSettings::default(),
            connection_id: None,
            database: None,
            tx: TxState::Idle,
            tx_mode: TxMode::Auto,
            chosen_mode: None,
            manual_tx: None,
            tx_limit: None,
            manual_asked: false,
            no_tx_unsaid: None,
            confirmed_run: None,
            run_params: None,
            run_part: None,
            session_database: None,
            uses_pending: VecDeque::new(),
            ddl_pending: false,
            draining: None,
            session: None,
            connecting: false,
            session_down: false,
            connecting_via: None,
            connecting_hop: None,
            results: ResultTabs::default(),
            running: None,
            last_run: 0,
            pending: None,
            stale: Vec::new(),
            fetching: false,
            question: None,
            run_marks: None,
        }
    }

    /// Replaces the buffer with `text`, a file's contents as read from
    /// disk: a fresh buffer (no undo history, not dirty, cursor at the
    /// start) under the tab's settings, as if the tab had been opened with
    /// it. Fills a tab restored before its file was read (see
    /// [`App::finish_startup`](crate::app::App::finish_startup)).
    pub fn load_text(&mut self, text: &str, crlf: bool) {
        self.buffer = Buffer::from_text(text);
        self.crlf = crlf;
        self.set_settings(self.settings.clone());
    }

    /// Brings [`EditorTab::tokens`] up to date with the buffer, lexed
    /// under `lang` (the connection's): cheap when little changed. Call
    /// it before drawing the editor and before reading the tokens.
    pub fn sync_tokens(&mut self, lang: Language) {
        self.tokens.sync(&self.buffer, lang);
    }

    /// The text F5 runs (before it is split into statements): the visual
    /// selection while vim is in a visual mode (in a block, the text `y`
    /// would copy), else the editor's selection. `None` runs the statement
    /// under the cursor.
    pub fn run_text(&self) -> Option<String> {
        self.run_selection().map(|(text, _)| text)
    }

    /// [`EditorTab::run_text`] with the byte offset in the buffer where it
    /// starts. A vim block selection is not contiguous in the buffer: its
    /// offset is the block's top-left corner, right for its first line
    /// only.
    pub fn run_selection(&self) -> Option<(String, usize)> {
        let buf = &self.buffer;
        if let Some(span) = self.vim.visual_span(buf) {
            let start = match span {
                VisualSpan::Chars { start, .. } => start,
                VisualSpan::Lines { first, .. } => Pos {
                    line: first,
                    col: 0,
                },
                VisualSpan::Block { first, left, .. } => Pos {
                    line: first,
                    col: left,
                },
            };
            let text = self.vim.selected_text(buf)?;
            return Some((text, buf.byte_offset(start)));
        }
        let (start, _) = buf.selection()?;
        Some((buf.selected_text()?, buf.byte_offset(start)))
    }

    /// The lines the selection touches, as a range (end exclusive): the
    /// vim visual selection while in a visual mode, else the editor's. A
    /// selection that ends at column 0 of a later line does not touch that
    /// line. `None` without a selection.
    pub fn selected_lines(&self) -> Option<Range<usize>> {
        let buf = &self.buffer;
        if let Some(span) = self.vim.visual_span(buf) {
            let (first, last) = match span {
                VisualSpan::Chars { start, end } => (start.line, end.line),
                VisualSpan::Lines { first, last } | VisualSpan::Block { first, last, .. } => {
                    (first, last)
                }
            };
            return Some(first..last + 1);
        }
        let (start, end) = buf.selection()?;
        let last = if end.col == 0 && end.line > start.line {
            end.line - 1
        } else {
            end.line
        };
        Some(start.line..last + 1)
    }

    /// Whether the current statement's result has a full page loaded and the
    /// worker is waiting for a `FetchMore` (no statement is executing).
    /// Only the last statement of a run ever waits (R16): a statement
    /// followed by others delivers its first page and the worker moves on.
    pub fn page_pending(&self) -> bool {
        let Some(run) = self.pending.as_ref().filter(|_| self.running.is_some()) else {
            return false;
        };
        !self.fetching
            && run.current.is_some_and(|i| i + 1 == run.statements.len())
            && self.results.current().is_some_and(|t| {
                let rs = &t.rs;
                Some(t.index) == run.current
                    && !rs.columns().is_empty()
                    && rs.can_fetch_more()
                    && rs.row_count() > 0
                    && rs.row_count() % PAGE_SIZE == 0
            })
    }

    /// Whether a statement is executing (not just holding a paged result).
    pub fn is_busy(&self) -> bool {
        self.running.is_some() && !self.page_pending()
    }

    /// Whether the tab's running run (see [`EditorTab::is_busy`]) is an
    /// EXPLAIN, with or without ANALYZE: cancelling it leaves an open
    /// transaction as it was.
    pub fn runs_explain(&self) -> bool {
        self.running.is_some_and(|id| {
            self.pending
                .as_ref()
                .is_some_and(|p| p.run_id == id && matches!(p.kind, RunKind::Explain { .. }))
        })
    }

    /// Moves the current run to the superseded list, keeping it bounded.
    /// A run evicted from the list will never be heard of again: its
    /// statement in flight is returned as a cancelled history entry (see
    /// [`PendingRun::interrupted`]) for the caller to record. A drain goes
    /// on ([`EditorTab::draining`]): the session keeps reading the result
    /// whatever run comes next.
    #[must_use = "the returned entries must be recorded in the history"]
    pub fn supersede(&mut self) -> Vec<NewEntry> {
        let mut entries = Vec::new();
        if let Some(p) = self.pending.take() {
            self.stale.push(p);
            if self.stale.len() > MAX_STALE {
                let mut evicted = self.stale.remove(0);
                entries.extend(evicted.interrupted());
            }
        }
        self.running = None;
        self.fetching = false;
        self.question = None;
        entries
    }

    /// Takes the tab's question away: it was answered, or its run stops.
    pub fn take_question(&mut self) -> Option<TabQuestion> {
        let asked = self.question.take()?;
        if let Some(run) = self.pending.as_mut() {
            run.goes_on();
        }
        Some(asked)
    }

    /// Whether the session is draining a result of one of the tab's runs
    /// (current or superseded), so that cancelling it aborts the open
    /// transaction and `F9` asks first.
    pub fn is_draining(&self) -> bool {
        self.session.is_some()
            && self.draining.is_some_and(|id| {
                self.running == Some(id) || self.stale.iter().any(|r| r.run_id == id)
            })
    }

    /// Marks the statements of run `run_id`, replacing the last run's:
    /// `spans` are their byte ranges in the buffer's text, as written. Each
    /// is marked on the line of its first char that is not white space.
    pub fn mark_run(&mut self, run_id: u64, spans: &[Range<usize>]) {
        let buf = &self.buffer;
        let statements = spans
            .iter()
            .map(|r| {
                let text = buf.slice_bytes(r.clone());
                let lead = text.len() - text.trim_start().len();
                (buf.pos_at_byte(r.start + lead).line, None)
            })
            .collect();
        self.run_marks = Some(RunMarks {
            run_id,
            version: buf.version(),
            statements,
        });
    }

    /// Sets how statement `index` of run `run_id` went, when the gutter
    /// shows that run.
    pub fn set_run_mark(&mut self, run_id: u64, index: usize, mark: RunMark) {
        if let Some(st) = self
            .run_marks
            .as_mut()
            .filter(|m| m.run_id == run_id)
            .and_then(|m| m.statements.get_mut(index))
        {
            st.1 = Some(mark);
        }
    }

    /// Removes the run marks from the gutter.
    pub fn clear_run_marks(&mut self) {
        self.run_marks = None;
    }

    /// The marks the gutter shows, by line (sorted, one per line: the worst
    /// of the statements starting on it). None once the buffer's text has
    /// changed since the run was sent (typing, deleting, pasting, undo). A
    /// statement still marked as running shows none once its run is over
    /// without saying how it ended (a lost session).
    pub fn gutter_marks(&self) -> Vec<(usize, RunMark)> {
        let Some(marks) = &self.run_marks else {
            return Vec::new();
        };
        if marks.version != self.buffer.version() {
            return Vec::new();
        }
        let mut lines: Vec<(usize, RunMark)> = Vec::new();
        for &(line, mark) in &marks.statements {
            let Some(mark) = mark else { continue };
            if mark == RunMark::Running && self.running != Some(marks.run_id) {
                continue;
            }
            match lines.iter_mut().find(|(l, _)| *l == line) {
                Some((_, m)) => *m = m.worst(mark),
                None => lines.push((line, mark)),
            }
        }
        lines.sort_by_key(|(l, _)| *l);
        lines
    }

    /// The pending run (current or superseded) with this id.
    pub fn run_mut(&mut self, run_id: u64) -> Option<&mut PendingRun> {
        if self.pending.as_ref().is_some_and(|p| p.run_id == run_id) {
            return self.pending.as_mut();
        }
        self.stale.iter_mut().find(|p| p.run_id == run_id)
    }

    /// Forgets the run and transaction state of a session that is gone
    /// (closed, lost or dead); the next run starts a new one.
    pub fn forget_session_state(&mut self) {
        self.session = None;
        self.connecting = false;
        self.session_down = false;
        self.connecting_via = None;
        self.connecting_hop = None;
        self.running = None;
        self.pending = None;
        self.stale.clear();
        self.fetching = false;
        self.question = None;
        self.manual_asked = false;
        self.no_tx_unsaid = None;
        self.draining = None;
        self.tx = TxState::Idle;
        self.session_database = None;
        self.uses_pending.clear();
        self.ddl_pending = false;
        // The next session starts in the connection's initial mode, which
        // the app puts in `tx_mode` (it knows the connection).
        self.chosen_mode = None;
    }

    /// Whether the tab's session has (or may have) a transaction that
    /// closing it would end: open, failed or unknown, or a manual-mode
    /// session with a run going on (the worker reports the transaction its
    /// `BEGIN` opened only once the statement ends; design §4 prefers
    /// asking for nothing to losing work).
    pub fn has_open_tx(&self) -> bool {
        self.session.is_some() && (self.tx != TxState::Idle || self.tx_pending_report())
    }

    /// The transaction state to show: [`TxState::Unknown`] (`TX?`) while a
    /// manual-mode statement may have opened a transaction not reported
    /// yet, else the state last reported.
    pub fn shown_tx(&self) -> TxState {
        if self.session.is_some() && self.tx == TxState::Idle && self.tx_pending_report() {
            TxState::Unknown
        } else {
            self.tx
        }
    }

    /// A manual-mode run is going on (executing, or holding a page). On
    /// MongoDB also one stopped with `F9` until it says how it ended: it
    /// may have written before the page it held. Not one that already said
    /// what it leaves ([`PendingRun::tx_told`]).
    fn tx_pending_report(&self) -> bool {
        let told = self.pending.as_ref().is_some_and(|r| r.tx_told);
        let stopping =
            |r: &PendingRun| r.lang == Language::MongoShell && r.in_flight() && !r.tx_told;
        self.tx_mode == TxMode::Manual
            && (self.running.is_some() && !told || self.stale.iter().any(stopping))
    }

    /// Stops the worker (if any) and forgets the run state. The worker
    /// reports nothing after `Close`, so the statements still in flight are
    /// returned as cancelled history entries for the caller to record.
    #[must_use = "the returned entries must be recorded in the history"]
    pub fn close_session(&mut self) -> Vec<NewEntry> {
        let entries = self
            .pending
            .iter_mut()
            .chain(self.stale.iter_mut())
            .filter_map(PendingRun::interrupted)
            .collect();
        if let Some(s) = self.session.take() {
            s.send(SessionCommand::Close);
        }
        self.forget_session_state();
        // The next session may be on another server.
        self.manual_tx = None;
        entries
    }
}

/// The open editor tabs and which one is active.
#[derive(Debug, Default)]
pub struct Tabs {
    /// Editor defaults, used by consoles and before a file's rules resolve.
    defaults: EditorDefaults,
    tabs: Vec<EditorTab>,
    active: usize,
    next_id: u64,
    next_console: u64,
}

impl Tabs {
    /// Creates an empty tab list (the app opens a console right away).
    pub fn new() -> Self {
        Tabs::default()
    }

    /// Creates an empty tab list whose tabs start with the `[editor]` defaults.
    pub fn with_defaults(defaults: EditorDefaults) -> Self {
        Tabs {
            defaults,
            ..Tabs::default()
        }
    }

    /// The `[editor]` defaults.
    pub fn defaults(&self) -> &EditorDefaults {
        &self.defaults
    }

    fn push(&mut self, title: String, path: Option<PathBuf>, text: &str, crlf: bool) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let settings = EditorSettings::from_defaults(&self.defaults);
        self.tabs
            .push(EditorTab::new(id, title, path, text, crlf, settings));
        self.active = self.tabs.len() - 1;
        id
    }

    /// Opens and activates an empty console titled `console-N`.
    pub fn open_console(&mut self) -> u64 {
        self.next_console += 1;
        let title = format!("console-{}", self.next_console);
        self.push(title, None, "", false)
    }

    /// Opens and activates a console holding `text` (unsaved).
    pub fn open_console_with(&mut self, text: &str) -> u64 {
        let id = self.open_console();
        if let Some(t) = self.active_mut_opt() {
            t.buffer.insert_str(text);
        }
        id
    }

    /// Opens and activates a tab restored from a saved session. It keeps
    /// `key` unless another open tab already uses it (a new key is made
    /// then); a console titled `console-N` moves the console numbering past
    /// `N`. `text` is the console's text or the file's contents.
    pub fn restore(
        &mut self,
        key: String,
        title: String,
        path: Option<PathBuf>,
        text: &str,
        crlf: bool,
    ) -> u64 {
        if path.is_none() {
            if let Some(n) = console_number(&title) {
                self.next_console = self.next_console.max(n);
            }
        }
        let unique = !key.is_empty() && !self.tabs.iter().any(|t| t.key == key);
        let id = self.push(title, path, text, crlf);
        if unique {
            self.active_mut().key = key;
        }
        id
    }

    /// Activates the tab at index `i` (clamped to the last tab).
    pub fn set_active(&mut self, i: usize) {
        self.active = i.min(self.tabs.len().saturating_sub(1));
    }

    /// Opens `path` in a new tab, or activates the tab already showing it.
    pub fn open_file(&mut self, path: PathBuf, file: LoadedFile) -> u64 {
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.path.as_ref() == Some(&path))
        {
            self.active = i;
            return self.tabs[i].id;
        }
        let title = file_title(&path);
        self.push(title, Some(path), &file.text, file.crlf)
    }

    /// Closes tab `id`, stopping its worker. Returns the removed tab and the
    /// history entries of statements it interrupted (see
    /// [`EditorTab::close_session`]).
    pub fn close(&mut self, id: u64) -> Option<(EditorTab, Vec<NewEntry>)> {
        let i = self.tabs.iter().position(|t| t.id == id)?;
        let mut tab = self.tabs.remove(i);
        let entries = tab.close_session();
        if self.active > i || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        Some((tab, entries))
    }

    fn active_mut_opt(&mut self) -> Option<&mut EditorTab> {
        self.tabs.get_mut(self.active)
    }

    /// The active tab.
    ///
    /// # Panics
    /// If no tab is open; the app always keeps at least one.
    pub fn active(&self) -> &EditorTab {
        // Invariant: the app reopens a console whenever the last tab closes.
        &self.tabs[self.active.min(self.tabs.len().saturating_sub(1))]
    }

    /// The active tab, mutably.
    ///
    /// # Panics
    /// If no tab is open; the app always keeps at least one.
    pub fn active_mut(&mut self) -> &mut EditorTab {
        let i = self.active.min(self.tabs.len().saturating_sub(1));
        // Invariant: the app reopens a console whenever the last tab closes.
        &mut self.tabs[i]
    }

    /// Index of the active tab.
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// Activates the next tab (wrapping).
    pub fn next(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + 1) % self.tabs.len();
        }
    }

    /// Activates the previous tab (wrapping).
    pub fn prev(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
        }
    }

    /// The tab whose worker has this session id.
    pub fn by_session(&mut self, id: SessionId) -> Option<&mut EditorTab> {
        self.tabs
            .iter_mut()
            .find(|t| t.session.as_ref().is_some_and(|s| s.id == id))
    }

    /// Tab with this id.
    pub fn get_mut(&mut self, id: u64) -> Option<&mut EditorTab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Tab with this id.
    pub fn get(&self, id: u64) -> Option<&EditorTab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// Turns tabs showing `path` (or a file under it, for a directory) into
    /// unsaved consoles: the path is dropped, the buffer marked dirty and the
    /// tab retitled with the next `console-N`.
    pub fn detach_path(&mut self, path: &Path) {
        for t in &mut self.tabs {
            if t.path.as_deref().is_some_and(|p| p.starts_with(path)) {
                self.next_console += 1;
                t.title = format!("console-{}", self.next_console);
                t.path = None;
                t.buffer.mark_unsaved();
            }
        }
    }

    /// Points tabs showing `from` (or files under it) at `to` after a rename.
    pub fn rename_path(&mut self, from: &Path, to: &Path) {
        for t in &mut self.tabs {
            let Some(p) = t.path.as_deref() else {
                continue;
            };
            if let Ok(rest) = p.strip_prefix(from) {
                let new = if rest.as_os_str().is_empty() {
                    to.to_path_buf()
                } else {
                    to.join(rest)
                };
                t.title = file_title(&new);
                t.path = Some(new);
            }
        }
    }

    /// All tabs, in order.
    pub fn iter(&self) -> impl Iterator<Item = &EditorTab> {
        self.tabs.iter()
    }

    /// All tabs, mutably.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut EditorTab> {
        self.tabs.iter_mut()
    }

    /// Number of open tabs.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Whether no tab is open.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }
}

/// `N` of a `console-N` title.
fn console_number(title: &str) -> Option<u64> {
    title.strip_prefix("console-")?.parse().ok()
}

/// Tab title for a file: its name.
pub fn file_title(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(text: &str) -> LoadedFile {
        LoadedFile {
            text: text.into(),
            crlf: false,
        }
    }

    #[test]
    fn consoles_are_numbered_and_files_reuse_their_tab() {
        let mut t = Tabs::new();
        t.open_console();
        t.open_console();
        assert_eq!(t.active().title, "console-2");
        let a = t.open_file("/w/a.sql".into(), loaded("x"));
        assert_eq!(t.active().title, "a.sql");
        t.prev();
        assert_eq!(t.active().title, "console-2");
        assert_eq!(t.open_file("/w/a.sql".into(), loaded("other")), a);
        assert_eq!(t.len(), 3);
        assert_eq!(t.active().buffer.text(), "x");
        t.next();
        assert_eq!(t.active().title, "console-1");
    }

    #[test]
    fn close_keeps_a_sensible_active_tab() {
        let mut t = Tabs::new();
        let a = t.open_console();
        let b = t.open_console();
        let c = t.open_console();
        assert!(t.close(c).is_some());
        assert_eq!(t.active().id, b);
        t.prev();
        assert_eq!(t.active().id, a);
        t.close(b);
        assert_eq!(t.active().id, a);
        assert!(t.close(99).is_none());
        t.close(a);
        assert!(t.is_empty());
    }

    #[test]
    fn detach_and_rename_paths() {
        let mut t = Tabs::new();
        t.open_file("/w/d/a.sql".into(), loaded("x"));
        t.open_file("/w/b.sql".into(), loaded("y"));
        t.rename_path(Path::new("/w/d"), Path::new("/w/e"));
        assert_eq!(
            t.iter().next().unwrap().path.as_deref(),
            Some(Path::new("/w/e/a.sql"))
        );
        t.detach_path(Path::new("/w/e"));
        let first = t.iter().next().unwrap();
        assert!(first.path.is_none() && first.buffer.is_dirty());
        assert!(first.title.starts_with("console-") && first.title != "a.sql");
        let second = t.iter().nth(1).unwrap();
        assert!(second.path.is_some() && !second.buffer.is_dirty());
    }

    fn started_run(id: u64, sqls: &[&str]) -> PendingRun {
        let sqls: Vec<(String, usize)> = sqls.iter().map(|s| (s.to_string(), 0)).collect();
        let mut r = PendingRun::new(
            id,
            "t1".into(),
            "c".into(),
            "conn".into(),
            Language::Sql(crate::sql::Dialect::Sqlite),
            &sqls,
        );
        r.current = Some(0);
        r.statements[0].at = Some(Timestamp::now());
        r.statements[0].started = Some(Instant::now());
        r
    }

    #[test]
    fn statements_are_recorded_once() {
        let mut r = started_run(1, &["select 1"]);
        let o = Outcome {
            kind: StatementKind::Select,
            status: RunStatus::Ok,
            rows: Some(500),
            partial: true,
            elapsed: Duration::from_millis(3),
            error: None,
        };
        let e = r.record(0, o.clone()).unwrap();
        assert!(e.partial && e.rows == Some(500) && e.connection_name == "conn");
        assert!(r.record(0, o).is_none());
        assert!(r.interrupted().is_none());
    }

    #[test]
    fn closing_records_statements_in_flight_as_cancelled() {
        let mut t = Tabs::new();
        let id = t.open_console();
        let tab = t.active_mut();
        tab.pending = Some(started_run(1, &["delete from t", "select 2"]));
        tab.running = Some(1);
        assert!(tab.supersede().is_empty());
        tab.pending = Some(PendingRun::new(
            2,
            "t1".into(),
            "c".into(),
            "conn".into(),
            Language::Sql(crate::sql::Dialect::Sqlite),
            &[("select 3".into(), 0)],
        ));
        tab.running = Some(2);
        let (_, entries) = t.close(id).unwrap();
        // Run 2 never started; run 1 was interrupted on its first statement.
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].status, RunStatus::Cancelled);
        assert_eq!(entries[0].kind, StatementKind::Delete);
        assert_eq!(entries[0].sql, "delete from t");
    }

    #[test]
    fn superseded_runs_stay_reachable_but_bounded() {
        let mut t = Tabs::new();
        t.open_console();
        let tab = t.active_mut();
        for id in 0..20 {
            tab.pending = Some(PendingRun::new(
                id,
                "t1".into(),
                "c".into(),
                "c".into(),
                Language::Sql(crate::sql::Dialect::Sqlite),
                &[("select 1".into(), 0)],
            ));
            tab.running = Some(id);
            // Never started: nothing to record when evicted.
            assert!(tab.supersede().is_empty());
        }
        assert!(tab.running.is_none() && tab.pending.is_none());
        assert_eq!(tab.stale.len(), MAX_STALE);
        // A drain goes on whatever run comes next.
        tab.draining = Some(19);
        tab.pending = Some(PendingRun::new(
            20,
            "t1".into(),
            "c".into(),
            "c".into(),
            Language::Sql(crate::sql::Dialect::Sqlite),
            &[("select 1".into(), 0)],
        ));
        tab.running = Some(20);
        let _ = tab.supersede();
        assert_eq!(tab.draining, Some(19));
        assert!(tab.run_mut(19).is_some());
        assert!(tab.run_mut(0).is_none());
    }

    #[test]
    fn supersede_evicting_records_interrupted() {
        let mut t = Tabs::new();
        t.open_console();
        let tab = t.active_mut();
        for id in 1..=9 {
            tab.pending = Some(started_run(id, &[&format!("select {id}")]));
            tab.running = Some(id);
            let entries = tab.supersede();
            if id <= MAX_STALE as u64 {
                assert!(entries.is_empty(), "run {id}: {entries:?}");
            } else {
                // The oldest superseded run is evicted and recorded.
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].status, RunStatus::Cancelled);
                assert_eq!(entries[0].sql, "select 1");
            }
        }
        assert_eq!(tab.stale.len(), MAX_STALE);
        assert!(tab.run_mut(1).is_none());
    }

    /// A stopped script may hold a transaction until it says how it ended,
    /// on MongoDB; a statement that did say so holds none, even when its run
    /// had others that never started.
    #[test]
    fn a_stopped_mongo_script_may_hold_a_transaction_until_it_ends() {
        let mut t = Tabs::new();
        t.open_console();
        let tab = t.active_mut();
        tab.tx_mode = TxMode::Manual;
        let mut run = started_run(1, &["db.c.find()", "db.c.find()"]);
        run.statements[0].recorded = true;
        run.statements[0].entry_key = Some(1);
        tab.stale.push(run.clone());
        assert!(!tab.tx_pending_report(), "SQL");
        run.lang = Language::MongoShell;
        tab.stale = vec![run];
        assert!(tab.tx_pending_report());
        tab.stale[0].statements[0].entry_key = None;
        assert!(!tab.tx_pending_report());
    }

    #[test]
    fn page_pending_false_while_non_last_statement() {
        use crate::db::types::{Column, Value};
        use crate::result::ResultSet;
        let mut t = Tabs::new();
        t.open_console();
        let tab = t.active_mut();
        tab.pending = Some(started_run(1, &["select x from n", "select 1"]));
        tab.running = Some(1);
        tab.results.start(0, "select x from n".into());
        let cur = tab.results.current_mut().unwrap();
        cur.rs = ResultSet::new(vec![Column {
            name: "x".into(),
            type_name: String::new(),
        }]);
        cur.rs
            .push_rows((0..500).map(|i| vec![Value::Int(i)]).collect(), false);
        // A full first page, but later statements follow: the worker never
        // waits for `FetchMore` there, so the run is still busy.
        assert!(!tab.page_pending());
        assert!(tab.is_busy());
        // The same page on the last statement is pending.
        let run = tab.pending.as_mut().unwrap();
        run.current = Some(1);
        tab.results.current_mut().unwrap().index = 1;
        assert!(tab.page_pending());
        assert!(!tab.is_busy());
    }

    #[test]
    fn entries_carry_tab_key() {
        let mut r = started_run(1, &["select 1"]);
        r.tab_key = "t9".into();
        let o = Outcome {
            kind: StatementKind::Select,
            status: RunStatus::Ok,
            rows: Some(1),
            partial: false,
            elapsed: Duration::from_millis(1),
            error: None,
        };
        let e = r.record(0, o).unwrap();
        assert_eq!(e.tab_key.as_deref(), Some("t9"));
    }

    #[test]
    fn restore_keeps_keys_and_continues_numbering() {
        let mut t = Tabs::new();
        t.restore("k1".into(), "console-4".into(), None, "x", false);
        t.restore(
            "k2".into(),
            "a.sql".into(),
            Some("/w/a.sql".into()),
            "y",
            false,
        );
        // A file named like a console does not count; a duplicate key is replaced.
        t.restore(
            "k1".into(),
            "console-9".into(),
            Some("/w/c".into()),
            "",
            false,
        );
        let keys: Vec<&str> = t.iter().map(|tab| tab.key.as_str()).collect();
        assert_eq!(&keys[..2], ["k1", "k2"]);
        assert_ne!(keys[2], "k1");
        assert_eq!(t.active_index(), 2);
        t.set_active(9);
        assert_eq!(t.active_index(), 2);
        t.set_active(0);
        assert_eq!(t.active().buffer.text(), "x");
        t.open_console();
        assert_eq!(t.active().title, "console-5");
    }

    #[test]
    fn tab_keys_are_unique_and_prefixed() {
        let mut t = Tabs::new();
        t.open_console();
        t.open_console();
        let keys: Vec<&str> = t.iter().map(|tab| tab.key.as_str()).collect();
        assert!(keys.iter().all(|k| k.starts_with('t')), "{keys:?}");
        assert_ne!(keys[0], keys[1]);
        assert_ne!(new_tab_key(), new_tab_key());
    }
}
