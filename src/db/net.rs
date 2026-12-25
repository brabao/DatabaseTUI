//! What the network drivers (PostgreSQL, MySQL/MariaDB) share: text values
//! into [`Value`], the password filter for messages, connection-loss
//! detection, short side connections and the cancel handle built on them,
//! the connect error classification, the commit/rollback step, and the
//! session of a connection through an SSH tunnel ([`Tunneled`]).

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;

use super::tx::Tracker;
use super::types::{
    ExecSummary, ForeignKey, RowSink, SchemaInfo, ServerVersion, SyncedState, TableColumns,
    TableDetail, TableInfo, TxMode, TxState, Value, WriteCounts,
};
use super::{CancelHandle, ConnectTarget, DbError, Release, ReleaseHandle, Session};
use crate::plan::RawPlan;
use crate::secrets::Secret;
use crate::sql::{tokenize, Dialect, TokenKind};
use crate::ssh::{SshError, TunnelLease};

/// What a column's text holds, decided by the driver from the column type;
/// [`text_value`] converts the text accordingly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextType {
    /// Signed integer.
    Int,
    /// Unsigned integer.
    UInt,
    /// Floating point.
    Float,
    /// Exact decimal.
    Decimal,
    /// Boolean.
    Bool,
    /// Binary data.
    Bytes,
    /// JSON document.
    Json,
    /// UUID.
    Uuid,
    /// Date.
    Date,
    /// Time of day.
    Time,
    /// Timestamp.
    Timestamp,
    /// Character data.
    Text,
    /// Anything else (arrays, geometry, enums, ...).
    Other,
}

/// Converts the server's text for a value of type `kind` (design §6.1).
///
/// Integers become [`Value::Int`], or [`Value::Decimal`] when they do not
/// fit an `i64`; floats [`Value::Float`] (`NaN` and the infinities
/// included); [`TextType::Bytes`] takes PostgreSQL's `\x` hex form and
/// keeps any other text as its raw bytes (MySQL sends binary data as is);
/// dates, times, JSON and UUIDs keep the server's text. Text that does not
/// convert becomes [`Value::Other`] with the original text, never an error.
pub fn text_value(kind: TextType, s: &str) -> Value {
    let other = || Value::Other(s.to_string());
    match kind {
        TextType::Int | TextType::UInt => match s.parse::<i64>() {
            Ok(i) => Value::Int(i),
            Err(_) if is_decimal(s, false) => Value::Decimal(s.to_string()),
            Err(_) => other(),
        },
        TextType::Float => s.parse::<f64>().map_or_else(|_| other(), Value::Float),
        TextType::Decimal if is_decimal(s, true) => Value::Decimal(s.to_string()),
        TextType::Decimal => other(),
        TextType::Bool => match s {
            "t" | "true" | "1" => Value::Bool(true),
            "f" | "false" | "0" => Value::Bool(false),
            _ => other(),
        },
        TextType::Bytes => Value::Bytes(
            s.strip_prefix("\\x")
                .and_then(hex)
                .unwrap_or_else(|| s.as_bytes().to_vec()),
        ),
        TextType::Json => Value::Json(s.to_string()),
        TextType::Uuid => Value::Uuid(s.to_string()),
        TextType::Date => Value::Date(s.to_string()),
        TextType::Time => Value::Time(s.to_string()),
        TextType::Timestamp => Value::Timestamp(s.to_string()),
        TextType::Text => Value::Text(s.to_string()),
        TextType::Other => other(),
    }
}

/// Whether `s` is a plain decimal number: an optional sign and digits,
/// with one `.` among them when `fraction` allows it.
fn is_decimal(s: &str, fraction: bool) -> bool {
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (int, frac) = match digits.split_once('.') {
        Some((i, f)) if fraction => (i, f),
        Some(_) => return false,
        None => (digits, ""),
    };
    let all_digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    !(int.is_empty() && frac.is_empty()) && all_digits(int) && all_digits(frac)
}

/// Decodes hex digits (an even number of them); `None` otherwise.
fn hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let digit = |b: u8| (b as char).to_digit(16);
    s.as_bytes()
        .chunks(2)
        .map(|p| Some((digit(p[0])? * 16 + digit(p[1])?) as u8))
        .collect()
}

/// The upper-cased keywords and identifiers of `sql` in `dialect`, in
/// order (strings, quoted identifiers and comments left out).
pub fn words(sql: &str, dialect: Dialect) -> Vec<String> {
    tokenize(sql, dialect)
        .into_iter()
        .filter(|t| matches!(t.kind, TokenKind::Keyword | TokenKind::Identifier))
        .map(|t| sql[t.start..t.end].to_ascii_uppercase())
        .collect()
}

/// `msg` with every occurrence of the password replaced by `***`, for
/// messages a server may echo the password in.
pub fn redact(msg: &str, secret: Option<&Secret>) -> String {
    match secret.map(Secret::expose) {
        Some(pw) if !pw.is_empty() => msg.replace(pw, "***"),
        _ => msg.to_string(),
    }
}

/// PostgreSQL's SQLSTATE `25P03`: the server ended the session, rolling
/// its transaction back, after `idle_in_transaction_session_timeout`.
pub const IDLE_IN_TRANSACTION_TIMEOUT: &str = "25P03";
/// PostgreSQL's SQLSTATE `57P05` (14+): the server ended the session after
/// `idle_session_timeout`.
pub const IDLE_SESSION_TIMEOUT: &str = "57P05";

/// Whether `e` means the connection is gone.
///
/// I/O, TLS and protocol errors, a closed pool or a crashed worker, and
/// the server errors that end the session: SQLSTATE class `08`
/// (connection exception) and PostgreSQL's `57P01` (terminated by an
/// administrator), `57P02` (crash shutdown), `57P03` (cannot connect
/// now), [`IDLE_IN_TRANSACTION_TIMEOUT`] and [`IDLE_SESSION_TIMEOUT`]. The
/// server sends the last two as it closes the connection, so the next
/// statement reads them before it would see the closed socket.
pub fn is_connection_lost(e: &sqlx::Error) -> bool {
    match e {
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::Protocol(_)
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        sqlx::Error::Database(db) => db.code().is_some_and(|c| {
            c.starts_with("08")
                || matches!(
                    c.as_ref(),
                    "57P01"
                        | "57P02"
                        | "57P03"
                        | IDLE_IN_TRANSACTION_TIMEOUT
                        | IDLE_SESSION_TIMEOUT
                )
        }),
        _ => false,
    }
}

/// A connection a driver can open from a [`ConnectTarget`] for
/// [`on_side_connection`].
pub trait SideConnect: Sized + Send {
    /// Opens a connection to `target`.
    fn open(target: &ConnectTarget) -> impl Future<Output = Result<Self, DbError>> + Send;
}

/// Opens a new connection of type `C` to `target` (same host, user,
/// password and TLS as the session) and runs `f` on it, which takes the
/// connection and closes it. There is no time limit here: the caller
/// bounds it (a cancel request, which the worker waits for up to its
/// `CANCEL_TIMEOUT` before closing the session, so a shorter limit would
/// only turn a slow cancel into a failed one). Connecting fails as `C`
/// reports it; a failure of `f` comes back as [`DbError::Query`], with the
/// password filtered out.
pub async fn on_side_connection<C, F, Fut>(target: &ConnectTarget, f: F) -> Result<(), DbError>
where
    C: SideConnect,
    F: FnOnce(C) -> Fut,
    Fut: Future<Output = Result<(), sqlx::Error>>,
{
    let conn = C::open(target).await?;
    f(conn).await.map_err(|e| DbError::Query {
        message: redact(&e.to_string(), target.password.as_ref()),
        position: None,
    })
}

/// A cancel handle for a session whose statement is cancelled from a side
/// connection of type `C` to `target`. Calling it sets `requested` (so the
/// session can tell its user's cancel from the server's own) and runs
/// `action` on the side connection, which takes it and closes it. The
/// handle puts no time limit on the request: the worker bounds it.
///
/// Making the handle clears `requested`; nothing else in a statement does.
/// The lifecycle of the flag:
/// - the worker makes one handle per statement, right before running it,
///   and only after every request of the previous statement completed
///   (`Cancels::settle`), so no request of an earlier statement can set
///   the flag afterwards, and clearing it here drops only such stale
///   requests;
/// - a request through this handle sets it, possibly before the driver's
///   call is first polled; the driver's statement (`execute`, `explain`)
///   only reads it, so such a request is never lost;
/// - session commands and metadata lookups the worker serves between
///   statements may clear it as well (no handle is live then), so a stale
///   request cannot turn their own interruption into a user's cancel.
///
/// A caller that keeps one handle across statements makes earlier
/// requests count for later statements: make a new one per statement.
pub fn side_cancel<C, A, Fut>(
    target: Arc<ConnectTarget>,
    requested: Arc<AtomicBool>,
    action: A,
) -> CancelHandle
where
    C: SideConnect,
    A: Fn(C) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(), sqlx::Error>> + Send + 'static,
{
    gated_side_cancel(target, requested, Arc::new(SendGate::default()), action)
}

/// [`side_cancel`] (making it clears `requested` likewise) behind `gate`:
/// a request made while the gate is held
/// opens no side connection and sends nothing. It stays recorded in
/// `requested` (set before the gate is looked at), and completes `Ok` once
/// the gate is released, so the worker's cancel deadline still runs while
/// the session holds the gate (a session stuck there is dropped as one
/// stuck in a statement would be). The session reads `requested` after it
/// releases the gate and acts on the request itself.
pub fn gated_side_cancel<C, A, Fut>(
    target: Arc<ConnectTarget>,
    requested: Arc<AtomicBool>,
    gate: Arc<SendGate>,
    action: A,
) -> CancelHandle
where
    C: SideConnect,
    A: Fn(C) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(), sqlx::Error>> + Send + 'static,
{
    // A new statement: a request of an earlier one no longer counts (see
    // `side_cancel`).
    requested.store(false, Ordering::SeqCst);
    let action = Arc::new(action);
    CancelHandle::new(move || {
        // Before the gate is looked at (see `SendGate`).
        requested.store(true, Ordering::SeqCst);
        let target = Arc::clone(&target);
        let action = Arc::clone(&action);
        let gate = Arc::clone(&gate);
        Box::pin(async move {
            if gate.is_held() {
                gate.released().await;
                return Ok(());
            }
            on_side_connection(&target, |c: C| action(c))
                .await
                .map_err(cancel_failed)
        })
    })
}

/// Holds back a session's cancel requests while it runs statements a
/// cancel must not reach (see [`gated_side_cancel`]).
///
/// The handshake, all `SeqCst`: a request stores its `requested` flag,
/// then reads the gate; the session releases the gate, then reads
/// `requested`. So either the request saw the gate released and sends
/// (reaching what the session runs after the release), or the session
/// sees the request and acts on it; never neither.
#[derive(Debug, Default)]
pub struct SendGate {
    held: AtomicBool,
    released: tokio::sync::Notify,
}

impl SendGate {
    /// Holds the gate: requests from now on send nothing.
    pub fn hold(&self) {
        self.held.store(true, Ordering::SeqCst);
    }

    /// Releases the gate and wakes the requests waiting on it.
    pub fn release(&self) {
        self.held.store(false, Ordering::SeqCst);
        self.released.notify_waiters();
    }

    /// Whether the gate is held.
    pub fn is_held(&self) -> bool {
        self.held.load(Ordering::SeqCst)
    }

    /// Completes at the next release (at once when the gate is not held).
    pub async fn released(&self) {
        let notified = self.released.notified();
        tokio::pin!(notified);
        // Registered before the check, so a release right after it wakes us.
        notified.as_mut().enable();
        if self.is_held() {
            notified.await;
        }
    }
}

/// The error code of a server error, in the form a driver lists as
/// authentication failures: MySQL's error number (its SQLSTATE `28000`
/// covers more than bad credentials), otherwise the SQLSTATE.
fn server_code(db: &dyn sqlx::error::DatabaseError) -> Option<String> {
    match db.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>() {
        Some(my) => Some(my.number().to_string()),
        None => db.code().map(|c| c.into_owned()),
    }
}

/// A failed connect or handshake query as [`DbError`], with the password
/// filtered out: [`DbError::AuthFailed`] when the server's error code is
/// one of `auth_codes` (PostgreSQL's SQLSTATEs, MySQL's error numbers as
/// text), [`DbError::Connect`] otherwise.
pub fn connect_error(e: sqlx::Error, secret: Option<&Secret>, auth_codes: &[&str]) -> DbError {
    if let sqlx::Error::Database(db) = &e {
        let message = redact(db.message(), secret);
        return match server_code(db.as_ref()) {
            Some(code) if auth_codes.contains(&code.as_str()) => DbError::AuthFailed(message),
            _ => DbError::Connect(message),
        };
    }
    DbError::Connect(redact(&e.to_string(), secret))
}

/// A session's mapped error of an internal (metadata) query: a
/// [`DbError::Query`] loses its position, since it would point into the
/// internal query, not the editor. Each driver maps `e` first (its
/// `map_err` knows the cancel flag and the engine's codes).
pub fn meta_err(mapped: DbError) -> DbError {
    match mapped {
        DbError::Query { message, .. } => DbError::Query {
            message,
            position: None,
        },
        other => other,
    }
}

/// A session that [`end_tx`] can commit or roll back.
#[async_trait]
pub trait TxControl: Send {
    /// The session's transaction tracker.
    fn tracker(&mut self) -> &mut Tracker;
    /// Runs transaction control `sql` (`COMMIT`, `ROLLBACK`) on the
    /// connection, mapping its errors.
    async fn control(&mut self, sql: &'static str) -> Result<(), DbError>;
}

/// Commits or rolls back (`sql`) unless no transaction is open, and
/// records the outcome in the session's tracker.
pub async fn end_tx<S: TxControl>(session: &mut S, sql: &'static str) -> Result<(), DbError> {
    if session.tracker().state() == TxState::Idle {
        return Ok(());
    }
    let res = session.control(sql).await;
    let lost = matches!(res, Err(DbError::ConnectionLost(_)));
    session.tracker().after(sql, res.is_ok(), lost);
    res
}

/// The savepoint an EXPLAIN runs under inside an open transaction.
pub const EXPLAIN_SAVEPOINT: &str = "SAVEPOINT dbtui_explain";
/// Undoes what ran since [`EXPLAIN_SAVEPOINT`], keeping the savepoint.
pub const EXPLAIN_ROLLBACK_TO: &str = "ROLLBACK TO SAVEPOINT dbtui_explain";
/// Drops [`EXPLAIN_SAVEPOINT`].
pub const EXPLAIN_RELEASE: &str = "RELEASE SAVEPOINT dbtui_explain";

/// How the statements an EXPLAIN ran are undone (design §6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplainUndo {
    /// It ran in a transaction opened for it (`BEGIN`, `START
    /// TRANSACTION`): `ROLLBACK`.
    Transaction,
    /// It ran under [`EXPLAIN_SAVEPOINT`] in the user's transaction: back
    /// to the savepoint, then release it. The transaction stays as it was.
    Savepoint,
    /// [`ExplainUndo::Savepoint`], then `ROLLBACK`: MySQL/MariaDB in manual
    /// mode with no transaction of the user's open, where the savepoint
    /// started one on the server (with a snapshot and metadata locks, as a
    /// metadata lookup there does) that nothing else would end.
    SavepointThenRollback,
}

impl ExplainUndo {
    /// The statements that undo, in order.
    pub fn steps(self) -> &'static [&'static str] {
        match self {
            ExplainUndo::Transaction => &["ROLLBACK"],
            ExplainUndo::Savepoint => &[EXPLAIN_ROLLBACK_TO, EXPLAIN_RELEASE],
            ExplainUndo::SavepointThenRollback => {
                &[EXPLAIN_ROLLBACK_TO, EXPLAIN_RELEASE, "ROLLBACK"]
            }
        }
    }
}

/// A session that runs the internal statements wrapping an EXPLAIN.
#[async_trait]
pub trait ExplainControl: Send {
    /// Runs internal statement `sql` on the session's connection, mapping
    /// its errors as the session does (a cancel the user asked for is
    /// [`DbError::Cancelled`]), without telling the transaction tracker:
    /// the state it tracks is the user's, and the EXPLAIN leaves it as it
    /// was.
    async fn internal(&mut self, sql: &str) -> Result<(), DbError>;
}

/// Undoes an EXPLAIN that ended with `res`, on every exit: runs the
/// statements of `undo` in order, and only then hands `res` back
/// (`Ok(res)`). A step that fails as [`DbError::Cancelled`] (a cancel that
/// reached the server after the EXPLAIN ended) is tried once more; a
/// cancelled [`EXPLAIN_RELEASE`] goes back to [`EXPLAIN_ROLLBACK_TO`]
/// first, since on PostgreSQL the cancel aborted the transaction (the
/// savepoint is still there, and going back to it is the only statement
/// that revives it). When a step fails, the undo stops and its error comes
/// back (`Err`): the caller then reports that error, not `res`, and
/// records that the transaction may still hold the EXPLAIN's work.
///
/// Nothing runs when `res` is [`DbError::ConnectionLost`]: the server
/// undoes the transaction of a client it lost.
pub async fn undo_explain<S: ExplainControl, T>(
    session: &mut S,
    undo: ExplainUndo,
    res: Result<T, DbError>,
) -> Result<Result<T, DbError>, DbError> {
    if matches!(res, Err(DbError::ConnectionLost(_))) {
        return Ok(res);
    }
    let steps = undo.steps();
    let mut retried = vec![false; steps.len()];
    let mut i = 0;
    while let Some(&step) = steps.get(i) {
        match session.internal(step).await {
            Ok(()) => i += 1,
            Err(DbError::Cancelled) if !retried[i] => {
                retried[i] = true;
                if step == EXPLAIN_RELEASE {
                    // Every undo that releases went back to the savepoint
                    // just before.
                    i = steps
                        .iter()
                        .position(|s| *s == EXPLAIN_ROLLBACK_TO)
                        .unwrap_or(i);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(res)
}

/// Whether `sql` holds more than one statement: anything but whitespace
/// and comments after a `;` (strings and comments are no boundary), or a
/// MySQL executable comment, whose body the server runs. An
/// EXPLAIN takes exactly one: a second statement would run outside it, and
/// a `COMMIT` there would end the transaction that undoes it.
pub fn several_statements(sql: &str, dialect: Dialect) -> bool {
    let mut after_semicolon = false;
    for t in tokenize(sql, dialect) {
        match t.kind {
            // MySQL/MariaDB run the body of `/*! ... */` and `/*M! ... */`,
            // which the lexer sees as a comment: it may hide a `;`.
            TokenKind::Comment
                if dialect == Dialect::Mysql
                    && (sql[t.start..t.end].starts_with("/*!")
                        || sql[t.start..t.end].starts_with("/*M!")) =>
            {
                return true;
            }
            TokenKind::Whitespace | TokenKind::Comment => {}
            TokenKind::Semicolon => after_semicolon = true,
            _ if after_semicolon => return true,
            _ => {}
        }
    }
    false
}

/// What [`DbError::Unsupported`] says when [`several_statements`] holds.
pub const SEVERAL_STATEMENTS: &str = "explaining several statements at once";

/// What [`DbError::Unsupported`] says when a read-only session is asked
/// for manual transactions.
pub const READ_ONLY_MANUAL: &str = "manual transactions in a read-only session";

/// What [`DbError::Unsupported`] says when a read-only session is given
/// several statements at once (one could end the read-only transaction the
/// next would rely on).
pub const READ_ONLY_SEVERAL: &str = "several statements at once in a read-only session";

/// What [`DbError::Unsupported`] says when an AI agent session is given
/// several statements at once (see
/// [`ConnectTarget::agent`](super::ConnectTarget::agent)).
pub const AGENT_SEVERAL: &str = "several statements at once in an AI agent session";

/// `e` with its position moved from the statement the driver sent (`sql`
/// after a prefix of `prefix_len` bytes) to the user's `sql`: a position
/// inside the prefix becomes `None`.
pub fn unprefix_position(e: DbError, prefix_len: usize) -> DbError {
    match e {
        DbError::Query { message, position } => DbError::Query {
            message,
            position: position.and_then(|p| p.checked_sub(prefix_len)),
        },
        other => other,
    }
}

/// A failed cancel request (on the side connection) as
/// [`DbError::CancelFailed`]. It keeps the server's or driver's own message
/// rather than the error's English `Display`, since the UI words the rest;
/// an error without one gives its localized text.
pub fn cancel_failed(e: DbError) -> DbError {
    let why = match e {
        DbError::Connect(m)
        | DbError::AuthFailed(m)
        | DbError::ConnectionLost(m)
        | DbError::CancelFailed(m) => m,
        DbError::Query { message, .. } => message,
        // Already worded for the user, `SSH …` prefix included.
        DbError::Ssh(e) => e.localized(),
        other => other.localized(),
    };
    DbError::CancelFailed(why)
}

/// How long a session through a tunnel that lost its connection waits for
/// the tunnel to say why: the connection can see its end a moment before
/// the tunnel notices that its SSH connection is gone.
const LOST_GRACE: Duration = Duration::from_millis(300);

/// A failed connect through the tunnel of `lease`: when the tunnel could
/// not carry the connection (the last hop refused the channel to the
/// database, or the tunnel went down), that [`DbError::Ssh`] instead of the
/// driver's own error (usually a bare end of file), so it reads as an SSH
/// failure (`SSH …`). What the database itself answered stays. The reason
/// is set before the driver sees its connection end, so no wait.
pub fn connect_failed_through(e: DbError, lease: &TunnelLease) -> DbError {
    match (&e, lease.lost_error()) {
        (DbError::Connect(_) | DbError::ConnectionLost(_), Some(ssh)) => {
            DbError::Ssh(Box::new(ssh))
        }
        _ => e,
    }
}

/// `res`, with a [`DbError::ConnectionLost`] saying that the tunnel of
/// `lease` went down and why, when it did.
async fn lost_through<T>(res: Result<T, DbError>, lease: &TunnelLease) -> Result<T, DbError> {
    match res {
        Err(DbError::ConnectionLost(own)) => {
            let message = match lease.lost_reason_within(LOST_GRACE).await {
                Some(reason) => SshError::Lost { message: reason }.localized(),
                None => own,
            };
            Err(DbError::ConnectionLost(message))
        }
        other => other,
    }
}

/// A session through an SSH tunnel: holds the tunnel's lease for as long
/// as it lives, and reports a lost connection with the tunnel's reason
/// when the tunnel went down (`Túnel SSH caiu: …`). Every other call goes
/// to the driver's session unchanged.
///
/// It forwards every [`Session`] method, the provided ones included (the
/// driver's own versions must win): a method added to the trait must be
/// added here too.
pub struct Tunneled {
    inner: Box<dyn Session>,
    lease: TunnelLease,
}

impl Tunneled {
    /// `inner`, connected through the tunnel of `lease`.
    pub fn new(inner: Box<dyn Session>, lease: TunnelLease) -> Tunneled {
        Tunneled { inner, lease }
    }
}

#[async_trait]
impl Session for Tunneled {
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary, DbError> {
        let res = self.inner.execute(sql, sink).await;
        lost_through(res, &self.lease).await
    }
    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan, DbError> {
        let res = self.inner.explain(sql, analyze).await;
        lost_through(res, &self.lease).await
    }
    fn cancel_handle(&self) -> CancelHandle {
        self.inner.cancel_handle()
    }
    fn cancel_retry(&self) -> Option<Duration> {
        self.inner.cancel_retry()
    }
    fn writes_done_before_rows(&self) -> bool {
        self.inner.writes_done_before_rows()
    }
    fn server_version(&self) -> &ServerVersion {
        self.inner.server_version()
    }
    fn has_database_level(&self) -> bool {
        self.inner.has_database_level()
    }
    fn tx_state(&self) -> TxState {
        self.inner.tx_state()
    }
    async fn manual_tx(&mut self) -> Result<bool, DbError> {
        let res = self.inner.manual_tx().await;
        lost_through(res, &self.lease).await
    }
    fn tx_limit(&self) -> Option<Duration> {
        self.inner.tx_limit()
    }
    fn tx_check_at(&self) -> Option<Instant> {
        self.inner.tx_check_at()
    }
    async fn check_tx(&mut self) -> Result<(), DbError> {
        let res = self.inner.check_tx().await;
        lost_through(res, &self.lease).await
    }
    async fn set_tx_mode(&mut self, mode: TxMode) -> Result<(), DbError> {
        let res = self.inner.set_tx_mode(mode).await;
        lost_through(res, &self.lease).await
    }
    async fn commit(&mut self) -> Result<(), DbError> {
        let res = self.inner.commit().await;
        lost_through(res, &self.lease).await
    }
    async fn rollback(&mut self) -> Result<(), DbError> {
        let res = self.inner.rollback().await;
        lost_through(res, &self.lease).await
    }
    async fn use_database(&mut self, db: &str) -> Result<(), DbError> {
        let res = self.inner.use_database(db).await;
        lost_through(res, &self.lease).await
    }
    fn current_database(&self) -> Option<&str> {
        self.inner.current_database()
    }
    fn reset_context(&mut self) {
        self.inner.reset_context()
    }
    fn write_counts(&self) -> WriteCounts {
        self.inner.write_counts()
    }
    fn sync_after(&self) -> bool {
        self.inner.sync_after()
    }
    async fn sync_state(&mut self) -> Result<SyncedState, DbError> {
        let res = self.inner.sync_state().await;
        lost_through(res, &self.lease).await
    }
    fn release_policy(&self, sql: &str) -> Release {
        self.inner.release_policy(sql)
    }
    fn release_handle(&self, sql: &str) -> ReleaseHandle {
        self.inner.release_handle(sql)
    }
    async fn list_databases(&mut self) -> Result<Vec<String>, DbError> {
        let res = self.inner.list_databases().await;
        lost_through(res, &self.lease).await
    }
    async fn list_schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        let res = self.inner.list_schemas().await;
        lost_through(res, &self.lease).await
    }
    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>, DbError> {
        let res = self.inner.list_tables(schema).await;
        lost_through(res, &self.lease).await
    }
    async fn describe_table(&mut self, schema: &str, table: &str) -> Result<TableDetail, DbError> {
        let res = self.inner.describe_table(schema, table).await;
        lost_through(res, &self.lease).await
    }
    async fn foreign_keys(&mut self, schema: &str) -> Result<Vec<ForeignKey>, DbError> {
        let res = self.inner.foreign_keys(schema).await;
        lost_through(res, &self.lease).await
    }
    async fn search_path(&mut self) -> Result<Vec<String>, DbError> {
        let res = self.inner.search_path().await;
        lost_through(res, &self.lease).await
    }
    async fn schema_columns(&mut self, schema: &str) -> Result<Vec<TableColumns>, DbError> {
        let res = self.inner.schema_columns(schema).await;
        lost_through(res, &self.lease).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session that answers the undo's statements as PostgreSQL would:
    /// the calls numbered in `cancel` are cancelled, which aborts the
    /// transaction; an aborted one takes only a `ROLLBACK` (to the
    /// savepoint or of the whole transaction).
    struct FakeUndo {
        cancel: Vec<usize>,
        calls: Vec<&'static str>,
        aborted: bool,
    }

    impl FakeUndo {
        fn new(cancel: &[usize]) -> Self {
            FakeUndo {
                cancel: cancel.to_vec(),
                calls: Vec::new(),
                aborted: false,
            }
        }
    }

    #[async_trait]
    impl ExplainControl for FakeUndo {
        async fn internal(&mut self, sql: &str) -> Result<(), DbError> {
            let step = ExplainUndo::SavepointThenRollback
                .steps()
                .iter()
                .find(|s| **s == sql)
                .copied()
                .unwrap_or("?");
            self.calls.push(step);
            if self.cancel.contains(&(self.calls.len() - 1)) {
                self.aborted = true;
                return Err(DbError::Cancelled);
            }
            if self.aborted && !sql.starts_with("ROLLBACK") {
                return Err(DbError::Query {
                    message: "current transaction is aborted".into(),
                    position: None,
                });
            }
            self.aborted = false;
            Ok(())
        }
    }

    #[test]
    fn undo_survives_a_late_cancel_on_any_step() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let undo = |kind: ExplainUndo, cancel: &[usize]| {
            let mut s = FakeUndo::new(cancel);
            let res = rt.block_on(undo_explain(&mut s, kind, Ok::<_, DbError>(())));
            (res.map(|r| r.is_ok()), s.calls, s.aborted)
        };
        const TO: &str = EXPLAIN_ROLLBACK_TO;
        const REL: &str = EXPLAIN_RELEASE;
        // Nothing cancelled.
        assert_eq!(
            undo(ExplainUndo::Savepoint, &[]),
            (Ok(true), vec![TO, REL], false)
        );
        // The cancel lands on the ROLLBACK TO: tried once more.
        assert_eq!(
            undo(ExplainUndo::Savepoint, &[0]),
            (Ok(true), vec![TO, TO, REL], false)
        );
        // On the RELEASE: the transaction is aborted, and a RELEASE again
        // would be refused; back to the savepoint first.
        assert_eq!(
            undo(ExplainUndo::Savepoint, &[1]),
            (Ok(true), vec![TO, REL, TO, REL], false)
        );
        assert_eq!(
            undo(ExplainUndo::SavepointThenRollback, &[1]),
            (Ok(true), vec![TO, REL, TO, REL, "ROLLBACK"], false)
        );
        assert_eq!(
            undo(ExplainUndo::Transaction, &[0]),
            (Ok(true), vec!["ROLLBACK", "ROLLBACK"], false)
        );
        // A step cancelled twice in a row gives up: the caller reports it.
        let (res, calls, _) = undo(ExplainUndo::Savepoint, &[1, 3]);
        assert!(matches!(res, Err(DbError::Cancelled)), "{res:?}");
        assert_eq!(calls, [TO, REL, TO, REL]);
    }

    #[test]
    fn several_statements_rules() {
        for d in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            assert!(!several_statements("select 1", d));
            assert!(!several_statements("select 1; -- x\n /* y */ ", d));
            assert!(!several_statements("select ';' /* ; */", d));
            assert!(several_statements("select 1; select 2", d));
        }
        // Executable comments run on the server, hiding a `;` from the lexer.
        let hidden = "select 1 /*! ; commit; delete from t; */";
        assert!(several_statements(hidden, Dialect::Mysql));
        assert!(several_statements(
            "select 1 /*M! ; commit */",
            Dialect::Mysql
        ));
        assert!(several_statements("select /*!50000 1 */", Dialect::Mysql));
        assert!(!several_statements(hidden, Dialect::Postgres));
        assert!(!several_statements(
            "select 1 /* ordinary */",
            Dialect::Mysql
        ));
    }

    #[test]
    fn cancel_failed_keeps_the_inner_message() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        let cases = [
            (DbError::Connect("refused".into()), "refused".to_string()),
            (
                DbError::AuthFailed("bad password".into()),
                "bad password".into(),
            ),
            (DbError::ConnectionLost("eof".into()), "eof".into()),
            (
                DbError::Query {
                    message: "permission denied".into(),
                    position: None,
                },
                "permission denied".into(),
            ),
            (
                DbError::Timeout,
                crate::i18n::tr(crate::i18n::Msg::ConnectTimeout).to_string(),
            ),
            // The tunnel's own wording, not wrapped twice.
            (
                DbError::Ssh(Box::new(SshError::Lost {
                    message: "eof".into(),
                })),
                SshError::Lost {
                    message: "eof".into(),
                }
                .localized(),
            ),
        ];
        for (e, why) in cases {
            assert_eq!(cancel_failed(e), DbError::CancelFailed(why));
        }
    }

    #[test]
    fn connect_failures_through_a_dead_tunnel_say_why() {
        let lease = crate::ssh::tunnel::paths_only_lease(std::path::Path::new("/nowhere"), 5432);
        let eof = DbError::Connect("unexpected eof".into());
        assert_eq!(connect_failed_through(eof.clone(), &lease), eof);
        // The last hop refused the channel: the SSH error, as such (the
        // Output shows it with its own `SSH …` prefix).
        let refused = SshError::ForwardRefused {
            db_host: "db".into(),
            db_port: 5432,
            reason: "Connection refused".into(),
        };
        lease.forward_failed_for_tests(refused.clone());
        assert_eq!(
            connect_failed_through(eof.clone(), &lease),
            DbError::Ssh(Box::new(refused))
        );
        lease.kill_for_tests("bastion: closed");
        let lost = DbError::ConnectionLost("eof".into());
        for e in [eof, lost] {
            assert_eq!(
                connect_failed_through(e, &lease),
                DbError::Ssh(Box::new(SshError::Lost {
                    message: "bastion: closed".into()
                }))
            );
        }
        // What the database said stays.
        let auth = DbError::AuthFailed("bad password".into());
        assert_eq!(connect_failed_through(auth.clone(), &lease), auth);
    }

    /// A connect target for `config`, without a database or password, as the app makes one.
    fn target(config: crate::config::connections::ConnectionConfig) -> ConnectTarget {
        ConnectTarget {
            config,
            database: None,
            password: None,
            timeout: Duration::from_secs(5),
            via: None,
            read_only: false,
            agent: false,
            attended: false,
            mongo: crate::config::settings::MongoSettings::default(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_through_a_dead_tunnel_says_so() {
        use crate::config::connections::{
            ConnectionConfig, ConnectionParams, PasswordMode, TlsMode, TxDefault,
        };
        use crate::db::testing::{fake_driver, register_fake, FakeBehaviour, FakeExec};
        use crate::db::types::DriverKind;
        crate::i18n::init(crate::i18n::Locale::PtBr);
        let host = "fake://net-dead-tunnel";
        register_fake(
            DriverKind::Postgres,
            FakeBehaviour::new(host).respond(
                "lost",
                FakeExec::Fail(DbError::ConnectionLost("eof".into())),
            ),
        );
        let target = target(ConnectionConfig {
            id: "t".into(),
            name: "t".into(),
            group: None,
            kind: DriverKind::Postgres,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: host.into(),
                port: 5432,
                user: "u".into(),
                database: None,
                password: PasswordMode::None,
                tls: TlsMode::Prefer,
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        });
        let driver = fake_driver(&target.config).unwrap();
        let lease = crate::ssh::tunnel::paths_only_lease(std::path::Path::new("/nowhere"), 5432);
        let mut s = Tunneled::new(driver.connect(&target).await.unwrap(), lease.clone());
        // The tunnel is fine: the session's own words, after a short wait.
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let started = tokio::time::Instant::now();
        let res = s.execute("lost", tx).await;
        assert_eq!(res, Err(DbError::ConnectionLost("eof".into())));
        assert!(started.elapsed() >= LOST_GRACE);
        // The tunnel went down: its reason.
        lease.kill_for_tests("bastion: closed");
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let res = s.execute("lost", tx).await;
        let want = SshError::Lost {
            message: "bastion: closed".into(),
        }
        .localized();
        assert_eq!(res, Err(DbError::ConnectionLost(want)));
        // Everything else goes through untouched.
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        assert!(s.execute("select 1", tx).await.is_ok());
        assert!(s.has_database_level());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn tunneled_forwards_reset_context() {
        use crate::db::testing::{fake_driver, fake_mongo_config, register_fake_docs, FakeDocs};
        let host = "fake://net-reset";
        register_fake_docs(FakeDocs::new(host));
        let target = target(fake_mongo_config(host));
        let driver = fake_driver(&target.config).unwrap();
        let lease = crate::ssh::tunnel::paths_only_lease(std::path::Path::new("/nowhere"), 27017);
        let mut s = Tunneled::new(driver.connect(&target).await.unwrap(), lease);
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        assert!(s.execute("use outro", tx).await.is_ok());
        while rx.try_recv().is_ok() {}
        assert_eq!(s.current_database(), Some("outro"));
        // Without the forward, the trait's empty default leaves the session on `outro`.
        s.reset_context();
        assert_eq!(
            s.current_database(),
            Some(crate::db::mongo::DEFAULT_DATABASE)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tunneled_session_reports_its_writes() {
        use crate::db::testing::{fake_driver, fake_mongo_config, register_fake_docs, FakeDocs};
        let host = "fake://net-writes";
        register_fake_docs(FakeDocs::new(host));
        let target = target(fake_mongo_config(host));
        let driver = fake_driver(&target.config).unwrap();
        let lease = crate::ssh::tunnel::paths_only_lease(std::path::Path::new("/nowhere"), 27017);
        let mut s = Tunneled::new(driver.connect(&target).await.unwrap(), lease);
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        assert!(s.execute("db.c.insertOne({_id: 1})", tx).await.is_ok());
        // Without the forward: the trait's default, which counts nothing.
        let counts = s.write_counts();
        assert_eq!((counts.done, counts.affected), (1, Some(1)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tunneled_session_says_whether_it_has_manual_mode() {
        use crate::db::testing::{fake_driver, fake_mongo_config, register_fake_docs, FakeDocs};
        let host = "fake://net-manual-tx";
        register_fake_docs(FakeDocs::new(host));
        let target = target(fake_mongo_config(host));
        let driver = fake_driver(&target.config).unwrap();
        let lease = crate::ssh::tunnel::paths_only_lease(std::path::Path::new("/nowhere"), 27017);
        let mut s = Tunneled::new(driver.connect(&target).await.unwrap(), lease);
        // Without the forward: the trait's default, which has it.
        assert_eq!(s.manual_tx().await, Ok(false));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tunneled_session_is_released_by_the_state_of_the_moment() {
        use crate::db::testing::{fake_driver, fake_mongo_config, register_fake_docs, FakeDocs};
        let host = "fake://net-release";
        register_fake_docs(FakeDocs::new(host).replica_set());
        let target = target(fake_mongo_config(host));
        let driver = fake_driver(&target.config).unwrap();
        let lease = crate::ssh::tunnel::paths_only_lease(std::path::Path::new("/nowhere"), 27017);
        let mut s = Tunneled::new(driver.connect(&target).await.unwrap(), lease);
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        let js = "db.c.insertOne({_id: 1})";
        let release = s.release_handle(js);
        assert_eq!(release.now(), Release::CancelThenDrain);
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        assert!(s.execute(js, tx).await.is_ok());
        // Without the forward: still the answer of before the statement.
        assert_eq!(release.now(), Release::DrainOnly);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tunneled_session_checks_its_transaction() {
        use crate::db::testing::{fake_driver, fake_mongo_config, register_fake_docs, FakeDocs};
        let host = "fake://net-check";
        let lifetime = Duration::from_secs(30);
        let docs = FakeDocs::new(host).replica_set().tx_lifetime(lifetime);
        let server = register_fake_docs(docs);
        let mut target = target(fake_mongo_config(host));
        target.attended = true;
        let driver = fake_driver(&target.config).unwrap();
        let lease = crate::ssh::tunnel::paths_only_lease(std::path::Path::new("/nowhere"), 27017);
        let mut s = Tunneled::new(driver.connect(&target).await.unwrap(), lease);
        // Without the forwards: the trait's defaults, which have nothing to check.
        assert_eq!(s.manual_tx().await, Ok(true));
        assert_eq!(s.tx_limit(), Some(lifetime));
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        assert!(s.execute("db.c.insertOne({_id: 1})", tx).await.is_ok());
        assert!(s.tx_check_at().is_some());
        server.expire_tx();
        assert!(matches!(s.check_tx().await, Err(DbError::TxExpired(_))));
    }

    #[test]
    fn text_value_table() {
        use TextType as T;
        let cases = [
            (T::Int, "42", Value::Int(42)),
            (
                T::Int,
                "99999999999999999999",
                Value::Decimal("99999999999999999999".into()),
            ),
            (T::Int, "-7", Value::Int(-7)),
            (
                T::UInt,
                "18446744073709551615",
                Value::Decimal("18446744073709551615".into()),
            ),
            (T::UInt, "5", Value::Int(5)),
            (T::Float, "1.5", Value::Float(1.5)),
            (T::Float, "-Infinity", Value::Float(f64::NEG_INFINITY)),
            (T::Decimal, "12.30", Value::Decimal("12.30".into())),
            (T::Decimal, "-0.5", Value::Decimal("-0.5".into())),
            (T::Decimal, "NaN", Value::Other("NaN".into())),
            (T::Bool, "t", Value::Bool(true)),
            (T::Bool, "f", Value::Bool(false)),
            (T::Bool, "1", Value::Bool(true)),
            (T::Bool, "maybe", Value::Other("maybe".into())),
            (T::Bytes, "\\x00ff", Value::Bytes(vec![0, 255])),
            (T::Bytes, "\\x", Value::Bytes(vec![])),
            // Not hex: the raw bytes (MySQL sends them as they are).
            (T::Bytes, "ab", Value::Bytes(b"ab".to_vec())),
            (T::Json, "{\"a\": 1}", Value::Json("{\"a\": 1}".into())),
            (T::Uuid, "a0ee", Value::Uuid("a0ee".into())),
            (T::Date, "infinity", Value::Date("infinity".into())),
            (T::Time, "10:00:00", Value::Time("10:00:00".into())),
            (
                T::Timestamp,
                "2024-01-02",
                Value::Timestamp("2024-01-02".into()),
            ),
            (T::Text, "ação", Value::Text("ação".into())),
            (T::Other, "{1,2}", Value::Other("{1,2}".into())),
            (T::Int, "abc", Value::Other("abc".into())),
            (T::Int, "", Value::Other("".into())),
            (T::Float, "x", Value::Other("x".into())),
        ];
        for (kind, text, want) in cases {
            assert_eq!(text_value(kind, text), want, "{kind:?} {text:?}");
        }
        match text_value(T::Float, "NaN") {
            Value::Float(f) => assert!(f.is_nan()),
            other => panic!("NaN gave {other:?}"),
        }
    }

    #[test]
    fn words_skip_strings_and_comments() {
        assert_eq!(
            words(
                "delete /* returning */ from t where a = 'returning' returning id",
                Dialect::Postgres
            ),
            ["DELETE", "FROM", "T", "WHERE", "A", "RETURNING", "ID"]
        );
        assert_eq!(words("desc `t`", Dialect::Mysql), ["DESC"]);
    }

    #[test]
    fn redact_removes_secret() {
        let s = Secret::new("p@ss:w/ord ção\"'\\".into());
        let out = redact("bad p@ss:w/ord ção\"'\\ here", Some(&s));
        assert!(!out.contains("p@ss:w/ord ção\"'\\"), "{out}");
        assert_eq!(out, "bad *** here");
        assert_eq!(redact("plain", None), "plain");
        // An empty password redacts nothing.
        assert_eq!(redact("plain", Some(&Secret::new(String::new()))), "plain");
    }

    #[test]
    fn connection_lost_errors() {
        use std::io;
        assert!(is_connection_lost(&sqlx::Error::Io(io::Error::from(
            io::ErrorKind::ConnectionReset
        ))));
        assert!(is_connection_lost(&sqlx::Error::PoolClosed));
        assert!(is_connection_lost(&sqlx::Error::Protocol("eof".into())));
        assert!(!is_connection_lost(&sqlx::Error::RowNotFound));
    }

    /// A server error with a fixed message and SQLSTATE, for the tests.
    #[derive(Debug)]
    struct FakeDbError(&'static str, String);

    impl std::fmt::Display for FakeDbError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.1)
        }
    }

    impl std::error::Error for FakeDbError {}

    impl sqlx::error::DatabaseError for FakeDbError {
        fn message(&self) -> &str {
            &self.1
        }
        fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some(self.0.into())
        }
        fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
            self
        }
        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::Other
        }
    }

    #[test]
    fn connect_error_classifies_auth() {
        let secret = Secret::new("hunter2".into());
        let fake = |code, msg: &str| sqlx::Error::Database(Box::new(FakeDbError(code, msg.into())));
        let pg = ["28P01", "28000"];
        let auth = connect_error(
            fake("28P01", "password hunter2 rejected"),
            Some(&secret),
            &pg,
        );
        assert_eq!(auth, DbError::AuthFailed("password *** rejected".into()));
        let other = connect_error(fake("42601", "syntax hunter2"), Some(&secret), &pg);
        assert_eq!(other, DbError::Connect("syntax ***".into()));
        let io = connect_error(
            sqlx::Error::Io(std::io::Error::other("refused hunter2")),
            Some(&secret),
            &pg,
        );
        assert!(
            matches!(&io, DbError::Connect(m) if !m.contains("hunter2")),
            "{io:?}"
        );
    }

    #[test]
    fn meta_err_drops_the_position() {
        let q = DbError::Query {
            message: "boom".into(),
            position: Some(3),
        };
        assert_eq!(
            meta_err(q),
            DbError::Query {
                message: "boom".into(),
                position: None
            }
        );
        assert_eq!(meta_err(DbError::Cancelled), DbError::Cancelled);
    }
}
