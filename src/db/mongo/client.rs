//! The official MongoDB driver behind [`MongoBackend`] (plan decisions 15–17).
//!
//! Every call goes through the session's one [`Client`], whose pool also carries the cancel
//! (`$currentOp` and `killOp` on another of its connections). Cursors are the driver's: a
//! [`DocStream`] reads one with `advance` and `deserialize_current`, and dropping it closes
//! it on the server. Dropping a driver cursor (or the last [`Client`]) needs no runtime: the
//! driver hands the `killCursors` (or `endSessions`) future to a task it spawned when the
//! cursor opened, through a oneshot channel (`AsyncDropToken` in the driver's `client.rs`),
//! so the engine's thread, outside any runtime, may drop them.
//!
//! Errors: a refused login is [`DbError::AuthFailed`]; at connect anything else is
//! [`DbError::Connect`]; afterwards a lost server (I/O, a cleared pool, no server to select)
//! is [`DbError::ConnectionLost`] and a failed command [`DbError::Query`]. Messages go
//! through [`redact`] with the password.
//!
//! Writes: `tagged` refuses an option the operation does not take and sets the session's
//! comment; one function per driver type (`update_options` and the rest) turns the user's
//! options into the driver's, by hand where the driver's own `Deserialize` would skip one.
//!
//! Transactions: the driver's [`ClientSession`] is behind an async mutex ([`OpenTx`]), which
//! each operation in the transaction holds until it ends; a cursor takes it for each batch.
//! Nothing else waits for it. The driver only takes a transaction for started once its first
//! operation ended: until then `abort_transaction`, and dropping the session, send nothing, and
//! an operation dropped halfway may have started it on the server, which would keep it and its
//! locks for a minute. So each operation marks the transaction while it runs, and leaves it
//! marked when the server did not answer; one found marked is closed with `killSessions` too,
//! and stays there, marked, until that succeeds. The first operation may even reach the server
//! after that, and would start the transaction then: a newer one in the same session makes the
//! server refuse it ([`DriverBackend::outdate`], which says when it cannot). The later
//! operations cannot start one.
//!
//! The check of a transaction ([`MongoBackend::check_tx`]) is a read that somebody stops
//! waiting for, and that must not cost the transaction. Dropping it would: the driver closes
//! the connection it was on, the server then stops the read, and an operation that is stopped
//! ends its transaction. So it runs in a task of its own, which holds the transaction until the
//! server answers; only an abort and the end of the backend stop it.

use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bson::{doc, Bson, Document};
use mongodb::error::{
    Error, ErrorKind, WriteConcernError, WriteFailure, UNKNOWN_TRANSACTION_COMMIT_RESULT,
};
use mongodb::options::{
    Acknowledgment, AggregateOptions, ClientOptions, CountOptions, DeleteOptions, DistinctOptions,
    EstimatedDocumentCountOptions, FindOneAndDeleteOptions, FindOneAndReplaceOptions,
    FindOneAndUpdateOptions, FindOptions, Hint, InsertManyOptions, InsertOneOptions,
    ListDatabasesOptions, ReadConcernLevel, ReadPreference, ReplaceOptions, ReturnDocument,
    RunCursorCommandOptions, SelectionCriteria, UpdateModifications, UpdateOptions, WriteConcern,
};
use mongodb::results::UpdateResult;
use mongodb::{Client, ClientSession, Collection, Cursor, SessionCursor};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard, OnceCell};
use tokio::task::AbortHandle;

use super::backend::{
    CommitError, CursorRequest, DatabaseEntry, DocStream, FindSpec, MongoBackend, TxSupport,
    TxWrites, Verbosity, DEFAULT_TX_LIFETIME, READ_CONCERN_LEVELS,
};
use super::barrier::{pipeline_writes, writing_stage};
use super::tx::interrupted;
use super::writes::{
    keys_of, options_of, Change, Ns, UpdateSpec, WriteError, WriteOp, WriteReply, BULK_OPTIONS,
};
use crate::db::net::redact;
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::secrets::Secret;
use crate::ssh::tunnel::socks::SocksFront;

/// How long connecting waits when the options set no server selection limit.
const DEFAULT_CONNECT_LIMIT: Duration = Duration::from_secs(30);

/// How long past the server selection limit connecting may take (see
/// [`DriverBackend::connect`]).
const TIMEOUT_GRACE: Duration = Duration::from_secs(1);

/// MongoDB's `Unauthorized` error code.
const UNAUTHORIZED: i32 = 13;

/// MongoDB's `AuthenticationFailed` error code.
const AUTHENTICATION_FAILED: i32 = 18;

/// MongoDB's `NamespaceNotFound` error code.
const NAMESPACE_NOT_FOUND: i32 = 26;

/// MongoDB's `NoSuchTransaction` error code: what any operation of a transaction gets, the
/// commit included, once the server ended it.
const NO_SUCH_TRANSACTION: i32 = 251;

/// MongoDB's `TransactionExceededLifetimeLimitSeconds` error code: what the operation that is
/// running gets when the server ends its transaction.
const TRANSACTION_EXCEEDED_LIFETIME: i32 = 290;

/// The server parameter with the seconds a transaction may stay open.
const LIFETIME_PARAMETER: &str = "transactionLifetimeLimitSeconds";

/// The index the read of [`DriverBackend::outdate`] asks for, which no collection has.
const NO_INDEX: &str = "dbtui: no index";

/// How long [`DriverBackend::undo`] waits for the server to take the newer transaction.
const OUTDATE_LIMIT: Duration = Duration::from_secs(1);

/// The open transaction of a backend, shared with the cursors that read in it.
type TxSlot = Arc<Mutex<Option<OpenTx>>>;

/// A transaction (see the module documentation).
struct OpenTx {
    session: ClientSession,
    /// Tells it from the backend's other transactions, for its cursors.
    number: u64,
    /// The first collection it used, once sent; none while it only used a whole database.
    first: Option<Ns>,
    /// An operation succeeded, so the server has started it: no other can start it again.
    /// One the server refused ends it, and no other is sent.
    started: bool,
    /// An operation (or the commit) is running, or ended without the server's answer: when
    /// nobody holds the lock, it is the latter.
    interrupted: bool,
}

impl OpenTx {
    /// The operation [`enter_tx`] let in ended, with `error` if it failed.
    fn leave(&mut self, error: Option<&DbError>) {
        self.started |= error.is_none();
        let answered = |e| matches!(e, &DbError::Query { .. } | &DbError::TxExpired(_));
        self.interrupted = error.is_some_and(|e| !answered(e));
    }
}

/// The open transaction in `slot`, for one more operation, on `ns`: marked as interrupted
/// until [`OpenTx::leave`].
async fn enter_tx<'a>(
    slot: &'a Mutex<Option<OpenTx>>,
    ns: Option<Ns>,
) -> Result<MappedMutexGuard<'a, OpenTx>, DbError> {
    let Ok(mut tx) = MutexGuard::try_map(slot.lock().await, Option::as_mut) else {
        return Err(bad_option("no transaction is open".to_owned()));
    };
    if tx.interrupted {
        return Err(interrupted());
    }
    tx.interrupted = true;
    if tx.first.is_none() {
        tx.first = ns;
    }
    Ok(tx)
}

/// Collection `coll` of `db`.
fn ns_of(db: &str, coll: &str) -> Ns {
    Ns {
        db: db.to_owned(),
        coll: coll.to_owned(),
    }
}

/// Starts a transaction in `session`.
async fn start_tx(session: &mut ClientSession) -> Result<(), Error> {
    // The driver refuses any other read preference in a transaction, the URI's too.
    session
        .start_transaction()
        .selection_criteria(SelectionCriteria::ReadPreference(ReadPreference::Primary))
        .await
}

/// The task of a check, which ends with this.
struct Check(AbortHandle);

impl Check {
    /// Stops it; whether it was still running.
    fn stop(self) -> bool {
        !self.0.is_finished()
    }
}

impl Drop for Check {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The server's code of a cursor's error, shared by the backend and its cursors: 0 for none.
#[derive(Clone, Default)]
struct CursorCode(Arc<AtomicI32>);

impl CursorCode {
    /// Keeps the code of `e`.
    fn of(&self, e: &Error) {
        if let ErrorKind::Command(c) = e.kind.as_ref() {
            self.0.store(c.code, Ordering::Relaxed);
        }
    }
}

/// A connected official driver (see the module documentation).
pub(crate) struct DriverBackend {
    client: Client,
    /// The server version, read once at connect.
    version: String,
    /// The password, filtered out of every message.
    secret: Arc<Option<Secret>>,
    /// The open transaction, if there is one.
    tx: TxSlot,
    /// How many transactions were opened.
    begun: AtomicU64,
    /// The last check of the open transaction.
    check: std::sync::Mutex<Option<Check>>,
    /// The code of the last cursor's error ([`MongoBackend::cursor_error_code`]).
    cursor_code: CursorCode,
    /// What the server's `hello` said of transactions, once asked.
    tx_support: OnceCell<TxSupport>,
    /// The SOCKS5 front the driver reaches the server through over an SSH tunnel. It closes
    /// (with those connections) when the last clone of the backend is dropped, so an engine
    /// or a [`CancelHandle`](crate::db::CancelHandle) holding one never talks through a
    /// closed port. Known cost (plan decision 18): an engine the session's watchdog gave up
    /// keeps its clone, and with it this front and the tunnel's lease, until its script ends
    /// or the app exits.
    _front: Option<SocksFront>,
}

impl DriverBackend {
    /// Connects with `opts` and reads the server version (`buildInfo` on `admin`), within
    /// the options' server selection limit: past it the driver says why no server could be
    /// used, and [`DbError::Timeout`] only comes [`TIMEOUT_GRACE`] later, for a server that
    /// accepted the connection and never answered.
    ///
    /// `front` is the SOCKS5 front `opts` point the driver at, when there is one; the
    /// backend keeps it open for as long as any clone of it lives.
    pub(crate) async fn connect(
        opts: ClientOptions,
        front: Option<SocksFront>,
    ) -> Result<DriverBackend, DbError> {
        let limit = opts
            .server_selection_timeout
            .unwrap_or(DEFAULT_CONNECT_LIMIT)
            + TIMEOUT_GRACE;
        let mut backend = DriverBackend::from_options(opts, front)?;
        let info = tokio::time::timeout(
            limit,
            backend
                .client
                .database("admin")
                .run_command(doc! {"buildInfo": 1}),
        )
        .await
        .map_err(|_| DbError::Timeout)?
        .map_err(|e| connect_error(&e, &backend.secret))?;
        backend.version = info.get_str("version").unwrap_or_default().to_owned();
        Ok(backend)
    }

    /// A backend over `opts` that has run no operation, so its version is empty. The
    /// driver's monitors still start connecting to the hosts of `opts` in the background,
    /// at once.
    #[cfg(test)]
    pub(crate) fn offline(opts: ClientOptions, front: Option<SocksFront>) -> DriverBackend {
        DriverBackend::from_options(opts, front).expect("the driver accepts the options")
    }

    /// A backend over the driver's [`Client`] for `opts`, with no version yet. Creating the
    /// client runs no operation, but starts the driver's monitors, which begin connecting
    /// to the hosts of `opts` in the background at once.
    fn from_options(
        opts: ClientOptions,
        front: Option<SocksFront>,
    ) -> Result<DriverBackend, DbError> {
        let secret = Arc::new(
            opts.credential
                .as_ref()
                .and_then(|c| c.password.clone())
                .map(Secret::new),
        );
        let client = Client::with_options(opts).map_err(|e| connect_error(&e, &secret))?;
        Ok(DriverBackend {
            client,
            version: String::new(),
            secret,
            tx: TxSlot::default(),
            begun: AtomicU64::new(0),
            check: std::sync::Mutex::default(),
            cursor_code: CursorCode::default(),
            tx_support: OnceCell::new(),
            _front: front,
        })
    }

    /// A failed operation as [`DbError`].
    fn err(&self, e: Error) -> DbError {
        op_error(&e, &self.secret)
    }

    /// A failed operation of the transaction as [`DbError`].
    fn tx_err(&self, e: &Error) -> DbError {
        tx_error(e, &self.secret)
    }

    /// The collection `ns`.
    fn collection(&self, ns: &Ns) -> Collection<Document> {
        self.client.database(&ns.db).collection(&ns.coll)
    }

    /// Opens the cursor of an aggregate on `coll`, or on the database without one.
    async fn aggregate(
        &self,
        db: &str,
        coll: Option<&str>,
        pipeline: Vec<Document>,
        options: AggregateOptions,
    ) -> Result<Cursor<Document>, Error> {
        let database = self.client.database(db);
        match coll {
            Some(coll) => {
                database
                    .collection::<Document>(coll)
                    .aggregate(pipeline)
                    .with_options(options)
                    .await
            }
            None => database.aggregate(pipeline).with_options(options).await,
        }
    }

    /// Opens the cursor of `req` in the transaction `session` is in.
    async fn open_in_tx(
        &self,
        req: &CursorRequest,
        comment: &str,
        session: &mut ClientSession,
    ) -> Result<SessionCursor<Document>, DbError> {
        match req {
            CursorRequest::Find { db, coll, spec } => {
                self.client
                    .database(db)
                    .collection::<Document>(coll)
                    .find(spec.filter.clone())
                    .with_options(find_options(spec, comment)?)
                    .session(session)
                    .await
            }
            CursorRequest::Aggregate {
                db,
                coll,
                pipeline,
                batch_size,
                max_time_ms,
                hint,
                options,
            } => {
                let options = cursor_aggregate_options(
                    options,
                    *batch_size,
                    *max_time_ms,
                    hint.as_ref(),
                    comment,
                )?;
                let database = self.client.database(db);
                let pipeline = pipeline.clone();
                match coll {
                    Some(coll) => {
                        database
                            .collection::<Document>(coll)
                            .aggregate(pipeline)
                            .with_options(options)
                            .session(session)
                            .await
                    }
                    None => {
                        database
                            .aggregate(pipeline)
                            .with_options(options)
                            .session(session)
                            .await
                    }
                }
            }
        }
        .map_err(|e| {
            self.cursor_code.of(&e);
            self.tx_err(&e)
        })
    }

    /// Sends a write, in the transaction `session` is in when it is one of its operations
    /// ([`WriteOp::in_tx`]); the others never are.
    async fn send(
        &self,
        op: WriteOp,
        session: Option<&mut ClientSession>,
        comment: &str,
    ) -> Result<WriteReply, WriteError> {
        let in_tx = session.is_some();
        let failed = |e: &Error| write_error(e, in_tx, &self.secret);
        match tagged(op, comment)? {
            WriteOp::InsertOne { ns, doc, options } => {
                let options = insert_one_options(&options)?;
                let coll = self.collection(&ns);
                let insert = coll.insert_one(doc).with_options(options);
                in_session!(insert, session)
                    .await
                    .map(|r| WriteReply::InsertedOne(r.inserted_id))
            }
            WriteOp::InsertMany { ns, docs, options } => {
                let options = insert_many_options(&options)?;
                let ordered = options.ordered.unwrap_or(true);
                let coll = self.collection(&ns);
                let insert = coll.insert_many(&docs).with_options(options);
                let inserted = in_session!(insert, session)
                    .await
                    .map_err(|e| insert_many_error(&e, &docs, ordered, in_tx, &self.secret))?;
                let mut ids: Vec<(usize, Bson)> = inserted.inserted_ids.into_iter().collect();
                ids.sort_unstable_by_key(|(index, _)| *index);
                Ok(WriteReply::InsertedMany(
                    ids.into_iter().map(|(_, id)| id).collect(),
                ))
            }
            WriteOp::Update {
                ns,
                filter,
                update,
                many,
                options,
            } => {
                let options = update_options(&options)?;
                let coll = self.collection(&ns);
                let update = if many {
                    coll.update_many(filter, update)
                } else {
                    coll.update_one(filter, update)
                };
                in_session!(update.with_options(options), session)
                    .await
                    .map(updated)
            }
            WriteOp::Replace {
                ns,
                filter,
                replacement,
                options,
            } => {
                let options = replace_options(&options)?;
                let coll = self.collection(&ns);
                let replace = coll.replace_one(filter, replacement).with_options(options);
                in_session!(replace, session).await.map(updated)
            }
            WriteOp::Delete {
                ns,
                filter,
                many,
                options,
            } => {
                let options = delete_options(&options)?;
                let coll = self.collection(&ns);
                let delete = if many {
                    coll.delete_many(filter)
                } else {
                    coll.delete_one(filter)
                };
                in_session!(delete.with_options(options), session)
                    .await
                    .map(|r| WriteReply::Deleted(r.deleted_count))
            }
            WriteOp::FindAndModify {
                ns,
                filter,
                change,
                options,
            } => {
                let coll = self.collection(&ns);
                match change {
                    Change::Update(update) => {
                        let options = find_one_and_update_options(&options)?;
                        let find = coll
                            .find_one_and_update(filter, update)
                            .with_options(options);
                        in_session!(find, session).await
                    }
                    Change::Replace(replacement) => {
                        let options = find_one_and_replace_options(&options)?;
                        let find = coll
                            .find_one_and_replace(filter, replacement)
                            .with_options(options);
                        in_session!(find, session).await
                    }
                    Change::Delete => {
                        let options = find_one_and_delete_options(&options)?;
                        let find = coll.find_one_and_delete(filter).with_options(options);
                        in_session!(find, session).await
                    }
                }
                .map(WriteReply::Found)
            }
            WriteOp::Aggregate {
                db,
                coll,
                pipeline,
                options,
            } => {
                let options = aggregate_options(&options)?;
                let mut cursor = self
                    .aggregate(&db, coll.as_deref(), pipeline, options)
                    .await
                    .map_err(|e| failed(&e))?;
                while cursor.advance().await.map_err(|e| failed(&e))? {}
                Ok(WriteReply::Ran)
            }
            WriteOp::Drop { ns } => {
                let cmd = doc! {"drop": ns.coll, "comment": comment};
                match dropped(self.client.database(&ns.db).run_command(cmd).await) {
                    Ok(Some(existed)) => Ok(WriteReply::Dropped(existed)),
                    // The collection is gone: a lookup that fails is not an error of the drop.
                    Ok(None) => {
                        let support = self.tx_support().await.ok();
                        Ok(WriteReply::Dropped(existed_in_silence(support)))
                    }
                    Err(e) => Err(e),
                }
            }
            WriteOp::Command { db, cmd } => self
                .client
                .database(&db)
                .run_command(cmd)
                .await
                .map(WriteReply::Command),
        }
        .map_err(|e| failed(&e))
    }

    /// Undoes the transaction in `slot`, which is empty afterwards; failing, or dropped
    /// halfway, it leaves it there, marked. The errors of the abort itself are nobody's: the
    /// server has already undone a transaction that failed, and undoes in time what it is not
    /// asked to commit.
    async fn undo(&self, slot: &mut Option<OpenTx>) -> Result<(), DbError> {
        let Some(tx) = slot.as_mut() else {
            return Ok(());
        };
        let interrupted = std::mem::replace(&mut tx.interrupted, true);
        if interrupted {
            // First: the operation that got no answer may still be running, and the abort
            // would wait for it.
            self.kill_session(tx).await?;
        }
        let _ = tx.session.abort_transaction().await;
        if interrupted && !tx.started {
            // No answer in time: the operation arrived in between and the server runs it, or
            // the server is slow. Whatever runs is ended, and one more try is enough for the
            // former. After two the server is slow, which is no reason to fail: the operation
            // may then still open the transaction, if it arrives later than all this.
            for _ in 0..2 {
                if self.outdate(tx).await {
                    break;
                }
                self.kill_session(tx).await?;
            }
        }
        *slot = None;
        Ok(())
    }

    /// The last check of the transaction.
    fn last_check(&self) -> std::sync::MutexGuard<'_, Option<Check>> {
        self.check.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ends on the server what the session of `tx` runs, and its transaction.
    async fn kill_session(&self, tx: &OpenTx) -> Result<(), DbError> {
        let kill = doc! {"killSessions": [tx.session.id().clone()]};
        let admin = self.client.database("admin");
        let killed = admin.run_command(kill).await;
        killed.map(drop).map_err(|e| self.err(e))
    }

    /// Makes the server refuse the first operation of `tx`, which is over, if it still
    /// arrives: a session takes nothing of a transaction older than its last one. `false` when
    /// it did not end within [`OUTDATE_LIMIT`]: an operation of a session waits for the one
    /// that runs in it. `true` is only that it ended, well or not: another try would end the
    /// same way.
    ///
    /// The newer transaction is a read of the first collection `tx` used, which the user could
    /// already use. It asks for an index that does not exist, so the server takes its
    /// transaction for the last one and then refuses the read, before it reads anything. Without
    /// that, a read of a view may go through its whole pipeline, even with no filter; and a
    /// time limit on the server could end it too early. Two reads are not refused: that of a
    /// collection that does not exist, which finds nothing, and that of a view that begins with
    /// a `$sample` of a small part of its collection, which ignores the index and runs. Only
    /// [`OUTDATE_LIMIT`] and the `killSessions` of [`DriverBackend::undo`] end the latter.
    ///
    /// The first operation still opens `tx`, if it arrives after the rollback, and holds its
    /// locks until the server ends it (in about a minute), when:
    ///
    /// - `tx` only used a whole database: there is no collection to read;
    /// - the user has no permission to read the collection: the read is refused too early;
    /// - the read failed with a network error, and may not have reached the server;
    /// - the read did not end in time, twice.
    ///
    /// It is never committed.
    async fn outdate(&self, tx: &mut OpenTx) -> bool {
        let Some(ns) = &tx.first else {
            return true;
        };
        let coll = self.collection(ns);
        let session = &mut tx.session;
        let newer = async {
            start_tx(session).await?;
            let read = coll.find_one(doc! {}).hint(Hint::Name(NO_INDEX.to_owned()));
            read.session(&mut *session).await
        };
        let in_time = tokio::time::timeout(OUTDATE_LIMIT, newer).await.is_ok();
        let _ = tx.session.abort_transaction().await;
        in_time
    }

    /// The documents of a command that answers with a cursor (`listCollections`,
    /// `listIndexes`); `cmd` holds `comment`, which the `getMore`s carry too.
    async fn cursor_command(
        &self,
        db: &str,
        cmd: Document,
        comment: &str,
    ) -> Result<Vec<Document>, DbError> {
        let mut options = RunCursorCommandOptions::default();
        options.comment = Some(Bson::String(comment.to_owned()));
        let cursor = self
            .client
            .database(db)
            .run_cursor_command(cmd)
            .with_options(options)
            .await
            .map_err(|e| self.err(e))?;
        let mut stream = DriverCursor {
            code: CursorCode::default(),
            cursor,
            secret: self.secret.clone(),
        };
        stream.next_batch(usize::MAX).await
    }
}

/// `$action` in the session `$session`, when there is one.
macro_rules! in_session {
    ($action:expr, $session:expr) => {
        match $session {
            Some(session) => $action.session(session),
            None => $action,
        }
    };
}
use in_session;

/// The transactions of a server that answered `hello` with `reply`.
fn support_of(reply: &Document) -> TxSupport {
    if reply.contains_key("setName") {
        TxSupport::ReplicaSet
    } else if reply.get_str("msg").ok() == Some("isdbgrid") {
        TxSupport::Sharded
    } else {
        TxSupport::None
    }
}

/// Whether the server takes writes in a transaction to the collection `listCollections`
/// describes as `info`.
fn collection_takes_tx_writes(info: &Document) -> TxWrites {
    let options = info.get_document("options").ok();
    if options.and_then(|o| o.get_bool("capped").ok()) == Some(true) {
        TxWrites::Capped
    } else if info.get_str("type").ok() == Some("timeseries") {
        TxWrites::TimeSeries
    } else {
        TxWrites::Taken
    }
}

/// How long a transaction may stay open, from the server's reply to `getParameter`.
fn lifetime_of(reply: &Document) -> Option<Duration> {
    let seconds = match reply.get(LIFETIME_PARAMETER)? {
        Bson::Int32(n) => u64::try_from(*n).ok()?,
        Bson::Int64(n) => u64::try_from(*n).ok()?,
        Bson::Double(n) if *n >= 1.0 => *n as u64,
        _ => return None,
    };
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

/// Whether the server may have committed a transaction whose commit failed with `e`. One that
/// only missed its write concern is committed, though the replica set may still undo it.
fn may_have_committed(e: &Error) -> bool {
    let refused = matches!(e.kind.as_ref(), ErrorKind::Command(_));
    !refused || e.contains_label(UNKNOWN_TRANSACTION_COMMIT_RESULT)
}

/// The text of a driver error: the server's own message for a command or a write, saying so
/// when the write was applied and only its write concern failed; else the kind's.
pub(crate) fn describe(e: &Error) -> String {
    match e.kind.as_ref() {
        ErrorKind::Command(c) if !c.message.is_empty() => c.message.clone(),
        ErrorKind::Write(WriteFailure::WriteError(w)) => w.message.clone(),
        ErrorKind::Write(WriteFailure::WriteConcernError(c)) => concern_failed(c),
        ErrorKind::InsertMany(failed) => {
            let first = failed.write_errors.iter().flatten().next();
            match (first, &failed.write_concern_error) {
                (Some(w), _) => w.message.clone(),
                (None, Some(c)) => concern_failed(c),
                (None, None) => e.kind.to_string(),
            }
        }
        kind => kind.to_string(),
    }
}

/// The text of a write that was applied without meeting its write concern.
fn concern_failed(c: &WriteConcernError) -> String {
    trf(Msg::MongoWriteConcernFailed, &[("error", &c.message)])
}

/// Whether the user has no permission for the operation.
fn is_unauthorized(e: &Error) -> bool {
    matches!(e.kind.as_ref(), ErrorKind::Command(c) if c.code == UNAUTHORIZED)
}

/// Whether the server refused the login.
fn is_auth_failure(e: &Error) -> bool {
    match e.kind.as_ref() {
        ErrorKind::Authentication { .. } => true,
        ErrorKind::Command(c) => c.code == AUTHENTICATION_FAILED,
        _ => false,
    }
}

/// A failed connect as [`DbError`].
fn connect_error(e: &Error, secret: &Option<Secret>) -> DbError {
    let message = redact(&describe(e), secret.as_ref());
    if is_auth_failure(e) {
        DbError::AuthFailed(message)
    } else {
        DbError::Connect(message)
    }
}

/// A failed operation on a connected client as [`DbError`].
fn op_error(e: &Error, secret: &Option<Secret>) -> DbError {
    let message = redact(&describe(e), secret.as_ref());
    match e.kind.as_ref() {
        ErrorKind::Io(_)
        | ErrorKind::ConnectionPoolCleared { .. }
        | ErrorKind::ServerSelection { .. }
        | ErrorKind::DnsResolve { .. }
        | ErrorKind::ProxyConnect { .. }
        | ErrorKind::Shutdown => DbError::ConnectionLost(message),
        _ if is_auth_failure(e) => DbError::AuthFailed(message),
        _ => DbError::Query {
            message,
            position: None,
        },
    }
}

/// A failed operation of a transaction as [`DbError`]: [`DbError::TxExpired`] when the server
/// no longer has the transaction.
fn tx_error(e: &Error, secret: &Option<Secret>) -> DbError {
    let over = matches!(e.kind.as_ref(), ErrorKind::Command(c)
        if [NO_SUCH_TRANSACTION, TRANSACTION_EXCEEDED_LIFETIME].contains(&c.code));
    match op_error(e, secret) {
        DbError::Query { message, .. } if over => DbError::TxExpired(message),
        other => other,
    }
}

/// [`tx_error`] for an operation of a transaction (`in_tx`), else [`op_error`].
fn error_of(e: &Error, in_tx: bool, secret: &Option<Secret>) -> DbError {
    if in_tx {
        tx_error(e, secret)
    } else {
        op_error(e, secret)
    }
}

/// A failed write, of a transaction or not (`in_tx`), as [`WriteError`]: one whose write concern
/// failed was applied.
fn write_error(e: &Error, in_tx: bool, secret: &Option<Secret>) -> WriteError {
    WriteError {
        error: error_of(e, in_tx, secret),
        applied: matches!(
            e.kind.as_ref(),
            ErrorKind::Write(WriteFailure::WriteConcernError(_))
        ),
        refused: matches!(e.kind.as_ref(), ErrorKind::InvalidArgument { .. }),
        inserted: 0,
        counted: false,
        code: match e.kind.as_ref() {
            ErrorKind::Command(c) => Some(c.code),
            ErrorKind::Write(WriteFailure::WriteError(w)) => Some(w.code),
            _ => None,
        },
    }
}

/// A failed `insertMany` of `docs` as [`WriteError`]: an ordered one stops at its
/// first error, an unordered one skips the documents that failed. `in_tx` is as in
/// [`write_error`].
fn insert_many_error(
    e: &Error,
    docs: &[Document],
    ordered: bool,
    in_tx: bool,
    secret: &Option<Secret>,
) -> WriteError {
    let inserted = match e.kind.as_ref() {
        ErrorKind::InsertMany(failed) => match failed.write_errors.as_deref() {
            Some([first, ..]) if ordered => first.index,
            errors => docs.len().saturating_sub(errors.map_or(0, <[_]>::len)),
        },
        _ => 0,
    };
    WriteError {
        applied: inserted > 0,
        // Not after a batch that went.
        refused: false,
        inserted: inserted as u64,
        counted: matches!(e.kind.as_ref(), ErrorKind::InsertMany(_)),
        ..write_error(e, in_tx, secret)
    }
}

/// A `hint` as the driver takes it: an index name or its keys.
fn hint(value: Option<&Bson>) -> Result<Option<Hint>, DbError> {
    match value {
        None => Ok(None),
        Some(Bson::String(name)) => Ok(Some(Hint::Name(name.clone()))),
        Some(Bson::Document(keys)) => Ok(Some(Hint::Keys(keys.clone()))),
        Some(_) => Err(DbError::Query {
            message: trf(Msg::MongoArgDocument, &[("op", &"hint"), ("n", &1)]),
            position: None,
        }),
    }
}

/// The options of the `find` of `spec`.
fn find_options(spec: &FindSpec, comment: &str) -> Result<FindOptions, DbError> {
    let mut options: FindOptions = read_options(&spec.options)?;
    options.projection = spec.projection.clone();
    options.sort = spec.sort.clone();
    options.skip = spec.skip;
    options.limit = spec.limit;
    options.hint = hint(spec.hint.as_ref())?;
    options.max_time = max_time(spec.max_time_ms);
    options.batch_size = spec.batch_size;
    options.comment = Some(Bson::String(comment.to_owned()));
    Ok(options)
}

/// The options of a `countDocuments`.
fn count_options(
    skip: Option<u64>,
    limit: Option<u64>,
    options: &Document,
    comment: &str,
) -> Result<CountOptions, DbError> {
    let mut out: CountOptions = read_options(options)?;
    out.skip = skip;
    out.limit = limit;
    out.max_time = max_time(read_options::<SkippedOptions>(options)?.max_time_ms);
    out.comment = Some(Bson::String(comment.to_owned()));
    Ok(out)
}

/// The options of an `estimatedDocumentCount`.
fn estimated_count_options(
    options: &Document,
    comment: &str,
) -> Result<EstimatedDocumentCountOptions, DbError> {
    let mut options: EstimatedDocumentCountOptions = read_options(options)?;
    options.comment = Some(Bson::String(comment.to_owned()));
    Ok(options)
}

/// The options of a `distinct`.
fn distinct_options(options: &Document, comment: &str) -> Result<DistinctOptions, DbError> {
    let mut options: DistinctOptions = read_options(options)?;
    options.comment = Some(Bson::String(comment.to_owned()));
    Ok(options)
}

/// The options of an `aggregate` that reads: the user's, and what its cursor was told.
fn cursor_aggregate_options(
    options: &Document,
    batch_size: Option<u32>,
    max_time_ms: Option<u64>,
    index: Option<&Bson>,
    comment: &str,
) -> Result<AggregateOptions, DbError> {
    let mut options = aggregate_options(options)?;
    options.batch_size = batch_size;
    options.max_time = max_time(max_time_ms);
    options.hint = hint(index)?;
    options.comment = Some(Bson::String(comment.to_owned()));
    Ok(options)
}

/// Refuses the arguments of a read that the driver would never send, as
/// [`MongoBackend::open_cursor`] does.
pub(crate) fn validate_read(req: &CursorRequest) -> Result<(), DbError> {
    match req {
        CursorRequest::Find { spec, .. } => find_options(spec, "").map(drop),
        CursorRequest::Aggregate {
            hint: index,
            options,
            ..
        } => {
            aggregate_options(options)?;
            hint(index.as_ref()).map(drop)
        }
    }
}

/// Refuses options of a `countDocuments` of a type the driver does not take, before it is sent.
pub(crate) fn validate_count(options: &Document) -> Result<(), DbError> {
    count_options(None, None, options, "").map(drop)
}

/// Refuses options of an `estimatedDocumentCount` of a type the driver does not take, before it
/// is sent.
pub(crate) fn validate_estimated_count(options: &Document) -> Result<(), DbError> {
    estimated_count_options(options, "").map(drop)
}

/// Refuses options of a `distinct` of a type the driver does not take, before it is sent.
pub(crate) fn validate_distinct(options: &Document) -> Result<(), DbError> {
    distinct_options(options, "").map(drop)
}

/// A `maxTimeMS` as the driver takes it.
fn max_time(ms: Option<u64>) -> Option<Duration> {
    ms.map(Duration::from_millis)
}

/// A write refused for its options, before anything is sent.
fn bad_option(message: String) -> DbError {
    DbError::Query {
        message,
        position: None,
    }
}

/// Refuses an option of `op` outside `accepted`, and a key its `writeConcern`, `collation` or
/// `readConcern` does not take: the driver would ignore both in silence. Refuses a `readConcern`
/// of an unknown level too, whose query the server would refuse, but not its `explain`.
pub(crate) fn check_option_names(
    op: &str,
    accepted: &[&str],
    options: &Document,
) -> Result<(), DbError> {
    let unknown = |name: &str, accepted: &[&str]| {
        bad_option(trf(
            Msg::MongoUnknownOption,
            &[("op", &op), ("name", &name), ("list", &accepted.join(", "))],
        ))
    };
    for (name, value) in options {
        if !accepted.contains(&name.as_str()) {
            return Err(unknown(name, accepted));
        }
        let (Some(keys), Bson::Document(inner)) = (keys_of(name), value) else {
            continue;
        };
        if let Some(key) = inner.keys().find(|key| !keys.contains(&key.as_str())) {
            return Err(unknown(&format!("{name}.{key}"), keys));
        }
        // One that is not a string is refused when the driver's type is read from it.
        let level = match (name.as_str(), inner.get("level")) {
            ("readConcern", Some(Bson::String(level))) => level,
            _ => continue,
        };
        if !READ_CONCERN_LEVELS.contains(&level.as_str()) {
            let list = READ_CONCERN_LEVELS.join(", ");
            return Err(bad_option(trf(
                Msg::MongoReadConcernLevel,
                &[("op", &op), ("level", level), ("list", &list)],
            )));
        }
    }
    Ok(())
}

/// [`check_option_names`] with the options of `op`.
fn check_options(op: &WriteOp) -> Result<(), DbError> {
    op.options().map_or(Ok(()), |options| {
        check_option_names(op.name(), options_of(op), options)
    })
}

/// Refuses a write concern of `op` that asks for no answer.
fn check_acknowledged(op: &str, concern: Option<WriteConcern>) -> Result<(), DbError> {
    if concern.is_some_and(|c| c.w == Some(Acknowledgment::Nodes(0))) {
        return Err(bad_option(trf(Msg::MongoUnacknowledged, &[("op", &op)])));
    }
    Ok(())
}

/// Refuses with a [`DbError::Query`] a write that would fail before it is sent: an option
/// that is unknown or of the wrong type, and what the driver checks by itself (an update that
/// is not made of operators, a replacement that is, no documents to insert, a write concern
/// with no answer), or the server only once the transaction open was saved for it (a
/// `linearizable` pipeline that writes).
pub(crate) fn validate(op: &WriteOp) -> Result<(), DbError> {
    let bad = |msg| bad_option(trf(msg, &[("op", &op.name())]));
    let check_update = |update: &UpdateSpec| match update {
        UpdateSpec::Document(d) if d.is_empty() || d.keys().any(|k| !k.starts_with('$')) => {
            Err(bad(Msg::MongoUpdateOperators))
        }
        UpdateSpec::Document(_) | UpdateSpec::Pipeline(_) => Ok(()),
    };
    let check_replacement = |d: &Document| match d.keys().next() {
        Some(first) if first.starts_with('$') => Err(bad(Msg::MongoReplacementOperators)),
        _ => Ok(()),
    };
    check_options(op)?;
    let concern = match op {
        WriteOp::InsertOne { options, .. } => insert_one_options(options)?.write_concern,
        WriteOp::InsertMany { docs, options, .. } => {
            if docs.is_empty() {
                return Err(bad(Msg::MongoNoDocuments));
            }
            insert_many_options(options)?.write_concern
        }
        WriteOp::Update {
            update, options, ..
        } => {
            check_update(update)?;
            update_options(options)?.write_concern
        }
        WriteOp::Replace {
            replacement,
            options,
            ..
        } => {
            check_replacement(replacement)?;
            replace_options(options)?.write_concern
        }
        WriteOp::Delete { options, .. } => delete_options(options)?.write_concern,
        WriteOp::FindAndModify {
            change, options, ..
        } => match change {
            Change::Update(update) => {
                check_update(update)?;
                find_one_and_update_options(options)?.write_concern
            }
            Change::Replace(replacement) => {
                check_replacement(replacement)?;
                find_one_and_replace_options(options)?.write_concern
            }
            Change::Delete => find_one_and_delete_options(options)?.write_concern,
        },
        WriteOp::Aggregate {
            pipeline, options, ..
        } => {
            let options = aggregate_options(options)?;
            let level = options.read_concern.map(|concern| concern.level);
            if let (Some(ReadConcernLevel::Linearizable), Some(stage)) =
                (level, writing_stage(pipeline))
            {
                let message = trf(Msg::MongoReadConcernWrites, &[("stage", &stage)]);
                return Err(bad_option(message));
            }
            options.write_concern
        }
        WriteOp::Drop { .. } | WriteOp::Command { .. } => None,
    };
    check_acknowledged(op.name(), concern)
}

/// The options of `bulkWrite`, which the driver never gets: the engine sends its items one
/// operation at a time.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BulkOptions {
    ordered: Option<bool>,
    write_concern: Option<WriteConcern>,
    #[serde(rename = "bypassDocumentValidation")]
    _bypass: Option<bool>,
    #[serde(rename = "let")]
    _variables: Option<Document>,
}

/// Whether a `bulkWrite` with `options` stops at its first error. Refuses options that are
/// unknown or of the wrong type, as [`validate`] does.
pub(crate) fn bulk_is_ordered(options: &Document) -> Result<bool, DbError> {
    const OP: &str = "bulkWrite";
    check_option_names(OP, BULK_OPTIONS, options)?;
    let options: BulkOptions = read_options(options)?;
    check_acknowledged(OP, options.write_concern)?;
    Ok(options.ordered.unwrap_or(true))
}

/// `op` as it is sent: with `comment` as its comment, in place of the user's if there is one.
/// Refuses an option `op` does not take, which the driver would ignore in silence.
fn tagged(mut op: WriteOp, comment: &str) -> Result<WriteOp, DbError> {
    check_options(&op)?;
    // A `Drop` holds no document: `write` builds the command.
    let tagged = match &mut op {
        WriteOp::Command { cmd, .. } => Some(cmd),
        op => op.options_mut(),
    };
    if let Some(tagged) = tagged {
        tagged.insert("comment", comment);
    }
    Ok(op)
}

/// `options` read as `T`; an option of another type is a [`DbError::Query`] with the
/// message of `bson`.
fn read_options<T: DeserializeOwned>(options: &Document) -> Result<T, DbError> {
    bson::deserialize_from_document(options.clone()).map_err(|e| bad_option(e.to_string()))
}

/// The options the driver's own types skip without a word: `InsertManyOptions` its
/// `writeConcern`, and `FindOneAnd*Options` the ones under a name of the server or the shell.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkippedOptions {
    write_concern: Option<WriteConcern>,
    #[serde(rename = "maxTimeMS")]
    max_time_ms: Option<u64>,
    return_new_document: Option<bool>,
}

impl SkippedOptions {
    /// Which document a `findOneAnd*` returns, given its `returnDocument`:
    /// `returnNewDocument` is another way to say it, so the two may not disagree.
    fn return_document(
        &self,
        named: Option<ReturnDocument>,
    ) -> Result<Option<ReturnDocument>, DbError> {
        match (self.return_new_document, named) {
            (None, named) => Ok(named),
            (Some(true), None | Some(ReturnDocument::After)) => Ok(Some(ReturnDocument::After)),
            (Some(false), None | Some(ReturnDocument::Before)) => Ok(Some(ReturnDocument::Before)),
            (Some(_), Some(_)) => Err(bad_option(tr(Msg::MongoReturnDocumentConflict).to_owned())),
        }
    }
}

/// The options of `insertOne` as the driver takes them.
fn insert_one_options(options: &Document) -> Result<InsertOneOptions, DbError> {
    read_options(options)
}

/// The options of `insertMany` as the driver takes them.
fn insert_many_options(options: &Document) -> Result<InsertManyOptions, DbError> {
    let mut out: InsertManyOptions = read_options(options)?;
    out.write_concern = read_options::<SkippedOptions>(options)?.write_concern;
    Ok(out)
}

/// The options of `updateOne` and `updateMany` as the driver takes them.
fn update_options(options: &Document) -> Result<UpdateOptions, DbError> {
    read_options(options)
}

/// The options of `replaceOne` as the driver takes them.
fn replace_options(options: &Document) -> Result<ReplaceOptions, DbError> {
    read_options(options)
}

/// The options of `deleteOne` and `deleteMany` as the driver takes them.
fn delete_options(options: &Document) -> Result<DeleteOptions, DbError> {
    read_options(options)
}

/// The options of `findOneAndUpdate` as the driver takes them.
fn find_one_and_update_options(options: &Document) -> Result<FindOneAndUpdateOptions, DbError> {
    let mut out: FindOneAndUpdateOptions = read_options(options)?;
    let skipped: SkippedOptions = read_options(options)?;
    out.max_time = max_time(skipped.max_time_ms);
    out.return_document = skipped.return_document(out.return_document)?;
    Ok(out)
}

/// The options of `findOneAndReplace` as the driver takes them.
fn find_one_and_replace_options(options: &Document) -> Result<FindOneAndReplaceOptions, DbError> {
    let mut out: FindOneAndReplaceOptions = read_options(options)?;
    let skipped: SkippedOptions = read_options(options)?;
    out.max_time = max_time(skipped.max_time_ms);
    out.return_document = skipped.return_document(out.return_document)?;
    Ok(out)
}

/// The options of `findOneAndDelete` as the driver takes them.
fn find_one_and_delete_options(options: &Document) -> Result<FindOneAndDeleteOptions, DbError> {
    let mut out: FindOneAndDeleteOptions = read_options(options)?;
    out.max_time = max_time(read_options::<SkippedOptions>(options)?.max_time_ms);
    Ok(out)
}

/// The options of `aggregate` as the driver takes them.
fn aggregate_options(options: &Document) -> Result<AggregateOptions, DbError> {
    read_options(options)
}

/// The driver's answer to an update or a replacement.
fn updated(r: UpdateResult) -> WriteReply {
    WriteReply::Updated {
        matched: r.matched_count,
        modified: r.modified_count,
        upserted_id: r.upserted_id,
    }
}

/// Whether the collection of a `drop` existed, from the server's answer; `None` when that does
/// not say. For one that does not exist, 6.0 fails with `NamespaceNotFound` and 8.0 leaves `ns`
/// out of the reply; a mongos never sends `ns`, whether or not there was one.
/// A write concern that failed is an error, as the driver makes it for other writes.
fn dropped(answer: Result<Document, Error>) -> Result<Option<bool>, Error> {
    let reply = match answer {
        Ok(reply) => reply,
        Err(e) => {
            return match e.kind.as_ref() {
                ErrorKind::Command(c) if c.code == NAMESPACE_NOT_FOUND => Ok(Some(false)),
                _ => Err(e),
            }
        }
    };
    if let Ok(concern) = reply.get_document("writeConcernError") {
        let concern = bson::deserialize_from_document(concern.clone())?;
        return Err(ErrorKind::Write(WriteFailure::WriteConcernError(concern)).into());
    }
    Ok(reply.contains_key("ns").then_some(true))
}

/// Whether to say that a collection existed when the reply to its `drop` does not
/// ([`dropped`]), on a server with the transactions of `support` (`None` when it is not known).
/// Only a server that is not a mongos means by that that there was none.
fn existed_in_silence(support: Option<TxSupport>) -> bool {
    !matches!(support, Some(TxSupport::ReplicaSet | TxSupport::None))
}

impl From<UpdateSpec> for UpdateModifications {
    fn from(update: UpdateSpec) -> UpdateModifications {
        match update {
            UpdateSpec::Document(d) => UpdateModifications::Document(d),
            UpdateSpec::Pipeline(p) => UpdateModifications::Pipeline(p),
        }
    }
}

#[async_trait]
impl MongoBackend for DriverBackend {
    async fn server_version(&self) -> Result<String, DbError> {
        Ok(self.version.clone())
    }

    async fn list_databases(&self, comment: &str) -> Result<Vec<DatabaseEntry>, DbError> {
        let mut options = ListDatabasesOptions::default();
        options.authorized_databases = Some(true);
        options.comment = Some(Bson::String(comment.to_owned()));
        let dbs = self
            .client
            .list_databases()
            .with_options(options)
            .await
            .map_err(|e| self.err(e))?;
        Ok(dbs
            .into_iter()
            .map(|d| DatabaseEntry {
                name: d.name,
                size_on_disk: d.size_on_disk,
                empty: d.empty,
            })
            .collect())
    }

    async fn list_collections(&self, db: &str, comment: &str) -> Result<Vec<Document>, DbError> {
        self.cursor_command(db, doc! {"listCollections": 1, "comment": comment}, comment)
            .await
    }

    async fn open_cursor(
        &self,
        req: &CursorRequest,
        tx: bool,
        comment: &str,
    ) -> Result<Box<dyn DocStream>, DbError> {
        self.cursor_code.0.store(0, Ordering::Relaxed);
        if tx {
            let ns = match req {
                CursorRequest::Find { db, coll, .. } => Some(ns_of(db, coll)),
                CursorRequest::Aggregate { db, coll, .. } => coll.as_ref().map(|c| ns_of(db, c)),
            };
            let mut open = enter_tx(&self.tx, ns).await?;
            let cursor = self.open_in_tx(req, comment, &mut open.session).await;
            open.leave(cursor.as_ref().err());
            return Ok(Box::new(TxCursor {
                cursor: cursor?,
                code: self.cursor_code.clone(),
                tx: self.tx.clone(),
                number: open.number,
                secret: self.secret.clone(),
            }));
        }
        let cursor = match req {
            CursorRequest::Find { db, coll, spec } => {
                self.client
                    .database(db)
                    .collection::<Document>(coll)
                    .find(spec.filter.clone())
                    .with_options(find_options(spec, comment)?)
                    .await
            }
            CursorRequest::Aggregate {
                db,
                coll,
                pipeline,
                batch_size,
                max_time_ms,
                hint,
                options,
            } => {
                let options = cursor_aggregate_options(
                    options,
                    *batch_size,
                    *max_time_ms,
                    hint.as_ref(),
                    comment,
                )?;
                self.aggregate(db, coll.as_deref(), pipeline.clone(), options)
                    .await
            }
        }
        .map_err(|e| {
            self.cursor_code.of(&e);
            self.err(e)
        })?;
        Ok(Box::new(DriverCursor {
            cursor,
            code: self.cursor_code.clone(),
            secret: self.secret.clone(),
        }))
    }

    fn cursor_error_code(&self) -> Option<i32> {
        Some(self.cursor_code.0.load(Ordering::Relaxed)).filter(|code| *code != 0)
    }

    async fn explain(
        &self,
        req: &CursorRequest,
        verbosity: Verbosity,
        comment: &str,
    ) -> Result<Document, DbError> {
        validate_read(req)?;
        if matches!(req, CursorRequest::Aggregate { pipeline, .. } if pipeline_writes(pipeline)) {
            let refused = trf(Msg::MongoExplainRefused, &[("op", &"aggregate")]);
            return Err(bad_option(refused));
        }
        let database = self.client.database(req.db());
        let mut explain = database.run_command(req.explain_command(verbosity, comment));
        // Where the query itself would run; a command goes to the primary otherwise.
        if let Some(criteria) = self.client.selection_criteria() {
            explain = explain.selection_criteria(criteria.clone());
        }
        explain.await.map_err(|e| self.err(e))
    }

    async fn count_documents(
        &self,
        db: &str,
        coll: &str,
        filter: Document,
        skip: Option<u64>,
        limit: Option<u64>,
        options: &Document,
        tx: bool,
        comment: &str,
    ) -> Result<u64, DbError> {
        let options = count_options(skip, limit, options, comment)?;
        let ns = ns_of(db, coll);
        let coll = self.collection(&ns);
        let count = coll.count_documents(filter).with_options(options);
        if tx {
            let mut open = enter_tx(&self.tx, Some(ns)).await?;
            let counted = count.session(&mut open.session).await;
            let counted = counted.map_err(|e| self.tx_err(&e));
            open.leave(counted.as_ref().err());
            counted
        } else {
            count.await.map_err(|e| self.err(e))
        }
    }

    async fn estimated_count(
        &self,
        db: &str,
        coll: &str,
        options: &Document,
        comment: &str,
    ) -> Result<u64, DbError> {
        let options = estimated_count_options(options, comment)?;
        self.client
            .database(db)
            .collection::<Document>(coll)
            .estimated_document_count()
            .with_options(options)
            .await
            .map_err(|e| self.err(e))
    }

    async fn distinct(
        &self,
        db: &str,
        coll: &str,
        key: &str,
        filter: Document,
        options: &Document,
        tx: bool,
        comment: &str,
    ) -> Result<Vec<Bson>, DbError> {
        let options = distinct_options(options, comment)?;
        let ns = ns_of(db, coll);
        let coll = self.collection(&ns);
        let distinct = coll.distinct(key, filter).with_options(options);
        if tx {
            let mut open = enter_tx(&self.tx, Some(ns)).await?;
            let values = distinct.session(&mut open.session).await;
            let values = values.map_err(|e| self.tx_err(&e));
            open.leave(values.as_ref().err());
            values
        } else {
            distinct.await.map_err(|e| self.err(e))
        }
    }

    async fn list_indexes(
        &self,
        db: &str,
        coll: &str,
        comment: &str,
    ) -> Result<Vec<Document>, DbError> {
        self.cursor_command(db, doc! {"listIndexes": coll, "comment": comment}, comment)
            .await
    }

    async fn run_command(&self, db: &str, cmd: Document) -> Result<Document, DbError> {
        self.client
            .database(db)
            .run_command(cmd)
            .await
            .map_err(|e| self.err(e))
    }

    async fn write(&self, op: WriteOp, tx: bool, comment: &str) -> Result<WriteReply, WriteError> {
        if !tx {
            return self.send(op, None, comment).await;
        }
        if !op.in_tx() {
            // It would run outside, and stay after a rollback.
            return Err(bad_option(format!("{} takes no transaction", op.name())).into());
        }
        let mut open = enter_tx(&self.tx, op.documents_of().cloned()).await?;
        let reply = self.send(op, Some(&mut open.session), comment).await;
        open.leave(reply.as_ref().err().map(|e| &e.error));
        reply
    }

    async fn tx_support(&self) -> Result<TxSupport, DbError> {
        let hello = || self.run_command("admin", doc! {"hello": 1});
        let support = self
            .tx_support
            .get_or_try_init(|| async { hello().await.map(|reply| support_of(&reply)) });
        support.await.copied()
    }

    async fn takes_tx_writes(&self, ns: &Ns, comment: &str) -> Result<TxWrites, DbError> {
        let cmd = doc! {
            "listCollections": 1,
            "filter": {"name": &ns.coll},
            "comment": comment,
        };
        let mut options = RunCursorCommandOptions::default();
        options.comment = Some(Bson::String(comment.to_owned()));
        let database = self.client.database(&ns.db);
        let found = database.run_cursor_command(cmd).with_options(options).await;
        let cursor = match found {
            Err(e) if is_unauthorized(&e) => return Ok(TxWrites::Taken),
            found => found.map_err(|e| self.err(e))?,
        };
        let mut found = DriverCursor {
            code: CursorCode::default(),
            cursor,
            secret: self.secret.clone(),
        };
        let info = found.next_batch(1).await?.pop();
        Ok(info.map_or(TxWrites::Taken, |info| collection_takes_tx_writes(&info)))
    }

    async fn tx_lifetime(&self) -> Duration {
        let ask = doc! {"getParameter": 1, LIFETIME_PARAMETER: 1};
        // A user who is no administrator may not ask, and a cluster does not know.
        let reply = self.run_command("admin", ask).await.ok();
        reply
            .as_ref()
            .and_then(lifetime_of)
            .unwrap_or(DEFAULT_TX_LIFETIME)
    }

    async fn check_tx(&self, ns: &Ns, comment: &str) -> Result<(), DbError> {
        // Whoever holds it is the check before this one.
        let Ok(mut slot) = self.tx.clone().try_lock_owned() else {
            return Ok(());
        };
        let coll = self.collection(ns);
        let comment = comment.to_owned();
        let secret = self.secret.clone();
        let read = tokio::spawn(async move {
            let Some(tx) = slot.as_mut().filter(|tx| !tx.interrupted) else {
                return Ok(());
            };
            let read = coll.find_one(doc! {}).projection(doc! {"_id": 1});
            let read = read.comment(comment).session(&mut tx.session).await;
            read.map(drop).map_err(|e| tx_error(&e, &secret))
        });
        *self.last_check() = Some(Check(read.abort_handle()));
        // One that was stopped says nothing.
        read.await.unwrap_or(Ok(()))
    }

    async fn tx_free(&self) {
        drop(self.tx.lock().await);
    }

    async fn begin_tx(&self) -> Result<(), DbError> {
        let mut slot = self.tx.lock().await;
        self.undo(&mut slot).await?;
        let mut session = self.client.start_session().await.map_err(|e| self.err(e))?;
        start_tx(&mut session).await.map_err(|e| self.err(e))?;
        *slot = Some(OpenTx {
            session,
            number: self.begun.fetch_add(1, Ordering::Relaxed) + 1,
            first: None,
            started: false,
            interrupted: false,
        });
        Ok(())
    }

    async fn commit_tx(&self) -> Result<(), CommitError> {
        let mut slot = self.tx.lock().await;
        let Some(tx) = slot.as_mut() else {
            return Ok(());
        };
        if tx.interrupted {
            // The error is the one of the operation that was dropped.
            let _ = self.undo(&mut slot).await;
            return Err(CommitError::Refused(interrupted()));
        }
        tx.interrupted = true;
        match tx.session.commit_transaction().await {
            Ok(()) => {
                *slot = None;
                Ok(())
            }
            // It stays marked, for `undo` to close it if it is still open.
            Err(e) if may_have_committed(&e) => Err(CommitError::Unknown),
            Err(e) => {
                *slot = None;
                Err(CommitError::Refused(self.tx_err(&e)))
            }
        }
    }

    async fn abort_tx(&self) -> Result<(), DbError> {
        let check = self.last_check().take();
        let cut = check.is_some_and(Check::stop);
        let mut slot = self.tx.lock().await;
        if let Some(tx) = slot.as_mut() {
            // The server may still be running it, like any operation without an answer.
            tx.interrupted |= cut;
        }
        self.undo(&mut slot).await
    }

    /// Finds the operations whose command (or, for a `getMore`, whose cursor's command)
    /// carries `comment` with `$currentOp` on `admin`, then `killOp`s each. Without
    /// `allUsers` the server lists only the user's own operations, which the user may kill
    /// without the `inprog` or `killop` privileges. A refusal is [`DbError::CancelFailed`]
    /// with [`Msg::MongoKillOpDenied`].
    async fn kill_ops(&self, comment: &str) -> Result<usize, DbError> {
        let admin = self.client.database("admin");
        let refused = |e: Error| {
            if is_unauthorized(&e) {
                DbError::CancelFailed(tr(Msg::MongoKillOpDenied).to_owned())
            } else {
                self.err(e)
            }
        };
        let pipeline = [
            doc! {"$currentOp": {}},
            doc! {"$match": {"$or": [
                {"command.comment": comment},
                {"cursor.originatingCommand.comment": comment},
            ]}},
        ];
        let cursor = admin.aggregate(pipeline).await.map_err(refused)?;
        let ops = DriverCursor {
            code: CursorCode::default(),
            cursor,
            secret: self.secret.clone(),
        }
        .next_batch(usize::MAX)
        .await?;
        let mut killed = 0;
        for opid in ops.into_iter().filter_map(|op| op.get("opid").cloned()) {
            admin
                .run_command(doc! {"killOp": 1, "op": opid})
                .await
                .map_err(refused)?;
            killed += 1;
        }
        Ok(killed)
    }
}

/// A driver cursor as a [`DocStream`]. Dropping it closes the cursor on the server, without
/// needing a runtime (see the module documentation).
struct DriverCursor {
    cursor: Cursor<Document>,
    code: CursorCode,
    secret: Arc<Option<Secret>>,
}

#[async_trait]
impl DocStream for DriverCursor {
    async fn next_batch(&mut self, max: usize) -> Result<Vec<Document>, DbError> {
        let mut out = Vec::new();
        while out.len() < max {
            let more = self.cursor.advance().await.map_err(|e| {
                self.code.of(&e);
                op_error(&e, &self.secret)
            })?;
            if !more {
                break;
            }
            out.push(
                self.cursor
                    .deserialize_current()
                    .map_err(|e| op_error(&e, &self.secret))?,
            );
        }
        Ok(out)
    }
}

/// A cursor opened in a transaction as a [`DocStream`]: it reads only while that transaction
/// is open, holding it for each batch.
struct TxCursor {
    cursor: SessionCursor<Document>,
    code: CursorCode,
    tx: TxSlot,
    /// The transaction it was opened in ([`OpenTx::number`]).
    number: u64,
    secret: Arc<Option<Secret>>,
}

#[async_trait]
impl DocStream for TxCursor {
    async fn next_batch(&mut self, max: usize) -> Result<Vec<Document>, DbError> {
        let ended = || bad_option(tr(Msg::MongoCursorTxEnded).to_owned());
        {
            let slot = self.tx.lock().await;
            if slot.as_ref().is_none_or(|tx| tx.number != self.number) {
                return Err(ended());
            }
        }
        // Nothing opens a transaction while a statement reads: it is still the same one.
        let mut open = enter_tx(&self.tx, None).await?;
        let mut out = Vec::new();
        let read = async {
            while out.len() < max && self.cursor.advance(&mut open.session).await? {
                out.push(self.cursor.deserialize_current()?);
            }
            Ok::<_, Error>(())
        }
        .await
        .map_err(|e| {
            self.code.of(&e);
            tx_error(&e, &self.secret)
        });
        open.leave(read.as_ref().err());
        read.map(|()| out)
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use bson::oid::ObjectId;
    use bson::{bson, DateTime};
    use mongodb::options::{CollationStrength, ReadConcern};

    use super::*;
    use crate::db::mongo::backend::{
        COUNT_OPTIONS, DISTINCT_OPTIONS, ESTIMATED_COUNT_OPTIONS, FIND_ONE_OPTIONS, FIND_OPTIONS,
    };

    fn ns() -> Ns {
        Ns {
            db: "shop".into(),
            coll: "orders".into(),
        }
    }

    fn insert_one() -> WriteOp {
        WriteOp::InsertOne {
            ns: ns(),
            doc: doc! {"a": 1},
            options: doc! {},
        }
    }

    fn insert_many() -> WriteOp {
        WriteOp::InsertMany {
            ns: ns(),
            docs: vec![doc! {"a": 1}],
            options: doc! {},
        }
    }

    fn update(options: Document) -> WriteOp {
        WriteOp::Update {
            ns: ns(),
            filter: doc! {},
            update: UpdateSpec::Document(doc! {"$set": {"a": 1}}),
            many: false,
            options,
        }
    }

    fn replace() -> WriteOp {
        WriteOp::Replace {
            ns: ns(),
            filter: doc! {},
            replacement: doc! {"a": 1},
            options: doc! {},
        }
    }

    fn delete() -> WriteOp {
        WriteOp::Delete {
            ns: ns(),
            filter: doc! {},
            many: false,
            options: doc! {},
        }
    }

    fn find_and_modify(change: Change) -> WriteOp {
        WriteOp::FindAndModify {
            ns: ns(),
            filter: doc! {},
            change,
            options: doc! {},
        }
    }

    fn aggregate() -> WriteOp {
        WriteOp::Aggregate {
            db: "shop".into(),
            coll: Some("orders".into()),
            pipeline: vec![doc! {"$out": "copy"}],
            options: doc! {},
        }
    }

    /// A document whose values must not change type on the way to the driver.
    fn typed_values() -> Document {
        doc! {
            "long": 1_i64,
            "at": DateTime::from_millis(5),
            "id": ObjectId::from_bytes([7; 12]),
            "price": "1.50".parse::<bson::Decimal128>().unwrap(),
        }
    }

    /// One accepted option: its name, a value that is not the default, and whether the
    /// driver's options hold that value.
    type Accepted<T> = (&'static str, Bson, fn(&T) -> bool);

    /// The [`Accepted`] entry of an option, the same for every driver type that has it.
    macro_rules! accepted {
        (allowDiskUse) => {
            ("allowDiskUse", bson!(true), |o| {
                o.allow_disk_use == Some(true)
            })
        };
        (arrayFilters) => {
            ("arrayFilters", bson!([typed_values()]), |o| {
                o.array_filters == Some(vec![typed_values()])
            })
        };
        (batchSize) => {
            ("batchSize", bson!(7), |o| o.batch_size == Some(7))
        };
        (bypassDocumentValidation) => {
            ("bypassDocumentValidation", bson!(true), |o| {
                o.bypass_document_validation == Some(true)
            })
        };
        (collation) => {
            (
                "collation",
                bson!({"locale": "pt", "strength": 1, "numericOrdering": true}),
                |o| {
                    o.collation.as_ref().is_some_and(|c| {
                        c.locale == "pt"
                            && matches!(c.strength, Some(CollationStrength::Primary))
                            && c.numeric_ordering == Some(true)
                    })
                },
            )
        };
        (hint) => {
            ("hint", bson!({"a": -1}), |o| {
                o.hint == Some(Hint::Keys(doc! {"a": -1}))
            })
        };
        (let) => {
            ("let", Bson::Document(typed_values()), |o| {
                o.let_vars == Some(typed_values())
            })
        };
        (maxTimeMS) => {
            ("maxTimeMS", bson!(5), |o| {
                o.max_time == Some(Duration::from_millis(5))
            })
        };
        (ordered) => {
            ("ordered", bson!(false), |o| o.ordered == Some(false))
        };
        (projection) => {
            ("projection", bson!({"a": 1}), |o| {
                o.projection == Some(doc! {"a": 1})
            })
        };
        (readConcern) => {
            ("readConcern", bson!({"level": "majority"}), |o| {
                o.read_concern == Some(ReadConcern::majority())
            })
        };
        (returnDocument) => {
            ("returnDocument", bson!("after"), |o| {
                matches!(o.return_document, Some(ReturnDocument::After))
            })
        };
        (returnNewDocument) => {
            ("returnNewDocument", bson!(true), |o| {
                matches!(o.return_document, Some(ReturnDocument::After))
            })
        };
        (sort) => {
            ("sort", bson!({"a": -1}), |o| o.sort == Some(doc! {"a": -1}))
        };
        (upsert) => {
            ("upsert", bson!(true), |o| o.upsert == Some(true))
        };
        (writeConcern) => {
            (
                "writeConcern",
                bson!({"w": "majority", "wtimeout": 9, "j": true}),
                |o| {
                    let mut wanted = WriteConcern::majority();
                    wanted.w_timeout = Some(Duration::from_millis(9));
                    wanted.journal = Some(true);
                    o.write_concern == Some(wanted)
                },
            )
        };
    }

    /// Checks that `accepted` are the options of `op` (but `comment`), and that `build` hands
    /// each to the driver, alone and with all the others.
    fn check<T: Debug>(
        op: &WriteOp,
        build: fn(&Document) -> Result<T, DbError>,
        accepted: &[Accepted<T>],
    ) {
        let names: Vec<&str> = accepted.iter().map(|(name, ..)| *name).collect();
        let listed: Vec<&str> = options_of(op)
            .iter()
            .copied()
            .filter(|name| *name != "comment")
            .collect();
        assert_eq!(names, listed, "{op:?}");
        assert!(options_of(op).contains(&"comment"), "{op:?}");
        assert!(options_of(op).is_sorted(), "{op:?}");

        let none = build(&doc! {}).unwrap();
        let all: Document = accepted
            .iter()
            .map(|(name, value, _)| ((*name).to_owned(), value.clone()))
            .collect();
        let all = build(&all).unwrap();
        for (name, value, arrived) in accepted {
            assert!(!arrived(&none), "{name} is set by default: {none:?}");
            assert!(arrived(&all), "{name} among all: {all:?}");
            let alone = build(&doc! {*name: value.clone()}).unwrap();
            assert!(arrived(&alone), "{name} alone: {alone:?}");
        }
    }

    #[test]
    fn every_accepted_option_reaches_the_driver() {
        check(
            &insert_one(),
            insert_one_options,
            &[accepted!(bypassDocumentValidation), accepted!(writeConcern)],
        );
        check(
            &insert_many(),
            insert_many_options,
            &[
                accepted!(bypassDocumentValidation),
                accepted!(ordered),
                accepted!(writeConcern),
            ],
        );
        check(
            &update(doc! {}),
            update_options,
            &[
                accepted!(arrayFilters),
                accepted!(bypassDocumentValidation),
                accepted!(collation),
                accepted!(hint),
                accepted!(let),
                accepted!(upsert),
                accepted!(writeConcern),
            ],
        );
        check(
            &replace(),
            replace_options,
            &[
                accepted!(bypassDocumentValidation),
                accepted!(collation),
                accepted!(hint),
                accepted!(let),
                accepted!(upsert),
                accepted!(writeConcern),
            ],
        );
        check(
            &delete(),
            delete_options,
            &[
                accepted!(collation),
                accepted!(hint),
                accepted!(let),
                accepted!(writeConcern),
            ],
        );
        check(
            &find_and_modify(Change::Update(UpdateSpec::Pipeline(vec![]))),
            find_one_and_update_options,
            &[
                accepted!(arrayFilters),
                accepted!(bypassDocumentValidation),
                accepted!(collation),
                accepted!(hint),
                accepted!(let),
                accepted!(maxTimeMS),
                accepted!(projection),
                accepted!(returnDocument),
                accepted!(returnNewDocument),
                accepted!(sort),
                accepted!(upsert),
                accepted!(writeConcern),
            ],
        );
        check(
            &find_and_modify(Change::Replace(doc! {})),
            find_one_and_replace_options,
            &[
                accepted!(bypassDocumentValidation),
                accepted!(collation),
                accepted!(hint),
                accepted!(let),
                accepted!(maxTimeMS),
                accepted!(projection),
                accepted!(returnDocument),
                accepted!(returnNewDocument),
                accepted!(sort),
                accepted!(upsert),
                accepted!(writeConcern),
            ],
        );
        check(
            &find_and_modify(Change::Delete),
            find_one_and_delete_options,
            &[
                accepted!(collation),
                accepted!(hint),
                accepted!(let),
                accepted!(maxTimeMS),
                accepted!(projection),
                accepted!(sort),
                accepted!(writeConcern),
            ],
        );
        check(
            &aggregate(),
            aggregate_options,
            &[
                accepted!(allowDiskUse),
                accepted!(batchSize),
                accepted!(bypassDocumentValidation),
                accepted!(collation),
                accepted!(hint),
                accepted!(let),
                accepted!(maxTimeMS),
                accepted!(readConcern),
                accepted!(writeConcern),
            ],
        );
    }

    /// Like [`check`], for the options of a read, whose list is `accepted_names`; the ones in
    /// `apart` go another way ([`FindSpec`], or an argument).
    fn check_read<T: Debug>(
        accepted_names: &[&str],
        apart: &[&str],
        build: fn(&Document) -> Result<T, DbError>,
        accepted: &[Accepted<T>],
    ) {
        let names: Vec<&str> = accepted.iter().map(|(name, ..)| *name).collect();
        let listed: Vec<&str> = accepted_names
            .iter()
            .copied()
            .filter(|name| *name != "comment" && !apart.contains(name))
            .collect();
        assert_eq!(names, listed);
        let none = build(&doc! {}).unwrap();
        for (name, value, arrived) in accepted {
            assert!(!arrived(&none), "{name} is set by default: {none:?}");
            let alone = build(&doc! {*name: value.clone()}).unwrap();
            assert!(arrived(&alone), "{name} alone: {alone:?}");
        }
        let all = accepted.iter().map(|(n, v, _)| (n.to_string(), v.clone()));
        let all = build(&all.collect()).unwrap();
        assert!(accepted.iter().all(|(_, _, arrived)| arrived(&all)));
    }

    #[test]
    fn every_accepted_option_of_a_read_reaches_the_driver() {
        check_read::<FindOptions>(
            FIND_OPTIONS,
            &[
                "batchSize",
                "hint",
                "limit",
                "maxTimeMS",
                "projection",
                "skip",
                "sort",
            ],
            |options| {
                let spec = FindSpec {
                    options: options.clone(),
                    ..FindSpec::default()
                };
                find_options(&spec, "c")
            },
            &[
                accepted!(allowDiskUse),
                ("allowPartialResults", bson!(true), |o| {
                    o.allow_partial_results == Some(true)
                }),
                accepted!(collation),
                accepted!(let),
                ("max", bson!({"a": 1}), |o| o.max == Some(doc! {"a": 1})),
                ("min", bson!({"a": 1}), |o| o.min == Some(doc! {"a": 1})),
                ("noCursorTimeout", bson!(true), |o| {
                    o.no_cursor_timeout == Some(true)
                }),
                accepted!(readConcern),
                ("returnKey", bson!(true), |o| o.return_key == Some(true)),
                ("showRecordId", bson!(true), |o| {
                    o.show_record_id == Some(true)
                }),
            ],
        );
        check_read::<CountOptions>(
            COUNT_OPTIONS,
            &["limit", "skip"],
            |options| count_options(None, None, options, "c"),
            &[
                accepted!(collation),
                accepted!(hint),
                accepted!(maxTimeMS),
                accepted!(readConcern),
            ],
        );
        check_read::<EstimatedDocumentCountOptions>(
            ESTIMATED_COUNT_OPTIONS,
            &[],
            |options| estimated_count_options(options, "c"),
            &[accepted!(maxTimeMS), accepted!(readConcern)],
        );
        check_read::<DistinctOptions>(
            DISTINCT_OPTIONS,
            &[],
            |options| distinct_options(options, "c"),
            &[
                accepted!(collation),
                accepted!(hint),
                accepted!(maxTimeMS),
                accepted!(readConcern),
            ],
        );
        let mut of_one = FIND_ONE_OPTIONS.iter();
        assert!(of_one.all(|name| FIND_OPTIONS.contains(name)));
    }

    #[test]
    fn a_hint_may_be_an_index_name() {
        let options = update_options(&doc! {"hint": "a_1"}).unwrap();
        assert_eq!(options.hint, Some(Hint::Name("a_1".into())));
    }

    #[test]
    fn return_new_document_is_return_document() {
        let returned = |options: Document| {
            let update = find_one_and_update_options(&options).map(|o| o.return_document);
            let replace = find_one_and_replace_options(&options).map(|o| o.return_document);
            assert_eq!(format!("{update:?}"), format!("{replace:?}"));
            update
        };
        assert!(matches!(
            returned(doc! {"returnNewDocument": false}),
            Ok(Some(ReturnDocument::Before))
        ));
        assert!(matches!(returned(doc! {}), Ok(None)));
        // The two disagree: neither may be dropped in silence.
        for (named, new) in [("before", true), ("after", false)] {
            let both = doc! {"returnDocument": named, "returnNewDocument": new};
            assert_eq!(
                query_message(returned(both)),
                tr(Msg::MongoReturnDocumentConflict)
            );
        }
    }

    /// The message of a [`DbError::Query`].
    fn query_message<T: Debug>(res: Result<T, DbError>) -> String {
        match res.unwrap_err() {
            DbError::Query { message, .. } => message,
            other => panic!("not a query error: {other:?}"),
        }
    }

    #[test]
    fn a_badly_typed_option_is_a_query_error() {
        let message = query_message(update_options(&doc! {"upsert": 1}));
        assert!(message.contains("expected a boolean"), "{message}");
        // The ones the driver's own types would skip.
        query_message(find_one_and_update_options(&doc! {"maxTimeMS": "5"}));
        query_message(find_one_and_delete_options(&doc! {"maxTimeMS": -1}));
        query_message(insert_many_options(&doc! {"writeConcern": 1}));
        query_message(delete_options(&doc! {"hint": 1}));
    }

    #[test]
    fn validate_refuses_what_would_fail_before_it_is_sent() {
        let text = |msg, op: &str| trf(msg, &[("op", &op)]);
        let with = |mut op: WriteOp, set: Document| {
            *op.options_mut().expect("an operation with options") = set;
            op
        };
        let operators = |d: Document| Change::Update(UpdateSpec::Document(d));
        let all = [
            insert_one(),
            insert_many(),
            update(doc! {}),
            replace(),
            delete(),
            find_and_modify(operators(doc! {"$set": {"a": 1}})),
            find_and_modify(Change::Replace(doc! {"a": 1})),
            find_and_modify(Change::Delete),
            aggregate(),
        ];
        for op in all {
            assert_eq!(validate(&op), Ok(()), "{op:?}");
            // `null` is "not given" for every option.
            let nulls = options_of(&op)
                .iter()
                .map(|name| (name.to_string(), Bson::Null))
                .collect();
            assert_eq!(validate(&with(op.clone(), nulls)), Ok(()), "{op:?}");
            for concern in [doc! {"w": 0}, doc! {"w": 0, "j": true}] {
                let got = validate(&with(op.clone(), doc! {"writeConcern": concern}));
                let want = text(Msg::MongoUnacknowledged, op.name());
                assert_eq!(query_message(got), want);
            }
            query_message(validate(&with(op.clone(), doc! {"writeConcern": 1})));
            let nested = validate(&with(op.clone(), doc! {"writeConcern": {"journal": true}}));
            assert!(query_message(nested).contains("writeConcern.journal"));
        }
        for bad in [doc! {}, doc! {"a": 1}, doc! {"$set": {"a": 1}, "b": 1}] {
            let mut op = update(doc! {});
            if let WriteOp::Update { update, .. } = &mut op {
                *update = UpdateSpec::Document(bad.clone());
            }
            let want = text(Msg::MongoUpdateOperators, op.name());
            assert_eq!(query_message(validate(&op)), want, "{bad}");
            let op = find_and_modify(operators(bad));
            let want = text(Msg::MongoUpdateOperators, "findOneAndUpdate");
            assert_eq!(query_message(validate(&op)), want);
        }
        let op = find_and_modify(Change::Replace(doc! {"$set": {"a": 1}}));
        let want = text(Msg::MongoReplacementOperators, "findOneAndReplace");
        assert_eq!(query_message(validate(&op)), want);
        let mut op = insert_many();
        if let WriteOp::InsertMany { docs, .. } = &mut op {
            docs.clear();
        }
        let want = text(Msg::MongoNoDocuments, "insertMany");
        assert_eq!(query_message(validate(&op)), want);
    }

    #[test]
    fn bulk_options_are_checked_like_the_others() {
        assert!(BULK_OPTIONS.is_sorted());
        assert_eq!(bulk_is_ordered(&doc! {}), Ok(true));
        let all = doc! {
            "bypassDocumentValidation": true, "comment": "x", "let": {"a": 1},
            "ordered": false, "writeConcern": {"w": 1},
        };
        assert_eq!(bulk_is_ordered(&all), Ok(false));
        let nulls = BULK_OPTIONS
            .iter()
            .map(|name| (name.to_string(), Bson::Null))
            .collect();
        assert_eq!(bulk_is_ordered(&nulls), Ok(true));
        for bad in [
            doc! {"ordered": 1},
            doc! {"let": 1},
            doc! {"bypassDocumentValidation": "x"},
            doc! {"writeConcern": 1},
            doc! {"writeConcern": {"w": 0}},
            doc! {"writeConcern": {"journal": true}},
            doc! {"upsert": true},
        ] {
            query_message(bulk_is_ordered(&bad));
        }
    }

    #[test]
    fn the_comment_is_always_the_session_s() {
        for options in [doc! {}, doc! {"comment": "mine", "upsert": true}] {
            let op = tagged(update(options), "dbtui:1").unwrap();
            let options = update_options(op.options().unwrap()).unwrap();
            assert_eq!(options.comment, Some(bson!("dbtui:1")));
        }
        let cmd = |cmd: Document| WriteOp::Command {
            db: "shop".into(),
            cmd,
        };
        assert_eq!(
            tagged(cmd(doc! {"create": "a", "comment": "mine"}), "dbtui:1").unwrap(),
            cmd(doc! {"create": "a", "comment": "dbtui:1"})
        );
    }

    #[test]
    fn an_unknown_option_is_a_query_error() {
        let op = update(doc! {"upsert": true, "upsret": true});
        let list = options_of(&op).join(", ");
        assert_eq!(
            query_message(tagged(op, "dbtui:1")),
            trf(
                Msg::MongoUnknownOption,
                &[("op", &"updateOne"), ("name", &"upsret"), ("list", &list)]
            )
        );
    }

    /// A driver error that holds `value`, read from the server's own form of it.
    fn driver_error<T: DeserializeOwned>(value: Document) -> T {
        bson::deserialize_from_document(value).unwrap()
    }

    #[test]
    fn write_errors_say_what_happened() {
        let duplicate = doc! {"index": 3, "code": 11000, "errmsg": "E11000 duplicate key"};
        let timeout = doc! {"code": 64, "codeName": "WriteConcernTimeout", "errmsg": "timed out"};
        let not_met = trf(Msg::MongoWriteConcernFailed, &[("error", &"timed out")]);
        let failed = |message: &str, applied: bool, inserted: u64| {
            let (message, position) = (message.to_owned(), None);
            WriteError {
                applied,
                inserted,
                ..DbError::Query { message, position }.into()
            }
        };
        let counted = |message: &str, applied: bool, inserted: u64| WriteError {
            counted: true,
            ..failed(message, applied, inserted)
        };
        let ten = vec![Document::new(); 10];

        let refused = WriteFailure::WriteError(driver_error(duplicate.clone()));
        let want = WriteError {
            code: Some(11000),
            ..failed("E11000 duplicate key", false, 0)
        };
        assert_eq!(
            write_error(&ErrorKind::Write(refused).into(), false, &None),
            want
        );
        let applied = WriteFailure::WriteConcernError(driver_error(timeout.clone()));
        assert_eq!(
            write_error(&ErrorKind::Write(applied).into(), false, &None),
            failed(&not_met, true, 0)
        );

        let many = |value: Document, ordered: bool| {
            let e = Error::from(ErrorKind::InsertMany(driver_error(value)));
            insert_many_error(&e, &ten, ordered, false, &None)
        };
        assert_eq!(
            many(doc! {"writeErrors": [duplicate.clone()]}, true),
            counted("E11000 duplicate key", true, 3)
        );
        let two = doc! {"writeErrors": [duplicate.clone(), duplicate.clone()]};
        assert_eq!(many(two, false), counted("E11000 duplicate key", true, 8));
        let mut first = duplicate.clone();
        first.insert("index", 0);
        assert_eq!(
            many(doc! {"writeErrors": [first]}, true),
            counted("E11000 duplicate key", false, 0)
        );
        assert_eq!(
            many(doc! {"writeConcernError": timeout}, true),
            counted(&not_met, true, 10)
        );
        // What the driver never sends, as every write of a connection with `w=0`.
        let unsent = CollationStrength::try_from(9).unwrap_err();
        assert!(matches!(
            unsent.kind.as_ref(),
            ErrorKind::InvalidArgument { .. }
        ));
        assert!(write_error(&unsent, false, &None).refused);
        // The operation as a whole: with the server's code, and of an `insertMany` nothing
        // about its documents.
        let stopped = doc! {"code": 11601, "codeName": "Interrupted", "errmsg": "interrupted"};
        let stopped = Error::from(ErrorKind::Command(driver_error(stopped)));
        let want = WriteError {
            code: Some(11601),
            ..failed("interrupted", false, 0)
        };
        assert_eq!(write_error(&stopped, false, &None), want);
        assert_eq!(insert_many_error(&stopped, &ten, true, false, &None), want);
        let lost = Error::from(ErrorKind::Shutdown);
        assert_eq!(
            insert_many_error(&lost, &ten, true, false, &None),
            WriteError::from(op_error(&lost, &None))
        );
    }

    #[test]
    fn the_server_says_whether_it_has_transactions() {
        for (hello, want) in [
            (
                doc! {"isWritablePrimary": true, "maxWireVersion": 25},
                TxSupport::None,
            ),
            (
                doc! {"isWritablePrimary": true, "setName": "rs0"},
                TxSupport::ReplicaSet,
            ),
            (
                doc! {"isWritablePrimary": true, "msg": "isdbgrid"},
                TxSupport::Sharded,
            ),
        ] {
            assert_eq!(support_of(&hello), want, "{hello}");
        }
        for (info, want) in [
            (doc! {"type": "collection", "options": {}}, TxWrites::Taken),
            (
                doc! {"type": "view", "options": {"viewOn": "c"}},
                TxWrites::Taken,
            ),
            (
                doc! {"type": "collection", "options": {"capped": true, "size": 1}},
                TxWrites::Capped,
            ),
            (
                doc! {"type": "timeseries", "options": {"timeseries": {}}},
                TxWrites::TimeSeries,
            ),
        ] {
            assert_eq!(collection_takes_tx_writes(&info), want, "{info}");
        }
    }

    #[test]
    fn only_a_refusal_says_that_nothing_was_committed() {
        let refused = doc! {"code": 251, "codeName": "NoSuchTransaction", "errmsg": "aborted"};
        let refused = ErrorKind::Command(driver_error(refused));
        assert!(!may_have_committed(&refused.into()));
        // Committed, but not where the write concern wanted it.
        let late = doc! {"code": 100, "codeName": "UnsatisfiableWriteConcern", "errmsg": "no"};
        let late = WriteFailure::WriteConcernError(driver_error(late));
        assert!(may_have_committed(&ErrorKind::Write(late).into()));
        assert!(may_have_committed(&ErrorKind::Shutdown.into()));
    }

    #[test]
    fn a_transaction_the_server_ended_is_told_apart() {
        let command = |code: i32| {
            let error = doc! {"code": code, "errmsg": "hunter22 is over"};
            Error::from(ErrorKind::Command(driver_error(error)))
        };
        let secret = Some(Secret::new("hunter22".to_owned()));
        for code in [NO_SUCH_TRANSACTION, TRANSACTION_EXCEEDED_LIFETIME] {
            let e = command(code);
            let DbError::TxExpired(message) = tx_error(&e, &secret) else {
                panic!("{code}: {:?}", tx_error(&e, &secret));
            };
            assert!(message.ends_with(" is over") && !message.contains("hunter22"));
            for failed in [
                write_error(&e, true, &None),
                insert_many_error(&e, &[doc! {}, doc! {}], true, true, &None),
            ] {
                assert!(matches!(failed.error, DbError::TxExpired(_)), "{code}");
                assert!(!failed.applied && !failed.refused);
            }
            // Outside a transaction it is an error like any other.
            query_message(Err::<(), _>(write_error(&e, false, &None).error));
        }
        // An error of the operation, which ends the transaction too.
        query_message(Err::<(), _>(tx_error(&command(UNAUTHORIZED), &None)));
    }

    #[test]
    fn the_server_says_how_long_a_transaction_lasts() {
        let lifetime = |value: Bson| lifetime_of(&doc! {LIFETIME_PARAMETER: value, "ok": 1.0});
        for value in [Bson::Int32(90), Bson::Int64(90), Bson::Double(90.0)] {
            assert_eq!(lifetime(value), Some(Duration::from_secs(90)));
        }
        for value in [Bson::Int32(0), Bson::Int32(-1), Bson::Null] {
            assert_eq!(lifetime(value), None);
        }
        assert_eq!(lifetime_of(&doc! {"ok": 1.0}), None);
    }

    #[test]
    fn a_write_error_does_not_show_the_password() {
        let secret = Some(Secret::new("hunter22".to_owned()));
        let e = doc! {"writeErrors": [{"index": 1, "code": 1, "errmsg": "no hunter22"}]};
        let e = Error::from(ErrorKind::InsertMany(driver_error(e)));
        let message = query_message(Err::<(), _>(
            insert_many_error(&e, &[doc! {}, doc! {}], true, false, &secret).error,
        ));
        assert!(!message.contains("hunter22"), "{message}");
    }

    #[test]
    fn a_drop_says_whether_the_collection_existed() {
        let existed = doc! {"nIndexesWas": 1, "ns": "shop.orders", "ok": 1.0};
        assert_eq!(dropped(Ok(existed)).unwrap(), Some(true));
        // `ok` alone: 8.0 for a collection that is not there, a mongos always. 6.0 fails.
        assert_eq!(dropped(Ok(doc! {"ok": 1.0})).unwrap(), None);
        for (support, existed) in [
            (Some(TxSupport::None), false),
            (Some(TxSupport::ReplicaSet), false),
            (Some(TxSupport::Sharded), true),
            (None, true),
        ] {
            assert_eq!(existed_in_silence(support), existed, "{support:?}");
        }
        let command = |code: i32| {
            let error = doc! {"code": code, "errmsg": "ns not found"};
            Error::from(ErrorKind::Command(driver_error(error)))
        };
        assert_eq!(
            dropped(Err(command(NAMESPACE_NOT_FOUND))).unwrap(),
            Some(false)
        );
        assert!(dropped(Err(command(UNAUTHORIZED))).is_err());
        let failed =
            doc! {"ns": "shop.orders", "writeConcernError": {"code": 64, "errmsg": "late"}};
        assert_eq!(
            write_error(&dropped(Ok(failed)).unwrap_err(), false, &None),
            WriteError {
                applied: true,
                ..DbError::Query {
                    message: trf(Msg::MongoWriteConcernFailed, &[("error", &"late")]),
                    position: None
                }
                .into()
            }
        );
    }
}
